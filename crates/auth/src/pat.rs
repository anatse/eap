//! Personal access tokens (P1-3, `P1-T2`) — the git-protocol path's second
//! way in (`ARCHITECTURE.md` §3.3's "one claims format, three ways to get
//! there"), for HTTPS clients that can't do a browser OIDC redirect.
//!
//! **Token shape: `pat_<id>_<secret>`.** `id` is the row's primary key —
//! not secret, used purely for an O(1) lookup — and `secret` is the actual
//! credential, argon2-hashed at rest. This is the standard shape for a
//! reason: argon2 is deliberately slow (that's the point, for offline
//! brute-force resistance), so verifying a presented token against *every*
//! stored hash would make login cost scale with the number of tokens ever
//! issued. Embedding the id sidesteps that without needing a second,
//! fast-hash lookup column — which the DoD explicitly rules out ("PATs are
//! never stored except as an argon2 hash": one hash column, one purpose).
//!
//! **The secret's randomness comes from two `Uuid::new_v4()`s** (32 bytes,
//! 256 bits) rather than a separate high-level `rand`-crate dependency —
//! `uuid`'s v4 generation already draws from the OS CSPRNG, and this crate
//! needs `uuid` regardless (`id` is one). `rand_core` is still a direct
//! dependency, but only for `OsRng` to seed argon2's salt — `password-hash`
//! re-exports `rand_core` without its `getrandom` feature enabled, so
//! `OsRng` isn't reachable through that re-export; pulling the same
//! `rand_core` version in directly with `getrandom` on is less surprising
//! than reaching into a dependency's dependency's feature flags.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

const TOKEN_PREFIX: &str = "pat";

/// Distinguishes an agent-issued token from a human one (Phase 7, 7A;
/// `ARCHITECTURE.md` §4.13: "a distinct principal *kind*") — stored
/// alongside the token. Every pre-existing auth path (JWT, SSH, and
/// `create`/`verify` themselves) is completely unchanged by this: the
/// column defaults to `human`, and only the two new functions below
/// ([`create_agent`], [`verify_with_kind`]) ever read or write `agent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Human,
    Agent,
}

impl TokenKind {
    fn from_db_str(s: &str) -> Self {
        match s {
            "agent" => TokenKind::Agent,
            _ => TokenKind::Human,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            TokenKind::Human => "human",
            TokenKind::Agent => "agent",
        }
    }

    /// NF-10 (`tasks/new_features_plan.md`): parses a caller-supplied
    /// `kind` on `POST /pats`, the untrusted-boundary counterpart to
    /// [`Self::from_db_str`] (which trusts the CHECK-constrained column
    /// it reads from and silently defaults instead of erroring). A
    /// client naming an unknown kind gets a real 400, not a silent
    /// `Human` fallback — mirrors `role_binding::Role::parse`'s shape.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "human" => Ok(TokenKind::Human),
            "agent" => Ok(TokenKind::Agent),
            other => Err(Error::InvalidInput(format!("unknown PAT kind {other:?} (expected `human` or `agent`)"))),
        }
    }
}

/// NF-20 (`tasks/new_features_plan.md` §3.1): a capability-scoped agent
/// grant's own scope — an **attenuation of the subject's existing casbin
/// standing, never a widening** (`auth::authz::CasbinAuthorizer::enforce`'s
/// own doc, which reads `repo_ids`; `crates/agentgw::AgentGateway::
/// authorize_tool` reads `path_globs`/`tool_allowlist` one layer up,
/// since `enforce` only ever sees a `Resource`/`Action`, never a tool
/// name or a file path).
///
/// Each field `None` means "no restriction on this axis" — the honest
/// "genuinely unset, not narrowed to empty" convention this module's
/// `expires_at`/`revoked_at` already use — so `AgentScope::default()`
/// (every pre-NF-20 `create`/`create_agent` call) is byte-for-byte
/// today's unscoped behavior. `Some(vec![])`, by contrast, is a real
/// scope that matches nothing on that axis, not collapsed into `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentScope {
    pub repo_ids: Option<Vec<RepoId>>,
    pub path_globs: Option<Vec<String>>,
    pub tool_allowlist: Option<Vec<String>>,
    /// PT-2: the concrete Agent Run this child grant belongs to. `None` is
    /// retained for ordinary human/agent PATs and ephemeral validation
    /// credentials that intentionally predate a durable run.
    pub agent_run_id: Option<Uuid>,
    /// REQ-MAR-019: the external MCP connections this grant pins for a
    /// caller that has no Agent Run to derive them from. `None` means "this
    /// token was never granted external MCP access"; `Some(vec![])` is an
    /// explicitly empty grant; neither silently becomes a broader one.
    pub mcp_connections: Option<Vec<McpConnectionGrant>>,
}

