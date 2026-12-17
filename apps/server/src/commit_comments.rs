//! Commit Comment API (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8) —
//! general or inline comments anchored to a commit SHA, independent of
//! any MR. Storage lives in `crates/metadata::commit_comment`; this
//! module owns authorization, request validation, and the REST surface,
//! the same split every other metadata submodule uses (see
//! `check_runs.rs`).
//!
//! | route | requires |
//! |---|---|
//! | `POST /repos/{id}/commits/{sha}/comments` | `write` on the repo |
//! | `GET /repos/{id}/commits/{sha}/comments` | `read` on the repo |
//!
//! `write`, matching `check_runs.rs`'s own reasoning — commenting on a
//! commit is not a structural change, just an ordinary collaboration
//! action any pusher-equivalent identity may take.
//!
//! **`file_path`/`line` must both be present or both absent** —
//! `crates/metadata::commit_comment`'s own doc places this rule here,
//! at the API layer, not as a database constraint doing double duty as
//! business logic.
//!
//! `agent-task-orchestration` task 4.1 adds the merge-request-anchored
//! counterpart: `POST /repos/{id}/merge-requests/{mr_id}/comments`
//! (`merge_requests::create_mr_comment`, that module's own territory —
//! it already owns every other `.../{mr_id}/...` route and the existing
//! `GET` on this exact path) plus `category`/`severity` on either shape.
//! `CreateCommentRequest`/`CommitCommentResponse` are shared by both
//! creation paths so the two give byte-identical field shapes; only the
//! target (`sha` here, `mr_id` there) differs.

use crate::authn;
use crate::events;
use crate::outbox;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId};
use metadata::{CommentAttribution, CommentCategory, CommentSeverity, CommentTarget, CommitComment, DiffSide, ReviewAuthorKind, ReviewTaskHistory, ReviewTaskState};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn parse_category(s: &str) -> Result<CommentCategory, Error> {
    match s {
        "comment" => Ok(CommentCategory::Comment),
        "improvement" => Ok(CommentCategory::Improvement),
        "issue" => Ok(CommentCategory::Issue),
        other => Err(Error::InvalidInput(format!("unknown category {other:?} (expected comment, improvement, or issue)"))),
    }
}

fn parse_severity(s: &str) -> Result<CommentSeverity, Error> {
    match s {
        "minor" => Ok(CommentSeverity::Minor),
        "major" => Ok(CommentSeverity::Major),
        "blocking" => Ok(CommentSeverity::Blocking),
        other => Err(Error::InvalidInput(format!("unknown severity {other:?} (expected minor, major, or blocking)"))),
    }
}

fn parse_side(s: &str) -> Result<DiffSide, Error> {
    DiffSide::parse(s).map_err(|_| Error::InvalidInput(format!("unknown side {s:?} (expected old or new)")))
}

/// `review-work-items` task 2.1: a request's four diff-anchor fields
/// must be set together or not at all — the same all-or-none shape
/// `commit_comment_diff_anchor_chk` (`0119`) enforces in the database,
/// checked here first for a named 400 instead of an opaque constraint
/// violation, matching `parse_classification`'s own reasoning.
pub(crate) struct ParsedAnchorFields {
    pub base_sha: Option<Oid>,
    pub head_sha: Option<Oid>,
    pub side: Option<DiffSide>,
}

pub(crate) fn parse_anchor_fields(req: &CreateCommentRequest) -> Result<ParsedAnchorFields, Error> {
    let any_set = req.diff_base_sha.is_some() || req.diff_head_sha.is_some() || req.side.is_some();
    let all_set = req.diff_base_sha.is_some() && req.diff_head_sha.is_some() && req.side.is_some();
    if any_set && !all_set {
        return Err(Error::InvalidInput(
            "diff_base_sha, diff_head_sha, and side must all be set together, or all omitted".to_string(),
        ));
    }
    if req.line_end.is_some() && !all_set {
        return Err(Error::InvalidInput("line_end requires diff_base_sha, diff_head_sha, and side to also be set".to_string()));
    }
    if !all_set {
        return Ok(ParsedAnchorFields { base_sha: None, head_sha: None, side: None });
    }
    let base_sha = Oid::new(req.diff_base_sha.clone().expect("all_set checked diff_base_sha is Some"))?;
    let head_sha = Oid::new(req.diff_head_sha.clone().expect("all_set checked diff_head_sha is Some"))?;
    let side = parse_side(req.side.as_deref().expect("all_set checked side is Some"))?;
    Ok(ParsedAnchorFields { base_sha: Some(base_sha), head_sha: Some(head_sha), side: Some(side) })
}

