//! `managed-mr-ai-review` task 4.1: publish each generation as its own MR-scoped Check Run.

use crate::ai_review_findings::ValidatedFinding;
use common::{Error, Oid, RepoId};
use metadata::{
    AiReviewRun, AiReviewTriggerMode, CheckConclusion, CheckRun, CheckRunRepository, CheckStatus,
    MergeRequest, NewAnnotation,
};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const REQUIRED_CONTEXT: &str = "ai-review";
const CONTEXT_PREFIX: &str = "ai-review/";

#[derive(Debug, Clone, Copy)]
pub(crate) struct Identity<'a> {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: &'a str,
    pub base_sha: &'a str,
    pub selected_tag: &'a str,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub generation: i64,
}

pub(crate) struct Completion<'a> {
    pub required: bool,
    pub findings: &'a [ValidatedFinding],
    pub outcome: &'a str,
    pub reason: Option<&'a str>,
    pub scenario_failures: &'a [ScenarioFailure],
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct ScenarioFailure {
    execution_id: Uuid,
    requirement_id: String,
    scenario_key: String,
    verification_context: String,
    task_id: String,
}

pub(crate) async fn scenario_failures(
    pool: &sqlx::PgPool,
    repo_id: RepoId,
    head_sha: &str,
) -> Result<Vec<ScenarioFailure>, Error> {
    let executions: Vec<(Uuid, String, Value, String)> = sqlx::query_as(
        "SELECT id, status, manifest, COALESCE(diagnostics, '')
         FROM validation_execution
         WHERE repo_id = $1 AND implementation_sha = $2
           AND status IN ('succeeded', 'failed')
           AND manifest->'acceptance' IS NOT NULL
         ORDER BY finished_at DESC, id DESC",
    )
    .bind(repo_id.as_uuid())
    .bind(head_sha)
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read review scenario evidence: {error}")))?;

    let mut seen = std::collections::HashSet::new();
    let mut failures = Vec::new();
    for (execution_id, status, manifest, diagnostics) in executions {
        let evidence = &manifest["acceptance"];
        let (Some(requirement_id), Some(scenario_key), Some(verification_context), Some(task_id)) = (
            evidence["requirement_id"].as_str(),
            evidence["scenario_key"].as_str(),
            evidence["verification_context"].as_str(),
            evidence["task_id"].as_str(),
        ) else {
            continue;
        };
        let context = format!("acceptance/{scenario_key}/{verification_context}");
        if manifest["check_context"].as_str() != Some(context.as_str())
            || verification_context == crate::spec_traceability::SERVER_VERIFIED_CONTEXT
        {
            continue;
        }
        let failed = status == "failed" && agentgw::validation_task_failed(&diagnostics, task_id);
        if (failed || status == "succeeded") && seen.insert(context) && failed {
            failures.push(ScenarioFailure {
                execution_id,
                requirement_id: requirement_id.to_owned(),
                scenario_key: scenario_key.to_owned(),
                verification_context: verification_context.to_owned(),
                task_id: task_id.to_owned(),
            });
        }
    }
    Ok(failures)
}

#[derive(Debug, Clone)]
pub(crate) struct Expected {
    pub head_sha: String,
    pub base_sha: String,
    pub trigger_mode: AiReviewTriggerMode,
    pub selected_tag: Option<String>,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub generation: Option<i64>,
}

impl<'a> From<&'a AiReviewRun> for Identity<'a> {
    fn from(run: &'a AiReviewRun) -> Self {
        Self {
            repo_id: run.repo_id,
            mr_id: run.mr_id,
            head_sha: &run.head_sha,
            base_sha: &run.base_sha,
            selected_tag: &run.selected_tag,
            process_id: run.process_id,
            process_version: run.process_version,
            generation: run.generation,
        }
    }
}

pub(crate) fn context(mr_id: Uuid, generation: i64) -> String {
    format!("{CONTEXT_PREFIX}{mr_id}/{generation}")
}

