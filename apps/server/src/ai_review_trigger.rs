//! `managed-mr-ai-review` task 1.2 (REQ-CR-014): the durable trigger that
//! turns merge-request and push events into queued AI-review runs.
//!
//! It subscribes to the existing `merge-request-opened`/`merge-request-updated`
//! topics (title edits, `mark_ready`, close, merge) and to `repository-updated`
//! (a new head SHA). The work itself is a row in `ai_review_run`: the enqueue is
//! idempotent on `(repo_id, mr_id, head_sha, generation)`, so a re-delivered
//! event, a restart, or a concurrent delivery cannot create a second run, and
//! the marker generation moves only on an absent→present title transition.
//!
//! Nothing here publishes a review. It only decides whether the current state
//! is worth reviewing and, when an older state stops being current (marker
//! removed, merge request closed/merged, a newer head), cancels the queued or
//! running runs of the superseded state. The publish gate that re-reads the
//! merge request belongs to task 2.1.
//!
//! Cross-repository (fork) merge requests are skipped: the rule and the run
//! are scoped to the target repository, while the head SHA lives in the fork.

use crate::ai_review_check::{self, Identity};
use crate::dlq::{HandlerOutcome, run_with_dlq};
use crate::events::{self, RepositoryUpdated};
use crate::merge_requests::resolve_branch_tip;
use common::RepoId;
use git::GitBackend;
use metadata::{
    AiReviewProcess, AiReviewRuleRepository, AiReviewTriggerMode, CheckRunRepository, MergeRequest,
    MergeRequestRepository, MergeRequestStatus, MetadataRepository, OrganizationRepository,
    PostgresAiReviewRuleRepository, PostgresCheckRunRepository,
};
use rdkafka::consumer::{Consumer, StreamConsumer};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The marker a merge request title carries to opt into AI review. Matched
/// case-insensitively; v1 has exactly one tag and no labels/commands (D1).
pub(crate) const AI_REVIEW_TITLE_TAG: &str = "AI Review";

const MAX_RETRIES: u32 = 5;
const AI_REVIEW_TRIGGER_DLQ_TOPIC: &str = "ai-review-trigger.dlq";

/// The handles one event needs. Borrowed so the consumer and a test can share
/// the same `handle` without constructing an `AppState`.
pub(crate) struct AiReviewTriggerDeps<'a> {
    pub rules: &'a dyn AiReviewRuleRepository,
    pub check_runs: &'a dyn CheckRunRepository,
    pub merge_requests: &'a dyn MergeRequestRepository,
    pub git_backend: &'a dyn GitBackend,
    pub metadata: &'a dyn MetadataRepository,
    pub organizations: &'a dyn OrganizationRepository,
}

pub(crate) fn title_carries_marker(title: &str) -> bool {
    title
        .to_ascii_lowercase()
        .contains(&AI_REVIEW_TITLE_TAG.to_ascii_lowercase())
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning.
pub(crate) fn spawn_consumer(
    brokers: &str,
    pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    merge_requests: Arc<dyn MergeRequestRepository>,
    metadata: Arc<dyn MetadataRepository>,
    organizations: Arc<dyn OrganizationRepository>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "ai-review-trigger")
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the ai-review-trigger consumer: {e}"));
    consumer
        .subscribe(&[
            events::MERGE_REQUEST_OPENED_TOPIC,
            events::MERGE_REQUEST_UPDATED_TOPIC,
            events::REPOSITORY_UPDATED_TOPIC,
        ])
        .expect("failed to subscribe to the merge-request and repository-updated topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        let rules = Arc::new(PostgresAiReviewRuleRepository::new(pool.clone()));
        let check_runs = Arc::new(PostgresCheckRunRepository::new(pool));
        run_with_dlq(
            consumer,
            &brokers,
            AI_REVIEW_TRIGGER_DLQ_TOPIC.to_string(),
            MAX_RETRIES,
            move |topic, payload, _attempt| {
                let git_backend = git_backend.clone();
                let merge_requests = merge_requests.clone();
                let metadata = metadata.clone();
                let organizations = organizations.clone();
                let rules = rules.clone();
                let check_runs = check_runs.clone();
                async move {
                    let deps = AiReviewTriggerDeps {
                        rules: rules.as_ref(),
                        check_runs: check_runs.as_ref(),
                        merge_requests: merge_requests.as_ref(),
                        git_backend: git_backend.as_ref(),
                        metadata: metadata.as_ref(),
                        organizations: organizations.as_ref(),
                    };
                    handle(&deps, &topic, &payload).await
                }
            },
        )
        .await;
    })
}