/// Parses and cross-validates `category`/`severity` from a request body:
/// severity is required when (and only when) category is `issue` — the
/// same rule `commit_comment_severity_only_for_issue_chk` enforces in the
/// database, checked here first so a caller gets a named 400 instead of
/// an opaque constraint violation.
pub(crate) fn parse_classification(category: Option<&str>, severity: Option<&str>) -> Result<(Option<CommentCategory>, Option<CommentSeverity>), Error> {
    let category = category.map(parse_category).transpose()?;
    let severity = severity.map(parse_severity).transpose()?;
    if (category == Some(CommentCategory::Issue)) != severity.is_some() {
        return Err(Error::InvalidInput(
            "severity is required when category is issue, and must be omitted otherwise".to_string(),
        ));
    }
    Ok((category, severity))
}

/// `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012):
/// shared by this module's own `create_comment` (commit-anchored) and
/// `merge_requests::create_mr_comment` (MR-anchored), since both post
/// through the identical `CommitComment` row shape (`publish_comment_posted`'s
/// own doc has the same "shared, not duplicated" reasoning). Built only
/// from the caller's own already-verified `claims` — never from anything
/// in a request body, which has no attribution field to read in the
/// first place (this task's own named trap: a client-supplied name is
/// never treated as an identity).
pub(crate) fn attribution_from_claims(claims: &auth::Claims) -> CommentAttribution<'_> {
    CommentAttribution {
        author_kind: match claims.token_kind {
            auth::pat::TokenKind::Human => ReviewAuthorKind::Human,
            auth::pat::TokenKind::Agent => ReviewAuthorKind::Agent,
        },
        grant_id: claims.grant_id,
        grant_name: claims.grant_name.as_deref(),
        agent_run_id: claims.agent_scope.agent_run_id,
    }
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "commit comment API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    id: RepoId,
    action: Action,
) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Deserialize)]
pub struct CreateCommentRequest {
    pub body: String,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub line: Option<i32>,
    /// `comment` / `improvement` / `issue` — always optional.
    #[serde(default)]
    pub category: Option<String>,
    /// `minor` / `major` / `blocking` — required exactly when `category`
    /// is `issue`, forbidden otherwise (`parse_classification`).
    #[serde(default)]
    pub severity: Option<String>,
    /// `review-work-items` task 2.1: the diff version this comment was
    /// composed against. Only meaningful on the MR-anchored creation
    /// path (`merge_requests::create_mr_comment`) — the commit-anchored
    /// path below rejects these being set, since a lone commit has no
    /// second side to diff it against. All four (these three plus
    /// `line_end`) or none — `parse_anchor_fields`.
    #[serde(default)]
    pub diff_base_sha: Option<String>,
    #[serde(default)]
    pub diff_head_sha: Option<String>,
    /// `"old"` / `"new"`.
    #[serde(default)]
    pub side: Option<String>,
    /// Present makes `line` the range start of a multi-line anchor
    /// instead of duplicating it; requires the three fields above.
    #[serde(default)]
    pub line_end: Option<i32>,
    /// `review-work-items` task 2.2 (design.md R1): the comment this one
    /// replies to, in the same discussion. `None` (the default, and every
    /// comment before this task) makes this a new, top-level discussion.
    /// Resolved and validated by `resolve_reply_to`.
    #[serde(default)]
    pub parent_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct CommitCommentResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    /// `None` for a comment posted on a merge request as a whole
    /// (`mr_id` is `Some` then) — exactly one of the two is ever set.
    pub sha: Option<String>,
    pub mr_id: Option<Uuid>,
    pub author_subject: String,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
    pub category: Option<String>,
    pub severity: Option<String>,
    pub review_state: Option<String>,
    pub ai_review_finding: bool,
    pub ai_review_confirmed: bool,
    pub ai_review_fix_eligible: bool,
    pub diff_base_sha: Option<String>,
    pub diff_head_sha: Option<String>,
    pub side: Option<String>,
    pub line_end: Option<i32>,
    /// `review-work-items` task 2.6: the attribution fields — see
    /// `metadata::CommentAttribution`'s own doc. All three `None`
    /// together means no attribution was recorded for this comment
    /// (every comment before `0120`, or a system-generated one like a
    /// failure summary) — shown as an honest absence, never guessed.
    /// `grant_id` itself is deliberately not exposed here: an internal
    /// row id has no meaning to a caller that `grant_name_snapshot`
    /// doesn't already give them.
    pub author_kind: Option<String>,
    pub grant_name_snapshot: Option<String>,
    pub agent_run_id: Option<Uuid>,
    /// `review-work-items` task 2.2 — see [`CreateCommentRequest::parent_id`]
    /// and `metadata::ReplyTo`. Both `None` together for a root comment.
    pub parent_id: Option<Uuid>,
    pub root_id: Option<Uuid>,
    /// Where a diff-anchored MR comment sits in the *current* diff
    /// (`anchor_remap`); `None` when not computed or not anchored. Display
    /// only: `outdated` never implies the remark was resolved.
    pub position: Option<crate::anchor_remap::Remap>,
    /// Total replies under this root, set only by the MR comments listing
    /// (which caps the replies it inlines per root); `None` elsewhere.
    pub reply_count: Option<i64>,
    pub created_at: DateTime<Utc>,
}

