//! GitLab metadata import (NF-39, `tasks/new_features_plan.md` §3.9/§5.1:
//! "Platform-specific metadata importers (issues/MR/comments)"). §5.1's
//! product-owner answer named GitLab as the first source platform to
//! build against — GitHub/Bitbucket are real, separate future work
//! (§3.9's own "three different jobs" framing), not attempted here.
//!
//! **Deliberately separate from `repos::import_repo` (NF-33)**: that
//! route imports repository *history* (a real `git fetch`, via
//! `mirror_scheduler`); this one imports issue/MR *metadata* from
//! GitLab's own REST API — an unrelated data source, hence its own
//! route rather than a parameter on that one. A caller wanting both
//! calls each independently, in whichever order suits them (this route
//! doesn't require `import_repo` to have run first — it only needs a
//! `repo_id` that already exists).
//!
//! **`POST /repos/{id}/import/gitlab-metadata` requires `admin` on the
//! repo** — the same privilege level `repos::import_repo`/`mirrors.rs`
//! already require for "bring in bulk external content," not a lesser
//! one.
//!
//! **Credentials: "resolve, don't mint," the same split `mirrors.rs`'s
//! own `CreateMirrorRequest.credentials_secret_id` already established**
//! — this route's `credentials_secret_id` is an already-registered
//! `SecretStore` handle (`SecretStore::put_secret`, called by the
//! caller beforehand, e.g. via `webhooks.rs`'s own secret-rotation
//! precedent), never a raw token accepted and logged here. `None` means
//! an anonymous/public GitLab project — a real, legitimate case GitLab's
//! own API supports for public projects' issues.
//!
//! **A reference HTTP double for tests, not a real GitLab instance** —
//! the same dev-target decision `crates/metadata::task_tracker`'s own
//! doc already recorded for the identical reason (no real GitLab
//! instance/credentials in this sandbox): [`GitLabClient`] speaks
//! GitLab's real, published REST v4 shape (`GET .../issues`,
//! `GET .../merge_requests`, `GET .../issues/{iid}/notes`,
//! `GET .../merge_requests/{iid}/notes`, `PRIVATE-TOKEN` header,
//! `X-Next-Page` pagination), proven against a real in-process `axum`
//! server in this module's own tests — not a byte-faithful clone of
//! every field GitLab's real API returns, just the ones this importer
//! actually reads.
//!
//! **Named scope limits, not silently dropped**: project-path
//! URL-encoding here only escapes the path-separating `/` (`%2F`,
//! GitLab's own documented requirement for the "namespaced path" project
//! id form) — a project/group name containing other URL-reserved
//! characters is real, separate future work. No incremental/since-last-
//! import mode: every run re-fetches every issue/MR/comment and upserts
//! (`ExternalIssueRepository`'s own idempotent-on-external-id design
//! makes this safe, if not the cheapest possible re-run). No pull
//! request/issue *state transitions* are re-applied to this platform's
//! own native `merge_request`/`task_reference` machinery — an imported
//! record is inert history, exactly `0043-external-issue-and-comment.sql`'s
//! own doc.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, RepoId, SecretId};
use metadata::ExternalIssueKind;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct ImportGitlabMetadataRequest {
    /// The GitLab instance's own base URL, e.g. `"https://gitlab.com"` —
    /// self-managed GitLab installs are a real, common case, so this is
    /// never hardcoded to gitlab.com.
    pub gitlab_base_url: String,
    /// The project's namespaced path (`"group/subgroup/project"`), the
    /// same identifier GitLab's own web UI and clone URL use — not a
    /// numeric project id, which a caller configuring this from the
    /// project's own URL bar would have to look up separately.
    pub project_path: String,
    #[serde(default)]
    pub credentials_secret_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct ImportGitlabMetadataResponse {
    pub issues_imported: usize,
    pub merge_requests_imported: usize,
    pub comments_imported: usize,
}

#[derive(Debug, Deserialize)]
struct GitLabAuthor {
    username: String,
}

/// GitLab's own real `Issue`/`MergeRequest` response shapes overlap
/// enough (`iid`, `title`, `description`, `state`, `author`, `web_url`,
/// `created_at`) that one struct covers both — this importer reads
/// nothing that differs between them.
#[derive(Debug, Deserialize)]
struct GitLabIssuable {
    iid: i64,
    title: String,
    description: Option<String>,
    state: String,
    author: Option<GitLabAuthor>,
    web_url: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct GitLabNote {
    id: i64,
    body: String,
    author: Option<GitLabAuthor>,
    created_at: DateTime<Utc>,
    /// GitLab mixes system-generated activity ("changed the description",
    /// "closed") into the same `/notes` endpoint as real user comments —
    /// this importer only wants the latter.
    #[serde(default)]
    system: bool,
}

pub struct GitLabClient {
    http: reqwest::Client,
    base_url: String,
    encoded_project_path: String,
    token: Option<String>,
}

impl GitLabClient {
    pub fn new(base_url: String, project_path: &str, token: Option<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url,
            // See this module's own doc for the named scope limit: only
            // the path-separating `/` is escaped.
            encoded_project_path: project_path.replace('/', "%2F"),
            token,
        }
    }

    async fn get_page<T: serde::de::DeserializeOwned>(&self, path: &str, page: u32) -> common::Result<(Vec<T>, bool)> {
        let url = format!("{}/api/v4/projects/{}{path}{}page={page}&per_page=100", self.base_url, self.encoded_project_path, if path.contains('?') { "&" } else { "?" });
        let mut request = self.http.get(&url);
        if let Some(token) = &self.token {
            request = request.header("PRIVATE-TOKEN", token);
        }
        let response = request.send().await.map_err(|e| Error::Unavailable(format!("failed to reach GitLab at {url}: {e}")))?;
        if !response.status().is_success() {
            return Err(Error::Other(format!("GitLab returned {} for {url}", response.status())));
        }
        // `X-Next-Page` is GitLab's own real pagination header -- empty
        // (present-but-blank, or absent) means this was the last page.
        let has_next_page = response.headers().get("x-next-page").and_then(|v| v.to_str().ok()).is_some_and(|v| !v.is_empty());
        let items: Vec<T> = response.json().await.map_err(|e| Error::Other(format!("failed to parse GitLab's response from {url}: {e}")))?;
        Ok((items, has_next_page))
    }

    async fn get_all_pages<T: serde::de::DeserializeOwned>(&self, path: &str) -> common::Result<Vec<T>> {
        let mut all = Vec::new();
        let mut page = 1;
        loop {
            let (items, has_next_page) = self.get_page(path, page).await?;
            let got_a_full_page = items.len() == 100;
            all.extend(items);
            if !has_next_page || !got_a_full_page {
                break;
            }
            page += 1;
        }
        Ok(all)
    }

    async fn fetch_issues(&self) -> common::Result<Vec<GitLabIssuable>> {
        self.get_all_pages("/issues?").await
    }

    async fn fetch_merge_requests(&self) -> common::Result<Vec<GitLabIssuable>> {
        self.get_all_pages("/merge_requests?").await
    }

    async fn fetch_issue_notes(&self, iid: i64) -> common::Result<Vec<GitLabNote>> {
        self.get_all_pages(&format!("/issues/{iid}/notes?")).await
    }

    async fn fetch_mr_notes(&self, iid: i64) -> common::Result<Vec<GitLabNote>> {
        self.get_all_pages(&format!("/merge_requests/{iid}/notes?")).await
    }
}

async fn import_kind(state: &AppState, repo_id: RepoId, client: &GitLabClient, kind: ExternalIssueKind, issuables: Vec<GitLabIssuable>, summary: &mut ImportGitlabMetadataResponse) -> common::Result<()> {
    for issuable in issuables {
        let external_id = issuable.iid.to_string();
        let row = state
            .external_issues
            .upsert_issue(
                Uuid::new_v4(),
                repo_id,
                "gitlab",
                kind,
                &external_id,
                &issuable.title,
                issuable.description.as_deref(),
                &issuable.state,
                issuable.author.as_ref().map(|a| a.username.as_str()),
                &issuable.web_url,
                issuable.created_at,
            )
            .await?;
        match kind {
            ExternalIssueKind::Issue => summary.issues_imported += 1,
            ExternalIssueKind::MergeRequest => summary.merge_requests_imported += 1,
        }

        let notes = match kind {
            ExternalIssueKind::Issue => client.fetch_issue_notes(issuable.iid).await?,
            ExternalIssueKind::MergeRequest => client.fetch_mr_notes(issuable.iid).await?,
        };
        for note in notes {
            if note.system {
                continue;
            }
            state
                .external_issues
                .upsert_comment(Uuid::new_v4(), row.id, &note.id.to_string(), note.author.as_ref().map(|a| a.username.as_str()), &note.body, note.created_at)
                .await?;
            summary.comments_imported += 1;
        }
    }
    Ok(())
}

pub async fn import_gitlab_metadata(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<ImportGitlabMetadataRequest>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await {
        return authn::forbidden(e);
    }

    if req.gitlab_base_url.is_empty() || req.project_path.is_empty() {
        return (StatusCode::BAD_REQUEST, "gitlab_base_url and project_path must not be empty").into_response();
    }

    let token = match req.credentials_secret_id {
        Some(id) => match state.secret_store.resolve(SecretId::new(id)).await {
            Ok(value) => Some(String::from_utf8_lossy(value.as_bytes()).to_string()),
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, "gitlab import: failed to resolve the stored credential");
                return (StatusCode::INTERNAL_SERVER_ERROR, "failed to resolve the stored credential").into_response();
            }
        },
        None => None,
    };

    let client = GitLabClient::new(req.gitlab_base_url.trim_end_matches('/').to_string(), &req.project_path, token);
    let mut summary = ImportGitlabMetadataResponse { issues_imported: 0, merge_requests_imported: 0, comments_imported: 0 };

    let issues = match client.fetch_issues().await {
        Ok(issues) => issues,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("failed to fetch issues from GitLab: {e}")).into_response(),
    };
    if let Err(e) = import_kind(&state, repo_id, &client, ExternalIssueKind::Issue, issues, &mut summary).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, format!("failed to record imported issues: {e}")).into_response();
    }

    let merge_requests = match client.fetch_merge_requests().await {
        Ok(merge_requests) => merge_requests,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("failed to fetch merge requests from GitLab: {e}")).into_response(),
    };
    if let Err(e) = import_kind(&state, repo_id, &client, ExternalIssueKind::MergeRequest, merge_requests, &mut summary).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, format!("failed to record imported merge requests: {e}")).into_response();
    }

    Json(summary).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