/// `handle` never fails the caller: a malformed event is poisoning (DLQ), a
/// transient read/write failure retries, anything else is a real no-op.
pub(crate) async fn handle(
    deps: &AiReviewTriggerDeps<'_>,
    topic: &str,
    payload: &[u8],
) -> HandlerOutcome {
    if topic == events::REPOSITORY_UPDATED_TOPIC {
        return handle_push(deps, payload).await;
    }
    let mr_id = match parse_mr_id(topic, payload) {
        Ok(id) => id,
        Err(outcome) => return outcome,
    };
    let mr = match deps.merge_requests.get(mr_id).await {
        Ok(mr) => mr,
        // A real, if narrow, race: the event fired, the row is gone by the
        // time this consumer catches up. Nothing to review.
        Err(common::Error::NotFound(_)) => return HandlerOutcome::Handled,
        Err(e) => {
            return HandlerOutcome::Retry(format!("failed to read merge request {mr_id}: {e}"));
        }
    };
    apply(deps, &mr, None).await
}

async fn handle_push(deps: &AiReviewTriggerDeps<'_>, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(e) => {
            return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}"));
        }
    };
    let Some(branch) = event.r#ref.strip_prefix("refs/heads/") else {
        return HandlerOutcome::Handled; // tags and other refs never carry a reviewable head
    };
    if event.new.chars().all(|c| c == '0') {
        return HandlerOutcome::Handled; // a deleted branch has no head to review
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!(
            "RepositoryUpdated.repo is not a UUID: {}",
            event.repo
        ));
    };
    let repo_id = RepoId::new(repo_uuid);
    let open = match deps
        .merge_requests
        .find_open_touching(repo_id, branch)
        .await
    {
        Ok(open) => open,
        Err(e) => {
            return HandlerOutcome::Retry(format!(
                "failed to look up the open merge requests of {branch:?} in repo {repo_id}: {e}"
            ));
        }
    };
    for mr in open.into_iter().filter(|mr| {
        mr.status == MergeRequestStatus::Open
            && mr.source_repo_id == repo_id
            && mr.target_repo_id == repo_id
    }) {
        let head_hint = (mr.source_branch == branch).then_some(event.new.as_str());
        match apply(deps, &mr, head_hint).await {
            HandlerOutcome::Handled => {}
            other => return other,
        }
    }
    HandlerOutcome::Handled
}

fn parse_mr_id(topic: &str, payload: &[u8]) -> Result<Uuid, HandlerOutcome> {
    if topic == events::MERGE_REQUEST_OPENED_TOPIC {
        let event: events::MergeRequestOpened = serde_json::from_slice(payload).map_err(|e| {
            HandlerOutcome::Poison(format!("malformed MergeRequestOpened payload: {e}"))
        })?;
        return Uuid::parse_str(&event.mr_id).map_err(|_| {
            HandlerOutcome::Poison(format!(
                "MergeRequestOpened.mr_id is not a UUID: {}",
                event.mr_id
            ))
        });
    }
    if topic == events::MERGE_REQUEST_UPDATED_TOPIC {
        let event: events::MergeRequestUpdated = serde_json::from_slice(payload).map_err(|e| {
            HandlerOutcome::Poison(format!("malformed MergeRequestUpdated payload: {e}"))
        })?;
        return Uuid::parse_str(&event.mr_id).map_err(|_| {
            HandlerOutcome::Poison(format!(
                "MergeRequestUpdated.mr_id is not a UUID: {}",
                event.mr_id
            ))
        });
    }
    Err(HandlerOutcome::Poison(format!(
        "ai-review-trigger received an unexpected topic {topic:?}"
    )))
}