pub(crate) async fn queue(
    checks: &dyn CheckRunRepository,
    identity: Identity<'_>,
    mr: &MergeRequest,
    trigger_mode: AiReviewTriggerMode,
) -> Result<(), Error> {
    supersede_older(checks, identity).await?;
    let context = context(identity.mr_id, identity.generation);
    let existing = checks
        .list_check_runs(identity.repo_id, &Oid::new(identity.head_sha.to_owned())?)
        .await?
        .into_iter()
        .find(|check| check.context == context);
    if existing
        .as_ref()
        .is_some_and(|check| check.status == CheckStatus::Completed)
    {
        return Ok(());
    }
    checks
        .upsert_check_run(
            identity.repo_id,
            &Oid::new(identity.head_sha.to_owned())?,
            &context,
            CheckStatus::Queued,
            None,
            details(
                identity,
                mr,
                trigger_mode,
                "incomplete",
                Some("review is queued"),
            ),
            None,
            &[],
        )
        .await?;
    Ok(())
}

pub(crate) async fn complete(
    checks: &dyn CheckRunRepository,
    identity: Identity<'_>,
    mr: &MergeRequest,
    trigger_mode: AiReviewTriggerMode,
    completion: Completion<'_>,
) -> Result<(), Error> {
    let Completion {
        required,
        findings,
        outcome,
        reason,
        scenario_failures,
    } = completion;
    supersede_older(checks, identity).await?;
    let conclusion = conclusion(required, outcome, !scenario_failures.is_empty());
    let annotations = annotations(findings);
    let mut details = details(identity, mr, trigger_mode, outcome, reason);
    details["blocking_evidence"] = json!(scenario_failures);
    let findings_linked_to_failed_scenarios: Vec<_> = findings.iter().filter_map(|finding| {
        let requirement_id = finding.requirement_id.as_deref()?;
        let line = finding.line?;
        let evidence = scenario_failures.iter().find(|failure| failure.requirement_id == requirement_id)?;
        Some(json!({
            "path": finding.file,
            "line": line,
            "requirement_id": requirement_id,
            "consequence": finding.reason,
            "execution_id": evidence.execution_id,
        }))
    }).collect();
    details["findings_linked_to_failed_scenarios"] = json!(findings_linked_to_failed_scenarios);
    checks
        .upsert_check_run(
            identity.repo_id,
            &Oid::new(identity.head_sha.to_owned())?,
            &context(identity.mr_id, identity.generation),
            CheckStatus::Completed,
            Some(conclusion),
            details,
            None,
            &annotations,
        )
        .await?;
    Ok(())
}

pub(crate) fn for_merge_gate(
    checks: &[CheckRun],
    mr_id: Uuid,
    mr_tags: &[String],
    expected: Option<Expected>,
    required_contexts: &[String],
) -> Vec<CheckRun> {
    let required = required_contexts
        .iter()
        .any(|context| context == REQUIRED_CONTEXT);
    let mut relevant: Vec<CheckRun> = checks
        .iter()
        .filter(|check| !check.context.starts_with(CONTEXT_PREFIX))
        .cloned()
        .collect();
    if !required {
        return relevant;
    }
    let Some(Expected {
        head_sha: current_head,
        base_sha: current_base,
        trigger_mode,
        selected_tag: Some(selected_tag),
        process_id,
        process_version,
        generation,
    }) = expected
    else {
        return relevant;
    };
    let mr_id_text = mr_id.to_string();
    let process_id = json!(process_id);
    let process_version = json!(process_version);
    let tags = json!(sorted_tags(mr_tags));
    let candidate = checks
        .iter()
        .filter(|check| {
            check
                .context
                .starts_with(&format!("{CONTEXT_PREFIX}{mr_id}/"))
        })
        .filter(|check| {
            check.details.get("mr_id").and_then(Value::as_str) == Some(mr_id_text.as_str())
                && check.details.get("head_sha").and_then(Value::as_str)
                    == Some(current_head.as_str())
                && check.details.get("base_sha").and_then(Value::as_str)
                    == Some(current_base.as_str())
                && check.details.get("selected_tag").and_then(Value::as_str)
                    == Some(selected_tag.as_str())
                && check.details.get("process_id") == Some(&process_id)
                && check.details.get("process_version") == Some(&process_version)
                && check.details.get("trigger_mode").and_then(Value::as_str)
                    == Some(trigger_mode.as_str())
                && check.details.get("generation").and_then(Value::as_i64) == generation
                && check.details.get("tags") == Some(&tags)
        })
        .max_by_key(|check| {
            check
                .details
                .get("generation")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        });
    if let Some(check) = candidate {
        let mut check = check.clone();
        check.context = REQUIRED_CONTEXT.to_owned();
        relevant.push(check);
    }
    relevant
}

