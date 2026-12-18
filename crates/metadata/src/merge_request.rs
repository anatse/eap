//! `MERGE_REQUEST` (P2-4, `P2-T3`, `ARCHITECTURE.md` §4.4's ER sketch —
//! "opened against (target)" / "sourced from"). This crate owns the rows
//! and the state machine's storage-level guard (every transition below is
//! a CAS-style `UPDATE ... WHERE status = '<expected>' ...`, so two
//! concurrent requests can't both "win" the same transition); the actual
//! git work a merge requires (`import_ref`, `merge_base`, `merge_trees`,
//! `create_commit`, `update_ref`) and authorization live in
//! `apps/server::merge_requests`, the same split `branch_protection.rs`
//! uses for policy rows versus enforcement.
//!
//! **The state machine, precisely.** `status` starts `open` and moves to
//! `merged` or `closed`. `merged` is genuinely terminal — a real merge
//! commit already exists in git by the time that transition lands, and
//! nothing about it is undoable. `closed` is **not** terminal:
//! [`MergeRequestRepository::reopen`] moves it back to `open` — a real,
//! user-reported gap (a merge request closed by mistake had no way back
//! anywhere in the platform, not REST, not MCP, not the UI) closed once
//! this module's own state machine grew the missing edge, rather than
//! papering over it with a one-off manual database fix. `is_draft` is an
//! independent flag, meaningful only while `open`:
//! [`MergeRequestRepository::mark_ready`] flips it `false` (errors if
//! already `false`, or if not `open`); [`MergeRequestRepository::merge_into`]
//! refuses while it's `true`. [`MergeRequestRepository::update_fields`]
//! (title/description) and [`MergeRequestRepository::close`] both require
//! `open`.
//!
//! Every transition method returns [`common::Error::Conflict`] — not
//! [`common::Error::InvalidInput`] — when the row exists but is in the
//! wrong state: the request itself was well-formed, the *current state*
//! is what rules it out (`error.rs`'s own distinction, added for this
//! task). [`common::Error::NotFound`] is reserved for "no such id".

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRequestStatus {
    Open,
    Merged,
    Closed,
}

