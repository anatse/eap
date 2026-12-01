//! `managed-mr-ai-review` task 2.1 (REQ-CR-015, D4): publishing the one summary of a review.
//!
//! The gate is read again from the live merge request at publish time, never from the snapshot
//! that started the run: the merge request must still be open, its title must still carry the
//! marker, and its source branch must still be at the reviewed head. Anything else cancels the run
//! and publishes nothing. A successful summary is durable and idempotent -- a retry finds the row
//! and posts no second comment -- and the previous generation is marked stale exactly once, with a
//! reply that tells its discussion about the replacement.

use crate::ai_review_findings::{FindingSeverity, ValidatedFinding};
use crate::ai_review_trigger::title_carries_marker;
use crate::merge_requests::resolve_branch_tip;
use common::{Error, RepoId};
use git::GitBackend;
use metadata::{
    AiReviewRuleRepository, AiReviewRun, AiReviewRunState, AiReviewSummary, AiReviewSummaryRepository, CommentAttribution, CommentTarget, CommitCommentRepository, MergeRequestRepository,
    MergeRequestStatus, ReplyTo, ReviewAuthorKind,
};
use uuid::Uuid;

/// Only these findings are published in the default summary; inline comments and minor/info items
/// are a later, separately enabled surface (D4).
const PUBLISHED_SEVERITIES: [FindingSeverity; 2] = [FindingSeverity::Major, FindingSeverity::Critical];

pub(crate) struct AiReviewPublishDeps<'a> {
    pub runs: &'a dyn AiReviewRuleRepository,
    pub merge_requests: &'a dyn MergeRequestRepository,
    pub git_backend: &'a dyn GitBackend,
    pub comments: &'a dyn CommitCommentRepository,
    pub summaries: &'a dyn AiReviewSummaryRepository,
}

#[derive(Debug)]
pub(crate) enum AiReviewPublishOutcome {
    Published(AiReviewSummary),
    Refused { reason: String },
}

/// Publishes (or, on a retry, returns) the summary of one run. Every refusal leaves a comment-free
/// merge request and a cancelled run.
pub(crate) async fn publish_review(deps: &AiReviewPublishDeps<'_>, run_id: Uuid, author_subject: &str, findings: &[ValidatedFinding]) -> Result<AiReviewPublishOutcome, Error> {
    let run = deps.runs.get_run(run_id).await?.ok_or_else(|| Error::NotFound(format!("AI review run {run_id} is not available")))?;
    if matches!(run.state, AiReviewRunState::Cancelled | AiReviewRunState::Stale) {
        return Ok(AiReviewPublishOutcome::Refused { reason: "the run was already cancelled".to_owned() });
    }
    let mr = deps.merge_requests.get(run.mr_id).await?;
    if mr.target_repo_id != run.repo_id {
        return Ok(AiReviewPublishOutcome::Refused { reason: "the run's merge request belongs to another repository".to_owned() });
    }
    if mr.status != MergeRequestStatus::Open {
        return refuse(deps, &run, "the merge request is not open").await;
    }
    if !title_carries_marker(&mr.title) {
        return refuse(deps, &run, "the merge request title no longer carries the AI Review marker").await;
    }
    let head = resolve_branch_tip(deps.git_backend, mr.source_repo_id, &mr.source_branch).await?;
    if head.as_str() != run.head_sha {
        return refuse(deps, &run, "the merge request head moved since the review started").await;
    }
    if let Some(existing) = deps.summaries.get(run.repo_id, run.mr_id, &run.head_sha, run.generation).await? {
        return Ok(AiReviewPublishOutcome::Published(existing));
    }

    let body = render_summary(&run, findings);
    let comment = deps
        .comments
        .create_comment(
            Uuid::new_v4(),
            run.repo_id,
            CommentTarget::MergeRequest(run.mr_id),
            author_subject,
            &body,
            None,
            None,
            None,
            None,
            None,
            Some(CommentAttribution { author_kind: ReviewAuthorKind::Agent, grant_id: None, grant_name: None, agent_run_id: None }),
            None,
        )
        .await?;
    let summary = deps
        .summaries
        .record(&AiReviewSummary {
            repo_id: run.repo_id,
            mr_id: run.mr_id,
            head_sha: run.head_sha.clone(),
            generation: run.generation,
            comment_id: comment.id,
            body,
            created_at: comment.created_at,
            stale_at: None,
            stale_reply_comment_id: None,
        })
        .await?;
    // A concurrent publish that won the insert already marked the previous summaries stale; this
    // caller must not repeat the reply.
    if summary.comment_id == comment.id {
        for (old_head, old_generation, old_comment) in deps.summaries.mark_stale_except(run.repo_id, run.mr_id, &run.head_sha, run.generation).await? {
            let reply_body = format!(
                "This AI review was superseded by generation {} of `{}`.",
                run.generation,
                short_sha(&run.head_sha)
            );
            let reply = deps
                .comments
                .create_comment(
                    Uuid::new_v4(),
                    run.repo_id,
                    CommentTarget::MergeRequest(run.mr_id),
                    author_subject,
                    &reply_body,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(CommentAttribution { author_kind: ReviewAuthorKind::Agent, grant_id: None, grant_name: None, agent_run_id: None }),
                    Some(ReplyTo { parent_id: old_comment, root_id: old_comment }),
                )
                .await?;
            deps.summaries.set_stale_reply(run.repo_id, run.mr_id, &old_head, old_generation, reply.id).await?;
        }
    }
    deps.runs.set_run_state(run.id, None, AiReviewRunState::Published).await?;
    Ok(AiReviewPublishOutcome::Published(summary))
}