/// REQ-MAR-019: one pinned external MCP connection inside a token's scope.
/// The catalog version is part of the grant, so a later catalog version does
/// not broaden what this token may call.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConnectionGrant {
    pub connection_id: Uuid,
    pub version: i32,
    pub tools: Vec<String>,
}

/// A freshly minted token: `id` for bookkeeping (revocation, listing),
/// `token` is the full secret string — shown to the caller **exactly
/// once**. Nothing that could reconstruct `token` is ever persisted;
/// losing it means generating a new one.
#[derive(Debug)]
pub struct IssuedToken {
    pub id: Uuid,
    pub token: String,
}

/// NF-10: one listed PAT. Deliberately carries nothing that could
/// reconstruct the secret — no `token_hash` field at all, not even a
/// truncated/masked one — matching [`IssuedToken`]'s own "shown exactly
/// once" contract; a list endpoint that included the hash would make
/// that contract a lie the moment someone read the response body instead
/// of the create-time one.
#[derive(Debug, Clone)]
pub struct PatSummary {
    pub id: Uuid,
    pub subject: String,
    pub name: String,
    pub kind: TokenKind,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    /// `None` for an active token — the same "how would a caller ever
    /// tell them apart" gap `ssh_key::SshPublicKey::revoked_at` closed
    /// (UI-7); this is that fix's PAT-side counterpart.
    pub revoked_at: Option<DateTime<Utc>>,
    /// UI-16: a scoped grant's own real scope, surfaced for real —
    /// without this, `POST /pats`'s own scope fields would be
    /// write-only, visible only once at mint time and then invisible for
    /// the rest of the grant's life, defeating the entire point of an
    /// "audit surfacing" list. `AgentScope::default()` for a human token
    /// or an unscoped agent one (every field `None`, matching `POST
    /// /pats`'s own "no restriction on this axis" convention).
    pub scope: AgentScope,
}

/// Mints a new PAT for `subject` (the identity that will own it — the
/// caller authenticated this already; this function trusts its input) and
/// stores only an argon2 hash of the secret half.
pub async fn create(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>) -> Result<IssuedToken> {
    insert(pool, subject, name, expires_at, "human", &AgentScope::default()).await
}

/// Mints an agent-kind PAT (Phase 7, 7A) — identical mechanism to
/// [`create`] (same secret generation, same argon2 hash-at-rest), the
/// only difference is the stored `kind`. Unscoped (`AgentScope::default()`)
/// — see [`create_agent_scoped`] (NF-20) for the capability-scoped grant
/// this same mechanism now also supports.
pub async fn create_agent(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>) -> Result<IssuedToken> {
    insert(pool, subject, name, expires_at, "agent", &AgentScope::default()).await
}

/// NF-20: mints an agent-kind PAT with a real capability scope — the
/// **only** minting surface this task adds; `create`/`create_agent`
/// above are unchanged (both still just call this module's own
/// `insert` with `AgentScope::default()`), so every pre-NF-20 caller
/// keeps its exact existing behavior. The one real production caller,
/// `crates/agentgw::AgentGateway::validate_proposed_change`'s own
/// ephemeral sandbox PAT, now scopes `repo_ids` to just the repo it's
/// validating — closing the "entire subject rights" over-grant this
/// task's own DoD names.
pub async fn create_agent_scoped(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>, scope: AgentScope) -> Result<IssuedToken> {
    insert(pool, subject, name, expires_at, "agent", &scope).await
}

/// PT-2: mint a scoped child grant that is permanently attributable to one
/// durable Agent Run. The run id is stored alongside the attenuation, never
/// inferred later from a mutable name or an audit row.
pub async fn create_agent_scoped_for_run(
    pool: &PgPool,
    subject: &str,
    name: &str,
    expires_at: Option<DateTime<Utc>>,
    mut scope: AgentScope,
    agent_run_id: Uuid,
) -> Result<IssuedToken> {
    scope.agent_run_id = Some(agent_run_id);
    insert(pool, subject, name, expires_at, "agent", &scope).await
}

