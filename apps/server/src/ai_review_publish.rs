//! `managed-mr-ai-review` task 2.1 (REQ-CR-015, D4): publishing the one summary of a review.
//!
//! The gate is read again from the live merge request at publish time, never from the snapshot
//! that started the run: the merge request must still be open, its title must still carry the
//! marker, and its source branch must still be at the reviewed head. Anything else cancels the run
//! and publishes nothing. A successful summary is durable and idempotent -- a retry finds the row
//! and posts no second comment -- and the previous generation is marked stale exactly once, with a
//! reply that tells its discussion about the replacement.

use crate::ai_review_findings::{
    FindingSeverity, ValidatedFinding, fingerprint_token, normalize_title,
};
use crate::merge_requests::resolve_branch_tip;
use common::Error;
use git::GitBackend;
use metadata::{
    AgentTaskPriority, AgentTaskRepository, AiReviewFollowUpKey, AiReviewFollowUpRepository,
    AiReviewRuleRepository, AiReviewRun, AiReviewRunState, AiReviewSummary,
    AiReviewSummaryIdentity, AiReviewSummaryRepository, CommentAttribution, CommentCategory,
    CommentSeverity, CommentTarget, CommitCommentRepository, DiffAnchor, DiffSide,
    MergeRequestRepository, MergeRequestStatus, ReplyTo, ReviewAuthorKind,
};
use std::collections::HashSet;
use uuid::Uuid;

/// Findings below this threshold are not published by the default review policy.
const PUBLISHED_SEVERITIES: [FindingSeverity; 2] =
    [FindingSeverity::Major, FindingSeverity::Critical];