/// Selects the process with the most specific tag, then the nearest org scope,
/// then the lexically smallest matched tag. Repository overrides replace the
/// inherited definition for the same pattern.
pub(crate) async fn select_tagged_process(
    deps: &AiReviewTriggerDeps<'_>,
    repo_id: RepoId,
    tags: &[String],
) -> Result<Option<(AiReviewProcess, String)>, String> {
    let repository = deps
        .metadata
        .get_repository(repo_id)
        .await
        .map_err(|error| error.to_string())?;
    let Some(org_id) = repository.org_id else {
        return Ok(None);
    };
    let mut orgs = deps
        .organizations
        .list_ancestors(common::OrgId::new(org_id))
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|org| org.id.as_uuid())
        .collect::<Vec<_>>();
    orgs.push(org_id);

    let mut scoped = std::collections::BTreeMap::<String, (AiReviewProcess, usize)>::new();
    for (index, scope_id) in orgs.iter().enumerate() {
        let distance = orgs.len() - index;
        for process in deps
            .rules
            .list_processes(Some(*scope_id), None)
            .await
            .map_err(|error| error.to_string())?
        {
            scoped.insert(process.tag.clone(), (process, distance));
        }
    }
    for process in deps
        .rules
        .list_processes(None, Some(repo_id))
        .await
        .map_err(|error| error.to_string())?
    {
        scoped.insert(process.tag.clone(), (process, 0));
    }

    let mut candidates = Vec::new();
    for tag in tags {
        for (pattern, (process, distance)) in &scoped {
            let Some((exact, specificity)) = tag_specificity(pattern, tag) else {
                continue;
            };
            candidates.push((exact, specificity, *distance, tag.clone(), process.clone()));
        }
    }
    candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| left.2.cmp(&right.2))
            .then_with(|| left.3.cmp(&right.3))
            .then_with(|| left.4.tag.cmp(&right.4.tag))
    });
    Ok(candidates
        .into_iter()
        .next()
        .map(|(_, _, _, selected_tag, process)| (process, selected_tag)))
}

fn tag_specificity(pattern: &str, tag: &str) -> Option<(bool, usize)> {
    if pattern == tag {
        return Some((true, pattern.len()));
    }
    let prefix = pattern.strip_suffix('*')?;
    (!prefix.is_empty() && tag.starts_with(prefix)).then_some((false, prefix.len()))
}