async fn insert(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>, kind: &str, scope: &AgentScope) -> Result<IssuedToken> {
    let id = Uuid::new_v4();
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

    let salt = SaltString::generate(&mut rand_core::OsRng);
    let hash = Argon2::default()
        .hash_password(secret.as_bytes(), &salt)
        .map_err(|e| Error::Other(format!("failed to hash PAT secret: {e}")))?
        .to_string();

    let scope_repo_ids = scope.repo_ids.as_ref().map(|ids| ids.iter().map(RepoId::as_uuid).collect::<Vec<_>>());
    sqlx::query(
        "INSERT INTO personal_access_token (id, subject, name, token_hash, expires_at, kind, scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(id)
    .bind(subject)
    .bind(name)
    .bind(&hash)
    .bind(expires_at)
    .bind(kind)
    .bind(&scope_repo_ids)
    .bind(&scope.path_globs)
    .bind(&scope.tool_allowlist)
    .bind(scope.agent_run_id)
    .bind(scope.mcp_connections.as_ref().map(serde_json::to_value).transpose().map_err(|e| Error::Other(format!("failed to encode PAT scope: {e}")))?)
    .execute(pool)
    .await
    .map_err(|e| Error::Other(format!("failed to store PAT: {e}")))?;

    Ok(IssuedToken { id, token: format!("{TOKEN_PREFIX}_{id}_{secret}") })
}

/// NF-10: "list my tokens" — every PAT `subject` has ever minted, revoked
/// ones included (same reasoning as `ssh_key::list_for_subject`: an owner
/// needs to see a revoke actually took, not have the row vanish and
/// leave them guessing), newest first. Never selects `token_hash` — see
/// [`PatSummary`]'s own doc.
pub async fn list_for_subject(pool: &PgPool, subject: &str) -> Result<Vec<PatSummary>> {
    let rows: Vec<PatSummaryRow> = sqlx::query_as(
        "SELECT id, subject, name, kind, created_at, expires_at, revoked_at, scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections \
         FROM personal_access_token WHERE subject = $1 ORDER BY created_at DESC",
    )
    .bind(subject)
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Other(format!("failed to list PATs: {e}")))?;

    rows
        .into_iter()
        .map(|(id, subject, name, kind, created_at, expires_at, revoked_at, scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections)| {
            Ok(PatSummary {
                id,
                subject,
                name,
                kind: TokenKind::from_db_str(&kind),
                created_at,
                expires_at,
                revoked_at,
                scope: AgentScope {
                    repo_ids: scope_repo_ids.map(|ids: Vec<Uuid>| ids.into_iter().map(RepoId::new).collect()),
                    path_globs: scope_path_globs,
                    tool_allowlist: scope_tool_allowlist,
                    agent_run_id,
                    mcp_connections: decode_scope_mcp_connections(scope_mcp_connections)?,
                },
            })
        })
        .collect()
}

/// Backlog item 1 (tasks/impove_05_09.md), the display-name follow-up: a
/// `personal_access_token.subject` is always minted from a real Keycloak
/// `sub` at the time (§0006's own doc: "the caller must already hold a
/// valid Keycloak JWT to mint one") -- but that Keycloak account can be
/// deleted later (no FK enforces otherwise, by the same migration's own
/// deliberate choice), orphaning the PAT with a subject `GET /users`
/// will never resolve again. Found live: a real dogfood PAT's own
/// subject 404s against Keycloak's own Admin API directly, confirmed by
/// hand, not assumed. The PAT's own self-chosen `name` (set once at
/// mint time, e.g. "mcp-task-agent") is the best remaining source of a
/// human-readable label for exactly that case -- one row per distinct
/// subject, its newest PAT's name (a subject may have minted several
/// over time; the latest is the least likely to be stale).
pub async fn latest_named_subjects(pool: &PgPool) -> Result<Vec<(String, String)>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT DISTINCT ON (subject) subject, name FROM personal_access_token ORDER BY subject, created_at DESC")
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Other(format!("failed to list named PAT subjects: {e}")))?;
    Ok(rows)
}

/// `(id, subject, name, kind, created_at, expires_at, revoked_at)`.
#[allow(clippy::type_complexity)]
type PatSummaryRow =
    (Uuid, String, String, String, DateTime<Utc>, Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<Vec<Uuid>>, Option<Vec<String>>, Option<Vec<String>>, Option<Uuid>, Option<serde_json::Value>);

fn decode_scope_mcp_connections(value: Option<serde_json::Value>) -> Result<Option<Vec<McpConnectionGrant>>> {
    value
        .map(|value| serde_json::from_value(value).map_err(|e| Error::Other(format!("stored PAT scope is corrupt: {e}"))))
        .transpose()
}