impl From<CommitComment> for CommitCommentResponse {
    fn from(c: CommitComment) -> Self {
        Self {
            id: c.id,
            repo_id: c.repo_id.as_uuid(),
            sha: c.sha.map(|s| s.as_str().to_string()),
            mr_id: c.mr_id,
            author_subject: c.author_subject,
            body: c.body,
            file_path: c.file_path,
            line: c.line,
            category: c.category.map(|cat| cat.as_str().to_string()),
            severity: c.severity.map(|sev| sev.as_str().to_string()),
            review_state: c.review_state.map(|state| state.as_str().to_string()),
            ai_review_finding: false,
            ai_review_confirmed: false,
            ai_review_fix_eligible: false,
            diff_base_sha: c.diff_base_sha.map(|s| s.as_str().to_string()),
            diff_head_sha: c.diff_head_sha.map(|s| s.as_str().to_string()),
            side: c.side.map(|s| s.as_str().to_string()),
            author_kind: c.author_kind.map(|k| k.as_str().to_string()),
            grant_name_snapshot: c.grant_name_snapshot,
            agent_run_id: c.agent_run_id,
            line_end: c.line_end,
            parent_id: c.parent_id,
            root_id: c.root_id,
            position: None,
            reply_count: None,
            created_at: c.created_at,
        }
    }
}

/// `review-work-items` task 2.2 (design.md R1: "Ответ указывает root и
/// parent в том же обсуждении; цикл или чужой MR запрещены"): resolves and
/// validates a request's `parent_id` into the reply-tree fields a new
/// comment is created with. `target` is this new comment's own,
/// already-parsed target — checked against the parent's real target so
/// "чужой MR запрещён" (and the commit-comment equivalent: a different
/// sha) is refused with a named 400, not silently accepted or left to a
/// database constraint. The root is always the parent's own `root_id`
/// when the parent is itself a reply, or the parent's own id when the
/// parent is a root comment — so a reply chain of any depth still
/// resolves to one flat root, matching `commit_comment::ReplyTo`'s own
/// doc.
pub(crate) async fn resolve_reply_to(state: &AppState, parent_id: Option<Uuid>, target: CommentTarget<'_>) -> Result<Option<metadata::ReplyTo>, Error> {
    let Some(parent_id) = parent_id else {
        return Ok(None);
    };
    let parent = state.commit_comments.get_comment(parent_id).await?;
    let same_target = match target {
        CommentTarget::Commit(sha) => parent.mr_id.is_none() && parent.sha.as_ref() == Some(sha),
        CommentTarget::MergeRequest(mr_id) => parent.mr_id == Some(mr_id),
    };
    if !same_target {
        return Err(Error::InvalidInput("a reply must target the same commit or merge request as the comment it replies to".to_string()));
    }
    let root_id = parent.root_id.unwrap_or(parent.id);
    Ok(Some(metadata::ReplyTo { parent_id, root_id }))
}

