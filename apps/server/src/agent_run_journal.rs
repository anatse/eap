//! Receiving the detailed journal of a managed run (`agent-images-and-run-journal` D8-D10, REQ-ARJ-002/003/006).
//!
//! The worker sends one entry at a time under the run's own grant. The server -- never the worker -- masks it, bounds it, puts
//! the body in the BlobStore and records the index row. A retry of the same entry changes nothing.

use crate::agent_runs::{authorize, authorize_run_lifecycle, get_owned};
use crate::state::AppState;
use auth::authz::Action;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, RepoId, SecretId};
use metadata::{AgentRun, AgentRunStatus, CatalogKind};
use serde_json::Value;
use sha2::Digest;
use std::sync::LazyLock;
use uuid::Uuid;

/// The most an entry keeps (D8). A larger one is cut and says so, never dropped.
pub(crate) const MAX_ENTRY_BYTES: usize = 1024 * 1024;
/// The most the route reads for one entry; beyond it the request is refused before it is parsed.
pub(crate) const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_SEQ: i32 = 1_000_000;
const MASK: &str = "***";
/// A known secret shorter than this is not masked by value: it would shred ordinary text, and no real key is this short.
const MIN_SECRET_LEN: usize = 8;

static PEM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]+-----.*?-----END [A-Z0-9 ]+-----").expect("static regex"));
static AUTHORIZATION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"(?i)(authorization["']?\s*[:=]\s*["']?)(?:bearer\s+|basic\s+|token\s+)?[^\s"',;}]+"#).expect("static regex"));
static BEARER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)bearer\s+[A-Za-z0-9._~+/=-]{8,}").expect("static regex"));
static TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"pat_[A-Za-z0-9_-]{8,}|sk-[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16}").expect("static regex"));

/// Replaces secrets in text: first the values this run is known to hold (grant, model and advisor keys, registry credentials), then
/// the shapes of common tokens. The known values come first because a run's own key has no shape to recognise.
pub(crate) struct Masker {
    secrets: Vec<String>,
}

impl Masker {
    pub(crate) fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut secrets: Vec<String> = secrets.into_iter().filter(|secret| secret.len() >= MIN_SECRET_LEN).collect();
        // Longest first, so a credential `user:password` goes before the password inside it.
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.dedup();
        Self { secrets }
    }

    pub(crate) fn mask_str(&self, text: &str) -> String {
        let mut masked = text.to_owned();
        for secret in &self.secrets {
            if masked.contains(secret.as_str()) {
                masked = masked.replace(secret.as_str(), MASK);
            }
        }
        let masked = PEM.replace_all(&masked, MASK);
        let masked = AUTHORIZATION.replace_all(&masked, format!("${{1}}{MASK}").as_str());
        let masked = BEARER.replace_all(&masked, MASK);
        TOKENS.replace_all(&masked, MASK).into_owned()
    }

    /// Masks every string of a JSON value, keys and numbers apart. A secret is looked for in each string whole; one split across two
    /// strings is not one the worker could have printed as a unit.
    pub(crate) fn mask_value(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.mask_str(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.mask_value(item)),
            Value::Object(fields) => fields.values_mut().for_each(|field| self.mask_value(field)),
            _ => {}
        }
    }
}

/// The body that is stored: the masked entry, cut to [`MAX_ENTRY_BYTES`] with the original size noted when it is larger.
/// Returns the JSON text, the size before cutting, and whether it was cut.
pub(crate) fn bounded_body(masked: &Value) -> (String, usize, bool) {
    let text = masked.to_string();
    let original = text.len();
    if original <= MAX_ENTRY_BYTES {
        return (text, original, false);
    }
    // Leave room for the wrapper; cut at a character boundary.
    let mut end = MAX_ENTRY_BYTES - 1024;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let wrapped = serde_json::json!({"truncated": true, "original_size_bytes": original, "content": &text[..end]});
    (wrapped.to_string(), original, true)
}

fn error_response(error: Error) -> Response {
    crate::model_catalog::error_response(error)
}

