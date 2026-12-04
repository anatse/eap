//! `managed-mr-ai-review` task 2.1 (REQ-CR-015, D4): publishing the one summary of a review.
//!
//! The gate is read again from the live merge request at publish time, never from the snapshot
//! that started the run: the merge request must still be open, its title must still carry the
//! marker, and its source branch must still be at the reviewed head. Anything else cancels the run
//! and publishes nothing. A successful summary is durable and idempotent -- a retry finds the row
//! and posts no second comment -- and the previous generation is marked stale exactly once, with a
//! reply that tells its discussion about the replacement.

use crate::ai_review_findings::{FindingSeverity, ValidatedFinding, normalize_title};
use crate::ai_review_trigger::title_carries_marker;
use crate::merge_requests::resolve_branch_tip;
use common::Error;
use git::GitBackend;
use metadata::{
    AgentTaskPriority, AgentTaskRepository, AiReviewFollowUpKey, AiReviewFollowUpRepository,
    AiReviewRuleRepository, AiReviewRun, AiReviewRunState, AiReviewSummary,
    AiReviewSummaryIdentity, AiReviewSummaryRepository, CommentAttribution, CommentTarget,
    CommitCommentRepository,
    MergeRequestRepository, MergeRequestStatus, ReplyTo, ReviewAuthorKind,
};
use uuid::Uuid;

/// Only these findings are published in the default summary; inline comments and minor/info items
/// are a later, separately enabled surface (D4).
const PUBLISHED_SEVERITIES: [FindingSeverity; 2] =
    [FindingSeverity::Major, FindingSeverity::Critical];

pub(crate) struct AiReviewPublishDeps<'a> {
    pub runs: &'a dyn AiReviewRuleRepository,
    pub merge_requests: &'a dyn MergeRequestRepository,
    pub git_backend: &'a dyn GitBackend,
    pub comments: &'a dyn CommitCommentRepository,
    pub summaries: &'a dyn AiReviewSummaryRepository,
    pub agent_tasks: &'a dyn AgentTaskRepository,
    pub follow_ups: &'a dyn AiReviewFollowUpRepository,
}

#[derive(Debug)]
pub(crate) enum AiReviewPublishOutcome {
    Published(AiReviewSummary),
    Refused { reason: String },
}

