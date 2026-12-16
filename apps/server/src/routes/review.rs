//! Merge requests, comments, check runs, task references and webhooks.

use crate::*;
use axum::routing::{get, post};
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        // P1-14: webhook admin CRUD + delivery log (`webhooks.rs`).
        .route(
            "/repos/{id}/webhooks",
            get(webhooks::list_webhooks).post(webhooks::create_webhook),
        )
        .route(
            "/repos/{id}/webhooks/{webhook_id}",
            axum::routing::delete(webhooks::delete_webhook).patch(webhooks::patch_webhook),
        )
        // NF-13: secret rotation and redelivery (`webhooks.rs`).
        .route("/repos/{id}/webhooks/{webhook_id}/rotate-secret", post(webhooks::rotate_webhook_secret))
        .route("/repos/{id}/webhooks/{webhook_id}/deliveries", get(webhooks::list_deliveries))
        .route(
            "/repos/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver",
            post(webhooks::redeliver_delivery),
        )
        // P2-4: Merge Request lifecycle (`merge_requests.rs`).
        .route(
            "/repos/{id}/merge-requests",
            get(merge_requests::list_merge_requests).post(merge_requests::create_merge_request),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}",
            get(merge_requests::get_merge_request).patch(merge_requests::update_merge_request),
        )
        .route("/repos/{id}/merge-requests/{mr_id}/close", post(merge_requests::close_merge_request))
        .route("/repos/{id}/merge-requests/{mr_id}/reopen", post(merge_requests::reopen_merge_request))
        .route("/repos/{id}/merge-requests/{mr_id}/mark-ready", post(merge_requests::mark_ready))
        .route("/repos/{id}/merge-requests/{mr_id}/rerun-verification", post(merge_requests::rerun_verification))
        // CAG Stage B (REQ-CAG-010): the registered server-side live fixture verifier.
        // No body, no SHA: the acceptance MR's own source branch is the only coordinate.
        .route(
            "/repos/{id}/merge-requests/{mr_id}/verify-live-fixture",
            post(cag_live_verifier::verify_live_fixture),
        )
        .route("/repos/{id}/merge-requests/{mr_id}/merge", post(merge_requests::merge_merge_request))
        // P2-5: reviews + CODEOWNERS routing (`merge_requests.rs`).
        .route(
            "/repos/{id}/merge-requests/{mr_id}/reviews",
            get(merge_requests::list_reviews).post(merge_requests::submit_review),
        )
        .route("/repos/{id}/merge-requests/{mr_id}/codeowners", get(merge_requests::get_codeowners_for_mr))
        // Backlog item 4: requested reviewers, distinct from the actual
        // reviews above (`merge_requests.rs`'s own module section doc).
        .route(
            "/repos/{id}/merge-requests/{mr_id}/requested-reviewers",
            get(merge_requests::list_requested_reviewers).post(merge_requests::add_requested_reviewer),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}/requested-reviewers/{subject}",
            axum::routing::delete(merge_requests::remove_requested_reviewer),
        )
        // UI-4a: real diff content for an MR (`merge_requests::get_mr_diff`).
        .route("/repos/{id}/merge-requests/{mr_id}/diff", get(merge_requests::get_mr_diff))
        .route("/repos/{id}/merge-requests/{mr_id}/diff-file", get(merge_requests::get_mr_diff_file))
        // UI-4d: the actual commit range an MR would add (`merge_requests::get_mr_commits`).
        .route("/repos/{id}/merge-requests/{mr_id}/commits", get(merge_requests::get_mr_commits))
        // UI-4f: every comment across the MR's own commit range, not just the current tip
        // (`merge_requests::get_mr_comments`), plus (task 4.1) posting a comment on the MR itself.
        .route(
            "/repos/{id}/merge-requests/{mr_id}/comments",
            get(merge_requests::get_mr_comments).post(merge_requests::create_mr_comment),
        )
        // P2-8: inbound Check Run API (`check_runs.rs`).
        .route(
            "/repos/{id}/commits/{sha}/check-runs",
            get(check_runs::list_check_runs).post(check_runs::report_check_run).patch(check_runs::report_check_run),
        )
        // evidence-graph 3.1: what the platform holds as evidence for a repository (`evidence_api.rs`).
        .route("/repos/{id}/evidence", get(evidence_api::list_evidence))
        // P2-7: commit comments (`commit_comments.rs`) + task-reference
        // patterns and their per-commit matches (`task_references.rs`).
        .route(
            "/repos/{id}/commits/{sha}/comments",
            get(commit_comments::list_comments).post(commit_comments::create_comment),
        )
        // `review-work-items` task 2.2: one discussion's own next page of
        // replies, by its root comment's id -- shared by both the
        // commit-anchored and MR-anchored comment shapes, since a reply
        // tree looks up its root by comment id, not by sha or mr_id.
        .route("/repos/{id}/comments/{comment_id}/replies", get(commit_comments::list_replies))
        .route("/repos/{id}/comments/{comment_id}/review-task/transition", post(commit_comments::transition_review_task))
        .route("/repos/{id}/comments/{comment_id}/review-task/history", get(commit_comments::list_review_task_history))
        .route("/repos/{id}/commits/{sha}/task-references", get(task_references::list_references))
        .route("/repos/{id}/task-references", get(task_references::search_by_reference_text))
        .route("/repos/{id}/commits/{sha}/rationale", get(rationale::get_rationale))
        .route(
            "/orgs/{id}/task-reference-patterns",
            get(task_references::list_patterns).post(task_references::create_pattern),
        )
        .route("/orgs/{id}/task-reference-patterns/{pattern_id}", axum::routing::delete(task_references::delete_pattern))
}
