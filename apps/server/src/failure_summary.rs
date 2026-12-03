//! Failure Summary Poster (P2-10, `P2-T7`, `ARCHITECTURE.md` §4.2a) —
//! "on `conclusion=failure`, drafts a PR/commit comment from
//! `details_json`." Posts through P2-7's own commit-comment surface
//! (`crates/metadata::commit_comment`) — no new discussion-thread
//! mechanism needed, since a check run is already keyed by `(repo_id,
//! sha)`, exactly what a commit comment is anchored to.
//!
//! **Pure draft, impure post — the same split every other module in
//! this crate uses.** [`draft_failure_summary`] takes a [`CheckRun`] and
//! returns a `String`, no I/O, so its output is snapshot-testable
//! without a database. `apps/server::check_runs::report_check_run` is
//! the only caller of [`post_failure_summary`], and posting is
//! deliberately best-effort: a failed auto-comment must never turn an
//! otherwise-successful check-run report into a `500` — the check
//! itself is already durably recorded by the time this runs.
//!
//! **No dedup against a prior failure on the same `(repo_id, sha,
//! context)`.** Each completed/failed report drafts and posts its own
//! comment — matching this task's own scope (draft + post from a given
//! `details_json` shape), not a decision that re-reporting the same
//! failure (a CI retry, a redelivered webhook) should suppress the
//! comment. A real multi-comment thread on a flaky, repeatedly-failing
//! check is a legitimate signal, not noise this task's DoD asks to
//! filter.

use crate::state::AppState;
use common::{Oid, RepoId};
use metadata::{CheckRun, CommentTarget};
use uuid::Uuid;

/// The synthetic `commit_comment.author_subject` for every auto-posted
/// summary — the check's own `context` (e.g. `"jenkins/build"`), so a
/// reader can tell which CI job posted it without parsing the body, the
/// same identity a human would look for on a real GitHub Checks comment.
fn author_subject(check: &CheckRun) -> String {
    format!("{} (auto)", check.context)
}

/// Pure — no I/O, no `AppState`. `details_json.summary` (a string field,
/// the same shape `ARCHITECTURE.md` §4.2a's own sequence diagrams show a
/// real CI system populating) becomes the comment's lead line when
/// present; annotations and `target_url` are appended when the check
/// carried them. Every section is optional except the header, so a
/// minimal failure report (no `details_json`, no annotations, no
/// `target_url`) still drafts a short, honest comment instead of an
/// empty one.
pub fn draft_failure_summary(check: &CheckRun) -> String {
    let mut body = format!("**{}** failed", check.context);

    if let Some(summary) = check.details.get("summary").and_then(|v| v.as_str()) {
        body.push_str("\n\n");
        body.push_str(summary);
    }

    if !check.annotations.is_empty() {
        body.push_str("\n\n");
        for a in &check.annotations {
            body.push_str(&format!("- `{}:{}`: {}\n", a.file_path, a.line, a.message));
        }
        // The loop above leaves one trailing newline; trim it so the
        // comment doesn't end in blank space.
        body = body.trim_end().to_string();
    }

    if let Some(url) = &check.target_url {
        body.push_str("\n\n[View details](");
        body.push_str(url);
        body.push(')');
    }

    body
}

/// Best-effort: drafts and posts a failure-summary comment for a
/// completed, failed check run. Every failure past the draft itself
/// (the comment repository call) is logged and swallowed — never
/// propagated to the caller, per this module's own doc.
pub async fn post_failure_summary(state: &AppState, repo_id: RepoId, sha: &Oid, check: &CheckRun) {
    let body = draft_failure_summary(check);
    // No real caller identity to attribute this to -- an auto-posted
    // summary isn't a human or agent action at all, so `None` here is
    // the honest answer, not a gap (`author_subject(check)`'s own
    // synthetic string was never a real principal either).
    if let Err(e) =
        state.commit_comments.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(sha), &author_subject(check), &body, None, None, None, None, None, None, None).await
    {
        tracing::warn!(error = %e, repo_id = %repo_id, sha = %sha, context = %check.context, "failed to auto-post a failure summary comment");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use chrono::Utc;
    use metadata::{Annotation, CheckConclusion, CheckStatus};

    fn base_check() -> CheckRun {
        CheckRun {
            id: Uuid::new_v4(),
            repo_id: RepoId::generate(),
            sha: Oid::new("a".repeat(40)).unwrap(),
            context: "jenkins/build".to_string(),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Failure),
            details: serde_json::json!({}),
            target_url: None,
            annotations: vec![],
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn a_minimal_failure_drafts_just_the_header() {
        let check = base_check();
        assert_eq!(draft_failure_summary(&check), "**jenkins/build** failed");
    }

    #[test]
    fn a_details_json_summary_becomes_the_lead_line() {
        let mut check = base_check();
        check.details = serde_json::json!({"summary": "1 test failed"});
        assert_eq!(draft_failure_summary(&check), "**jenkins/build** failed\n\n1 test failed");
    }

    #[test]
    fn annotations_are_rendered_as_a_file_line_list() {
        let mut check = base_check();
        check.annotations = vec![
            Annotation { file_path: "src/main.rs".to_string(), line: 42, message: "unused variable".to_string() },
            Annotation { file_path: "src/lib.rs".to_string(), line: 7, message: "missing semicolon".to_string() },
        ];
        assert_eq!(
            draft_failure_summary(&check),
            "**jenkins/build** failed\n\n- `src/main.rs:42`: unused variable\n- `src/lib.rs:7`: missing semicolon"
        );
    }

    #[test]
    fn a_target_url_is_appended_as_a_markdown_link() {
        let mut check = base_check();
        check.target_url = Some("https://ci.example.com/build/1".to_string());
        assert_eq!(draft_failure_summary(&check), "**jenkins/build** failed\n\n[View details](https://ci.example.com/build/1)");
    }

    /// The full shape `ARCHITECTURE.md` §4.2a's own words describe --
    /// "test report summary, coverage delta, a log URL" plus
    /// annotations -- as one snapshot, not just the individual pieces.
    #[test]
    fn a_full_failure_report_drafts_the_complete_snapshot() {
        let mut check = base_check();
        check.details = serde_json::json!({"summary": "2 tests failed, coverage dropped 3%"});
        check.annotations = vec![Annotation { file_path: "src/main.rs".to_string(), line: 42, message: "unused variable".to_string() }];
        check.target_url = Some("https://ci.example.com/build/42".to_string());
        assert_eq!(
            draft_failure_summary(&check),
            "**jenkins/build** failed\n\n\
             2 tests failed, coverage dropped 3%\n\n\
             - `src/main.rs:42`: unused variable\n\n\
             [View details](https://ci.example.com/build/42)"
        );
    }

    #[test]
    fn a_details_json_with_no_summary_field_is_silently_skipped_not_a_panic() {
        let mut check = base_check();
        check.details = serde_json::json!({"coverage": 0.87});
        assert_eq!(draft_failure_summary(&check), "**jenkins/build** failed");
    }

    #[test]
    fn author_subject_names_the_reporting_context() {
        let check = base_check();
        assert_eq!(author_subject(&check), "jenkins/build (auto)");
    }
}