/// Decides what the current state of `mr` deserves. `head_hint` is the pushed
/// SHA from a source-branch push. The head and merge base are resolved live
/// for every event, including pushes to the target branch.
async fn apply(
    deps: &AiReviewTriggerDeps<'_>,
    mr: &MergeRequest,
    head_hint: Option<&str>,
) -> HandlerOutcome {
    let repo_id = mr.target_repo_id;
    let rule = match deps.rules.get_rule(repo_id).await {
        Ok(Some(rule)) if rule.enabled => rule,
        Ok(_) => return cancel(deps, repo_id, mr.id, None).await,
        Err(error) => {
            return HandlerOutcome::Retry(format!(
                "failed to read the AI review rule of repo {repo_id}: {error}"
            ));
        }
    };
    if mr.source_repo_id != mr.target_repo_id {
        return HandlerOutcome::Handled;
    }
    if mr.status != MergeRequestStatus::Open {
        return cancel(deps, repo_id, mr.id, None).await;
    }

    let (selected_tag, process) = match rule.trigger_mode {
        AiReviewTriggerMode::Title => {
            let active = title_carries_marker(&mr.title);
            (active.then_some(AI_REVIEW_TITLE_TAG.to_owned()), None)
        }
        AiReviewTriggerMode::Tags => match select_tagged_process(deps, repo_id, &mr.tags).await {
            Ok(Some((process, tag))) => (Some(tag), Some(process)),
            Ok(None) => (None, None),
            Err(error) => {
                return HandlerOutcome::Retry(format!(
                    "failed to select the AI review process for merge request {}: {error}",
                    mr.id
                ));
            }
        },
    };
    let active = selected_tag.is_some();
    let process_id = process.as_ref().map(|process| process.id);
    let process_version = process.as_ref().map(|process| process.version);
    let generation = match deps
        .rules
        .observe_selection(metadata::AiReviewSelection {
            repo_id,
            mr_id: mr.id,
            trigger_mode: rule.trigger_mode,
            selected_tag: selected_tag.as_deref(),
            process_id,
            process_version,
            active,
        })
        .await
    {
        Ok(generation) => generation,
        Err(error) => {
            return HandlerOutcome::Retry(format!(
                "failed to record the AI review selection of merge request {}: {error}",
                mr.id
            ));
        }
    };
    if !active || mr.is_draft {
        return cancel(deps, repo_id, mr.id, None).await;
    }

    let source =
        match resolve_branch_tip(deps.git_backend, mr.source_repo_id, &mr.source_branch).await {
            Ok(oid) => oid,
            Err(error) => {
                return HandlerOutcome::Retry(format!(
                    "failed to resolve the source branch tip of merge request {}: {error}",
                    mr.id
                ));
            }
        };
    if head_hint.is_some_and(|hint| hint != source.as_str()) {
        tracing::debug!(mr_id = %mr.id, event_head = ?head_hint, live_head = %source, "AI review trigger observed a superseded push event");
    }
    let target =
        match resolve_branch_tip(deps.git_backend, mr.target_repo_id, &mr.target_branch).await {
            Ok(oid) => oid,
            Err(error) => {
                return HandlerOutcome::Retry(format!(
                    "failed to resolve the target branch tip of merge request {}: {error}",
                    mr.id
                ));
            }
        };
    let base = match deps
        .git_backend
        .merge_base(mr.target_repo_id, target, source.clone(), None)
        .await
    {
        Ok(base) => base,
        Err(error) => {
            return HandlerOutcome::Retry(format!(
                "failed to resolve the merge base of merge request {}: {error}",
                mr.id
            ));
        }
    };

    let Some(selected_tag) = selected_tag else {
        return cancel(deps, repo_id, mr.id, None).await;
    };
    let identity = Identity {
        repo_id,
        mr_id: mr.id,
        head_sha: source.as_str(),
        base_sha: base.as_str(),
        selected_tag: &selected_tag,
        process_id,
        process_version,
        generation: generation.generation,
    };
    if let Err(error) = deps
        .rules
        .enqueue_run(metadata::NewAiReviewRun {
            id: Uuid::new_v4(),
            repo_id,
            mr_id: mr.id,
            head_sha: source.as_str(),
            base_sha: base.as_str(),
            selected_tag: &selected_tag,
            process_id,
            process_version,
            generation: generation.generation,
        })
        .await
    {
        return HandlerOutcome::Retry(format!(
            "failed to enqueue the AI review of merge request {}: {error}",
            mr.id
        ));
    }
    if let Err(error) =
        ai_review_check::queue(deps.check_runs, identity, mr, rule.trigger_mode).await
    {
        return HandlerOutcome::Retry(format!(
            "failed to publish the queued AI review check of merge request {}: {error}",
            mr.id
        ));
    }
    match deps
        .rules
        .cancel_runs_except_identity(
            repo_id,
            mr.id,
            source.as_str(),
            base.as_str(),
            generation.generation,
            &selected_tag,
        )
        .await
    {
        Ok(_) => HandlerOutcome::Handled,
        Err(error) => HandlerOutcome::Retry(format!(
            "failed to cancel superseded AI review runs of merge request {}: {error}",
            mr.id
        )),
    }
}

async fn cancel(
    deps: &AiReviewTriggerDeps<'_>,
    repo_id: RepoId,
    mr_id: Uuid,
    keep_head_sha: Option<&str>,
) -> HandlerOutcome {
    match deps
        .rules
        .cancel_outstanding_runs(repo_id, mr_id, keep_head_sha)
        .await
    {
        Ok(_) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!(
            "failed to cancel the AI review runs of merge request {mr_id}: {e}"
        )),
    }
}