impl MergeRequestStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergeRequestStatus::Open => "open",
            MergeRequestStatus::Merged => "merged",
            MergeRequestStatus::Closed => "closed",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "open" => Ok(MergeRequestStatus::Open),
            "merged" => Ok(MergeRequestStatus::Merged),
            "closed" => Ok(MergeRequestStatus::Closed),
            other => Err(Error::Other(format!("unknown merge_request.status {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    pub id: Uuid,
    pub target_repo_id: RepoId,
    pub target_branch: String,
    pub source_repo_id: RepoId,
    pub source_branch: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub change_intent: Option<String>,
    pub author_subject: String,
    pub status: MergeRequestStatus,
    pub is_draft: bool,
    pub merge_commit_oid: Option<Oid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub merged_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    /// A permanent lineage pointer, set once at creation and never
    /// mutated (mirrors `repository.fork_parent_id`'s own "stays set even
    /// though the fork's contents diverge later" precedent) -- **not**
    /// this MR's current live base; that's `target_repo_id`/
    /// `target_branch`, which `retarget_stacked_children` moves forward
    /// each time the referenced MR merges. See `0058`'s own migration
    /// comment for the full stacking contract.
    pub stacked_on_mr_id: Option<Uuid>,
}

#[async_trait]
pub trait MergeRequestRepository: Send + Sync {
    /// `id` is caller-generated, same reasoning as `BranchProtectionRepository::create_rule`.
    #[allow(clippy::too_many_arguments)]
    async fn create(
        &self,
        id: Uuid,
        target_repo_id: RepoId,
        target_branch: &str,
        source_repo_id: RepoId,
        source_branch: &str,
        title: &str,
        description: &str,
        author_subject: &str,
        is_draft: bool,
        stacked_on_mr_id: Option<Uuid>,
    ) -> Result<MergeRequest> {
        self.create_with_tags(id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject, is_draft, stacked_on_mr_id, &[], None).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_with_tags(
        &self,
        id: Uuid,
        target_repo_id: RepoId,
        target_branch: &str,
        source_repo_id: RepoId,
        source_branch: &str,
        title: &str,
        description: &str,
        author_subject: &str,
        is_draft: bool,
        stacked_on_mr_id: Option<Uuid>,
        tags: &[String],
        change_intent: Option<&str>,
    ) -> Result<MergeRequest>;

    async fn get(&self, id: Uuid) -> Result<MergeRequest>;

    /// `status` narrows to one state; `None` lists every MR against this
    /// target repo regardless of state. Newest first.
    async fn list_for_target_repo(&self, target_repo_id: RepoId, status: Option<MergeRequestStatus>) -> Result<Vec<MergeRequest>>;

    /// `target_branch`/`source_branch`/
    /// `source_repo_id` are fixed at creation (changing what an MR
    /// compares is, in every real review tool, closing this one and
    /// opening a new one, not an edit). Requires `status = open`; a
    /// `Some(_)` field replaces, `None` leaves it unchanged.
    async fn update_fields(&self, id: Uuid, title: Option<&str>, description: Option<&str>) -> Result<MergeRequest> {
        self.update_fields_with_tags(id, title, description, None).await
    }

    /// Replaces the supplied fields together. An empty tag slice clears the tags.
    async fn update_fields_with_tags(&self, id: Uuid, title: Option<&str>, description: Option<&str>, tags: Option<&[String]>) -> Result<MergeRequest>;

    /// `open(is_draft=true)` -> `open(is_draft=false)`. `Conflict` if not
    /// `open`, or if already not a draft (an explicit action on an
    /// already-ready MR is a real state-machine violation, not a silent
    /// no-op — the same discipline `role_bindings`/`branch_protection`
    /// apply to their own "not editable in place" resources).
    async fn mark_ready(&self, id: Uuid) -> Result<MergeRequest>;

    /// `open` -> `closed`. `Conflict` if not `open`.
    async fn close(&self, id: Uuid) -> Result<MergeRequest>;

    /// `closed` -> `open`. `Conflict` if not `closed` — in particular, a
    /// `merged` MR cannot be reopened this way (that state has a real
    /// merge commit behind it; undoing it is a revert, not a status
    /// flip). `is_draft` is left exactly as it was: `close` never
    /// required `is_draft = false` (a draft can be closed too), so
    /// reopening restores whichever of the two states the MR was
    /// actually in, not a guessed default.
    async fn reopen(&self, id: Uuid) -> Result<MergeRequest>;

    /// `open(is_draft=false)` -> `merged`. `Conflict` if not `open`, or
    /// still a draft. Named `merge_into` (not `merge`) — this only records
    /// the outcome; the actual merge commit already exists by the time
    /// this is called (`apps/server::merge_requests` does the real git
    /// work first, then calls this to record it).
    async fn merge_into(&self, id: Uuid, merge_commit_oid: Oid) -> Result<MergeRequest>;

    /// Implemented for Phase 7, 7D (`crates/intelligence`'s rationale
    /// traversal: "why does this commit look like this" needs to find
    /// the MR a commit was merged through, given only the commit's own
    /// sha — the one direction `get`/`list_for_target_repo` don't already
    /// answer). `Ok(None)` when no `merged` MR in `target_repo_id` has
    /// this exact `merge_commit_oid` — the common case for the vast
    /// majority of commits, which were never a merge commit at all.
    async fn find_by_merge_commit(&self, target_repo_id: RepoId, merge_commit_oid: &Oid) -> Result<Option<MergeRequest>>;

    /// Task 8d-4b (plan §8.19): a push-triggered architecture-conformance
    /// check needs to find the *open* MR (if any) a pushed branch is the
    /// source of, so it can publish `architecture/conformance` against
    /// that MR rather than only ever checking default branches — the
    /// mirror-image lookup direction of `find_by_merge_commit` (that one
    /// resolves target-repo-and-commit to an already-merged MR; this one
    /// resolves source-repo-and-branch to a still-open one). A `Vec`, not
    /// `Option`, from before the schema allowed at most one open MR per
    /// source branch (`merge_request_one_open_per_source_idx`); the
    /// signature is kept, and the list now holds one at most.
    async fn find_open_by_source(&self, source_repo_id: RepoId, source_branch: &str) -> Result<Vec<MergeRequest>>;

    /// Every open MR that uses this repository's branch either as its source or
    /// as its target. Deleting such a branch would break the MR, so the branch
    /// routes refuse it; a merged/closed MR does not count.
    async fn find_open_touching(&self, repo_id: RepoId, branch: &str) -> Result<Vec<MergeRequest>>;

    /// Every MR (any status, newest first) whose `stacked_on_mr_id` is
    /// `parent_mr_id` -- the UI-facing "Stack" list on the parent's own
    /// detail page. Deliberately **not** status-filtered, unlike
    /// `find_open_by_source`: a closed/merged child is still real stack
    /// history a viewer should be able to see, not just the still-open
    /// tail of the chain.
    async fn list_children(&self, parent_mr_id: Uuid) -> Result<Vec<MergeRequest>>;

    /// Bulk-retargets every *open* child of `parent_mr_id` onto
    /// `new_target_repo_id`/`new_target_branch` -- called once, right
    /// after `parent_mr_id` itself is recorded `merged`
    /// (`apps/server::merge_requests::merge_merge_request`), with the
    /// merged MR's own real target, so a child telescopes forward onto
    /// the next real link in the chain (which may itself be another
    /// stacked MR, or the true trunk) rather than being left pointing at
    /// a branch nothing will ever merge again. `WHERE stacked_on_mr_id =
    /// $1 AND status = 'open'` is itself the concurrency guard (a CAS,
    /// matching every other transition in this file) -- a child that
    /// closes/merges between this call being issued and executing simply
    /// won't match, not a race. Returns the updated rows -- every caller
    /// needs them, to publish one `MergeRequestUpdated` event per
    /// retargeted child.
    async fn retarget_stacked_children(&self, parent_mr_id: Uuid, new_target_repo_id: RepoId, new_target_branch: &str) -> Result<Vec<MergeRequest>>;
}

pub struct PostgresMergeRequestRepository {
    pool: PgPool,
}

impl PostgresMergeRequestRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// sqlx 0.9 requires query strings to be `&'static str`, so column lists are
// spelled out per query rather than composed — same note as
// `role_binding.rs`/`branch_protection.rs`.

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    target_repo_id: Uuid,
    target_branch: String,
    source_repo_id: Uuid,
    source_branch: String,
    title: String,
    description: String,
    author_subject: String,
    status: String,
    is_draft: bool,
    merge_commit_oid: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    merged_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    stacked_on_mr_id: Option<Uuid>,
    tags: Vec<String>,
    change_intent: Option<String>,
}

fn row_to_mr(row: Row) -> Result<MergeRequest> {
    Ok(MergeRequest {
        id: row.id,
        target_repo_id: RepoId::new(row.target_repo_id),
        target_branch: row.target_branch,
        source_repo_id: RepoId::new(row.source_repo_id),
        source_branch: row.source_branch,
        title: row.title,
        description: row.description,
        tags: row.tags,
        change_intent: row.change_intent,
        author_subject: row.author_subject,
        status: MergeRequestStatus::parse(&row.status)?,
        is_draft: row.is_draft,
        merge_commit_oid: row.merge_commit_oid.map(Oid::new).transpose()?,
        created_at: row.created_at,
        updated_at: row.updated_at,
        merged_at: row.merged_at,
        closed_at: row.closed_at,
        stacked_on_mr_id: row.stacked_on_mr_id,
    })
}

/// Distinguishes "no such id" from "exists, wrong state" after a
/// CAS-guarded `UPDATE ... RETURNING` returns no row — every transition
/// method below shares this, so the distinction (`NotFound` vs
/// `Conflict`) is made once, not re-derived per call site.
/// The index `merge_request_one_open_per_source_idx` allows one open merge request per source branch. A
/// violation of it is the caller's conflict, and the answer names the merge request that holds the branch.
async fn source_branch_taken_or_other(pool: &PgPool, error: sqlx::Error, source_repo_id: RepoId, source_branch: &str) -> Error {
    let violates = error.as_database_error().is_some_and(|db| db.constraint() == Some("merge_request_one_open_per_source_idx"));
    if !violates {
        return Error::Other(error.to_string());
    }
    let holder: Option<Uuid> = sqlx::query_scalar("SELECT id FROM merge_request WHERE source_repo_id = $1 AND source_branch = $2 AND status = 'open'").bind(source_repo_id.as_uuid()).bind(source_branch).fetch_optional(pool).await.ok().flatten();
    match holder {
        Some(id) => Error::Conflict(format!("branch {source_branch:?} already has an open merge request ({id}); close or merge it first")),
        None => Error::Conflict(format!("branch {source_branch:?} already has an open merge request; close or merge it first")),
    }
}

async fn not_found_or_conflict(pool: &PgPool, id: Uuid, action: &str) -> Error {
    match sqlx::query_scalar::<_, String>("SELECT status FROM merge_request WHERE id = $1").bind(id).fetch_optional(pool).await {
        Ok(Some(status)) => Error::Conflict(format!("merge request {id} cannot {action} from its current state ({status})")),
        Ok(None) => Error::NotFound(format!("merge request {id}")),
        Err(e) => Error::Other(e.to_string()),
    }
}

/// Explains a failed merge CAS with the same gate dimensions used by the
/// UPDATE below. This is diagnostic only; the UPDATE remains authoritative.
async fn merge_gate_blocker(pool: &PgPool, id: Uuid) -> Result<Option<&'static str>> {
    let blocking_comment: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1
             FROM merge_request mr
             JOIN commit_comment c ON c.mr_id = mr.id
             WHERE mr.id = $1
               AND mr.status = 'open'
               AND mr.is_draft = false
               AND c.category = 'issue'
               AND c.severity = 'blocking'
               AND COALESCE(c.review_state, 'open') IN ('open', 'addressed')
         )",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    if blocking_comment {
        return Ok(Some("unresolved blocking review task"));
    }

    let linked_task: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1
             FROM merge_request mr
             JOIN agent_task t ON t.merge_request_id = mr.id
             WHERE mr.id = $1
               AND mr.status = 'open'
               AND mr.is_draft = false
               AND t.status NOT IN ('done', 'cancelled')
         )",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    if linked_task {
        return Ok(Some("linked task not yet closed"));
    }

    Ok(None)
}

