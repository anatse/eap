//! Evidence gate (evidence-gated-transitions, REQ-EGT-002): which `requires` of a transition the Evidence of a change closes.
//!
//! The function is pure. The caller supplies the commits linked to the change and the Evidence rows; it decides nothing about where
//! the answer is used. Which statements are proof stays in `metadata::evidence::satisfies` (EVG-D7): this module only picks, per
//! commit and question, the row that is current, and asks `satisfies` whether that row closes the question.
//!
//! **The rule (EGT-D6).** A requirement is closed when it is closed on every linked commit. On one commit and one question the last
//! row decides, so a later red check cancels an earlier green one and a later green one closes an earlier red one. A statement that is
//! not about the question (`agent.reported` above all) is not a row of the question: it neither closes it nor cancels a row that does.
//! Rows with the same `produced_at` that disagree decide against the requirement, so the answer does not depend on row order.
//! With no linked commit nothing is closed.

use metadata::evidence::{satisfies, Evidence, Satisfied, SubjectKind};
use serde::Serialize;
use uuid::Uuid;

use crate::{ProductProcessAdapter, ProductProcessCondition, ProductProcessDefinition, ProductProcessExecutionMode, ProductProcessRequirement, ProductProcessTrack, ProductProcessTransition, ProductProcessTransitionKind};

/// One requirement of a transition and what the Evidence says about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementStatus {
    pub requirement: ProductProcessRequirement,
    pub state: RequirementState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RequirementState {
    /// Closed on every linked commit; `evidence_ids` are the rows that close it, one per commit, in the order of the commits.
    Met { evidence_ids: Vec<Uuid> },
    /// Not closed; one gap for every linked commit where it is not.
    Unmet { gaps: Vec<RequirementGap> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "gap", rename_all = "snake_case")]
pub enum RequirementGap {
    /// The change has no linked commit, so there is nothing a check could have run on.
    NoCommits,
    /// No statement about the question exists for this commit.
    NoStatement { commit: String },
    /// The current statement for this commit does not close the question.
    NotPassed { commit: String, evidence_id: Uuid },
}

/// The status of every requirement, in the order of `requires`.
pub fn evaluate_requirements(requires: &[ProductProcessRequirement], commits: &[String], evidence: &[Evidence]) -> Vec<RequirementStatus> {
    let mut linked: Vec<&String> = Vec::new();
    for commit in commits {
        if !linked.contains(&commit) {
            linked.push(commit);
        }
    }
    requires
        .iter()
        .map(|requirement| {
            if linked.is_empty() {
                return RequirementStatus { requirement: requirement.clone(), state: RequirementState::Unmet { gaps: vec![RequirementGap::NoCommits] } };
            }
            let mut closed_by = Vec::new();
            let mut gaps = Vec::new();
            for commit in linked.iter().copied() {
                match current_row(requirement, commit, evidence) {
                    Current::None => gaps.push(RequirementGap::NoStatement { commit: commit.clone() }),
                    Current::Closes(id) => closed_by.push(id),
                    Current::Fails(id) => gaps.push(RequirementGap::NotPassed { commit: commit.clone(), evidence_id: id }),
                }
            }
            let state = if gaps.is_empty() { RequirementState::Met { evidence_ids: closed_by } } else { RequirementState::Unmet { gaps } };
            RequirementStatus { requirement: requirement.clone(), state }
        })
        .collect()
}

/// The requirements the Evidence does not close, with their gaps. Empty means the transition may run on its `requires`.
pub fn unmet_requirements(requires: &[ProductProcessRequirement], commits: &[String], evidence: &[Evidence]) -> Vec<RequirementStatus> {
    evaluate_requirements(requires, commits, evidence)
        .into_iter()
        .filter(|status| matches!(status.state, RequirementState::Unmet { .. }))
        .collect()
}

enum Current {
    None,
    Closes(Uuid),
    Fails(Uuid),
}