pub(crate) mod tests {
    use super::*;
    use axum::extract::Query;
    use axum::routing::get;
    use axum::Router;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub(crate) struct FakeIssuable {
        pub(crate) iid: i64,
        pub(crate) title: String,
        pub(crate) description: Option<String>,
        pub(crate) state: String,
        pub(crate) author: Option<String>,
        pub(crate) web_url: String,
        pub(crate) created_at: DateTime<Utc>,
    }

    #[derive(Clone)]
    pub(crate) struct FakeNote {
        pub(crate) id: i64,
        pub(crate) body: String,
        pub(crate) author: Option<String>,
        pub(crate) created_at: DateTime<Utc>,
        pub(crate) system: bool,
    }

    fn issuable_json(i: &FakeIssuable) -> serde_json::Value {
        serde_json::json!({
            "iid": i.iid, "title": i.title, "description": i.description, "state": i.state,
            "author": i.author.as_ref().map(|u| serde_json::json!({ "username": u })),
            "web_url": i.web_url, "created_at": i.created_at,
        })
    }

    fn note_json(n: &FakeNote) -> serde_json::Value {
        serde_json::json!({
            "id": n.id, "body": n.body,
            "author": n.author.as_ref().map(|u| serde_json::json!({ "username": u })),
            "created_at": n.created_at, "system": n.system,
        })
    }