/// `agent-task-orchestration` task 3.3. Shared by both REST creation
/// paths -- `create_comment` below (commit-anchored) and
/// `merge_requests::create_mr_comment` (MR-anchored) -- since both post
/// through the identical `CommitComment` row shape; `pub(crate)` so the
/// latter, in a different module, can call it too rather than
/// duplicating the field mapping.
pub(crate) async fn publish_comment_posted(state: &AppState, repo_id: RepoId, comment: &CommitComment) {
    let payload = events::CommentPosted {
        comment_id: comment.id.to_string(),
        repo_id: repo_id.as_uuid().to_string(),
        sha: comment.sha.as_ref().map(|s| s.as_str().to_string()),
        mr_id: comment.mr_id.map(|id| id.to_string()),
        author_subject: comment.author_subject.clone(),
        body: comment.body.clone(),
        file_path: comment.file_path.clone(),
        line: comment.line,
        category: comment.category.map(|c| c.as_str().to_string()),
        severity: comment.severity.map(|s| s.as_str().to_string()),
        occurred_at: comment.created_at.to_rfc3339(),
    };
    let value = serde_json::to_value(&payload).expect("CommentPosted always serializes to a valid JSON value");
    if let Err(e) = outbox::record_event(&state.db_pool, repo_id.as_uuid(), events::COMMENT_POSTED_TOPIC, &comment.id.to_string(), &value).await {
        tracing::error!(error = %e, comment_id = %comment.id, "comment created but failed to record its outbox event");
    }
}