/// Publishes (or, on a retry, returns) the summary of one run. Every refusal leaves a comment-free
/// merge request and a cancelled run.
/// `follow_up_allowed` is the separate permission D4 requires for creating tasks; without it the
/// rule's own `follow_up_tasks` flag does nothing. Comments never need it.
pub(crate) async fn publish_review(
    deps: &AiReviewPublishDeps<'_>,
    run_id: Uuid,
    author_subject: &str,
    findings: &[ValidatedFinding],
    follow_up_allowed: bool,
) -> Result<AiReviewPublishOutcome, Error> {
    let run = deps
        .runs
        .get_run(run_id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("AI review run {run_id} is not available")))?;
    if matches!(
        run.state,
        AiReviewRunState::Cancelled | AiReviewRunState::Stale
    ) {
        return Ok(AiReviewPublishOutcome::Refused {
            reason: "the run was already cancelled".to_owned(),
        });
    }
    let mr = deps.merge_requests.get(run.mr_id).await?;
    if mr.target_repo_id != run.repo_id {
        return Ok(AiReviewPublishOutcome::Refused {
            reason: "the run's merge request belongs to another repository".to_owned(),
        });
    }
    if mr.status != MergeRequestStatus::Open {
        return refuse(deps, &run, "the merge request is not open").await;
    }
    if !title_carries_marker(&mr.title) {
        return refuse(
            deps,
            &run,
            "the merge request title no longer carries the AI Review marker",
        )
        .await;
    }
    let head = resolve_branch_tip(deps.git_backend, mr.source_repo_id, &mr.source_branch).await?;
    if head.as_str() != run.head_sha {
        return refuse(
            deps,
            &run,
            "the merge request head moved since the review started",
        )
        .await;
    }
    if let Some(existing) = deps
        .summaries
        .get(AiReviewSummaryIdentity {
            repo_id: run.repo_id,
            mr_id: run.mr_id,
            head_sha: &run.head_sha,
            base_sha: &run.base_sha,
            generation: run.generation,
            selected_tag: &run.selected_tag,
        })
        .await?
    {
        return Ok(AiReviewPublishOutcome::Published(existing));
    }

    let rule = deps.runs.get_rule(run.repo_id).await?;
    let follow_ups_enabled = follow_up_allowed
        && rule
            .as_ref()
            .is_some_and(|rule| rule.enabled && rule.follow_up_tasks);
    let mut tracked: Vec<(String, String, String, Uuid)> = Vec::new();
    if follow_ups_enabled {
        for finding in findings
            .iter()
            .filter(|finding| finding.severity == FindingSeverity::Critical)
        {
            let key = AiReviewFollowUpKey {
                repo_id: run.repo_id,
                mr_id: run.mr_id,
                file: finding.file.clone(),
                category: finding.category.as_str().to_owned(),
                normalized_title: normalize_title(&finding.title),
            };
            let task_id = deps.follow_ups.deterministic_task_id(&key).await?;
            if deps.agent_tasks.get(task_id).await.is_err() {
                let title = format!("AI review: {}", finding.title);
                let description = format!(
                    "Raised by the AI review of merge request {} (generation {}, `{}`).\n\n{}\n\n{}",
                    run.mr_id,
                    run.generation,
                    short_sha(&run.head_sha),
                    finding.reason,
                    finding
                        .line
                        .map(|line| format!("{}:{}", finding.file, line))
                        .unwrap_or_else(|| finding.file.clone())
                );
                deps.agent_tasks
                    .create(
                        task_id,
                        run.repo_id,
                        &title,
                        &description,
                        AgentTaskPriority::Normal,
                        author_subject,
                        None,
                        None,
                        &["ai-review".to_owned()],
                    )
                    .await?;
            }
            let task_id = deps.follow_ups.link(&key, task_id).await?;
            tracked.push((
                finding.file.clone(),
                finding.category.as_str().to_owned(),
                key.normalized_title,
                task_id,
            ));
        }
    }
    let body = render_summary(&run, findings, &tracked);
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
            Some(CommentAttribution {
                author_kind: ReviewAuthorKind::Agent,
                grant_id: None,
                grant_name: None,
                agent_run_id: None,
            }),
            None,
        )
        .await?;
    let summary = deps
        .summaries
        .record(&AiReviewSummary {
            repo_id: run.repo_id,
            mr_id: run.mr_id,
            head_sha: run.head_sha.clone(),
            base_sha: run.base_sha.clone(),
            generation: run.generation,
            selected_tag: run.selected_tag.clone(),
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
        for (old_head, old_base, old_generation, old_tag, old_comment) in deps
            .summaries
            .mark_stale_except(AiReviewSummaryIdentity {
                repo_id: run.repo_id,
                mr_id: run.mr_id,
                head_sha: &run.head_sha,
                base_sha: &run.base_sha,
                generation: run.generation,
                selected_tag: &run.selected_tag,
            })
            .await?
        {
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
                    Some(CommentAttribution {
                        author_kind: ReviewAuthorKind::Agent,
                        grant_id: None,
                        grant_name: None,
                        agent_run_id: None,
                    }),
                    Some(ReplyTo {
                        parent_id: old_comment,
                        root_id: old_comment,
                    }),
                )
                .await?;
            deps.summaries
                .set_stale_reply(
                    AiReviewSummaryIdentity {
                        repo_id: run.repo_id,
                        mr_id: run.mr_id,
                        head_sha: &old_head,
                        base_sha: &old_base,
                        generation: old_generation,
                        selected_tag: &old_tag,
                    },
                    reply.id,
                )
                .await?;
        }
    }
    Ok(AiReviewPublishOutcome::Published(summary))
}

async fn refuse(
    deps: &AiReviewPublishDeps<'_>,
    run: &AiReviewRun,
    reason: &str,
) -> Result<AiReviewPublishOutcome, Error> {
    deps.runs
        .set_run_state(run.id, None, AiReviewRunState::Cancelled)
        .await?;
    Ok(AiReviewPublishOutcome::Refused {
        reason: reason.to_owned(),
    })
}