/// Classifies a failure to reach `personal_access_token` as
/// [`Error::Unavailable`] (a connection-level failure — Postgres itself may
/// be perfectly healthy, e.g. a saturated pool under ordinary load) versus
/// [`Error::Other`] (Postgres was reached and something else went wrong,
/// e.g. a protocol/decode error). Finding 2 (2026-07-30 review): this
/// distinction is what `auth::PlatformIdentityProvider::authenticate`'s
/// stale-answer fallback keys on — only the former may serve a cached
/// success instead of propagating the error. `PoolTimedOut`/`PoolClosed`
/// are included even though the pool being saturated doesn't strictly mean
/// Postgres is down: from a caller's point of view "I could not get an
/// answer in time" is unavailability, and treating it as anything else
/// would defeat the whole point of adding a fallback for outages, which
/// manifest as exactly this from the pool's perspective too.
fn lookup_error(e: sqlx::Error) -> Error {
    let unavailable = matches!(
        e,
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::WorkerCrashed | sqlx::Error::Tls(_)
    );
    if unavailable {
        Error::Unavailable(format!("failed to look up PAT: {e}"))
    } else {
        Error::Other(format!("failed to look up PAT: {e}"))
    }
}

/// Parses `pat_<id>_<secret>`, looks up that row, and verifies the secret
/// against its stored hash. Rejects (as [`Error::InvalidInput`], the same
/// variant every other auth failure in this crate uses — deliberately not
/// distinguishing "wrong secret" from "revoked" from "expired" from
/// "unknown id" in the error a caller sees, to avoid handing an attacker a
/// free oracle for which of those is true) if the token doesn't parse, the
/// row doesn't exist, it's revoked, it's expired, or the secret is wrong.
///
/// The lookup itself can also fail with [`Error::Unavailable`] (a
/// connection-level failure — see [`lookup_error`]) or [`Error::Other`]
/// (Postgres was reached but something else went wrong, including a
/// corrupt stored hash) — both real failures, but only the former is a
/// candidate for `auth::PlatformIdentityProvider::authenticate`'s
/// stale-answer fallback (Finding 2, 2026-07-30 review).
///
/// Returns the owning `subject` on success — the caller maps that onto
/// `Claims`, matching every other identity path's shape.
pub async fn verify(pool: &PgPool, presented: &str) -> Result<String> {
    verify_row(pool, presented).await.map(|v| v.subject)
}

/// `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012): the
/// grant's own real identity, once verified — never trusted from
/// anything a caller sends, always looked up fresh from the row the
/// presented secret actually matched. `id`/`name` are the same
/// `personal_access_token.id`/`.name` [`PatSummary`] already exposes for
/// "list my tokens"; here they let a caller build a real, snapshot-in-
/// time attribution (`metadata::CommentAttribution`) instead of only
/// ever knowing "some PAT of this subject verified."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPat {
    pub subject: String,
    pub kind: TokenKind,
    pub scope: AgentScope,
    pub grant_id: Uuid,
    pub grant_name: String,
}

/// Same as [`verify`], but also returns the token's real, verified
/// [`VerifiedPat`] — the Agent Gateway's own auth path (`crates/agentgw`)
/// needs the whole thing: `kind` to know whether a caller is agent-kind,
/// `scope` (NF-20) so `Authorizer::enforce`/`AgentGateway::authorize_tool`
/// can attenuate against it, and (task 2.6) `grant_id`/`grant_name` so a
/// write that records attribution has a real grant identity to record,
/// not just a bare subject. Every pre-existing caller keeps using
/// [`verify`] and is unaffected.
pub async fn verify_with_kind(pool: &PgPool, presented: &str) -> Result<VerifiedPat> {
    verify_row(pool, presented).await
}

/// `(id, subject, name, token_hash, expires_at, revoked_at, kind, scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections)`.
type PatRow = (Uuid, String, String, String, Option<DateTime<Utc>>, Option<DateTime<Utc>>, String, Option<Vec<Uuid>>, Option<Vec<String>>, Option<Vec<String>>, Option<Uuid>, Option<serde_json::Value>);