fn conclusion(required: bool, outcome: &str, has_failed_scenario: bool) -> CheckConclusion {
    if !required {
        CheckConclusion::Neutral
    } else if matches!(outcome, "unavailable" | "incomplete") || has_failed_scenario {
        CheckConclusion::Failure
    } else {
        CheckConclusion::Success
    }
}

fn details(
    identity: Identity<'_>,
    mr: &MergeRequest,
    trigger_mode: AiReviewTriggerMode,
    outcome: &str,
    reason: Option<&str>,
) -> Value {
    json!({
        "mr_id": identity.mr_id,
        "head_sha": identity.head_sha,
        "base_sha": identity.base_sha,
        "selected_tag": identity.selected_tag,
        "process_id": identity.process_id,
        "process_version": identity.process_version,
        "generation": identity.generation,
        "trigger_mode": trigger_mode.as_str(),
        "tags": sorted_tags(&mr.tags),
        "outcome": outcome,
        "reason": reason,
    })
}

async fn supersede_older(
    checks: &dyn CheckRunRepository,
    identity: Identity<'_>,
) -> Result<(), Error> {
    let prefix = format!("{CONTEXT_PREFIX}{}/", identity.mr_id);
    for mut old in checks
        .list_check_runs_by_context_prefix(identity.repo_id, &prefix)
        .await?
    {
        let old_generation = old
            .details
            .get("generation")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        if old.context == context(identity.mr_id, identity.generation)
            || old_generation >= identity.generation
            || (old.status == CheckStatus::Completed
                && old.conclusion == Some(CheckConclusion::Stale))
        {
            continue;
        }
        old.context = context(identity.mr_id, old_generation);
        let annotations: Vec<NewAnnotation> = old
            .annotations
            .iter()
            .map(|annotation| NewAnnotation {
                file_path: annotation.file_path.clone(),
                line: annotation.line,
                message: annotation.message.clone(),
            })
            .collect();
        checks
            .upsert_check_run(
                identity.repo_id,
                &old.sha,
                &old.context,
                CheckStatus::Completed,
                Some(CheckConclusion::Stale),
                json!({"mr_id": identity.mr_id, "generation": old_generation, "outcome": "stale"}),
                old.target_url.as_deref(),
                &annotations,
            )
            .await?;
    }
    Ok(())
}

fn annotations(findings: &[ValidatedFinding]) -> Vec<NewAnnotation> {
    findings
        .iter()
        .filter_map(|finding| {
            let line = i32::try_from(finding.line?).ok()?;
            Some(NewAnnotation {
                file_path: finding.file.clone(),
                line,
                message: format!(
                    "{}: {}\n{}",
                    finding.severity.as_str(),
                    finding.title,
                    finding.reason
                ),
            })
        })
        .collect()
}

fn sorted_tags(tags: &[String]) -> Vec<String> {
    let mut tags = tags.to_vec();
    tags.sort();
    tags
}