/// One secret by platform reference, or `None` when the reference points at nothing (there is then nothing to leak). A SecretStore that
/// cannot answer is an error: the entry must not be stored unmasked because a key could not be loaded.
async fn platform_secret(state: &AppState, org_id: Uuid, name: &str, version: Option<i32>) -> Result<Option<String>, Error> {
    let row: Option<(Uuid,)> = match version {
        Some(version) => sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3").bind(org_id).bind(name).bind(version).fetch_optional(&state.db_pool).await,
        None => sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2").bind(org_id).bind(name).fetch_optional(&state.db_pool).await,
    }
    .map_err(|e| Error::Other(e.to_string()))?;
    let Some((secret_id,)) = row else { return Ok(None) };
    let value = state.secret_store.resolve(SecretId::new(secret_id)).await?;
    Ok(String::from_utf8(value.as_bytes().to_vec()).ok())
}

/// The platform secret a provider/registry body names in `secret_ref`, if it names one held by the platform.
async fn referenced_secret(state: &AppState, org_id: Uuid, body: &Value) -> Result<Option<String>, Error> {
    let reference = body.get("secret_ref");
    if reference.and_then(|r| r.get("store")).and_then(Value::as_str) != Some("platform") {
        return Ok(None);
    }
    let Some(name) = reference.and_then(|r| r.get("name")).and_then(Value::as_str) else { return Ok(None) };
    let version = reference.and_then(|r| r.get("version")).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok());
    platform_secret(state, org_id, name, version).await
}

/// What this run is known to hold, to be masked by value (REQ-ARJ-003): the grant it writes with, the key of its model, the key of the
/// advisor its profile names, and the credentials of the registry its profile's image lives in.
async fn known_secrets(state: &AppState, headers: &HeaderMap, run: &AgentRun, org_id: Uuid) -> Result<Vec<String>, Error> {
    let mut secrets = request_secrets(headers);
    secrets.extend(run_secrets(state, run, org_id).await?);
    Ok(secrets)
}

/// Build the one run-secret masker shared by journal and live progress reads.
/// Callers fail closed when catalog/secret storage cannot be read.
pub(crate) async fn masker_for_run(state: &AppState, headers: &HeaderMap, run: &AgentRun, repo_id: Uuid) -> Result<Masker, Error> {
    let org: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1")
        .bind(repo_id)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|error| Error::Other(error.to_string()))?;
    let secrets = match org.and_then(|(org_id,)| org_id) {
        Some(org_id) => known_secrets(state, headers, run, org_id).await?,
        None => Vec::new(),
    };
    Ok(Masker::new(secrets))
}

/// The part of [`known_secrets`] that comes from the request being served: the credential it carries, in each form it may be printed.
fn request_secrets(headers: &HeaderMap) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Some(header) = headers.get(axum::http::header::AUTHORIZATION).and_then(|value| value.to_str().ok()) {
        secrets.push(header.to_owned());
        let credential = header.split_once(' ').map_or(header, |(_, rest)| rest);
        secrets.push(credential.to_owned());
        if let Ok(decoded) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, credential)
            && let Ok(decoded) = String::from_utf8(decoded)
        {
            secrets.extend(decoded.split_once(':').map(|(_, password)| password.to_owned()));
            secrets.push(decoded);
        }
    }
    secrets
}

/// The part of [`known_secrets`] that belongs to the run and not to the request: the key its model is called with, the key of its advisor
/// and the credentials of its image's registry. Whoever asks, these are what the run holds, so evidence of the run is masked by them
/// when another run is shown it (`managed-retry-handoff` REQ-ACI-034).
async fn run_secrets(state: &AppState, run: &AgentRun, org_id: Uuid) -> Result<Vec<String>, Error> {
    let mut secrets = Vec::new();
    // The key the run's model is called with, as the run pinned it.
    if run.model_secret_store.as_deref() == Some("platform")
        && let Some(name) = run.model_secret_name.as_deref()
    {
        secrets.extend(platform_secret(state, org_id, name, run.model_secret_version).await?);
    }
    let Some(profile_id) = run.profile_id.as_deref() else { return Ok(secrets) };
    let list = |kind| state.model_catalog.list(Some(org_id), Some(kind));
    let profiles = list(CatalogKind::Profile).await?;
    let Some(profile) = profiles.iter().find(|profile| profile.slug == profile_id) else { return Ok(secrets) };
    if let Some(advisor) = profile.body.get("advisor_deployment").and_then(Value::as_str).filter(|slug| !slug.is_empty()) {
        let deployments = list(CatalogKind::Deployment).await?;
        let providers = list(CatalogKind::Provider).await?;
        let provider = deployments.iter().find(|deployment| deployment.slug == advisor).and_then(|deployment| deployment.body.get("provider").and_then(Value::as_str)).and_then(|slug| providers.iter().find(|provider| provider.slug == slug));
        if let Some(provider) = provider {
            secrets.extend(referenced_secret(state, org_id, &provider.body).await?);
        }
    }
    if let Some(image) = profile.body.get("image").and_then(Value::as_str).filter(|slug| !slug.is_empty()) {
        let images = list(CatalogKind::Image).await?;
        let registries = list(CatalogKind::Registry).await?;
        let registry = images.iter().find(|entity| entity.slug == image).and_then(|entity| entity.body.get("registry").and_then(Value::as_str)).and_then(|slug| registries.iter().find(|registry| registry.slug == slug));
        if let Some(registry) = registry
            && let Some(credentials) = referenced_secret(state, org_id, &registry.body).await?
        {
            secrets.extend(credentials.split_once(':').map(|(_, password)| password.to_owned()));
            secrets.push(credentials);
        }
    }
    Ok(secrets)
}