async fn verify_row(pool: &PgPool, presented: &str) -> Result<VerifiedPat> {
    let (id, secret) = parse(presented).ok_or_else(|| Error::InvalidInput("malformed PAT".to_string()))?;

    let row: Option<PatRow> = sqlx::query_as(
        "SELECT id, subject, name, token_hash, expires_at, revoked_at, kind, scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections \
         FROM personal_access_token WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(lookup_error)?;

    let (id, subject, name, token_hash, expires_at, revoked_at, kind, scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections) =
        row.ok_or_else(|| Error::InvalidInput("PAT rejected".to_string()))?;

    if revoked_at.is_some() {
        return Err(Error::InvalidInput("PAT rejected".to_string()));
    }
    if let Some(expires_at) = expires_at
        && expires_at < Utc::now()
    {
        return Err(Error::InvalidInput("PAT rejected".to_string()));
    }

    let hash = PasswordHash::new(&token_hash).map_err(|e| Error::Other(format!("stored PAT hash is corrupt: {e}")))?;
    Argon2::default()
        .verify_password(secret.as_bytes(), &hash)
        .map_err(|_| Error::InvalidInput("PAT rejected".to_string()))?;

    let scope = AgentScope {
        repo_ids: scope_repo_ids.map(|ids| ids.into_iter().map(RepoId::new).collect()),
        path_globs: scope_path_globs,
        tool_allowlist: scope_tool_allowlist,
        agent_run_id,
        mcp_connections: decode_scope_mcp_connections(scope_mcp_connections)?,
    };
    Ok(VerifiedPat { subject, kind: TokenKind::from_db_str(&kind), scope, grant_id: id, grant_name: name })
}

/// Revokes a PAT immediately — `verify` above rejects it on the very next
/// call, not after some cache/TTL delay, matching the DoD's "revoked PAT
/// rejected immediately" verbatim.
///
/// **NF-10 (`tasks/new_features_plan.md`): scoped to `(id, subject)`,
/// doubling as the ownership check** — a real behavior change from this
/// function's pre-NF-10 shape (`revoke(pool, id)`, no ownership scoping
/// at all, since it had no HTTP route and every caller already trusted
/// the id). Now that `DELETE /pats/{id}` exists, revoking a token that
/// exists but belongs to someone else, doesn't exist, or is already
/// revoked, is `Error::NotFound` — the same "no oracle for which case"
/// collapse `verify`'s own error already uses, and the exact shape
/// `ssh_key::revoke` established first. No longer idempotent on an
/// already-revoked token (it wasn't idempotent for "someone else's
/// token" either, which is the case that actually matters — see
/// `ssh_key::revoke`'s doc for why treating a re-revoke as `NotFound`
/// too is the honest, consistent choice rather than a special case).
pub async fn revoke(pool: &PgPool, id: Uuid, subject: &str) -> Result<()> {
    let result = sqlx::query("UPDATE personal_access_token SET revoked_at = now() WHERE id = $1 AND subject = $2 AND revoked_at IS NULL")
        .bind(id)
        .bind(subject)
        .execute(pool)
        .await
        .map_err(|e| Error::Other(format!("failed to revoke PAT: {e}")))?;
    if result.rows_affected() == 0 {
        return Err(Error::NotFound(format!("no PAT {id} owned by this caller")));
    }
    Ok(())
}

/// The outcome of [`ensure_service_token`].
#[derive(Debug)]
pub struct EnsuredToken {
    pub token: String,
    /// `true` when a new PAT was issued, `false` when the presented one is still good.
    pub minted: bool,
}

/// `subject, expires_at, revoked_at` of the token a service presents.
type ServiceTokenRow = (String, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// Keeps a long-running service (the agent controller) supplied with a working PAT without a person issuing one by hand.
///
/// * a token that verifies and stays valid longer than `renew_within` (or never expires) is returned unchanged;
/// * an expired token, or one that expires within `renew_within`, is replaced by a new PAT of the same subject that lives for `ttl`;
/// * a REVOKED token is refused and nothing is minted: revoking is an administrator's decision, and silently replacing the
///   token would undo it;
/// * a token that is missing, malformed or unknown has no subject of its own, so `fallback_subject` is required to replace it.
///
/// The old row is left as it is (an expired token is dead anyway; one inside the renewal window dies on its own).
pub async fn ensure_service_token(
    pool: &PgPool,
    current: Option<&str>,
    fallback_subject: Option<&str>,
    name: &str,
    ttl: chrono::Duration,
    renew_within: chrono::Duration,
) -> Result<EnsuredToken> {
    let mut subject = fallback_subject.map(str::to_owned);
    if let Some(presented) = current.filter(|token| !token.is_empty())
        && let Some((id, _)) = parse(presented)
    {
        let row: Option<ServiceTokenRow> =
            sqlx::query_as("SELECT subject, expires_at, revoked_at FROM personal_access_token WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(lookup_error)?;
        if let Some((row_subject, expires_at, revoked_at)) = row {
            if revoked_at.is_some() {
                return Err(Error::InvalidInput(format!("PAT {id} is revoked; issue a replacement by hand, revocation is not undone automatically")));
            }
            let renewal_not_due = expires_at.is_none_or(|at| at > Utc::now() + renew_within);
            if renewal_not_due && verify(pool, presented).await.is_ok() {
                return Ok(EnsuredToken { token: presented.to_owned(), minted: false });
            }
            // The row names the owner even when the token no longer verifies; a stale fallback must not win over it.
            subject = Some(row_subject);
        }
    }
    let subject = subject.ok_or_else(|| Error::InvalidInput("the presented PAT is unknown and no fallback subject was given".to_string()))?;
    let issued = create(pool, &subject, name, Some(Utc::now() + ttl)).await?;
    Ok(EnsuredToken { token: issued.token, minted: true })
}

#[cfg(test)]
mod service_token_tests {
    use super::*;

    fn unique_subject() -> String {
        format!("test-subject-{}", Uuid::new_v4().simple())
    }

    async fn tokens_named(pool: &PgPool, subject: &str, name: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM personal_access_token WHERE subject = $1 AND name = $2")
            .bind(subject)
            .bind(name)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    fn days(n: i64) -> chrono::Duration {
        chrono::Duration::days(n)
    }

    #[tokio::test]
    async fn a_service_token_with_plenty_of_life_left_is_returned_unchanged() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let issued = create(&pool, &subject, "svc", Some(Utc::now() + days(100))).await.unwrap();

        let ensured = ensure_service_token(&pool, Some(&issued.token), None, "svc", days(365), days(30)).await.unwrap();

        assert!(!ensured.minted);
        assert_eq!(ensured.token, issued.token);
        assert_eq!(tokens_named(&pool, &subject, "svc").await, 1);
    }

    #[tokio::test]
    async fn a_service_token_without_an_expiry_is_never_replaced() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let issued = create(&pool, &subject, "svc", None).await.unwrap();

        let ensured = ensure_service_token(&pool, Some(&issued.token), None, "svc", days(365), days(30)).await.unwrap();

        assert!(!ensured.minted);
        assert_eq!(ensured.token, issued.token);
    }

    #[tokio::test]
    async fn an_expired_service_token_is_replaced_by_a_working_one_of_the_same_subject() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let expired = create(&pool, &subject, "svc", Some(Utc::now() - days(1))).await.unwrap();
        assert!(verify(&pool, &expired.token).await.is_err(), "the fixture token must really be expired");

        let ensured = ensure_service_token(&pool, Some(&expired.token), None, "svc", days(365), days(30)).await.unwrap();

        assert!(ensured.minted);
        assert_ne!(ensured.token, expired.token);
        assert_eq!(verify(&pool, &ensured.token).await.unwrap(), subject);
        let expires_at: DateTime<Utc> = sqlx::query_scalar("SELECT expires_at FROM personal_access_token WHERE subject = $1 AND name = 'svc' AND expires_at > now()")
            .bind(&subject)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(expires_at > Utc::now() + days(364), "the new token must live for the requested ttl, got {expires_at}");
    }

    #[tokio::test]
    async fn a_service_token_inside_the_renewal_window_is_replaced_before_it_expires() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let soon = create(&pool, &subject, "svc", Some(Utc::now() + days(5))).await.unwrap();

        let ensured = ensure_service_token(&pool, Some(&soon.token), None, "svc", days(365), days(30)).await.unwrap();

        assert!(ensured.minted);
        assert_eq!(verify(&pool, &ensured.token).await.unwrap(), subject);
    }

    #[tokio::test]
    async fn a_revoked_service_token_is_never_replaced_because_revocation_is_a_human_decision() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let issued = create(&pool, &subject, "svc", Some(Utc::now() + days(100))).await.unwrap();
        revoke(&pool, issued.id, &subject).await.unwrap();

        let result = ensure_service_token(&pool, Some(&issued.token), Some(&subject), "svc", days(365), days(30)).await;

        assert!(result.is_err(), "a revoked token must be refused, got {result:?}");
        assert_eq!(tokens_named(&pool, &subject, "svc").await, 1, "nothing may be minted for a revoked token");
    }

    #[tokio::test]
    async fn an_unknown_service_token_needs_a_fallback_subject_to_be_replaced() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let unknown = format!("pat_{}_{}", Uuid::new_v4(), "0".repeat(64));

        let refused = ensure_service_token(&pool, Some(&unknown), None, "svc", days(365), days(30)).await;
        assert!(refused.is_err(), "no subject, no token: {refused:?}");
        assert_eq!(tokens_named(&pool, &subject, "svc").await, 0);

        let ensured = ensure_service_token(&pool, Some(&unknown), Some(&subject), "svc", days(365), days(30)).await.unwrap();
        assert!(ensured.minted);
        assert_eq!(verify(&pool, &ensured.token).await.unwrap(), subject);

        let first_run = ensure_service_token(&pool, None, Some(&subject), "svc", days(365), days(30)).await.unwrap();
        assert!(first_run.minted, "no current token at all is the same as an unknown one");
    }

    #[tokio::test]
    async fn the_owner_of_an_expired_service_token_is_kept_even_when_a_different_fallback_subject_is_given() {
        let pool = test_support::ephemeral_db_pool().await;
        let owner = unique_subject();
        let other = unique_subject();
        let expired = create(&pool, &owner, "svc", Some(Utc::now() - days(1))).await.unwrap();

        let ensured = ensure_service_token(&pool, Some(&expired.token), Some(&other), "svc", days(365), days(30)).await.unwrap();

        assert!(ensured.minted);
        assert_eq!(verify(&pool, &ensured.token).await.unwrap(), owner, "the replacement belongs to the owner of the old token");
        assert_eq!(tokens_named(&pool, &other, "svc").await, 0);
    }
}