async fn refuse(deps: &AiReviewPublishDeps<'_>, run: &AiReviewRun, reason: &str) -> Result<AiReviewPublishOutcome, Error> {
    deps.runs.set_run_state(run.id, None, AiReviewRunState::Cancelled).await?;
    Ok(AiReviewPublishOutcome::Refused { reason: reason.to_owned() })
}

/// The default summary: one comment, major/critical only, every item carrying its anchor and the
/// reviewer positions that found it.
pub(crate) fn render_summary(run: &AiReviewRun, findings: &[ValidatedFinding]) -> String {
    let selected: Vec<&ValidatedFinding> = findings.iter().filter(|finding| PUBLISHED_SEVERITIES.contains(&finding.severity)).collect();
    let mut body = format!("## AI review — generation {}, `{}`\n\n", run.generation, short_sha(&run.head_sha));
    if selected.is_empty() {
        body.push_str("No major or critical findings.\n");
        return body;
    }
    body.push_str(&format!("{} finding(s) need attention:\n\n", selected.len()));
    for finding in selected {
        let anchor = match finding.line {
            Some(line) => format!("{}:{}", finding.file, line),
            None => format!("{} (file level)", finding.file),
        };
        body.push_str(&format!("- **{}** {} — {}\n", finding.severity.as_str(), finding.title, anchor));
        if !finding.reason.is_empty() {
            body.push_str(&format!("  {}\n", finding.reason));
        }
        let provenance = finding.provenance.iter().map(|position| position.to_string()).collect::<Vec<_>>().join(", ");
        body.push_str(&format!("  reviewers: {provenance}; category: {}\n", finding.category.as_str()));
    }
    body
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_review_findings::FindingCategory;
    use metadata::{AiReviewRuleRepository, PostgresAiReviewRuleRepository, PostgresAiReviewSummaryRepository};
    use common::Oid;

    struct Fixture {
        state: crate::AppState,
        pool: sqlx::PgPool,
        repo: RepoId,
        mr: Uuid,
        head: String,
        _root: tempfile::TempDir,
    }

    async fn fixture(marker: &str) -> Fixture {
        let repo_root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo, disk) = crate::tests::create_test_repo(&state, &format!("publish-{}", Uuid::new_v4().simple())).await;
        crate::tests::seed_bare_repo(&disk).await;
        let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo, "main").await.unwrap();
        let tree = state
            .git_backend
            .write_tree_with_files(repo, main.clone(), &[git::FileOp::Write { path: "a.rs".to_owned(), mode: git::FileMode::Regular, content: b"work\n".to_vec() }])
            .await
            .unwrap();
        let head = state
            .git_backend
            .create_commit(repo, tree, std::slice::from_ref(&main), git::Signature { name: "T".to_owned(), email: "t@example.invalid".to_owned() }, "work")
            .await
            .unwrap();
        state.git_backend.update_ref(repo, "refs/heads/feature", Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
        let mr = Uuid::new_v4();
        state.merge_requests.create(mr, repo, "main", repo, "feature", marker, "", "alice", false, None).await.unwrap();
        Fixture { state, pool, repo, mr, head: head.to_string(), _root: repo_root }
    }

    impl Fixture {
        async fn run(&self, generation: i64) -> AiReviewRun {
            PostgresAiReviewRuleRepository::new(self.pool.clone())
                .enqueue_run(Uuid::new_v4(), self.repo, self.mr, &self.head, generation)
                .await
                .unwrap()
                .expect("a fresh identity enqueues one run")
        }

        async fn publish(&self, run: &AiReviewRun, findings: &[ValidatedFinding]) -> AiReviewPublishOutcome {
            let runs = PostgresAiReviewRuleRepository::new(self.pool.clone());
            let summaries = PostgresAiReviewSummaryRepository::new(self.pool.clone());
            let deps = AiReviewPublishDeps {
                runs: &runs,
                merge_requests: self.state.merge_requests.as_ref(),
                git_backend: self.state.git_backend.as_ref(),
                comments: self.state.commit_comments.as_ref(),
                summaries: &summaries,
            };
            publish_review(&deps, run.id, "ai-review", findings).await.unwrap()
        }

        async fn comments(&self) -> Vec<metadata::CommitComment> {
            self.state.commit_comments.list_comments_for_mr(self.mr).await.unwrap()
        }

    }

    fn finding(severity: FindingSeverity, title: &str, line: Option<u32>) -> ValidatedFinding {
        ValidatedFinding {
            category: FindingCategory::Correctness,
            severity,
            file: "a.rs".to_owned(),
            line,
            title: title.to_owned(),
            reason: "why".to_owned(),
            provenance: vec![1],
        }
    }

    #[tokio::test]
    async fn the_summary_is_one_comment_and_a_retry_posts_no_second() {
        let fixture = fixture("AI Review").await;
        PostgresAiReviewRuleRepository::new(fixture.pool.clone()).observe_title(fixture.repo, fixture.mr, true).await.unwrap();
        let run = fixture.run(1).await;
        let findings = [finding(FindingSeverity::Critical, "A real problem", Some(5)), finding(FindingSeverity::Minor, "Style only", Some(6))];

        let published = fixture.publish(&run, &findings).await;
        let summary = match published {
            AiReviewPublishOutcome::Published(summary) => summary,
            other => panic!("expected a published summary, got {other:?}"),
        };
        let comments = fixture.comments().await;
        assert_eq!(comments.len(), 1, "one summary comment, no inline comments: {comments:?}");
        assert_eq!(comments[0].id, summary.comment_id);
        assert!(comments[0].body.contains("A real problem"));
        assert!(!comments[0].body.contains("Style only"), "minor findings are not in the default summary");
        assert_eq!(comments[0].author_kind, Some(ReviewAuthorKind::Agent));

        let again = fixture.publish(&run, &findings).await;
        assert!(matches!(again, AiReviewPublishOutcome::Published(_)));
        assert_eq!(fixture.comments().await.len(), 1, "a retry must not create a second comment");
        assert_eq!(PostgresAiReviewRuleRepository::new(fixture.pool.clone()).get_run(run.id).await.unwrap().unwrap().state, AiReviewRunState::Published);
    }

    #[tokio::test]
    async fn the_gate_reads_the_live_title_and_head_and_cancels_on_a_mismatch() {
        let no_marker = fixture("AI Review").await;
        PostgresAiReviewRuleRepository::new(no_marker.pool.clone()).observe_title(no_marker.repo, no_marker.mr, true).await.unwrap();
        let run = no_marker.run(1).await;
        no_marker.state.merge_requests.update_fields(no_marker.mr, Some("Plain title, no tag"), None).await.unwrap();
        assert!(matches!(no_marker.publish(&run, &[]).await, AiReviewPublishOutcome::Refused { .. }));
        assert!(no_marker.comments().await.is_empty(), "a marker that is gone publishes nothing");
        let state = PostgresAiReviewRuleRepository::new(no_marker.pool.clone()).get_run(run.id).await.unwrap().unwrap().state;
        assert_eq!(state, AiReviewRunState::Cancelled);

        let moved = fixture("AI Review").await;
        PostgresAiReviewRuleRepository::new(moved.pool.clone()).observe_title(moved.repo, moved.mr, true).await.unwrap();
        let run = moved.run(1).await;
        let tip = Oid::new(moved.head.clone()).unwrap();
        let tree = moved.state.git_backend.write_tree_with_files(moved.repo, tip.clone(), &[git::FileOp::Write { path: "b.rs".to_owned(), mode: git::FileMode::Regular, content: b"more\n".to_vec() }]).await.unwrap();
        let next = moved.state.git_backend.create_commit(moved.repo, tree, std::slice::from_ref(&tip), git::Signature { name: "T".to_owned(), email: "t@example.invalid".to_owned() }, "advance").await.unwrap();
        moved.state.git_backend.update_ref(moved.repo, "refs/heads/feature", tip, next).await.unwrap();
        assert!(matches!(moved.publish(&run, &[]).await, AiReviewPublishOutcome::Refused { .. }));
        assert!(moved.comments().await.is_empty());
    }

    #[tokio::test]
    async fn a_new_generation_marks_the_old_summary_stale_once_and_replies_once() {
        let fixture = fixture("AI Review").await;
        let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
        let summaries = PostgresAiReviewSummaryRepository::new(fixture.pool.clone());
        rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap();
        let first_run = fixture.run(1).await;
        let first = match fixture.publish(&first_run, &[finding(FindingSeverity::Major, "First", Some(4))]).await {
            AiReviewPublishOutcome::Published(summary) => summary,
            other => panic!("{other:?}"),
        };

        rules.observe_title(fixture.repo, fixture.mr, false).await.unwrap();
        let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
        assert_eq!(generation, 2);
        let second_run = fixture.run(generation).await;
        let second = match fixture.publish(&second_run, &[finding(FindingSeverity::Major, "Second", Some(4))]).await {
            AiReviewPublishOutcome::Published(summary) => summary,
            other => panic!("{other:?}"),
        };
        assert_ne!(first.comment_id, second.comment_id);
        let stale = summaries.get(fixture.repo, fixture.mr, &first_run.head_sha, first_run.generation).await.unwrap().unwrap();
        assert!(stale.stale_at.is_some(), "the old summary is marked stale");
        let stale_reply = stale.stale_reply_comment_id.expect("the old discussion gets one reply");
        let comments = fixture.comments().await;
        assert_eq!(comments.len(), 3, "old summary, its stale reply, new summary: {comments:?}");
        let reply = comments.iter().find(|comment| comment.id == stale_reply).unwrap();
        assert_eq!(reply.parent_id, Some(first.comment_id));
        assert!(reply.body.contains("generation 2"));

        let retry = fixture.publish(&second_run, &[finding(FindingSeverity::Major, "Second", Some(4))]).await;
        assert!(matches!(retry, AiReviewPublishOutcome::Published(_)));
        assert_eq!(fixture.comments().await.len(), 3, "a retry marks nothing stale twice and replies nowhere again");
    }
}