pub(crate) struct AiReviewPublishDeps<'a> {
    pub pool: &'a sqlx::PgPool,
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
/// process policy's `follow_up_tasks` flag does nothing. Comments never need it.
pub(crate) async fn publish_review(
    deps: &AiReviewPublishDeps<'_>,
    run_id: Uuid,
    author_subject: &str,
    findings: &[ValidatedFinding],
    follow_up_allowed: bool,
    outcome: Option<(&str, Option<&str>)>,
    language: metadata::AiReviewLanguage,
) -> Result<AiReviewPublishOutcome, Error> {
    let run = deps
        .runs
        .get_run(run_id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("AI review run {run_id} is not available")))?;
    let dismissed = dismissed_fingerprints(deps, run.mr_id).await?;
    let findings = filter_dismissed_findings(findings, &dismissed);
    let findings = findings.as_slice();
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
    if run.process_id.is_none() || run.process_version.is_none() {
        return refuse(deps, &run, "the run has no pinned managed review process").await;
        }
    if !mr.tags.contains(&run.selected_tag) {
        return refuse(
            deps,
            &run,
            "the selected AI review tag is no longer present",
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
        let target = resolve_branch_tip(deps.git_backend, mr.target_repo_id, &mr.target_branch).await?;
    let base = deps
        .git_backend
        .merge_base(mr.target_repo_id, target, head, None)
        .await?;
        if base.as_str() != run.base_sha {
            return refuse(deps, &run, "the merge base moved since the review started").await;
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
        publish_inline_comments(deps, &run, author_subject, findings).await?;
        return Ok(AiReviewPublishOutcome::Published(existing));
    }

    let follow_ups_enabled = follow_up_allowed
        && sqlx::query_scalar::<_, bool>(
            "SELECT COALESCE((ai_review_current_process_policy($1, $2, $3, $4, $5)->>'follow_up_tasks')::boolean, false)",
        )
        .bind(run.repo_id.as_uuid())
        .bind(&mr.tags)
        .bind(run.process_id)
        .bind(run.process_version)
        .bind(&run.selected_tag)
        .fetch_one(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read the review process policy: {error}")))?;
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
                normalized_title: normalize_title(finding.identity_title()),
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
    let body = render_summary(&run, findings, &tracked, outcome, language);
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
    publish_inline_comments(deps, &run, author_subject, findings).await?;
    Ok(AiReviewPublishOutcome::Published(summary))
}

async fn publish_inline_comments(
    deps: &AiReviewPublishDeps<'_>,
    run: &AiReviewRun,
    author_subject: &str,
    findings: &[ValidatedFinding],
) -> Result<(), Error> {
    for finding in findings.iter().filter(|finding| {
        PUBLISHED_SEVERITIES.contains(&finding.severity) && finding.line.is_some()
    }) {
        let Some(line) = finding.line else { continue };
        let key = format!(
            "{}:{}:{}:{}",
            run.id,
            finding.file,
            finding.category.as_str(),
            normalize_title(finding.identity_title())
        );
        let comment_id = deterministic_uuid(Uuid::NAMESPACE_OID, key.as_bytes());
        let fingerprint =
            fingerprint_token(&finding.file, finding.category, finding.identity_title());
        let marker = format!(
            "<!-- ai-review-inline:g{}:{}:{} -->",
            run.generation, comment_id, fingerprint,
        );
        let body = format!(
            "**{}: {}**\n\n{}\n\nReviewers: {}\n{}",
            finding.severity.as_str(),
            finding.title,
            finding.reason,
            finding
                .provenance
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            marker
        );
        let severity = match finding.severity {
            FindingSeverity::Major | FindingSeverity::Critical => CommentSeverity::Major,
            FindingSeverity::Info | FindingSeverity::Minor => continue,
        };
        deps.comments
            .create_comment(
                comment_id,
                run.repo_id,
                CommentTarget::MergeRequest(run.mr_id),
                author_subject,
                &body,
                Some(&finding.file),
                Some(i32::try_from(line).map_err(|_| {
                    Error::InvalidInput("finding line exceeds supported range".to_owned())
                })?),
                Some(CommentCategory::Issue),
                Some(severity),
                Some(DiffAnchor {
                    base_sha: &common::Oid::new(run.base_sha.clone())?,
                    head_sha: &common::Oid::new(run.head_sha.clone())?,
                    side: DiffSide::New,
                    line_end: None,
                }),
                Some(CommentAttribution {
                    author_kind: ReviewAuthorKind::Agent,
                    grant_id: None,
                    grant_name: None,
                    agent_run_id: None,
                }),
                None,
            )
            .await?;
        sqlx::query(
            "INSERT INTO ai_review_finding (comment_id, review_run_id, fingerprint, category, severity, requirement_id, normalized_title)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (comment_id) DO UPDATE SET normalized_title = EXCLUDED.normalized_title
             WHERE ai_review_finding.normalized_title IS NULL",
        )
        .bind(comment_id)
        .bind(run.id)
        .bind(fingerprint)
        .bind(finding.category.as_str())
        .bind(finding.severity.as_str())
        .bind(finding.requirement_id.as_deref())
        .bind(normalize_title(finding.identity_title()))
        .execute(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to store the AI review finding: {error}")))?;
    }

    let comments = deps.comments.list_comments_for_mr(run.mr_id).await?;
    for old in comments.iter().filter(|comment| {
        comment.parent_id.is_none()
            && comment.body.contains("<!-- ai-review-inline:")
            && (!comment
                .body
                .contains(&format!("<!-- ai-review-inline:g{}:", run.generation))
                || comment
                    .diff_head_sha
                    .as_ref()
                    .is_some_and(|sha| sha.as_str() != run.head_sha)
                || comment
                    .diff_base_sha
                    .as_ref()
                    .is_some_and(|sha| sha.as_str() != run.base_sha))
    }) {
        deps.comments
            .mark_superseded_review_task(
                old.id,
                &format!("superseded by AI review generation {}", run.generation),
            )
            .await?;
        let reply_id = deterministic_uuid(old.id, run.id.as_bytes());
        let marker = format!("<!-- ai-review-superseded:{} -->", run.id);
        let body = format!(
            "Superseded by AI review generation {} of `{}`.\n{}",
            run.generation,
            short_sha(&run.head_sha),
            marker
        );
        deps.comments
            .create_comment(
                reply_id,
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
                Some(ReplyTo {
                    parent_id: old.id,
                    root_id: old.id,
                }),
            )
            .await?;
    }
    Ok(())
}

async fn dismissed_fingerprints(
    deps: &AiReviewPublishDeps<'_>,
    mr_id: Uuid,
) -> Result<HashSet<String>, Error> {
    Ok(deps
        .comments
        .list_comments_for_mr(mr_id)
        .await?
        .into_iter()
        .filter(|comment| {
            comment.review_state == Some(metadata::ReviewTaskState::Dismissed)
                && comment.author_kind == Some(ReviewAuthorKind::Agent)
        })
        .filter_map(|comment| finding_fingerprint_marker(&comment.body).map(str::to_owned))
        .collect())
}

fn filter_dismissed_findings(
    findings: &[ValidatedFinding],
    dismissed: &HashSet<String>,
) -> Vec<ValidatedFinding> {
    findings
        .iter()
        .filter(|finding| {
            !dismissed.contains(&fingerprint_token(
                &finding.file,
                finding.category,
                finding.identity_title(),
            ))
        })
        .cloned()
        .collect()
}

fn finding_fingerprint_marker(body: &str) -> Option<&str> {
    body.lines().find_map(|line| {
        let marker = line
            .trim()
            .strip_prefix("<!-- ai-review-inline:")?
            .strip_suffix(" -->")?;
        let fingerprint = marker.rsplit(':').next()?;
        (fingerprint.len() == 64 && fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then_some(fingerprint)
    })
}

fn deterministic_uuid(namespace: Uuid, value: &[u8]) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(value);
    let mut bytes = [0; 16];
    for (target, source) in bytes.iter_mut().zip(hasher.finalize().iter()) {
        *target = *source;
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        if index == 6 {
            *byte = (*byte & 0x0f) | 0x80;
        } else if index == 8 {
            *byte = (*byte & 0x3f) | 0x80;
        }
    }
    Uuid::from_bytes(bytes)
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
    outcome: Option<(&str, Option<&str>)>,
    language: metadata::AiReviewLanguage,
) -> String {
    let russian = language == metadata::AiReviewLanguage::Ru;
    let text = |en, ru| if russian { ru } else { en };
    let selected: Vec<&ValidatedFinding> = findings
        .iter()
        .filter(|finding| PUBLISHED_SEVERITIES.contains(&finding.severity))
        .collect();
    let mut body = format!(
        "## {} {}, `{}`\n\n",
        text("AI review — generation", "AI-ревью — поколение"),
        run.generation,
        short_sha(&run.head_sha)
    );
    if let Some((status, reason)) = outcome
        && matches!(status, "incomplete" | "unavailable")
    {
        let label = text("Review status", "Статус ревью");
        let status = match status {
            "incomplete" => text("incomplete", "не завершено"),
            _ => text("unavailable", "недоступно"),
        };
        body.push_str(&format!("**{label}: {status}.**\n"));
        if let Some(reason) = reason {
            body.push_str(&format!("{reason}\n"));
        }
        body.push('\n');
    }
    if selected.is_empty() {
        body.push_str(text(
            "No major or critical findings.\n",
            "Серьёзных и критических находок нет.\n",
        ));
        return body;
    }
    if russian {
        body.push_str(&format!(
            "Находок, требующих внимания: {}\n\n",
            selected.len()
        ));
    } else {
        body.push_str(&format!(
            "{} finding(s) need attention:\n\n",
            selected.len()
        ));
    }
    for finding in selected {
        let anchor = match finding.line {
            Some(line) => format!("{}:{}", finding.file, line),
            None => format!("{} ({})", finding.file, text("file level", "уровень файла")),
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
            "  {}: {provenance}; {}: {}\n",
            text("reviewers", "ревьюеры"),
            text("category", "категория"),
            finding.category.as_str()
        ));
        if let Some((_, _, _, task_id)) = tracked.iter().find(|(file, category, title, _)| {
            *file == finding.file
                && *category == finding.category.as_str()
                && *title == normalize_title(finding.identity_title())
        }) {
            body.push_str(&format!(
                "  {} `{task_id}`\n",
                text("tracked as task", "задача")
            ));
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
        AiReviewRuleRepository, AiReviewSequenceMode,
        PostgresAiReviewFollowUpRepository, PostgresAiReviewRuleRepository,
        PostgresAiReviewSummaryRepository,
    };

    #[test]
    fn incomplete_summary_explains_why_a_partial_result_is_not_complete() {
        let now = chrono::Utc::now();
        let run = AiReviewRun {
            id: Uuid::new_v4(),
            repo_id: RepoId::new(Uuid::new_v4()),
            mr_id: Uuid::new_v4(),
            head_sha: "1234567890".to_owned(),
            base_sha: "0987654321".to_owned(),
            selected_tag: "AI Review".to_owned(),
            process_id: None,
            process_version: None,
            current_stage: 0,
            generation: 1,
            state: AiReviewRunState::Running,
            created_at: now,
            updated_at: now,
        };
        let body = render_summary(
            &run,
            &[],
            &[],
            Some(("incomplete", Some("provider unavailable"))),
            metadata::AiReviewLanguage::En,
        );
        assert!(body.contains("Review status: incomplete"));
        assert!(body.contains("provider unavailable"));
        assert!(body.contains("No major or critical findings."));
    }

    #[test]
    fn a_human_dismissed_fingerprint_is_filtered_without_affecting_other_findings() {
        let finding = ValidatedFinding {
            category: FindingCategory::Correctness,
            severity: FindingSeverity::Critical,
            file: "src/lib.rs".to_owned(),
            line: Some(12),
            title: "Handle error".to_owned(),
            identity_title: None,
            requirement_id: None,
            reason: "reason".to_owned(),
            provenance: vec![1],
        };
        let dismissed = HashSet::from([fingerprint_token(
            &finding.file,
            finding.category,
            &finding.title,
        )]);

        assert!(filter_dismissed_findings(std::slice::from_ref(&finding), &dismissed).is_empty());
        assert_eq!(
            filter_dismissed_findings(std::slice::from_ref(&finding), &HashSet::new()),
            vec![finding]
        );
    }

    struct Fixture {
        state: crate::AppState,
        pool: sqlx::PgPool,
        repo: RepoId,
        mr: Uuid,
        head: String,
        base: String,
        process_id: Uuid,
        process_version: i32,
        _root: tempfile::TempDir,
    }

    async fn fixture(marker: &str) -> Fixture {
        let repo_root = tempfile::tempdir().expect("test operation succeeds");
        let state = crate::tests::test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(
                org_id,
                None,
                "Publish tests",
                common::OrgSlug::new(format!("publish_{}", suffix)).expect("valid org slug"),
            )
            .await
            .expect("test operation succeeds");
        let repo = RepoId::generate();
        state
            .git_backend
            .create_repo(repo)
            .await
            .expect("test operation succeeds");
        let disk = state.storage.repo_dir(repo);
        state
            .metadata
            .create_repository(
                repo,
                common::RepoPath::new(&format!("publish-{suffix}")).expect("valid repo path"),
                Some(org_id.as_uuid()),
                &disk.to_string_lossy(),
            )
            .await
            .expect("test operation succeeds");
        let profile = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) \
             VALUES ($1, 'profile', $2, 1, 'test') RETURNING id",
        )
        .bind(org_id.as_uuid())
        .bind(format!("publish-reviewer-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .expect("test operation succeeds");
        sqlx::query(
            "INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) \
             VALUES ($1, 1, '{\"ready\":true}'::jsonb, 'test')",
        )
        .bind(profile)
        .execute(&pool)
        .await
        .expect("test operation succeeds");
        let tag = "managed-review";
        let process = PostgresAiReviewRuleRepository::new(pool.clone())
            .save_process(metadata::AiReviewProcessConfig {
                policy: Default::default(),
                preflight: None,
                org_id: None,
                repo_id: Some(repo),
                tag: tag.to_owned(),
                stages: vec![metadata::AiReviewProcessStage {
                    profiles: vec![profile],
                    mode: AiReviewSequenceMode::Parallel,
                }],
                tree: None,
                supervisor_profile_id: profile,
                updated_by: "test".to_owned(),
            })
            .await
            .expect("test operation succeeds");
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
        state
            .merge_requests
            .update_fields_with_tags(mr, None, None, Some(&[tag.to_owned()]))
            .await
            .expect("test operation succeeds");
        let rules = PostgresAiReviewRuleRepository::new(pool.clone());
        rules
            .observe_selection(metadata::AiReviewSelection {
                repo_id: repo,
                mr_id: mr,
                trigger_mode: metadata::AiReviewTriggerMode::Tags,
                selected_tag: Some(tag),
                process_id: Some(process.id),
                process_version: Some(process.version),
                active: true,
            })
            .await
            .expect("test operation succeeds");
        Fixture {
            state,
            pool,
            repo,
            mr,
            head: head.to_string(),
            base: main.to_string(),
            process_id: process.id,
            process_version: process.version,
            _root: repo_root,
        }
    }

    impl Fixture {
        async fn observe_process(&self, active: bool) -> i64 {
            PostgresAiReviewRuleRepository::new(self.pool.clone())
                .observe_selection(metadata::AiReviewSelection {
                    repo_id: self.repo,
                    mr_id: self.mr,
                    trigger_mode: metadata::AiReviewTriggerMode::Tags,
                    selected_tag: active.then_some("managed-review"),
                    process_id: active.then_some(self.process_id),
                    process_version: active.then_some(self.process_version),
                    active,
                })
                .await
                .expect("test operation succeeds")
                .generation
        }

        async fn run(&self, generation: i64) -> AiReviewRun {
            PostgresAiReviewRuleRepository::new(self.pool.clone())
                .enqueue_run(metadata::NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id: self.repo,
                    mr_id: self.mr,
                    head_sha: &self.head,
                    base_sha: &self.base,
                    selected_tag: "managed-review",
                    process_id: Some(self.process_id),
                    process_version: Some(self.process_version),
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
                pool: &self.pool,
                runs: &runs,
                merge_requests: self.state.merge_requests.as_ref(),
                git_backend: self.state.git_backend.as_ref(),
                comments: self.state.commit_comments.as_ref(),
                summaries: &summaries,
                agent_tasks: self.state.agent_tasks.as_ref(),
                follow_ups: &follow_ups,
            };
            let outcome = publish_review(
                &deps,
                run.id,
                "ai-review",
                findings,
                follow_up_allowed,
                None,
                metadata::AiReviewLanguage::En,
            )
                .await
                .expect("test operation succeeds");
            if matches!(outcome, AiReviewPublishOutcome::Published(_)) {
                runs.set_run_state(run.id, None, AiReviewRunState::Published)
                    .await
                    .expect("test operation succeeds");
            }
            outcome
        }

        async fn enable_follow_up_policy(&mut self) {
            let rules = PostgresAiReviewRuleRepository::new(self.pool.clone());
            let process = rules.get_process_version(self.process_id, self.process_version).await
                .expect("read process history").expect("process exists");
            let saved = rules.save_process(metadata::AiReviewProcessConfig {
                policy: metadata::ai_review::AiReviewProcessPolicy {
                    follow_up_tasks: true,
                    auto_fix_categories: Vec::new(),
                },
                preflight: process.preflight,
                org_id: process.org_id,
                repo_id: process.repo_id,
                tag: process.tag,
                stages: process.stages,
                tree: Some(process.tree),
                supervisor_profile_id: process.supervisor_profile_id,
                updated_by: "test".to_owned(),
            }).await.expect("save process policy");
            self.process_version = saved.version;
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
            identity_title: None,
            requirement_id: None,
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
    async fn the_summary_and_inline_comment_retry_without_duplicates() {
        let fixture = fixture("AI Review").await;
        fixture.observe_process(true).await;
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
            2,
            "one summary and one inline comment: {comments:?}"
        );
        let comment = comments
            .iter()
            .find(|comment| comment.id == summary.comment_id)
            .expect("the summary comment exists");
        assert!(comment.body.contains("A real problem"));
        assert!(
            !comment.body.contains("Style only"),
            "minor findings are not in the default summary"
        );
        assert_eq!(comment.author_kind, Some(ReviewAuthorKind::Agent));
        let inline = comments
            .iter()
            .find(|comment| comment.file_path.is_some())
            .expect("line finding is inline");
        assert_eq!(inline.file_path.as_deref(), Some("a.rs"));
        assert_eq!(inline.line, Some(5));
        assert_eq!(inline.side, Some(metadata::DiffSide::New));
        assert_eq!(
            inline.diff_head_sha.as_ref().map(|sha| sha.as_str()),
            Some(run.head_sha.as_str())
        );
        assert_eq!(inline.review_state, Some(metadata::ReviewTaskState::Open));
        assert!(inline.body.contains("<!-- ai-review-inline:g1:"));

        let again = fixture.publish(&run, &findings).await;
        assert!(matches!(again, AiReviewPublishOutcome::Published(_)));
        assert_eq!(
            fixture.comments().await.len(),
            2,
            "a retry must not create duplicate summary or inline comments"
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
    async fn confirmation_is_bound_to_a_published_finding_and_its_current_git_snapshot() {
        use crate::ai_review_admin::record_ai_review_confirmation;

        let fixture = fixture("AI Review").await;
        fixture.observe_process(true).await;
        let run = fixture.run(1).await;
        let mut issue = finding(FindingSeverity::Critical, "A real problem", Some(5));
        issue.requirement_id = Some("REQ-CR-030".into());
        let summary = published_summary(fixture.publish(&run, &[issue]).await).unwrap();
        let inline = fixture
            .comments()
            .await
            .into_iter()
            .find(|comment| comment.line.is_some())
            .unwrap();
        assert!(matches!(
            record_ai_review_confirmation(
                &fixture.state,
                fixture.repo,
                fixture.mr,
                summary.comment_id,
                "alice"
            )
            .await,
            Err(Error::Conflict(_))
        ));
        for subject in ["alice", "bob"] {
            record_ai_review_confirmation(
                &fixture.state,
                fixture.repo,
                fixture.mr,
                inline.id,
                subject,
            )
            .await
            .unwrap();
        }
        let confirmation: (Uuid, String, String, String, String) = sqlx::query_as(
            "SELECT review_run_id, confirmed_by, category, severity, requirement_id
             FROM ai_review_finding WHERE comment_id = $1",
        )
        .bind(inline.id)
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(
            confirmation,
            (
                run.id,
                "alice".into(),
                "correctness".into(),
                "critical".into(),
                "REQ-CR-030".into()
            )
        );

        fixture
            .state
            .git_backend
            .update_ref(
                fixture.repo,
                "refs/heads/main",
                Oid::new(fixture.base.clone()).unwrap(),
                Oid::new(fixture.head.clone()).unwrap(),
            )
            .await
            .unwrap();
        assert!(matches!(
            record_ai_review_confirmation(&fixture.state, fixture.repo, fixture.mr, inline.id, "alice").await,
            Err(Error::Conflict(reason)) if reason == "the review head or merge base has changed"
        ));
    }

    #[tokio::test]
    async fn a_human_dismissal_is_audited_and_suppresses_the_fingerprint_next_generation() {
        let fixture = fixture("AI Review").await;
        fixture.observe_process(true).await;
        let finding = finding(FindingSeverity::Critical, "A real problem", Some(5));
        let first_run = fixture.run(1).await;
        fixture
            .publish(&first_run, std::slice::from_ref(&finding))
            .await;
        let inline = fixture
            .comments()
            .await
            .into_iter()
            .find(|comment| comment.file_path.is_some())
            .expect("the finding is an inline issue");

        fixture
            .state
            .commit_comments
            .transition_review_task(
                fixture.repo,
                inline.id,
                metadata::ReviewTaskState::Dismissed,
                "alice",
                ReviewAuthorKind::Human,
                None,
                None,
                None,
                Some("false positive"),
            )
            .await
            .expect("a human can dismiss the issue with a reason");
        let history = fixture
            .state
            .commit_comments
            .list_review_task_history(fixture.repo, inline.id)
            .await
            .expect("test operation succeeds");
        assert_eq!(
            history.last().map(|event| event.to_state),
            Some(metadata::ReviewTaskState::Dismissed)
        );

        let second_run = fixture.run(2).await;
        let second = published_summary(
            fixture
                .publish(&second_run, std::slice::from_ref(&finding))
                .await,
        )
        .expect("the next generation publishes a summary");
        assert!(!second.body.contains("A real problem"));
        let inline_comments: Vec<_> = fixture
            .comments()
            .await
            .into_iter()
            .filter(|comment| comment.body.contains("<!-- ai-review-inline:"))
            .collect();
        assert_eq!(
            inline_comments.len(),
            1,
            "dismissal is retained and the finding is not republished"
        );
        assert_eq!(
            inline_comments[0].review_state,
            Some(metadata::ReviewTaskState::Dismissed)
        );
    }

    #[tokio::test]
    async fn the_gate_reads_the_live_process_tag_and_head_and_cancels_on_a_mismatch() {
        let no_marker = fixture("AI Review").await;
        let run = no_marker.run(1).await;
        no_marker
            .state
            .merge_requests
            .update_fields_with_tags(no_marker.mr, None, None, Some(&[]))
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
        let summaries = PostgresAiReviewSummaryRepository::new(fixture.pool.clone());
        fixture.observe_process(true).await;
        let first_run = fixture.run(1).await;
        let first = published_summary(
            fixture
                .publish(
                    &first_run,
                    &[finding(FindingSeverity::Major, "Repeated problem", Some(4))],
                )
                .await,
        )
        .expect("the first generation publishes its summary");

        fixture.observe_process(false).await;
        let generation = fixture.observe_process(true).await;
        assert_eq!(generation, 2);
        let second_run = fixture.run(generation).await;
        let second = published_summary(
            fixture
                .publish(
                    &second_run,
                    &[finding(FindingSeverity::Major, "Repeated problem", Some(4))],
                )
                .await,
        )
        .expect("the second generation publishes its summary");
        assert_ne!(first.comment_id, second.comment_id);
        assert!(
            second.body.contains("Repeated problem"),
            "system-resolved feedback must not suppress a finding"
        );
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
            6,
            "two generations, inline and summary comments, plus two superseded replies: {comments:?}"
        );
        let reply = comments
            .iter()
            .find(|comment| comment.id == stale_reply)
            .expect("test operation succeeds");
        assert_eq!(reply.parent_id, Some(first.comment_id));
        assert!(reply.body.contains("generation 2"));
        let old_inline = comments
            .iter()
            .find(|comment| comment.body.contains("<!-- ai-review-inline:g1:"))
            .expect("the old inline discussion exists");
        assert_eq!(
            old_inline.review_state,
            Some(metadata::ReviewTaskState::Resolved)
        );
        let inline_reply = comments
            .iter()
            .find(|comment| comment.parent_id == Some(old_inline.id))
            .expect("the old inline discussion is superseded");
        assert!(inline_reply.body.contains("generation 2"));
        let retry = fixture
            .publish(
                &second_run,
                &[finding(FindingSeverity::Major, "Repeated problem", Some(4))],
            )
            .await;
        assert!(matches!(retry, AiReviewPublishOutcome::Published(_)));
        assert_eq!(
            fixture.comments().await.len(),
            6,
            "a retry marks nothing stale twice and duplicates no summary, inline comment, or reply"
        );
    }

    #[tokio::test]
    async fn follow_up_tasks_need_their_own_permission_are_critical_only_and_reuse_the_fingerprint()
    {
        let mut fixture = fixture("AI Review").await;
        fixture.enable_follow_up_policy().await;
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
        let second_run = fixture.run(2).await;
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
        let third_run = fixture.run(3).await;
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
