//! Repositories and their content: listing, browse, history, branches, protection, releases, mirrors, search and code index.

use crate::*;
use axum::Router;
use axum::routing::{get, post};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        // UI-1a: repo listing + content browse (`repos::list_repos`, `browse.rs`).
        .route("/repos", get(repos::list_repos).post(repos::create_repo))
        // NF-33: import via mirror-then-detach (`repos::import_repo`) --
        // a real static route, not `/repos/{id}`-shaped, so it needs its
        // own registration rather than fitting under an existing one.
        .route("/repos/import", post(repos::import_repo))
        // NF-9/NF-9b: visibility + archive state (`repos::patch_repo`).
        // NF-37: real deletion, refuse-rather-than-corrupt (`repos::delete_repo`).
        .route(
            "/repos/{id}",
            get(repos::get_repo)
                .patch(repos::patch_repo)
                .delete(repos::delete_repo),
        )
        .route("/repos/{id}/fork", post(repos::fork_repo))
        .route("/repos/{id}/tree", get(browse::get_tree))
        .route("/repos/{id}/blob", get(browse::get_blob))
        .route("/repos/{id}/blob/raw", get(browse::get_blob_raw))
        // UI-2a: commit history, ref listing, blame (`history.rs`).
        .route("/repos/{id}/commits", get(history::get_commits))
        .route("/repos/{id}/refs", get(history::get_refs))
        .route("/repos/{id}/blame", get(history::get_blame))
        // Backlog item 10 (tasks/impove_05_09.md): branch/commit network graph.
        .route("/repos/{id}/commit-graph", get(history::get_commit_graph))
        // UI-2d: a single commit's own real diff (`history::get_commit_diff`).
        .route(
            "/repos/{id}/commits/{sha}/diff",
            get(history::get_commit_diff),
        )
        // P1-7: branch protection admin API (`branch_protection.rs`).
        .route(
            "/repos/{id}/branch-protection",
            get(branch_protection::list_rules).post(branch_protection::create_rule),
        )
        .route(
            "/repos/{id}/branch-protection/{rule_id}",
            axum::routing::delete(branch_protection::delete_rule),
        )
        // Backlog item 3: repo-scoped default-reviewer list
        // (`default_reviewers.rs`).
        .route(
            "/repos/{id}/default-reviewers",
            get(default_reviewers::list_default_reviewers)
                .post(default_reviewers::add_default_reviewer),
        )
        .route(
            "/repos/{id}/default-reviewers/{subject}",
            axum::routing::delete(default_reviewers::remove_default_reviewer),
        )
        // managed-mr-ai-review 2.2: the repo-level AI review rule (read to see it, admin to change).
        .route(
            "/repos/{id}/ai-review-rule",
            get(ai_review_admin::get_ai_review_rule).put(ai_review_admin::put_ai_review_rule),
        )
        .route(
            "/repos/{id}/ai-review-processes",
            get(ai_review_admin::get_ai_review_processes)
                .put(ai_review_admin::put_ai_review_process),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}/ai-review-runs",
            get(ai_review_admin::get_mr_ai_review_process).post(ai_review_admin::rerun_ai_review),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}/ai-review-stage-retries",
            post(ai_review_admin::retry_mr_ai_review_stage),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}/ai-review-findings/{comment_id}/confirm",
            post(ai_review_admin::confirm_ai_review_finding),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}/ai-review-dry-runs",
            post(ai_review_admin::dry_run_ai_review),
        )
        .route(
            "/repos/{id}/ai-review-dry-runs/{run_id}",
            get(ai_review_admin::get_ai_review_dry_run),
        )
        // Backlog item 6: org-level branch-protection defaults, inherited
        // down the org tree unless a repository declares its own rule for
        // the identical pattern (`branch_protection.rs`'s own module doc).
        .route(
            "/orgs/{id}/branch-protection-defaults",
            get(branch_protection::list_org_defaults).post(branch_protection::create_org_default),
        )
        .route(
            "/orgs/{id}/branch-protection-defaults/{rule_id}",
            axum::routing::delete(branch_protection::delete_org_default),
        )
        // NF-16: branch management (`branches.rs`) -- create/delete route
        // through the exact same `branch_protection::evaluate_ref_updates`
        // (NF-14) a real `git push` does.
        .route(
            "/repos/{id}/branches",
            get(branches::list_branches).post(branches::create_branch),
        )
        .route(
            "/repos/{id}/branches/{name}",
            axum::routing::delete(branches::delete_branch),
        )
        // Backlog item 8: tag creation (`releases.rs`), reusing
        // `create_branch`'s own ref-update pattern against `refs/tags/*`.
        .route("/repos/{id}/tags", post(releases::create_tag))
        // Backlog item 8: releases + artifact attachment (`releases.rs`).
        .route(
            "/repos/{id}/releases",
            get(releases::list_releases).post(releases::create_release),
        )
        .route(
            "/repos/{id}/releases/{release_id}",
            get(releases::get_release)
                .patch(releases::patch_release)
                .delete(releases::delete_release),
        )
        .route(
            "/repos/{id}/releases/{release_id}/assets",
            post(releases::create_asset),
        )
        .route(
            "/repos/{id}/releases/{release_id}/assets/{asset_id}/verify",
            post(releases::verify_asset),
        )
        .route(
            "/repos/{id}/releases/{release_id}/assets/{asset_id}/download",
            get(releases::download_asset),
        )
        .route(
            "/repos/{id}/releases/{release_id}/assets/{asset_id}",
            axum::routing::delete(releases::delete_asset),
        )
        // P3-7: pull-mirror config admin API (`mirrors.rs`).
        // Backlog item 2: the "about this repository" sidebar API.
        .route("/repos/{id}/stats", get(repo_stats::get_repo_stats))
        .route(
            "/repos/{id}/star",
            post(repo_stats::star_repo).delete(repo_stats::unstar_repo),
        )
        .route(
            "/repos/{id}/mirrors",
            get(mirrors::list_mirrors).post(mirrors::create_mirror),
        )
        .route(
            "/repos/{id}/mirrors/{mirror_id}/syncs",
            get(mirrors::list_syncs),
        )
        .route(
            "/repos/{id}/mirrors/{mirror_id}/sync",
            post(mirrors::manual_sync),
        )
        // NF-33: "detach" -- see `mirrors::delete_mirror`'s own doc.
        .route(
            "/repos/{id}/mirrors/{mirror_id}",
            axum::routing::delete(mirrors::delete_mirror),
        )
        // NF-39: GitLab issue/MR/comment metadata import (`gitlab_import.rs`)
        // -- deliberately its own route, not folded into `/repos/import`
        // (NF-33): an unrelated data source (GitLab's REST API, not a git
        // remote), see that module's own doc.
        .route(
            "/repos/{id}/import/gitlab-metadata",
            post(gitlab_import::import_gitlab_metadata),
        )
        // Phase 8, 8d-3: inbound SCIP-index upload (`code_index.rs`) --
        // own `DefaultBodyLimit` override, same "not the git route's
        // inherited 512 MiB, its own much smaller one" reasoning that
        // route's own comment already documents, scoped to just this
        // method router via `MethodRouter::route_layer`, not the whole
        // outer `Router`.
        .route(
            "/repos/{id}/commits/{sha}/code-index",
            post(code_index::upload_code_index).route_layer(axum::extract::DefaultBodyLimit::max(
                code_index::MAX_COMPRESSED_BODY_BYTES,
            )),
        )
        // P3-5: commit search (`search_api.rs`).
        .route("/search/commits", get(search_api::search_commits))
        // NF-35: file-content search, `search_commits`'s sibling (`search_api.rs`).
        .route("/search/code", get(search_api::search_code))
}