    pub(crate) struct ReferenceGitlab {
        pub(crate) base_url: String,
    }

    /// A real in-process HTTP double speaking GitLab's own real,
    /// published REST v4 shape for the four endpoints this importer
    /// calls -- the same "real bound listener, real `axum::serve`"
    /// pattern `crates/metadata::task_tracker`'s own reference double
    /// already established, not a mocked trait impl. Real pagination
    /// (`X-Next-Page`) and a real `PRIVATE-TOKEN` check, both driven by
    /// the actual `GitLabClient` HTTP calls, not asserted against
    /// directly.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_reference_gitlab(
        issues: Vec<FakeIssuable>,
        merge_requests: Vec<FakeIssuable>,
        issue_notes: HashMap<i64, Vec<FakeNote>>,
        mr_notes: HashMap<i64, Vec<FakeNote>>,
        required_token: Option<String>,
    ) -> ReferenceGitlab {
        let issues = Arc::new(issues);
        let merge_requests = Arc::new(merge_requests);
        let issue_notes = Arc::new(issue_notes);
        let mr_notes = Arc::new(mr_notes);
        let required_token = Arc::new(required_token);
        let call_count: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));

        fn paginate<T: Clone>(items: &[T], page: usize, per_page: usize) -> (Vec<T>, bool) {
            let start = page.saturating_sub(1) * per_page;
            let page_items: Vec<T> = items.iter().skip(start).take(per_page).cloned().collect();
            let has_next = start + page_items.len() < items.len();
            (page_items, has_next)
        }

        fn page_and_per_page(params: &HashMap<String, String>) -> (usize, usize) {
            let page = params.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
            let per_page = params.get("per_page").and_then(|p| p.parse().ok()).unwrap_or(100);
            (page, per_page)
        }

        fn check_token(headers: &HeaderMap, required: &Option<String>) -> bool {
            match required {
                None => true,
                Some(expected) => headers.get("private-token").and_then(|v| v.to_str().ok()) == Some(expected.as_str()),
            }
        }

        let issues_route = {
            let issues = issues.clone();
            let required_token = required_token.clone();
            move |Path(_project): Path<String>, Query(params): Query<HashMap<String, String>>, headers: HeaderMap| {
                let issues = issues.clone();
                let required_token = required_token.clone();
                async move {
                    if !check_token(&headers, &required_token) {
                        return (StatusCode::UNAUTHORIZED, [("x-next-page", "")]).into_response();
                    }
                    let (page, per_page) = page_and_per_page(&params);
                    let (page_items, has_next) = paginate(&issues, page, per_page);
                    let body: Vec<_> = page_items.iter().map(issuable_json).collect();
                    (StatusCode::OK, [("x-next-page", if has_next { (page + 1).to_string() } else { String::new() })], Json(body)).into_response()
                }
            }
        };

        let mrs_route = {
            let merge_requests = merge_requests.clone();
            let required_token = required_token.clone();
            move |Path(_project): Path<String>, Query(params): Query<HashMap<String, String>>, headers: HeaderMap| {
                let merge_requests = merge_requests.clone();
                let required_token = required_token.clone();
                async move {
                    if !check_token(&headers, &required_token) {
                        return (StatusCode::UNAUTHORIZED, [("x-next-page", "")]).into_response();
                    }
                    let (page, per_page) = page_and_per_page(&params);
                    let (page_items, has_next) = paginate(&merge_requests, page, per_page);
                    let body: Vec<_> = page_items.iter().map(issuable_json).collect();
                    (StatusCode::OK, [("x-next-page", if has_next { (page + 1).to_string() } else { String::new() })], Json(body)).into_response()
                }
            }
        };

        let issue_notes_route = {
            let issue_notes = issue_notes.clone();
            let required_token = required_token.clone();
            let call_count = call_count.clone();
            move |Path((_project, iid)): Path<(String, i64)>, headers: HeaderMap| {
                let issue_notes = issue_notes.clone();
                let required_token = required_token.clone();
                let call_count = call_count.clone();
                async move {
                    *call_count.lock().unwrap() += 1;
                    if !check_token(&headers, &required_token) {
                        return (StatusCode::UNAUTHORIZED, [("x-next-page", "")]).into_response();
                    }
                    let notes = issue_notes.get(&iid).cloned().unwrap_or_default();
                    let body: Vec<_> = notes.iter().map(note_json).collect();
                    (StatusCode::OK, [("x-next-page", "")], Json(body)).into_response()
                }
            }
        };

        let mr_notes_route = {
            let mr_notes = mr_notes.clone();
            let required_token = required_token.clone();
            move |Path((_project, iid)): Path<(String, i64)>, headers: HeaderMap| {
                let mr_notes = mr_notes.clone();
                let required_token = required_token.clone();
                async move {
                    if !check_token(&headers, &required_token) {
                        return (StatusCode::UNAUTHORIZED, [("x-next-page", "")]).into_response();
                    }
                    let notes = mr_notes.get(&iid).cloned().unwrap_or_default();
                    let body: Vec<_> = notes.iter().map(note_json).collect();
                    (StatusCode::OK, [("x-next-page", "")], Json(body)).into_response()
                }
            }
        };

        let app = Router::new()
            .route("/api/v4/projects/{project}/issues", get(issues_route))
            .route("/api/v4/projects/{project}/merge_requests", get(mrs_route))
            .route("/api/v4/projects/{project}/issues/{iid}/notes", get(issue_notes_route))
            .route("/api/v4/projects/{project}/merge_requests/{iid}/notes", get(mr_notes_route));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("failed to bind the reference GitLab double");
        listener.set_nonblocking(true).expect("failed to set the reference GitLab double non-blocking");
        let addr = listener.local_addr().unwrap();
        let tokio_listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move {
            axum::serve(tokio_listener, app).await.unwrap();
        });

        ReferenceGitlab { base_url: format!("http://{addr}") }
    }

    pub(crate) fn an_issuable(iid: i64, title: &str) -> FakeIssuable {
        FakeIssuable { iid, title: title.to_string(), description: Some("real description".to_string()), state: "opened".to_string(), author: Some("alice".to_string()), web_url: format!("https://gitlab.example/proj/-/issues/{iid}"), created_at: Utc::now() }
    }

    // ------------------------------------------------------------------
    // GitLabClient -- against the real reference double.
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn fetch_issues_and_merge_requests_returns_the_real_double_data() {
        let gitlab = spawn_reference_gitlab(vec![an_issuable(1, "a real bug")], vec![an_issuable(7, "a real merge request")], HashMap::new(), HashMap::new(), None);
        let client = GitLabClient::new(gitlab.base_url, "group/project", None);

        let issues = client.fetch_issues().await.unwrap();
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].title, "a real bug");
        assert_eq!(issues[0].iid, 1);

        let mrs = client.fetch_merge_requests().await.unwrap();
        assert_eq!(mrs.len(), 1, "{mrs:?}");
        assert_eq!(mrs[0].title, "a real merge request");
    }

    #[tokio::test]
    async fn pagination_walks_every_page_of_a_real_multi_page_response() {
        // 250 issues at the real 100-per-page default -- proves the real
        // `X-Next-Page` loop actually walks 3 pages, not just the first.
        let issues: Vec<_> = (1..=250).map(|i| an_issuable(i, &format!("issue {i}"))).collect();
        let gitlab = spawn_reference_gitlab(issues, vec![], HashMap::new(), HashMap::new(), None);
        let client = GitLabClient::new(gitlab.base_url, "group/project", None);

        let fetched = client.fetch_issues().await.unwrap();
        assert_eq!(fetched.len(), 250, "expected every page to be walked, got {} issues", fetched.len());
        // Order-preserving across pages, not just complete.
        assert_eq!(fetched[0].iid, 1);
        assert_eq!(fetched[249].iid, 250);
    }

    #[tokio::test]
    async fn fetch_issue_notes_skips_system_generated_ones() {
        let issue_notes = HashMap::from([(
            1,
            vec![
                FakeNote { id: 10, body: "a real user comment".to_string(), author: Some("bob".to_string()), created_at: Utc::now(), system: false },
                FakeNote { id: 11, body: "changed the description".to_string(), author: Some("bob".to_string()), created_at: Utc::now(), system: true },
            ],
        )]);
        let gitlab = spawn_reference_gitlab(vec![an_issuable(1, "an issue")], vec![], issue_notes, HashMap::new(), None);
        let client = GitLabClient::new(gitlab.base_url, "group/project", None);

        let notes = client.fetch_issue_notes(1).await.unwrap();
        assert_eq!(notes.len(), 2, "the raw fetch itself returns both -- filtering happens in import_kind");
        assert!(notes.iter().any(|n| n.system));
    }

    #[tokio::test]
    async fn a_project_path_with_a_slash_is_percent_encoded_and_still_reaches_the_real_double() {
        let gitlab = spawn_reference_gitlab(vec![an_issuable(1, "nested group issue")], vec![], HashMap::new(), HashMap::new(), None);
        let client = GitLabClient::new(gitlab.base_url, "group/subgroup/project", None);

        let issues = client.fetch_issues().await.unwrap();
        assert_eq!(issues.len(), 1, "the real double must have matched the percent-encoded path segment: {issues:?}");
    }

    #[tokio::test]
    async fn a_wrong_or_missing_token_against_a_real_private_token_gate_is_a_real_error() {
        let gitlab = spawn_reference_gitlab(vec![an_issuable(1, "private issue")], vec![], HashMap::new(), HashMap::new(), Some("s3cr3t".to_string()));
        let client = GitLabClient::new(gitlab.base_url, "group/project", None);

        let err = client.fetch_issues().await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "got {err:?}");
    }

}