#[async_trait]
impl MergeRequestRepository for PostgresMergeRequestRepository {
    async fn create_with_tags(
        &self,
        id: Uuid,
        target_repo_id: RepoId,
        target_branch: &str,
        source_repo_id: RepoId,
        source_branch: &str,
        title: &str,
        description: &str,
        author_subject: &str,
        is_draft: bool,
        stacked_on_mr_id: Option<Uuid>,
        tags: &[String],
        change_intent: Option<&str>,
    ) -> Result<MergeRequest> {
        let query = "INSERT INTO merge_request \
             (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject, is_draft, stacked_on_mr_id, tags, change_intent) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent";
        let row: std::result::Result<Row, sqlx::Error> = sqlx::query_as(query)
            .bind(id)
            .bind(target_repo_id.as_uuid())
            .bind(target_branch)
            .bind(source_repo_id.as_uuid())
            .bind(source_branch)
            .bind(title)
            .bind(description)
            .bind(author_subject)
            .bind(is_draft)
            .bind(stacked_on_mr_id)
            .bind(tags)
            .bind(change_intent)
            .fetch_one(&self.pool)
            .await;
        let row: Row = match row {
            Ok(row) => row,
            Err(e) => return Err(source_branch_taken_or_other(&self.pool, e, source_repo_id, source_branch).await),
        };

        row_to_mr(row)
    }

    async fn get(&self, id: Uuid) -> Result<MergeRequest> {
        let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
             FROM merge_request WHERE id = $1";
        let row: Option<Row> = sqlx::query_as(query).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        row_to_mr(row.ok_or_else(|| Error::NotFound(format!("merge request {id}")))?)
    }