/// The gateway's port to the masking of the journal: the same [`Masker`] with the same secrets of the run, so a handoff is masked by the
/// function that masks the journal and not by a copy of its rules.
pub(crate) struct ServerRunSecretMasker {
    state: AppState,
}

impl ServerRunSecretMasker {
    pub(crate) fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl agentgw::RunSecretMasker for ServerRunSecretMasker {
    async fn mask_for_run(&self, run_id: Uuid, value: &mut Value) -> Result<(), Error> {
        let run = self.state.agent_runs.get(run_id).await?;
        let org_id: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(run.repo_id.as_uuid()).fetch_optional(&self.state.db_pool).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some((Some(org_id),)) = org_id else { return Err(Error::Conflict("the run's repository has no organization".into())) };
        Masker::new(run_secrets(&self.state, &run, org_id).await?).mask_value(value);
        Ok(())
    }
}

/// The blob key of an entry: grouped by organization and run, so a run's journal is one prefix.
pub(crate) fn blob_key(org_id: Uuid, run_id: Uuid, seq: i32) -> String {
    format!("agent-run-journal/{org_id}/{run_id}/{seq}.json")
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `PUT /repos/{id}/agent-runs/{run_id}/journal/{seq}` -- the run records one entry of its own journal. Only the run itself (its grant's
/// subject), while it is live, and only when the organization's journal was on when the run was created. Idempotent by `(run, seq)`:
/// the same entry again records nothing and says so; a different body for a used `seq` is a conflict. A SecretStore or BlobStore that does
/// not answer is a 503, never an unmasked or half-written entry.
pub async fn put_entry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id, seq)): Path<(Uuid, Uuid, i32)>,
    Json(request): Json<agent_controller_core::journal::JournalEntry>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize_run_lifecycle(&state, &headers, repo_id, run_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if !agent_controller_core::journal::KINDS.contains(&request.kind.as_str()) {
        return (StatusCode::BAD_REQUEST, "kind must be model_request, model_response, tool_call or note").into_response();
    }
    if !(1..=MAX_SEQ).contains(&seq) || request.round.is_some_and(|round| round < 0) {
        return (StatusCode::BAD_REQUEST, "seq must be 1..=1000000 and round not negative").into_response();
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if run.subject != claims.subject {
        return error_response(Error::Forbidden("only the run itself writes its journal".into()));
    }
    if !matches!(run.status, AgentRunStatus::Created | AgentRunStatus::Running) {
        // A run that is over takes the tail its worker announced: entries up to the cursor it said was its last `seq`, and none above.
        let cursor: Result<Option<(Option<i32>,)>, _> = sqlx::query_as("SELECT journal_cursor FROM agent_run WHERE id = $1").bind(run_id).fetch_optional(&state.db_pool).await;
        match cursor {
            Ok(Some((Some(cursor),))) if seq <= cursor => {}
            Ok(_) => return error_response(Error::Conflict("the run is over; it writes no more journal beyond the cursor its worker announced".into())),
            Err(error) => return error_response(Error::Other(error.to_string())),
        }
    }
    if !run.journal_enabled {
        return error_response(Error::Conflict("no journal is written for this run: the organization's journal was off when it was created".into()));
    }
    let org_id: Option<(Option<Uuid>,)> = match sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(id).fetch_optional(&state.db_pool).await {
        Ok(org_id) => org_id,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let Some((Some(org_id),)) = org_id else {
        return error_response(Error::Conflict("the run's repository has no organization".into()));
    };
    let masker = match known_secrets(&state, &headers, &run, org_id).await {
        Ok(secrets) => Masker::new(secrets),
        Err(error) => {
            tracing::error!(%error, %run_id, "journal entry refused: the run's secrets could not be loaded to mask them");
            return (StatusCode::SERVICE_UNAVAILABLE, "the run's secrets could not be loaded to mask the entry; retry").into_response();
        }
    };
    let mut body = request.body;
    masker.mask_value(&mut body);
    let envelope = serde_json::json!({"kind": request.kind, "round": request.round, "body": body});
    let (stored, original_size, truncated) = bounded_body(&envelope);
    let digest = sha256_hex(stored.as_bytes());

    let existing: Result<Option<(String,)>, _> = sqlx::query_as("SELECT content_sha256 FROM agent_run_journal_entry WHERE run_id = $1 AND seq = $2").bind(run_id).bind(seq).fetch_optional(&state.db_pool).await;
    match existing {
        Ok(Some((held,))) if held == digest => return Json(serde_json::json!({"recorded": false, "seq": seq})).into_response(),
        Ok(Some(_)) => return error_response(Error::Conflict(format!("seq {seq} of this run's journal already holds a different entry"))),
        Ok(None) => {}
        Err(error) => return error_response(Error::Other(error.to_string())),
    }
    let key = blob_key(org_id, run_id, seq);
    let chunk: std::io::Result<bytes::Bytes> = Ok(bytes::Bytes::from(stored.clone().into_bytes()));
    if let Err(error) = state.blob_store.put_stream(&key, Box::pin(futures::stream::iter(vec![chunk]))).await {
        tracing::error!(%error, %run_id, seq, "journal entry not stored: the blob store did not take it");
        return (StatusCode::SERVICE_UNAVAILABLE, "the journal store did not take the entry; retry").into_response();
    }
    let inserted = sqlx::query(
        "INSERT INTO agent_run_journal_entry (run_id, seq, kind, round, size_bytes, original_size_bytes, truncated, content_sha256, blob_key)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (run_id, seq) DO NOTHING",
    )
    .bind(run_id)
    .bind(seq)
    .bind(&request.kind)
    .bind(request.round)
    .bind(i32::try_from(stored.len()).unwrap_or(i32::MAX))
    .bind(i32::try_from(original_size).unwrap_or(i32::MAX))
    .bind(truncated)
    .bind(&digest)
    .bind(&key)
    .execute(&state.db_pool)
    .await;
    match inserted {
        Ok(done) if done.rows_affected() == 1 => Json(serde_json::json!({"recorded": true, "seq": seq, "size_bytes": stored.len(), "truncated": truncated})).into_response(),
        // A concurrent retry of the same entry won the race: that is the same outcome as finding it above.
        Ok(_) => Json(serde_json::json!({"recorded": false, "seq": seq})).into_response(),
        Err(error) => {
            // The body is there but the index is not: take the body back so nothing is left that the index cannot find.
            let _ = state.blob_store.delete(&key).await;
            error_response(Error::Other(error.to_string()))
        }
    }
}

#[derive(serde::Deserialize)]
pub struct JournalQuery {
    #[serde(default)]
    after_seq: Option<i32>,
    #[serde(default)]
    limit: Option<i64>,
}

/// `GET /repos/{id}/agent-runs/{run_id}/journal?after_seq&limit` -- a page of the run's journal (REQ-ARJ-005), with the rights to read the run:
/// the same check as `GET .../agent-runs/{run_id}` (read access to the repository, the run in that repository). The MCP tool
/// `get_agent_run_journal` makes the same decision through its own `get_agent_run` checks, and a test holds the two to each other.
pub async fn get_journal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<JournalQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    match agentgw::journal_read::read_page(&state.agent_runs, &state.blob_store, &run, query.after_seq, query.limit).await {
        Ok(page) => Json(page).into_response(),
        Err(error) => error_response(error),
    }
}

/// `PUT /repos/{id}/agent-runs/{run_id}/journal-state` -- the run says what is the matter with its journal. `first_missing_seq` (REQ-ARJ-006):
/// the worker could not record that entry after its retries; the run keeps working, and its record shows the journal as incomplete from the
/// smallest such `seq` ever reported. `cursor`: the last `seq` the worker issued, said when the run ended under it; entries up to it are
/// taken after the end (`put_entry`), and the first announcement stands. Only the run itself, live or over.
pub async fn put_gap(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<agent_controller_core::journal::JournalGap>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize_run_lifecycle(&state, &headers, repo_id, run_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if request.first_missing_seq.is_none() && request.cursor.is_none() {
        return (StatusCode::BAD_REQUEST, "say first_missing_seq, cursor or both").into_response();
    }
    if request.first_missing_seq.is_some_and(|seq| !(1..=MAX_SEQ).contains(&seq)) {
        return (StatusCode::BAD_REQUEST, "first_missing_seq must be 1..=1000000").into_response();
    }
    if request.cursor.is_some_and(|cursor| !(1..=MAX_SEQ).contains(&cursor)) {
        return (StatusCode::BAD_REQUEST, "cursor must be 1..=1000000").into_response();
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if run.subject != claims.subject {
        return error_response(Error::Forbidden("only the run itself reports a gap in its journal".into()));
    }
    if !run.journal_enabled {
        return error_response(Error::Conflict("no journal is written for this run".into()));
    }
    let updated: Result<Option<(Option<i32>, Option<i32>)>, _> = sqlx::query_as(
        "UPDATE agent_run SET
            journal_first_missing_seq = LEAST(journal_first_missing_seq, $2),
            journal_cursor = COALESCE(journal_cursor, $3),
            updated_at = now()
         WHERE id = $1 RETURNING journal_first_missing_seq, journal_cursor",
    )
    .bind(run_id)
    .bind(request.first_missing_seq)
    .bind(request.cursor)
    .fetch_optional(&state.db_pool)
    .await;
    match updated {
        Ok(Some((first, cursor))) => Json(serde_json::json!({"journal_incomplete": first.is_some(), "journal_first_missing_seq": first, "journal_cursor": cursor})).into_response(),
        Ok(None) => error_response(Error::NotFound(format!("agent run {run_id}"))),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn known_values_and_token_shapes_are_masked() {
        let masker = Masker::new(["plain-model-key-0001".to_owned(), "short".to_owned()]);
        let text = "key=plain-model-key-0001 short Authorization: Bearer abc.def-123456 sk-or-v1-0123456789abcdef0123 AKIAABCDEFGHIJKLMNOP pat_abc12345_secrettail";
        let masked = masker.mask_str(text);
        for leaked in ["plain-model-key-0001", "abc.def-123456", "sk-or-v1", "AKIAABCDEFGHIJKLMNOP", "secrettail"] {
            assert!(!masked.contains(leaked), "{leaked} leaked: {masked}");
        }
        assert!(masked.contains("short"), "a value shorter than the minimum is not masked by value: {masked}");
        let mut argv = serde_json::json!({"command": ["cargo", "--token", "pat_live_secret_123456"]});
        masker.mask_value(&mut argv);
        assert!(!argv.to_string().contains("pat_live_secret_123456"), "argv secret leaked: {argv}");
        let pem = masker.mask_str("a\n-----BEGIN PRIVATE KEY-----\nMIIabc\n-----END PRIVATE KEY-----\nb");
        assert_eq!(pem, "a\n***\nb");
    }

    #[test]
    fn a_large_entry_is_cut_with_its_original_size() {
        let big = serde_json::json!({"text": "я".repeat(MAX_ENTRY_BYTES)});
        let (stored, original, truncated) = bounded_body(&big);
        assert!(truncated && stored.len() <= MAX_ENTRY_BYTES && original > MAX_ENTRY_BYTES, "{} {original}", stored.len());
        let wrapper: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(wrapper["truncated"], true);
        assert_eq!(wrapper["original_size_bytes"], original);
        let small = serde_json::json!({"text": "ok"});
        assert_eq!(bounded_body(&small), (small.to_string(), small.to_string().len(), false));
    }
}