/// The current row of one question on one commit: the latest `produced_at`; a tie that disagrees fails.
fn current_row(requirement: &ProductProcessRequirement, commit: &str, evidence: &[Evidence]) -> Current {
    let rows: Vec<&Evidence> = evidence.iter().filter(|row| row.subject_ref == commit && speaks_to(requirement, row)).collect();
    let Some(latest) = rows.iter().map(|row| row.produced_at).max() else {
        return Current::None;
    };
    let mut tied: Vec<&Evidence> = rows.into_iter().filter(|row| row.produced_at == latest).collect();
    tied.sort_by_key(|row| row.id);
    match tied.iter().find(|row| !closes(requirement, row)) {
        Some(failing) => Current::Fails(failing.id),
        None => Current::Closes(tied[0].id),
    }
}

/// Whether a row is a statement about the question. A row that is about it but does not close it counts as a "no".
fn speaks_to(requirement: &ProductProcessRequirement, row: &Evidence) -> bool {
    if row.subject_kind != SubjectKind::Commit.as_str() {
        return false;
    }
    match requirement {
        ProductProcessRequirement::CheckPassed { context } => row.predicate_type == "check.completed" && row.predicate["context"].as_str() == Some(context),
        ProductProcessRequirement::ValidationPassed {} => row.predicate_type == "validation.completed",
    }
}

fn closes(requirement: &ProductProcessRequirement, row: &Evidence) -> bool {
    satisfies(row).iter().any(|answer| match (requirement, answer) {
        (ProductProcessRequirement::CheckPassed { context }, Satisfied::CheckPassed { context: closed }) => context == closed,
        (ProductProcessRequirement::ValidationPassed {}, Satisfied::ValidationPassed { implementation_sha }) => *implementation_sha == row.subject_ref,
        _ => false,
    })
}

/// Whether the platform applies the `requires` of a transition as a condition of advancing (REQ-EGT-003).
///
/// `requires` is checked where code moves the stage forward itself: the Discovery stage of a Git launch and the human review. Every
/// other stage, `checks` above all, is derived from observed state (EGT-D5 = A); for it `requires` only describes what the Evidence
/// says now and decides nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TransitionEnforcement {
    Enforced,
    Observed { note: String },
}