/// The default summary: one comment, major/critical only, every item carrying its anchor and the
/// reviewer positions that found it.
pub(crate) fn render_summary(
    run: &AiReviewRun,
    findings: &[ValidatedFinding],
    tracked: &[(String, String, String, Uuid)],
) -> String {
    let selected: Vec<&ValidatedFinding> = findings
        .iter()
        .filter(|finding| PUBLISHED_SEVERITIES.contains(&finding.severity))
        .collect();
    let mut body = format!(
        "## AI review — generation {}, `{}`\n\n",
        run.generation,
        short_sha(&run.head_sha)
    );
    if selected.is_empty() {
        body.push_str("No major or critical findings.\n");
        return body;
    }
    body.push_str(&format!(
        "{} finding(s) need attention:\n\n",
        selected.len()
    ));
    for finding in selected {
        let anchor = match finding.line {
            Some(line) => format!("{}:{}", finding.file, line),
            None => format!("{} (file level)", finding.file),
        };
        body.push_str(&format!(
            "- **{}** {} — {}\n",
            finding.severity.as_str(),
            finding.title,
            anchor
        ));
        if !finding.reason.is_empty() {
            body.push_str(&format!("  {}\n", finding.reason));
        }
        let provenance = finding
            .provenance
            .iter()
            .map(|position| position.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!(
            "  reviewers: {provenance}; category: {}\n",
            finding.category.as_str()
        ));
        if let Some((_, _, _, task_id)) = tracked.iter().find(|(file, category, title, _)| {
            *file == finding.file
                && *category == finding.category.as_str()
                && *title == normalize_title(&finding.title)
        }) {
            body.push_str(&format!("  tracked as task `{task_id}`\n"));
        }
    }
    body
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::ai_review_findings::FindingCategory;
    use common::{Oid, RepoId};
    use metadata::{
        AiReviewRuleConfig, AiReviewRuleRepository, AiReviewSequenceMode, NewAiReviewReviewer,
        PostgresAiReviewFollowUpRepository, PostgresAiReviewRuleRepository,
        PostgresAiReviewSummaryRepository,
    };

    struct Fixture {
        state: crate::AppState,
        pool: sqlx::PgPool,
        repo: RepoId,
        mr: Uuid,
        head: String,
        _root: tempfile::TempDir,
    }

    async fn fixture(marker: &str) -> Fixture {
        let repo_root = tempfile::tempdir().expect("test operation succeeds");
        let state = crate::tests::test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo, disk) =
            crate::tests::create_test_repo(&state, &format!("publish-{}", Uuid::new_v4().simple()))
                .await;
        crate::tests::seed_bare_repo(&disk).await;
        let main =
            crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo, "main")
                .await
                .expect("test operation succeeds");
        let tree = state
            .git_backend
            .write_tree_with_files(
                repo,
                main.clone(),
                &[git::FileOp::Write {
                    path: "a.rs".to_owned(),
                    mode: git::FileMode::Regular,
                    content: b"work\n".to_vec(),
                }],
            )
            .await
            .expect("test operation succeeds");
        let head = state
            .git_backend
            .create_commit(
                repo,
                tree,
                std::slice::from_ref(&main),
                git::Signature {
                    name: "T".to_owned(),
                    email: "t@example.invalid".to_owned(),
                },
                "work",
            )
            .await
            .expect("test operation succeeds");
        state
            .git_backend
            .update_ref(
                repo,
                "refs/heads/feature",
                Oid::new("0".repeat(40)).expect("test operation succeeds"),
                head.clone(),
            )
            .await
            .expect("test operation succeeds");
        let mr = Uuid::new_v4();
        state
            .merge_requests
            .create(
                mr, repo, "main", repo, "feature", marker, "", "alice", false, None,
            )
            .await
            .expect("test operation succeeds");
        Fixture {
            state,
            pool,
            repo,
            mr,
            head: head.to_string(),
            _root: repo_root,
        }
    }

    impl Fixture {
        async fn run(&self, generation: i64) -> AiReviewRun {
            PostgresAiReviewRuleRepository::new(self.pool.clone())
                .enqueue_run(metadata::NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id: self.repo,
                    mr_id: self.mr,
                    head_sha: &self.head,
                    base_sha: "base",
                    selected_tag: "AI Review",
                    process_id: None,
                    process_version: None,
                    generation,
                })
                .await
                .expect("test operation succeeds")
                .expect("a fresh identity enqueues one run")
        }

        async fn publish(
            &self,
            run: &AiReviewRun,
            findings: &[ValidatedFinding],
        ) -> AiReviewPublishOutcome {
            self.publish_with(run, findings, false).await
        }

        async fn publish_with(
            &self,
            run: &AiReviewRun,
            findings: &[ValidatedFinding],
            follow_up_allowed: bool,
        ) -> AiReviewPublishOutcome {
            let runs = PostgresAiReviewRuleRepository::new(self.pool.clone());
            let summaries = PostgresAiReviewSummaryRepository::new(self.pool.clone());
            let follow_ups = PostgresAiReviewFollowUpRepository::new(self.pool.clone());
            let deps = AiReviewPublishDeps {
                runs: &runs,
                merge_requests: self.state.merge_requests.as_ref(),
                git_backend: self.state.git_backend.as_ref(),
                comments: self.state.commit_comments.as_ref(),
                summaries: &summaries,
                agent_tasks: self.state.agent_tasks.as_ref(),
                follow_ups: &follow_ups,
            };
            let outcome = publish_review(&deps, run.id, "ai-review", findings, follow_up_allowed)
                .await
                .expect("test operation succeeds");
            if matches!(outcome, AiReviewPublishOutcome::Published(_)) {
                runs.set_run_state(run.id, None, AiReviewRunState::Published)
                    .await
                    .expect("test operation succeeds");
            }
            outcome
        }

        async fn enabled_rule(&self) {
            PostgresAiReviewRuleRepository::new(self.pool.clone())
                .save_rule(
                    self.repo,
                    AiReviewRuleConfig {
                        enabled: true,
                        trigger_mode: metadata::AiReviewTriggerMode::Title,
                        sequence_mode: AiReviewSequenceMode::Sequential,
                        synthesizer_model: Some("synth".to_owned()),
                        token_budget: Some(10_000),
                        follow_up_tasks: true,
                        reviewers: vec![NewAiReviewReviewer {
                            model: "m".to_owned(),
                            focus: "f".to_owned(),
                            skills: vec![],
                        }],
                    },
                )
                .await
                .expect("test operation succeeds");
        }

        async fn follow_up_task_count(&self) -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND 'ai-review' = ANY(skill_tags)")
                .bind(self.repo.as_uuid())
                .fetch_one(&self.pool)
                .await
                .expect("test operation succeeds")
        }

        async fn comments(&self) -> Vec<metadata::CommitComment> {
            self.state
                .commit_comments
                .list_comments_for_mr(self.mr)
                .await
                .expect("test operation succeeds")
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

    fn published_summary(outcome: AiReviewPublishOutcome) -> Option<AiReviewSummary> {
        match outcome {
            AiReviewPublishOutcome::Published(summary) => Some(summary),
            AiReviewPublishOutcome::Refused { .. } => None,
        }
    }

    #[tokio::test]
    async fn the_summary_is_one_comment_and_a_retry_posts_no_second() {
        let fixture = fixture("AI Review").await;
        PostgresAiReviewRuleRepository::new(fixture.pool.clone())
            .observe_title(fixture.repo, fixture.mr, true)
            .await
            .expect("test operation succeeds");
        let run = fixture.run(1).await;
        let findings = [
            finding(FindingSeverity::Critical, "A real problem", Some(5)),
            finding(FindingSeverity::Minor, "Style only", Some(6)),
        ];

        let published = fixture.publish(&run, &findings).await;
        let summary = published_summary(published).expect("the current run publishes a summary");
        let comments = fixture.comments().await;
        assert_eq!(
            comments.len(),
            1,
            "one summary comment, no inline comments: {comments:?}"
        );
        let comment = comments.first().expect("the summary comment exists");
        assert_eq!(comment.id, summary.comment_id);
        assert!(comment.body.contains("A real problem"));
        assert!(
            !comment.body.contains("Style only"),
            "minor findings are not in the default summary"
        );
        assert_eq!(comment.author_kind, Some(ReviewAuthorKind::Agent));

        let again = fixture.publish(&run, &findings).await;
        assert!(matches!(again, AiReviewPublishOutcome::Published(_)));
        assert_eq!(
            fixture.comments().await.len(),
            1,
            "a retry must not create a second comment"
        );
        assert_eq!(
            PostgresAiReviewRuleRepository::new(fixture.pool.clone())
                .get_run(run.id)
                .await
                .expect("test operation succeeds")
                .expect("test operation succeeds")
                .state,
            AiReviewRunState::Published
        );
    }

    #[tokio::test]
    async fn the_gate_reads_the_live_title_and_head_and_cancels_on_a_mismatch() {
        let no_marker = fixture("AI Review").await;
        PostgresAiReviewRuleRepository::new(no_marker.pool.clone())
            .observe_title(no_marker.repo, no_marker.mr, true)
            .await
            .expect("test operation succeeds");
        let run = no_marker.run(1).await;
        no_marker
            .state
            .merge_requests
            .update_fields(no_marker.mr, Some("Plain title, no tag"), None)
            .await
            .expect("test operation succeeds");
        assert!(matches!(
            no_marker.publish(&run, &[]).await,
            AiReviewPublishOutcome::Refused { .. }
        ));
        assert!(
            no_marker.comments().await.is_empty(),
            "a marker that is gone publishes nothing"
        );
        let state = PostgresAiReviewRuleRepository::new(no_marker.pool.clone())
            .get_run(run.id)
            .await
            .expect("test operation succeeds")
            .expect("test operation succeeds")
            .state;
        assert_eq!(state, AiReviewRunState::Cancelled);

        let moved = fixture("AI Review").await;
        PostgresAiReviewRuleRepository::new(moved.pool.clone())
            .observe_title(moved.repo, moved.mr, true)
            .await
            .expect("test operation succeeds");
        let run = moved.run(1).await;
        let tip = Oid::new(moved.head.clone()).expect("test operation succeeds");
        let tree = moved
            .state
            .git_backend
            .write_tree_with_files(
                moved.repo,
                tip.clone(),
                &[git::FileOp::Write {
                    path: "b.rs".to_owned(),
                    mode: git::FileMode::Regular,
                    content: b"more\n".to_vec(),
                }],
            )
            .await
            .expect("test operation succeeds");
        let next = moved
            .state
            .git_backend
            .create_commit(
                moved.repo,
                tree,
                std::slice::from_ref(&tip),
                git::Signature {
                    name: "T".to_owned(),
                    email: "t@example.invalid".to_owned(),
                },
                "advance",
            )
            .await
            .expect("test operation succeeds");
        moved
            .state
            .git_backend
            .update_ref(moved.repo, "refs/heads/feature", tip, next)
            .await
            .expect("test operation succeeds");
        assert!(matches!(
            moved.publish(&run, &[]).await,
            AiReviewPublishOutcome::Refused { .. }
        ));
        assert!(moved.comments().await.is_empty());
    }

    #[tokio::test]
    async fn a_new_generation_marks_the_old_summary_stale_once_and_replies_once() {
        let fixture = fixture("AI Review").await;
        let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
        let summaries = PostgresAiReviewSummaryRepository::new(fixture.pool.clone());
        rules
            .observe_title(fixture.repo, fixture.mr, true)
            .await
            .expect("test operation succeeds");
        let first_run = fixture.run(1).await;
        let first = published_summary(fixture
            .publish(
                &first_run,
                &[finding(FindingSeverity::Major, "First", Some(4))],
            )
            .await)
            .expect("the first generation publishes its summary");

        rules
            .observe_title(fixture.repo, fixture.mr, false)
            .await
            .expect("test operation succeeds");
        let generation = rules
            .observe_title(fixture.repo, fixture.mr, true)
            .await
            .expect("test operation succeeds")
            .generation;
        assert_eq!(generation, 2);
        let second_run = fixture.run(generation).await;
        let second = published_summary(fixture
            .publish(
                &second_run,
                &[finding(FindingSeverity::Major, "Second", Some(4))],
            )
            .await)
            .expect("the second generation publishes its summary");
        assert_ne!(first.comment_id, second.comment_id);
        let stale = summaries
            .get(AiReviewSummaryIdentity {
                repo_id: fixture.repo,
                mr_id: fixture.mr,
                head_sha: &first_run.head_sha,
                base_sha: &first_run.base_sha,
                generation: first_run.generation,
                selected_tag: &first_run.selected_tag,
            })
            .await
            .expect("test operation succeeds")
            .expect("test operation succeeds");
        assert!(stale.stale_at.is_some(), "the old summary is marked stale");
        let stale_reply = stale
            .stale_reply_comment_id
            .expect("the old discussion gets one reply");
        let comments = fixture.comments().await;
        assert_eq!(
            comments.len(),
            3,
            "old summary, its stale reply, new summary: {comments:?}"
        );
        let reply = comments
            .iter()
            .find(|comment| comment.id == stale_reply)
            .expect("test operation succeeds");
        assert_eq!(reply.parent_id, Some(first.comment_id));
        assert!(reply.body.contains("generation 2"));

        let retry = fixture
            .publish(
                &second_run,
                &[finding(FindingSeverity::Major, "Second", Some(4))],
            )
            .await;
        assert!(matches!(retry, AiReviewPublishOutcome::Published(_)));
        assert_eq!(
            fixture.comments().await.len(),
            3,
            "a retry marks nothing stale twice and replies nowhere again"
        );
    }

    #[tokio::test]
    async fn follow_up_tasks_need_their_own_permission_are_critical_only_and_reuse_the_fingerprint()
    {
        let fixture = fixture("AI Review").await;
        fixture.enabled_rule().await;
        let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
        rules
            .observe_title(fixture.repo, fixture.mr, true)
            .await
            .expect("test operation succeeds");
        let critical = finding(FindingSeverity::Critical, "A critical problem", Some(4));

        let first_run = fixture.run(1).await;
        let first = fixture
            .publish_with(&first_run, std::slice::from_ref(&critical), true)
            .await;
        let first_summary = published_summary(first).expect("the authorized finding publishes");
        assert_eq!(fixture.follow_up_task_count().await, 1);
        let task_id: (uuid::Uuid,) = sqlx::query_as(
            "SELECT task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2",
        )
        .bind(fixture.repo.as_uuid())
        .bind(fixture.mr)
        .fetch_one(&fixture.pool)
        .await
        .expect("test operation succeeds");
        assert!(
            first_summary
                .body
                .contains(&format!("tracked as task `{}`", task_id.0))
        );

        // The same finding on a later generation reuses the same task; the fingerprint has no SHA
        // or generation in it.
        rules
            .observe_title(fixture.repo, fixture.mr, false)
            .await
            .expect("test operation succeeds");
        let generation = rules
            .observe_title(fixture.repo, fixture.mr, true)
            .await
            .expect("test operation succeeds")
            .generation;
        let second_run = fixture.run(generation).await;
        let second = fixture
            .publish_with(&second_run, std::slice::from_ref(&critical), true)
            .await;
        assert!(matches!(second, AiReviewPublishOutcome::Published(_)));
        assert_eq!(
            fixture.follow_up_task_count().await,
            1,
            "a repeated finding does not create a second task"
        );
        let same: (uuid::Uuid,) = sqlx::query_as(
            "SELECT task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2",
        )
        .bind(fixture.repo.as_uuid())
        .bind(fixture.mr)
        .fetch_one(&fixture.pool)
        .await
        .expect("test operation succeeds");
        assert_eq!(same.0, task_id.0);

        // Without the separate permission the rule's flag alone creates nothing.
        rules
            .observe_title(fixture.repo, fixture.mr, false)
            .await
            .expect("test operation succeeds");
        let generation = rules
            .observe_title(fixture.repo, fixture.mr, true)
            .await
            .expect("test operation succeeds")
            .generation;
        let third_run = fixture.run(generation).await;
        let third = fixture
            .publish_with(
                &third_run,
                &[finding(
                    FindingSeverity::Critical,
                    "Unpermitted task",
                    Some(4),
                )],
                false,
            )
            .await;
        assert!(matches!(third, AiReviewPublishOutcome::Published(_)));
        assert_eq!(
            fixture.follow_up_task_count().await,
            1,
            "a publish without the task permission creates no task"
        );

        // Only critical findings become tasks; a major one stays in the summary.
        let major = finding(FindingSeverity::Major, "A major problem", Some(4));
        assert!(matches!(
            fixture
                .publish_with(&third_run, std::slice::from_ref(&major), true)
                .await,
            AiReviewPublishOutcome::Published(_)
        ));
        assert_eq!(
            fixture.follow_up_task_count().await,
            1,
            "the critical threshold is enforced"
        );
    }
}