pub(crate) fn is_required(branch: &str, rules: &[metadata::BranchProtection]) -> bool {
    let ref_name = format!("refs/heads/{branch}");
    metadata::matching_rule(rules, &ref_name).is_some_and(|rule| {
        rule.required_check_contexts
            .iter()
            .any(|context| context == REQUIRED_CONTEXT)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::ai_review_findings::{FindingCategory, FindingSeverity};
    use chrono::Utc;

    fn check(mr_id: Uuid, generation: i64, base_sha: &str, tags: &[String]) -> CheckRun {
        CheckRun {
            id: Uuid::new_v4(),
            repo_id: RepoId::generate(),
            sha: Oid::new("a".repeat(40)).unwrap(),
            context: context(mr_id, generation),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: json!({
                "mr_id": mr_id,
                "head_sha": "a".repeat(40),
                "base_sha": base_sha,
                "selected_tag": "AI Review",
                "process_id": null,
                "process_version": null,
                "generation": generation,
                "trigger_mode": "title",
                "tags": sorted_tags(tags),
            }),
            target_url: None,
            annotations: vec![],
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn only_the_current_mr_generation_and_identity_satisfies_required_review() {
        let mr_id = Uuid::new_v4();
        let tags = vec!["urgent".to_owned()];
        let check = check(mr_id, 7, "base", &tags);
        let required = vec![REQUIRED_CONTEXT.to_owned()];
        let expected = Expected {
            head_sha: "a".repeat(40),
            base_sha: "base".to_owned(),
            trigger_mode: AiReviewTriggerMode::Title,
            selected_tag: Some("AI Review".to_owned()),
            process_id: None,
            process_version: None,
            generation: Some(7),
        };

        let current = for_merge_gate(
            std::slice::from_ref(&check),
            mr_id,
            &tags,
            Some(expected.clone()),
            &required,
        );
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].context, REQUIRED_CONTEXT);

        let mut stale = expected;
        stale.generation = Some(8);
        assert!(
            for_merge_gate(
                std::slice::from_ref(&check),
                mr_id,
                &tags,
                Some(stale),
                &required
            )
            .is_empty()
        );
        assert!(
            for_merge_gate(std::slice::from_ref(&check), mr_id, &tags, None, &required).is_empty()
        );
    }

    #[test]
    fn advisory_review_never_enters_the_merge_gate() {
        let mr_id = Uuid::new_v4();
        let tags = vec![];
        let check = check(mr_id, 1, "base", &tags);
        let projected = for_merge_gate(&[check], mr_id, &tags, None, &[]);
        assert!(projected.is_empty());
    }

    #[test]
    fn required_results_follow_the_gate_outcome_table() {
        assert_eq!(conclusion(true, "passed", false), CheckConclusion::Success);
        assert_eq!(
            conclusion(true, "findings", false),
            CheckConclusion::Success
        );
        assert_eq!(conclusion(true, "findings", true), CheckConclusion::Failure);
        assert_eq!(
            conclusion(true, "incomplete", false),
            CheckConclusion::Failure
        );
        assert_eq!(
            conclusion(true, "unavailable", false),
            CheckConclusion::Failure
        );
        assert_eq!(
            conclusion(false, "findings", true),
            CheckConclusion::Neutral
        );
        assert_eq!(
            conclusion(false, "unavailable", false),
            CheckConclusion::Neutral
        );
    }

    #[test]
    fn only_line_anchored_findings_become_check_annotations() {
        let findings = [
            ValidatedFinding {
                category: FindingCategory::Correctness,
                severity: FindingSeverity::Critical,
                file: "src/lib.rs".to_owned(),
                line: Some(8),
                title: "Bad state".to_owned(),
                identity_title: None,
                requirement_id: None,
                reason: "the invariant can be violated".to_owned(),
                provenance: vec![1],
            },
            ValidatedFinding {
                category: FindingCategory::Tests,
                severity: FindingSeverity::Major,
                file: "tests/lib.rs".to_owned(),
                line: None,
                title: "Missing test".to_owned(),
                identity_title: None,
                requirement_id: None,
                reason: "the behavior has no coverage".to_owned(),
                provenance: vec![1],
            },
        ];
        let result = annotations(&findings);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].file_path, "src/lib.rs");
        assert_eq!(result[0].line, 8);
    }
}