    async fn list_for_target_repo(&self, target_repo_id: RepoId, status: Option<MergeRequestStatus>) -> Result<Vec<MergeRequest>> {
        let rows: Vec<Row> = match status {
            Some(s) => {
                let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
                     FROM merge_request WHERE target_repo_id = $1 AND status = $2 ORDER BY created_at DESC";
                sqlx::query_as(query)
                    .bind(target_repo_id.as_uuid())
                    .bind(s.as_str())
                    .fetch_all(&self.pool)
                    .await
                    .map_err(|e| Error::Other(e.to_string()))?
            }
            None => {
                let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
                     FROM merge_request WHERE target_repo_id = $1 ORDER BY created_at DESC";
                sqlx::query_as(query).bind(target_repo_id.as_uuid()).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?
            }
        };

        rows.into_iter().map(row_to_mr).collect()
    }

    async fn update_fields_with_tags(&self, id: Uuid, title: Option<&str>, description: Option<&str>, tags: Option<&[String]>) -> Result<MergeRequest> {
        let query = "UPDATE merge_request SET title = COALESCE($2, title), description = COALESCE($3, description), tags = COALESCE($4, tags), updated_at = now() \
             WHERE id = $1 AND status = 'open' \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent";
        let row: Option<Row> =
            sqlx::query_as(query).bind(id).bind(title).bind(description).bind(tags).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_mr(row),
            None => Err(not_found_or_conflict(&self.pool, id, "be updated").await),
        }
    }

    async fn mark_ready(&self, id: Uuid) -> Result<MergeRequest> {
        let query = "UPDATE merge_request SET is_draft = false, updated_at = now() \
             WHERE id = $1 AND status = 'open' AND is_draft = true \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent";
        let row: Option<Row> = sqlx::query_as(query).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_mr(row),
            None => Err(not_found_or_conflict(&self.pool, id, "be marked ready (must be open and currently a draft)").await),
        }
    }

    async fn close(&self, id: Uuid) -> Result<MergeRequest> {
        let query = "UPDATE merge_request SET status = 'closed', closed_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'open' \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent";
        let row: Option<Row> = sqlx::query_as(query).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_mr(row),
            None => Err(not_found_or_conflict(&self.pool, id, "be closed (must be open)").await),
        }
    }

    async fn reopen(&self, id: Uuid) -> Result<MergeRequest> {
        // `is_draft` deliberately not touched -- see this method's own
        // trait-level doc for why forcing it either way would be wrong.
        let query = "UPDATE merge_request SET status = 'open', closed_at = NULL, updated_at = now() \
             WHERE id = $1 AND status = 'closed' \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent";
        let row: Option<Row> = match sqlx::query_as(query).bind(id).fetch_optional(&self.pool).await {
            Ok(row) => row,
            Err(e) => {
                let source: Option<(Uuid, String)> = sqlx::query_as("SELECT source_repo_id, source_branch FROM merge_request WHERE id = $1").bind(id).fetch_optional(&self.pool).await.ok().flatten();
                return Err(match source {
                    Some((repo, branch)) => source_branch_taken_or_other(&self.pool, e, RepoId::new(repo), &branch).await,
                    None => Error::Other(e.to_string()),
                });
            }
        };
        match row {
            Some(row) => row_to_mr(row),
            None => Err(not_found_or_conflict(&self.pool, id, "be reopened (must be closed)").await),
        }
    }

    async fn merge_into(&self, id: Uuid, merge_commit_oid: Oid) -> Result<MergeRequest> {
        let query = "WITH merged AS (\
             UPDATE merge_request SET status = 'merged', merge_commit_oid = $2, merged_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'open' AND is_draft = false \
               AND NOT EXISTS ( \
                   SELECT 1 FROM commit_comment c \
                   WHERE c.mr_id = merge_request.id \
                     AND c.category = 'issue' \
                     AND c.severity = 'blocking' \
                     AND COALESCE(c.review_state, 'open') IN ('open', 'addressed') \
               ) \
               AND NOT EXISTS ( \
                   SELECT 1 FROM agent_task t \
                   WHERE t.merge_request_id = merge_request.id \
                     AND t.status NOT IN ('done', 'cancelled') \
               ) \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent\
         ), queued AS (\
             INSERT INTO proposal_adoption_work (merge_request_id, repo_id, session_id, spec_change_id, state) \
             SELECT merged.id, cs.repo_id, cs.id, sc.id, CASE WHEN pin.id IS NULL THEN 'pending' ELSE 'import_pending' END \
             FROM merged \
             JOIN LATERAL (\
                 SELECT ce.session_id, ce.payload FROM conversation_event ce \
                 WHERE ce.payload->>'merge_request_id' = merged.id::text \
                   AND ce.kind = 'provenance' \
                   AND ce.payload->>'action' IN ('proposal_created', 'proposal_updated') \
                 ORDER BY ce.sequence DESC LIMIT 1\
             ) proposal ON true \
             JOIN conversation_session cs ON cs.id = proposal.session_id \
                 AND proposal.payload->>'session_id' = cs.id::text \
             LEFT JOIN conversation_event pin ON pin.session_id = cs.id AND pin.client_event_id = 'inherited-source:v1' \
                 AND pin.kind = 'provenance' AND pin.payload->>'action' = 'inherited_source_pinned' \
             LEFT JOIN spec_change sc ON sc.repo_id = cs.repo_id AND pin.id IS NULL \
                 AND sc.line_id = (SELECT id FROM system_line WHERE system_id = sc.system_id AND line_key = 'legacy') \
                 AND sc.slug = COALESCE(proposal.payload->>'change_slug', substring(proposal.payload->>'branch' from '^agent/proposal/[^/]+/([^/]+)')) \
             WHERE (pin.id IS NOT NULL OR sc.id IS NOT NULL) \
               AND merged.source_repo_id = cs.repo_id AND merged.target_repo_id = cs.repo_id \
               AND merged.source_branch = proposal.payload->>'branch' \
               AND EXISTS (SELECT 1 FROM conversation_event created WHERE created.session_id = cs.id \
                   AND created.kind = 'provenance' AND created.payload->>'merge_request_id' = merged.id::text \
                   AND created.payload->>'action' = 'proposal_created') \
             ON CONFLICT (merge_request_id) DO NOTHING RETURNING merge_request_id\
         ) SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                    title, description, author_subject, status, is_draft, merge_commit_oid, \
                    created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
           FROM merged";
        let row: Option<Row> =
            sqlx::query_as(query).bind(id).bind(merge_commit_oid.as_str()).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_mr(row),
            None => {
                if let Some(reason) = merge_gate_blocker(&self.pool, id).await? {
                    return Err(Error::Conflict(format!("merge gate blocked: {reason}")));
                }
                Err(not_found_or_conflict(&self.pool, id, "be merged (must be open and not a draft)").await)
            }
        }
    }

    async fn find_by_merge_commit(&self, target_repo_id: RepoId, merge_commit_oid: &Oid) -> Result<Option<MergeRequest>> {
        let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
             FROM merge_request WHERE target_repo_id = $1 AND merge_commit_oid = $2";
        let row: Option<Row> = sqlx::query_as(query)
            .bind(target_repo_id.as_uuid())
            .bind(merge_commit_oid.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row.map(row_to_mr).transpose()
    }

    async fn find_open_by_source(&self, source_repo_id: RepoId, source_branch: &str) -> Result<Vec<MergeRequest>> {
        let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
             FROM merge_request WHERE source_repo_id = $1 AND source_branch = $2 AND status = 'open' \
             ORDER BY created_at";
        let rows: Vec<Row> = sqlx::query_as(query)
            .bind(source_repo_id.as_uuid())
            .bind(source_branch)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_mr).collect()
    }

    async fn find_open_touching(&self, repo_id: RepoId, branch: &str) -> Result<Vec<MergeRequest>> {
        let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
             FROM merge_request WHERE status = 'open' \
               AND ((source_repo_id = $1 AND source_branch = $2) OR (target_repo_id = $1 AND target_branch = $2)) \
             ORDER BY created_at";
        let rows: Vec<Row> = sqlx::query_as(query)
            .bind(repo_id.as_uuid())
            .bind(branch)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_mr).collect()
    }

    async fn list_children(&self, parent_mr_id: Uuid) -> Result<Vec<MergeRequest>> {
        let query = "SELECT id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent \
             FROM merge_request WHERE stacked_on_mr_id = $1 ORDER BY created_at DESC";
        let rows: Vec<Row> = sqlx::query_as(query).bind(parent_mr_id).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_mr).collect()
    }

    async fn retarget_stacked_children(&self, parent_mr_id: Uuid, new_target_repo_id: RepoId, new_target_branch: &str) -> Result<Vec<MergeRequest>> {
        let query = "UPDATE merge_request SET target_repo_id = $2, target_branch = $3, updated_at = now() \
             WHERE stacked_on_mr_id = $1 AND status = 'open' \
             RETURNING id, target_repo_id, target_branch, source_repo_id, source_branch, \
                       title, description, author_subject, status, is_draft, merge_commit_oid, \
                       created_at, updated_at, merged_at, closed_at, stacked_on_mr_id, tags, change_intent";
        let rows: Vec<Row> = sqlx::query_as(query)
            .bind(parent_mr_id)
            .bind(new_target_repo_id.as_uuid())
            .bind(new_target_branch)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_mr).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_two_repos(pool: &PgPool) -> (RepoId, RepoId) {
        // Real `repository` rows -- `merge_request`'s FKs are enforced,
        // not decorative, so a test using a bare `RepoId::generate()`
        // would fail on the FK, not exercise anything real.
        let target = RepoId::generate();
        let source = RepoId::generate();
        for id in [target, source] {
            sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
                .bind(id.as_uuid())
                .bind(format!("repo-{id}"))
                .bind(format!("/tmp/repo-{id}"))
                .execute(pool)
                .await
                .unwrap();
        }
        (target, source)
    }

    #[tokio::test]
    async fn create_then_get_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        let created = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Add feature", "a description", "alice", false, None).await.unwrap();
        assert_eq!(created.status, MergeRequestStatus::Open);
        assert!(!created.is_draft);
        assert!(created.merge_commit_oid.is_none());

        let fetched = repo.get(created.id).await.unwrap();
        assert_eq!(fetched, created);

        let listed = repo.list_for_target_repo(target, None).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn getting_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let err = repo.get(Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn update_fields_only_touches_the_field_given() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();

        let updated = repo.update_fields(mr.id, Some("New Title"), None).await.unwrap();
        assert_eq!(updated.title, "New Title");
        assert_eq!(updated.description, "Desc", "description should be unchanged when not given");

        let updated2 = repo.update_fields(mr.id, None, Some("New Desc")).await.unwrap();
        assert_eq!(updated2.title, "New Title", "title should be unchanged when not given");
        assert_eq!(updated2.description, "New Desc");
    }

    #[tokio::test]
    async fn update_fields_is_rejected_once_closed() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
        repo.close(mr.id).await.unwrap();

        let err = repo.update_fields(mr.id, Some("New Title"), None).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn mark_ready_flips_the_draft_flag_and_rejects_a_repeat() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", true, None).await.unwrap();
        assert!(mr.is_draft);

        let ready = repo.mark_ready(mr.id).await.unwrap();
        assert!(!ready.is_draft);

        let err = repo.mark_ready(mr.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "marking an already-ready MR ready again should be a real rejection, got {err:?}");
    }

    #[tokio::test]
    async fn close_then_close_again_is_a_conflict_not_a_silent_success() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();

        let closed = repo.close(mr.id).await.unwrap();
        assert_eq!(closed.status, MergeRequestStatus::Closed);
        assert!(closed.closed_at.is_some());

        let err = repo.close(mr.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn reopen_moves_a_closed_mr_back_to_open_and_clears_closed_at() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
        repo.close(mr.id).await.unwrap();

        let reopened = repo.reopen(mr.id).await.unwrap();
        assert_eq!(reopened.status, MergeRequestStatus::Open);
        assert!(reopened.closed_at.is_none(), "closed_at must be cleared on reopen, not left stale");

        // Reopened, it must accept the exact same actions a never-closed
        // open MR would -- proving `open` really means `open`, not a
        // half-reopened state some other check still treats specially.
        let updated = repo.update_fields(reopened.id, Some("New Title"), None).await.unwrap();
        assert_eq!(updated.title, "New Title");
    }

    #[tokio::test]
    async fn reopen_preserves_whichever_draft_state_the_mr_had_when_closed() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        // A draft can be closed too (`close` never required `is_draft =
        // false`) -- reopening it must not silently promote it to ready.
        let draft = repo.create(Uuid::new_v4(), target, "main", source, "feature-draft", "Title", "Desc", "alice", true, None).await.unwrap();
        repo.close(draft.id).await.unwrap();
        let reopened_draft = repo.reopen(draft.id).await.unwrap();
        assert!(reopened_draft.is_draft, "a closed draft must reopen as a draft, not silently ready");

        let ready = repo.create(Uuid::new_v4(), target, "main", source, "feature-ready", "Title", "Desc", "alice", false, None).await.unwrap();
        repo.close(ready.id).await.unwrap();
        let reopened_ready = repo.reopen(ready.id).await.unwrap();
        assert!(!reopened_ready.is_draft);
    }

    /// A branch has at most one open merge request, whatever its target: a second one is refused with the
    /// id of the first, two at the same moment leave exactly one, the branch is free again once its MR is
    /// closed or merged, and a closed MR cannot be reopened while another holds the branch.
    #[tokio::test]
    async fn a_source_branch_has_at_most_one_open_merge_request() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let other_target = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(other_target.as_uuid()).bind(format!("repo-{other_target}")).bind("/tmp/other-target").execute(&pool).await.unwrap();
        let repo = PostgresMergeRequestRepository::new(pool);

        let first = repo.create(Uuid::new_v4(), target, "main", source, "feature", "First", "", "alice", false, None).await.unwrap();
        let err = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Same target", "", "alice", false, None).await.unwrap_err();
        assert!(matches!(&err, Error::Conflict(message) if message.contains(&first.id.to_string())), "a second MR from the branch is refused and the answer names the first: {err:?}");
        let err = repo.create(Uuid::new_v4(), other_target, "release", source, "feature", "Another target", "", "alice", true, None).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "another target does not make it another branch: {err:?}");
        repo.create(Uuid::new_v4(), target, "main", source, "other-branch", "Other branch", "", "alice", false, None).await.expect("a different branch is not affected");

        // Two at the same moment: exactly one wins.
        let (a, b) = tokio::join!(
            repo.create(Uuid::new_v4(), target, "main", source, "raced", "A", "", "alice", false, None),
            repo.create(Uuid::new_v4(), target, "main", source, "raced", "B", "", "alice", false, None),
        );
        assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1, "one of two simultaneous creates wins: {a:?} {b:?}");

        // Closing or merging frees the branch; reopening is refused while someone else holds it.
        repo.close(first.id).await.unwrap();
        let second = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Second", "", "alice", false, None).await.expect("a closed MR frees its branch");
        let err = repo.reopen(first.id).await.unwrap_err();
        assert!(matches!(&err, Error::Conflict(message) if message.contains(&second.id.to_string())), "reopening would make two open MRs for the branch: {err:?}");
        repo.merge_into(second.id, Oid::new("b".repeat(40)).unwrap()).await.unwrap();
        repo.reopen(first.id).await.expect("once the other MR is merged the branch is free and the first can be reopened");
    }

    /// The migration closes open duplicates that already exist and keeps the earliest of each branch, so the
    /// index can be built on a database that has them. The migration's own UPDATE is run against a scratch
    /// copy of the table, because the real table of this shared test database carries the index.
    #[tokio::test]
    async fn the_migration_keeps_the_earliest_open_merge_request_of_a_branch() {
        let pool = test_support::ephemeral_db_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query("CREATE TEMP TABLE scratch_mr (LIKE merge_request INCLUDING DEFAULTS)").execute(&mut *connection).await.unwrap();
        let (repo, _) = (RepoId::generate(), ());
        let insert = |id: Uuid, branch: &'static str, status: &'static str, age_minutes: i64| {
            sqlx::query("INSERT INTO scratch_mr (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject, status, created_at) VALUES ($1, $2, 'main', $2, $3, 't', 'alice', $4, now() - make_interval(mins => $5::int))")
                .bind(id).bind(repo.as_uuid()).bind(branch).bind(status).bind(age_minutes as i32)
        };
        let (old, new, alone, merged) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        insert(old, "twice", "open", 20).execute(&mut *connection).await.unwrap();
        insert(new, "twice", "open", 10).execute(&mut *connection).await.unwrap();
        insert(alone, "alone", "open", 5).execute(&mut *connection).await.unwrap();
        insert(merged, "twice", "merged", 30).execute(&mut *connection).await.unwrap();

        let migration = include_str!("../../../db/changelogs/0172-merge-request-one-open-per-source-branch.sql");
        let statements: Vec<String> = migration.lines().filter(|line| !line.starts_with("--")).collect::<Vec<_>>().join("\n").split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        assert_eq!(statements.len(), 2, "the migration is one UPDATE and one CREATE INDEX");
        assert!(statements[0].starts_with("UPDATE merge_request"));
        let on_scratch = statements[0].replace("merge_request", "scratch_mr");
        sqlx::query(sqlx::AssertSqlSafe(on_scratch.as_str())).execute(&mut *connection).await.unwrap();

        let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, status FROM scratch_mr").fetch_all(&mut *connection).await.unwrap();
        let status = |id: Uuid| rows.iter().find(|(row, _)| *row == id).map(|(_, status)| status.clone()).unwrap();
        assert_eq!(status(new), "closed", "the later duplicate is closed");
        assert_eq!(status(old), "open", "the earliest stays open");
        assert_eq!(status(alone), "open");
        assert_eq!(status(merged), "merged", "a merged MR is never touched");
    }

    #[tokio::test]
    async fn reopen_rejects_an_already_open_mr_and_a_merged_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        let open_mr = repo.create(Uuid::new_v4(), target, "main", source, "feature-open", "Title", "Desc", "alice", false, None).await.unwrap();
        let err = repo.reopen(open_mr.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "reopening an already-open MR must be rejected, not a silent no-op, got {err:?}");

        let merged_mr = repo.create(Uuid::new_v4(), target, "main", source, "feature-merged", "Title", "Desc", "alice", false, None).await.unwrap();
        repo.merge_into(merged_mr.id, Oid::new("a".repeat(40)).unwrap()).await.unwrap();
        let err = repo.reopen(merged_mr.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "a merged MR must never be reopened this way -- undoing a real merge commit is a revert, not a status flip, got {err:?}");
    }

    #[tokio::test]
    async fn merge_into_is_rejected_for_a_draft() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", true, None).await.unwrap();

        let err = repo.merge_into(mr.id, Oid::new("a".repeat(40)).unwrap()).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "a draft must not be mergeable, got {err:?}");
    }

    #[tokio::test]
    async fn merge_into_records_the_commit_and_terminal_state() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();

        let oid = Oid::new("b".repeat(40)).unwrap();
        let merged = repo.merge_into(mr.id, oid.clone()).await.unwrap();
        assert_eq!(merged.status, MergeRequestStatus::Merged);
        assert_eq!(merged.merge_commit_oid, Some(oid));
        assert!(merged.merged_at.is_some());

        let err = repo.close(mr.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "a merged MR must be terminal, got {err:?}");
    }

    /// Phase 7, 7D's own real need: given only a commit sha, find the MR
    /// it was merged through (if any) -- proven both directions, a real
    /// hit and a real, honest miss (an ordinary, never-merged commit),
    /// not just the happy path.
    #[tokio::test]
    async fn find_by_merge_commit_finds_the_real_mr_and_returns_none_for_an_ordinary_commit() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
        let oid = Oid::new("c".repeat(40)).unwrap();
        repo.merge_into(mr.id, oid.clone()).await.unwrap();

        let found = repo.find_by_merge_commit(target, &oid).await.unwrap();
        assert_eq!(found.map(|m| m.id), Some(mr.id));

        let ordinary_commit = Oid::new("d".repeat(40)).unwrap();
        let miss = repo.find_by_merge_commit(target, &ordinary_commit).await.unwrap();
        assert_eq!(miss, None, "a commit that was never any MR's merge_commit_oid should return None, not an error");
    }

    /// Task 8d-4b's own real need: a push-triggered conformance check
    /// resolves the pushed branch to its open MR, if any -- proven for a
    /// real hit, a branch with no MR at all, and a branch whose only MR
    /// is already merged (must not come back, `status = 'open'` only).
    #[tokio::test]
    async fn find_open_by_source_finds_the_open_mr_and_excludes_merged_or_absent_ones() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        let open_mr = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
        let found = repo.find_open_by_source(source, "feature").await.unwrap();
        assert_eq!(found.iter().map(|m| m.id).collect::<Vec<_>>(), vec![open_mr.id]);

        assert_eq!(repo.find_open_by_source(source, "no-such-branch").await.unwrap(), vec![], "a branch with no MR at all is an empty list, not an error");

        repo.merge_into(open_mr.id, Oid::new("e".repeat(40)).unwrap()).await.unwrap();
        assert_eq!(repo.find_open_by_source(source, "feature").await.unwrap(), vec![], "a merged MR's own branch must not come back from an 'open' lookup");
    }

    #[tokio::test]
    async fn find_open_touching_finds_a_source_or_target_branch_and_excludes_merged_ones() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        let by_source = repo.create(Uuid::new_v4(), target, "main", source, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
        let by_target = repo.create(Uuid::new_v4(), target, "release", source, "other", "Title", "Desc", "alice", false, None).await.unwrap();
        assert_eq!(repo.find_open_touching(source, "feature").await.unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), vec![by_source.id], "an open MR's source branch is in use");
        assert_eq!(repo.find_open_touching(target, "release").await.unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), vec![by_target.id], "an open MR's target branch is in use");
        assert!(repo.find_open_touching(target, "unused").await.unwrap().is_empty(), "a branch no open MR names is free");
        repo.merge_into(by_source.id, Oid::new("d".repeat(40)).unwrap()).await.unwrap();
        assert!(repo.find_open_touching(source, "feature").await.unwrap().is_empty(), "a merged MR no longer blocks its branch");
    }

    #[tokio::test]
    async fn list_for_target_repo_filters_by_status_and_never_leaks_another_repos_rows() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target_a, source) = make_two_repos(&pool).await;
        let (target_b, _) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        let open_a = repo.create(Uuid::new_v4(), target_a, "main", source, "f1", "t", "d", "alice", false, None).await.unwrap();
        let to_close_a = repo.create(Uuid::new_v4(), target_a, "main", source, "f2", "t", "d", "alice", false, None).await.unwrap();
        repo.close(to_close_a.id).await.unwrap();
        repo.create(Uuid::new_v4(), target_b, "main", source, "f3", "t", "d", "alice", false, None).await.unwrap();

        let open_only = repo.list_for_target_repo(target_a, Some(MergeRequestStatus::Open)).await.unwrap();
        assert_eq!(open_only, vec![open_a]);

        let all_a = repo.list_for_target_repo(target_a, None).await.unwrap();
        assert_eq!(all_a.len(), 2, "target_a has both an open and a closed MR");
        assert!(all_a.iter().all(|mr| mr.target_repo_id == target_a), "must never include target_b's MR");
    }

    #[tokio::test]
    async fn create_with_stacked_on_mr_id_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let parent = repo.create(Uuid::new_v4(), target, "main", source, "feature-a", "A", "d", "alice", false, None).await.unwrap();

        let child = repo.create(Uuid::new_v4(), source, "feature-a", source, "feature-b", "B", "d", "alice", false, Some(parent.id)).await.unwrap();
        assert_eq!(child.stacked_on_mr_id, Some(parent.id));

        let fetched = repo.get(child.id).await.unwrap();
        assert_eq!(fetched.stacked_on_mr_id, Some(parent.id));
        assert_eq!(parent.stacked_on_mr_id, None, "the parent itself was created unstacked");
    }

    #[tokio::test]
    async fn create_rejects_a_nonexistent_stacked_on_mr_id() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);

        let err = repo.create(Uuid::new_v4(), target, "main", source, "feature", "T", "d", "alice", false, Some(Uuid::new_v4())).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "a nonexistent stacked_on_mr_id should fail on the real FK, got {err:?}");
    }

    #[tokio::test]
    async fn list_children_returns_every_status_newest_first_and_is_empty_for_an_unstacked_mr() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let parent = repo.create(Uuid::new_v4(), target, "main", source, "feature-a", "A", "d", "alice", false, None).await.unwrap();

        assert_eq!(repo.list_children(parent.id).await.unwrap(), vec![], "an unstacked MR has no children");

        let child1 = repo.create(Uuid::new_v4(), source, "feature-a", source, "feature-b", "B", "d", "alice", false, Some(parent.id)).await.unwrap();
        let child2 = repo.create(Uuid::new_v4(), source, "feature-a", source, "feature-c", "C", "d", "alice", false, Some(parent.id)).await.unwrap();
        repo.close(child1.id).await.unwrap();

        let children = repo.list_children(parent.id).await.unwrap();
        assert_eq!(children.iter().map(|c| c.id).collect::<Vec<_>>(), vec![child2.id, child1.id], "newest first, regardless of status");
    }

    #[tokio::test]
    async fn retarget_stacked_children_only_touches_open_children_and_returns_the_new_rows() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let parent = repo.create(Uuid::new_v4(), target, "main", source, "feature-a", "A", "d", "alice", false, None).await.unwrap();
        let open_child = repo.create(Uuid::new_v4(), source, "feature-a", source, "feature-b", "B", "d", "alice", false, Some(parent.id)).await.unwrap();
        let closed_child = repo.create(Uuid::new_v4(), source, "feature-a", source, "feature-c", "C", "d", "alice", false, Some(parent.id)).await.unwrap();
        repo.close(closed_child.id).await.unwrap();

        let retargeted = repo.retarget_stacked_children(parent.id, target, "main").await.unwrap();
        assert_eq!(retargeted.iter().map(|c| c.id).collect::<Vec<_>>(), vec![open_child.id], "only the still-open child should move");
        assert_eq!(retargeted[0].target_repo_id, target);
        assert_eq!(retargeted[0].target_branch, "main");

        let closed_after = repo.get(closed_child.id).await.unwrap();
        assert_eq!(closed_after.target_repo_id, source, "a closed child must never be retargeted");
        assert_eq!(closed_after.target_branch, "feature-a");
    }

    #[tokio::test]
    async fn retargeting_an_mr_with_no_open_children_is_an_empty_ok_not_an_error() {
        let pool = test_support::ephemeral_db_pool().await;
        let (target, source) = make_two_repos(&pool).await;
        let repo = PostgresMergeRequestRepository::new(pool);
        let parent = repo.create(Uuid::new_v4(), target, "main", source, "feature-a", "A", "d", "alice", false, None).await.unwrap();

        assert_eq!(repo.retarget_stacked_children(parent.id, target, "main").await.unwrap(), vec![]);
    }
}