pub async fn create_comment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, sha)): Path<(Uuid, String)>,
    Json(req): Json<CreateCommentRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    if req.body.is_empty() {
        return error_response(Error::InvalidInput("body must not be empty".to_string()));
    }
    if req.file_path.is_some() != req.line.is_some() {
        return error_response(Error::InvalidInput(
            "file_path and line must both be set (an inline comment) or both omitted (a general comment)".to_string(),
        ));
    }
    if req.diff_base_sha.is_some() || req.diff_head_sha.is_some() || req.side.is_some() || req.line_end.is_some() {
        return error_response(Error::InvalidInput(
            "diff_base_sha/diff_head_sha/side/line_end are not meaningful on a commit comment -- a lone commit has no second side to diff it against; post to the merge request instead".to_string(),
        ));
    }
    let (category, severity) = match parse_classification(req.category.as_deref(), req.severity.as_deref()) {
        Ok(parsed) => parsed,
        Err(e) => return error_response(e),
    };
    let reply_to = match resolve_reply_to(&state, req.parent_id, CommentTarget::Commit(&sha)).await {
        Ok(reply_to) => reply_to,
        Err(e) => return error_response(e),
    };

    match state
        .commit_comments
        .create_comment(
            Uuid::new_v4(),
            repo_id,
            CommentTarget::Commit(&sha),
            &claims.subject,
            &req.body,
            req.file_path.as_deref(),
            req.line,
            category,
            severity,
            None,
            Some(attribution_from_claims(&claims)),
            reply_to,
        )
        .await
    {
        Ok(comment) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, sha = %sha, "commit comment created");
            publish_comment_posted(&state, repo_id, &comment).await;
            (
                StatusCode::CREATED,
                Json(CommitCommentResponse::from(comment)),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn list_comments(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, sha)): Path<(Uuid, String)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    match state.commit_comments.list_comments(repo_id, &sha).await {
        Ok(comments) => Json(
            comments
                .into_iter()
                .map(CommitCommentResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}

/// `review-work-items` task 2.2 (design.md R1: "Загрузка дерева
/// ограничена/постранично"): one discussion's own next page of replies --
/// additive, alongside `list_comments`/`merge_requests::get_mr_comments`,
/// which keep returning everything unpaginated exactly as before (see
/// `CommitCommentRepository::list_replies`'s own doc for why this is a new
/// endpoint rather than a retrofit).
#[derive(Debug, Deserialize)]
pub struct ListRepliesQuery {
    /// The last reply's own `created_at` from the previous page, RFC 3339 —
    /// omitted for the first page.
    #[serde(default)]
    pub after: Option<DateTime<Utc>>,
    /// Defaults to 20; capped at 100 so a caller can't force an unbounded
    /// scan.
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ListRepliesResponse {
    pub replies: Vec<CommitCommentResponse>,
    pub total: i64,
}

pub async fn list_replies(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, root_id)): Path<(Uuid, Uuid)>,
    axum::extract::Query(query): axum::extract::Query<ListRepliesQuery>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let root = match state.commit_comments.get_comment(root_id).await {
        Ok(root) => root,
        Err(e) => return error_response(e),
    };
    if root.repo_id != repo_id {
        return error_response(Error::NotFound(format!("comment {root_id}")));
    }
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let (replies, total) = match tokio::try_join!(state.commit_comments.list_replies(root_id, query.after, limit), state.commit_comments.count_replies(root_id)) {
        Ok(result) => result,
        Err(e) => return error_response(e),
    };
    Json(ListRepliesResponse { replies: replies.into_iter().map(CommitCommentResponse::from).collect(), total }).into_response()
}

#[derive(Debug, Deserialize)]
pub struct ReviewTaskTransitionRequest {
    pub state: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ReviewTaskHistoryResponse {
    pub id: Uuid,
    pub comment_id: Uuid,
    pub from_state: Option<String>,
    pub to_state: String,
    pub actor_subject: String,
    pub actor_kind: Option<String>,
    pub agent_run_id: Option<Uuid>,
    pub agent_identity_id: Option<Uuid>,
    pub reason: Option<String>,
    pub category_before: Option<String>,
    pub category_after: Option<String>,
    pub severity_before: Option<String>,
    pub severity_after: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl From<ReviewTaskHistory> for ReviewTaskHistoryResponse {
    fn from(h: ReviewTaskHistory) -> Self {
        Self {
            id: h.id, comment_id: h.comment_id,
            from_state: h.from_state.map(|v| v.as_str().to_string()),
            to_state: h.to_state.as_str().to_string(),
            actor_subject: h.actor_subject,
            actor_kind: h.actor_kind.map(|v| v.as_str().to_string()),
            agent_run_id: h.agent_run_id, agent_identity_id: h.agent_identity_id, reason: h.reason,
            category_before: h.category_before.map(|v| v.as_str().to_string()),
            category_after: h.category_after.map(|v| v.as_str().to_string()),
            severity_before: h.severity_before.map(|v| v.as_str().to_string()),
            severity_after: h.severity_after.map(|v| v.as_str().to_string()),
            created_at: h.created_at,
        }
    }
}

pub async fn transition_review_task(State(state): State<AppState>, headers: HeaderMap, Path((id, comment_id)): Path<(Uuid, Uuid)>, Json(req): Json<ReviewTaskTransitionRequest>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await { Ok(claims) => claims, Err(response) => return response };
    let target = match ReviewTaskState::parse(&req.state) { Ok(value) => value, Err(e) => return error_response(Error::InvalidInput(e.to_string())) };
    let (category, severity) = match parse_classification(req.category.as_deref(), req.severity.as_deref()) { Ok(value) => value, Err(e) => return error_response(e) };
    let comment = match state.commit_comments.get_comment(comment_id).await {
        Ok(value) if value.repo_id == repo_id => value,
        Ok(_) => return error_response(Error::NotFound(format!("comment {comment_id}"))),
        Err(e) => return error_response(e),
    };
    let actor_kind = match claims.token_kind { auth::pat::TokenKind::Human => ReviewAuthorKind::Human, auth::pat::TokenKind::Agent => ReviewAuthorKind::Agent };
    let category_after = category.or(comment.category);
    let severity_after = severity.or(comment.severity);
    if let Err(e) = metadata::validate_review_task_transition(&comment, &claims.subject, actor_kind, target, category_after, severity_after) { return error_response(e); }
    match state.commit_comments.transition_review_task(repo_id, comment_id, target, &claims.subject, actor_kind, claims.agent_scope.agent_run_id, category, severity, req.reason.as_deref()).await {
        Ok(updated) => Json(CommitCommentResponse::from(updated)).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn list_review_task_history(State(state): State<AppState>, headers: HeaderMap, Path((id, comment_id)): Path<(Uuid, Uuid)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await { return response; }
    match state.commit_comments.list_review_task_history(repo_id, comment_id).await {
        Ok(history) => Json(history.into_iter().map(ReviewTaskHistoryResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}