fn parse(presented: &str) -> Option<(Uuid, &str)> {
    let rest = presented.strip_prefix(TOKEN_PREFIX)?.strip_prefix('_')?;
    let (id_str, secret) = rest.split_once('_')?;
    let id = Uuid::parse_str(id_str).ok()?;
    if secret.is_empty() {
        return None;
    }
    Some((id, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_subject() -> String {
        format!("test-subject-{}", Uuid::new_v4().simple())
    }

    #[tokio::test]
    async fn a_freshly_issued_token_verifies_and_returns_its_subject() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let issued = create(&pool, &subject, "test token", None).await.unwrap();

        let verified_subject = verify(&pool, &issued.token).await.unwrap();
        assert_eq!(verified_subject, subject);
    }

    /// Phase 7 (7A): a plain `create`d token is `Human`-kind by default
    /// (the migration's own `DEFAULT 'human'`, exercised here rather than
    /// just read off the schema), and `create_agent` is the one new
    /// surface that actually produces `Agent`-kind — both verified
    /// through [`verify_with_kind`], the same function
    /// `crates/agentgw`'s own auth path will call.
    #[tokio::test]
    async fn create_agent_is_distinguishable_from_a_human_pat_via_verify_with_kind() {
        let pool = test_support::ephemeral_db_pool().await;

        let human = create(&pool, &unique_subject(), "human token", None).await.unwrap();
        let verified_human = verify_with_kind(&pool, &human.token).await.unwrap();
        assert_eq!(verified_human.kind, TokenKind::Human);

        let agent_subject = unique_subject();
        let agent = create_agent(&pool, &agent_subject, "agent token", None).await.unwrap();
        let verified_agent = verify_with_kind(&pool, &agent.token).await.unwrap();
        assert_eq!(verified_agent.subject, agent_subject);
        assert_eq!(verified_agent.kind, TokenKind::Agent);
    }

    /// `review-work-items` task 2.6 (design.md "Атрибуция"): the real
    /// point of `VerifiedPat.grant_id`/`.grant_name` -- two different
    /// agent grants of the *same* owner must resolve to two different,
    /// real identities, not just the same shared `subject` twice.
    #[tokio::test]
    async fn verify_with_kind_resolves_each_grants_own_real_id_and_name() {
        let pool = test_support::ephemeral_db_pool().await;
        let owner = unique_subject();

        let lint_grant = create_agent(&pool, &owner, "lint-agent", None).await.unwrap();
        let review_grant = create_agent(&pool, &owner, "security-review-agent", None).await.unwrap();

        let verified_lint = verify_with_kind(&pool, &lint_grant.token).await.unwrap();
        let verified_review = verify_with_kind(&pool, &review_grant.token).await.unwrap();

        assert_eq!(verified_lint.subject, owner);
        assert_eq!(verified_review.subject, owner);
        assert_eq!(verified_lint.grant_id, lint_grant.id);
        assert_eq!(verified_review.grant_id, review_grant.id);
        assert_eq!(verified_lint.grant_name, "lint-agent");
        assert_eq!(verified_review.grant_name, "security-review-agent");
        assert_ne!(verified_lint.grant_id, verified_review.grant_id);
    }

    #[tokio::test]
    async fn a_revoked_token_is_rejected_immediately() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let issued = create(&pool, &subject, "test token", None).await.unwrap();
        verify(&pool, &issued.token).await.expect("should verify before revocation");

        revoke(&pool, issued.id, &subject).await.unwrap();

        let err = verify(&pool, &issued.token).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    /// NF-10: the same ownership scoping `ssh_key::revoke`'s own
    /// `revoking_someone_elses_key_is_not_found_not_a_silent_success` test
    /// proves, applied here now that `revoke` takes a `subject`.
    #[tokio::test]
    async fn revoking_someone_elses_pat_is_not_found_not_a_silent_success() {
        let pool = test_support::ephemeral_db_pool().await;
        let owner = unique_subject();
        let issued = create(&pool, &owner, "test token", None).await.unwrap();

        let err = revoke(&pool, issued.id, "someone-else").await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));

        // Proves the rejected revoke really did nothing.
        verify(&pool, &issued.token).await.expect("an impostor's revoke attempt must not have revoked the real owner's token");
    }

    /// NF-10: `list_for_subject` returns a real `PatSummary` (kind,
    /// timestamps, revocation state) but never anything that could
    /// reconstruct the token — the DoD's "listing PATs never returns a
    /// token or its hash," pinned by construction: `PatSummary` has no
    /// field capable of carrying either.
    #[tokio::test]
    async fn listing_a_subjects_pats_reflects_kind_and_revocation_but_never_a_secret() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let human = create(&pool, &subject, "human token", None).await.unwrap();
        let agent = create_agent(&pool, &subject, "agent token", None).await.unwrap();
        revoke(&pool, human.id, &subject).await.unwrap();

        // A different subject's token must never show up in this list.
        create(&pool, &unique_subject(), "someone else's token", None).await.unwrap();

        let mut listed = list_for_subject(&pool, &subject).await.unwrap();
        listed.sort_by_key(|p| p.name.clone());

        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, agent.id);
        assert_eq!(listed[0].kind, TokenKind::Agent);
        assert!(listed[0].revoked_at.is_none());
        assert_eq!(listed[1].id, human.id);
        assert_eq!(listed[1].kind, TokenKind::Human);
        assert!(listed[1].revoked_at.is_some(), "a revoked PAT must still be listed, with revoked_at set");
    }

    #[tokio::test]
    async fn an_expired_token_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let already_expired = Utc::now() - chrono::Duration::seconds(1);
        let issued = create(&pool, &unique_subject(), "test token", Some(already_expired)).await.unwrap();

        let err = verify(&pool, &issued.token).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn a_token_with_the_wrong_secret_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = create(&pool, &unique_subject(), "test token", None).await.unwrap();

        // Right id, wrong secret — proves the secret is actually checked,
        // not just the id's existence.
        let tampered = format!("pat_{}_{}", issued.id, "0".repeat(64));
        let err = verify(&pool, &tampered).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn an_unknown_id_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let bogus = format!("pat_{}_{}", Uuid::new_v4(), "a".repeat(64));
        let err = verify(&pool, &bogus).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[test]
    fn parse_rejects_malformed_tokens() {
        assert!(parse("not-a-pat").is_none());
        assert!(parse("pat_not-a-uuid_secret").is_none());
        assert!(parse(&format!("pat_{}_", Uuid::new_v4())).is_none(), "empty secret should be rejected");
        assert!(parse(&format!("pat_{}", Uuid::new_v4())).is_none(), "missing secret segment should be rejected");
    }

    #[test]
    fn parse_accepts_a_well_formed_token() {
        let id = Uuid::new_v4();
        let token = format!("pat_{id}_abc123");
        let (parsed_id, secret) = parse(&token).unwrap();
        assert_eq!(parsed_id, id);
        assert_eq!(secret, "abc123");
    }

    /// The DoD, pinned directly: inspect the row a real `create()` call
    /// wrote, and assert the only thing resembling a credential in it is
    /// an argon2 PHC-format hash — never the raw secret, never a
    /// second/faster lookup hash.
    #[tokio::test]
    async fn db_inspection_a_pat_is_stored_only_as_an_argon2_hash() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = create(&pool, &unique_subject(), "test token", None).await.unwrap();
        let (_id, secret) = parse(&issued.token).unwrap();

        let (stored_hash,): (String,) =
            sqlx::query_as("SELECT token_hash FROM personal_access_token WHERE id = $1")
                .bind(issued.id)
                .fetch_one(&pool)
                .await
                .unwrap();

        assert!(
            stored_hash.starts_with("$argon2"),
            "token_hash should be an argon2 PHC-format hash, got {stored_hash:?}"
        );
        assert!(
            !stored_hash.contains(secret),
            "the raw secret must never appear inside the stored hash"
        );
        assert_ne!(stored_hash, secret, "the stored value must not just be the raw secret");
    }
}