pub fn transition_enforcement(process: &ProductProcessDefinition, transition: &ProductProcessTransition) -> TransitionEnforcement {
    // An execution of an observation-mode definition (schema version 1) is never advanced by code: the controller owns stages only
    // when the definition opts in, so no stage of it applies `requires`.
    if process.execution_mode != ProductProcessExecutionMode::ControllerDriven {
        return TransitionEnforcement::Observed {
            note: "the process runs in observation mode: the platform does not advance its stages, so the requirements are not applied as a condition of advancing, and the answer only shows what the Evidence says now".to_owned(),
        };
    }
    let advanced_by_code = process.stages.iter().find(|stage| stage.id == transition.from).is_some_and(|stage| {
        transition.kind == ProductProcessTransitionKind::Forward
            && ((stage.track == ProductProcessTrack::Discovery && stage.adapter == ProductProcessAdapter::DiscussionIntent && transition.condition == ProductProcessCondition::Always)
                || (stage.adapter == ProductProcessAdapter::Review && stage.id == "review" && transition.condition == ProductProcessCondition::ReviewResolved))
    });
    if advanced_by_code {
        return TransitionEnforcement::Enforced;
    }
    TransitionEnforcement::Observed {
        note: format!(
            "stage {} is observed, not advanced by the platform: the requirements are not applied as a condition of advancing, and the answer only shows what the Evidence says now",
            transition.from
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};
    use serde_json::{json, Value};

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn row(subject_kind: &str, subject: &str, predicate_type: &str, predicate: Value, second: i64) -> Evidence {
        Evidence {
            id: Uuid::new_v4(),
            digest: "0".repeat(64),
            repo_id: Uuid::nil(),
            subject_kind: subject_kind.to_owned(),
            subject_ref: subject.to_owned(),
            predicate_type: predicate_type.to_owned(),
            predicate,
            produced_by_kind: "external_system".to_owned(),
            produced_by_id: "test".to_owned(),
            repository_change_id: None,
            agent_task_id: None,
            produced_at: Utc.with_ymd_and_hms(2026, 10, 27, 9, 0, 0).unwrap() + Duration::seconds(second),
        }
    }

    fn check(commit: &str, context: &str, conclusion: &str, second: i64) -> Evidence {
        row("commit", commit, "check.completed", json!({ "context": context, "conclusion": conclusion }), second)
    }

    fn reported(outcome: &str, second: i64) -> Evidence {
        row("agent_run", &Uuid::new_v4().to_string(), "agent.reported", json!({ "outcome": outcome, "status": "completed" }), second)
    }

    fn needs_check(context: &str) -> Vec<ProductProcessRequirement> {
        vec![ProductProcessRequirement::CheckPassed { context: context.to_owned() }]
    }

    fn commits(list: &[&str]) -> Vec<String> {
        list.iter().map(|commit| (*commit).to_owned()).collect()
    }

    #[test]
    fn an_agent_report_closes_nothing_whatever_its_outcome() {
        let evidence = [reported("success", 1), reported("verified", 2), reported("tests pass", 3)];
        let unmet = unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &evidence);
        assert_eq!(unmet.len(), 1);
        // A report that names the commit itself, under either kind of subject, is still only a message.
        let on_the_commit = [
            row("commit", A, "agent.reported", json!({ "outcome": "success", "status": "completed", "context": "ci/unit", "conclusion": "success" }), 4),
            row("agent_run", A, "agent.reported", json!({ "outcome": "success", "status": "completed", "context": "ci/unit", "conclusion": "success" }), 5),
        ];
        assert_eq!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &on_the_commit).len(), 1);
        assert_eq!(unmet_requirements(&[ProductProcessRequirement::ValidationPassed {}], &commits(&[A]), &on_the_commit).len(), 1);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: A.to_owned() }] });
    }

    #[test]
    fn a_passed_check_of_the_context_on_the_commit_closes_it_and_names_the_row() {
        let green = check(A, "ci/unit", "success", 1);
        let status = evaluate_requirements(&needs_check("ci/unit"), &commits(&[A]), std::slice::from_ref(&green));
        assert_eq!(status[0].state, RequirementState::Met { evidence_ids: vec![green.id] });
        assert!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[green]).is_empty());
    }

    #[test]
    fn a_later_red_check_cancels_an_earlier_green_one_on_the_same_commit_and_context() {
        let (green, red) = (check(A, "ci/unit", "success", 1), check(A, "ci/unit", "failure", 2));
        let unmet = unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[green, red.clone()]);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NotPassed { commit: A.to_owned(), evidence_id: red.id }] });
    }

    #[test]
    fn the_order_is_the_time_of_the_rows_and_not_their_position() {
        let (green, red) = (check(A, "ci/unit", "success", 2), check(A, "ci/unit", "failure", 1));
        assert!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[green.clone(), red.clone()]).is_empty(), "the green row is the later one");
        assert!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[red, green]).is_empty(), "and so in either position");
    }

    #[test]
    fn a_green_check_after_a_red_one_closes_the_requirement() {
        let (red, green) = (check(A, "ci/unit", "failure", 1), check(A, "ci/unit", "success", 2));
        assert!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[red, green]).is_empty());
    }

    #[test]
    fn a_report_after_a_green_check_does_not_cancel_it() {
        let late_report = row("commit", A, "agent.reported", json!({ "outcome": "failure", "context": "ci/unit", "conclusion": "failure" }), 3);
        let evidence = [check(A, "ci/unit", "success", 1), reported("failure", 2), late_report];
        assert!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &evidence).is_empty());
    }

    #[test]
    fn another_context_does_not_close_the_requirement() {
        let unmet = unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[check(A, "ci/lint", "success", 1)]);
        assert_eq!(unmet.len(), 1);
    }

    #[test]
    fn a_red_check_of_another_context_does_not_cancel_a_green_one() {
        let evidence = [check(A, "ci/unit", "success", 1), check(A, "ci/lint", "failure", 2)];
        assert!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &evidence).is_empty());
    }

    #[test]
    fn the_requirement_must_be_closed_on_every_linked_commit() {
        let green_on_a = check(A, "ci/unit", "success", 1);
        let unmet = unmet_requirements(&needs_check("ci/unit"), &commits(&[A, B]), std::slice::from_ref(&green_on_a));
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: B.to_owned() }] });
        let green_on_b = check(B, "ci/unit", "success", 2);
        let status = evaluate_requirements(&needs_check("ci/unit"), &commits(&[A, B]), &[green_on_a.clone(), green_on_b.clone()]);
        assert_eq!(status[0].state, RequirementState::Met { evidence_ids: vec![green_on_a.id, green_on_b.id] });
    }

    #[test]
    fn a_red_check_on_an_earlier_commit_still_blocks_when_the_later_commit_is_green() {
        let evidence = [check(A, "ci/unit", "failure", 1), check(B, "ci/unit", "success", 2)];
        assert_eq!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A, B]), &evidence).len(), 1);
    }

    #[test]
    fn a_change_without_commits_closes_nothing_even_when_rows_exist() {
        let unmet = unmet_requirements(&needs_check("ci/unit"), &[], &[check(A, "ci/unit", "success", 1)]);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoCommits] });
    }

    #[test]
    fn rows_of_the_same_moment_that_disagree_decide_against_the_requirement_in_any_order() {
        let (green, red) = (check(A, "ci/unit", "success", 5), check(A, "ci/unit", "failure", 5));
        assert_eq!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[green.clone(), red.clone()]).len(), 1);
        assert_eq!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[red, green]).len(), 1);
    }

    #[test]
    fn a_validation_requirement_follows_the_same_rule() {
        let requires = vec![ProductProcessRequirement::ValidationPassed {}];
        let validation = |status: &str, second: i64| row("commit", A, "validation.completed", json!({ "status": status, "manifest_sha256": "a".repeat(64) }), second);
        assert!(unmet_requirements(&requires, &commits(&[A]), &[validation("succeeded", 1)]).is_empty());
        assert_eq!(unmet_requirements(&requires, &commits(&[A]), &[validation("succeeded", 1), validation("failed", 2)]).len(), 1);
        assert_eq!(unmet_requirements(&requires, &commits(&[A]), &[check(A, "ci/unit", "success", 1)]).len(), 1, "a check is not a validation");
    }

    #[test]
    fn a_statement_about_another_kind_of_subject_is_not_a_row_of_the_question() {
        let on_a_run = row("agent_run", A, "check.completed", json!({ "context": "ci/unit", "conclusion": "success" }), 1);
        assert_eq!(unmet_requirements(&needs_check("ci/unit"), &commits(&[A]), &[on_a_run]).len(), 1);
    }

    #[test]
    fn no_requirements_means_nothing_is_unmet_and_repeated_commits_count_once() {
        assert!(unmet_requirements(&[], &[], &[]).is_empty());
        let green = check(A, "ci/unit", "success", 1);
        let status = evaluate_requirements(&needs_check("ci/unit"), &commits(&[A, A]), std::slice::from_ref(&green));
        assert_eq!(status[0].state, RequirementState::Met { evidence_ids: vec![green.id] });
    }

    fn checked_in() -> ProductProcessDefinition {
        crate::parse_product_process("ai-product-lifecycle", include_str!("../../../openspec/processes/ai-product-lifecycle.yaml")).unwrap().definition
    }

    #[test]
    fn only_the_stages_code_advances_are_enforced_and_checks_is_named_observed() {
        let process = checked_in();
        let by_id = |id: &str| process.transitions.iter().find(|transition| transition.id == id).unwrap_or_else(|| panic!("transition {id}"));
        assert_eq!(transition_enforcement(&process, by_id("problem_to_hypothesis")), TransitionEnforcement::Enforced);
        assert_eq!(transition_enforcement(&process, by_id("review_to_acceptance")), TransitionEnforcement::Enforced);
        match transition_enforcement(&process, by_id("checks_to_dev_verification")) {
            TransitionEnforcement::Observed { note } => assert!(note.contains("stage checks is observed"), "{note}"),
            other => panic!("checks is observed, got {other:?}"),
        }
    }

    #[test]
    fn a_process_in_observation_mode_enforces_no_transition_not_even_discovery() {
        let mut process = checked_in();
        process.execution_mode = ProductProcessExecutionMode::Observation;
        let by_id = |id: &str| process.transitions.iter().find(|transition| transition.id == id).unwrap_or_else(|| panic!("transition {id}"));
        for id in ["problem_to_hypothesis", "review_to_acceptance", "checks_to_dev_verification"] {
            match transition_enforcement(&process, by_id(id)) {
                TransitionEnforcement::Observed { note } => assert!(note.contains("observation mode"), "{id}: {note}"),
                other => panic!("{id} must be observed in observation mode, got {other:?}"),
            }
        }
    }
}
