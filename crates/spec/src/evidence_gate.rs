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
//!
//! **Coverage (review-approval-covers-ancestors, EVR-D1).** For `review_approved` alone, a commit is also closed by the decisions on a
//! head of the change that contains it. Which heads contain which commit is a fact of git; the caller supplies it as a [`ReviewCoverage`]
//! and this module stays free of git. Without coverage a commit is contained only by itself.

use std::collections::BTreeMap;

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

/// For a commit of the change, the other commits of the change that contain it (it is their ancestor). The commit itself is not listed:
/// it always contains itself. Only commits that are linked to the change count (EVR-D3); the function ignores any other entry.
pub type ReviewCoverage = BTreeMap<String, Vec<String>>;

/// The status of every requirement, in the order of `requires`. A commit is contained only by itself (EVR-D6).
pub fn evaluate_requirements(requires: &[ProductProcessRequirement], commits: &[String], evidence: &[Evidence]) -> Vec<RequirementStatus> {
    evaluate_requirements_covered(requires, commits, evidence, &ReviewCoverage::new())
}

/// [`evaluate_requirements`] with the heads that contain each commit; the coverage applies to `review_approved` only (EVR-D1).
pub fn evaluate_requirements_covered(requires: &[ProductProcessRequirement], commits: &[String], evidence: &[Evidence], coverage: &ReviewCoverage) -> Vec<RequirementStatus> {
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
                match current_row(requirement, commit, &linked, evidence, coverage) {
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
    unmet_requirements_covered(requires, commits, evidence, &ReviewCoverage::new())
}

/// [`unmet_requirements`] with the heads that contain each commit.
pub fn unmet_requirements_covered(requires: &[ProductProcessRequirement], commits: &[String], evidence: &[Evidence], coverage: &ReviewCoverage) -> Vec<RequirementStatus> {
    evaluate_requirements_covered(requires, commits, evidence, coverage)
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
fn current_row(requirement: &ProductProcessRequirement, commit: &str, linked: &[&String], evidence: &[Evidence], coverage: &ReviewCoverage) -> Current {
    if matches!(requirement, ProductProcessRequirement::ReviewApproved {}) {
        return covered_review_current(requirement, commit, linked, evidence, coverage);
    }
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

/// `review_approved` on one commit with its covering heads (review-approval-covers-ancestors EVR-D1). The candidates are the commit and the
/// commits of the change that contain it, each read by [`review_current`] on its own rows. The commit is closed when any candidate is, by
/// the row that closes that candidate (the commit's own first). If none is closed but some candidate has rows, the commit is open on the
/// row of the head that decides the refusal: one with a standing request for changes, else the latest.
fn covered_review_current(requirement: &ProductProcessRequirement, commit: &str, linked: &[&String], evidence: &[Evidence], coverage: &ReviewCoverage) -> Current {
    let mut heads: Vec<&str> = vec![commit];
    for head in coverage.get(commit).into_iter().flatten() {
        if linked.iter().any(|known| known.as_str() == head) && !heads.contains(&head.as_str()) {
            heads.push(head);
        }
    }
    let mut failing: Vec<Uuid> = Vec::new();
    for head in heads {
        let rows: Vec<&Evidence> = evidence.iter().filter(|row| row.subject_ref == head && speaks_to(requirement, row)).collect();
        if rows.is_empty() {
            continue;
        }
        match review_current(requirement, &rows) {
            Current::Closes(id) => return Current::Closes(id),
            Current::Fails(id) => failing.push(id),
            Current::None => {}
        }
    }
    let row_of = |id: Uuid| evidence.iter().find(|row| row.id == id).expect("a failing row comes from the evidence");
    let deciding = failing.iter().copied().filter(|id| row_of(*id).predicate["state"] == "changes_requested").max_by_key(|id| (row_of(*id).produced_at, *id))
        .or_else(|| failing.iter().copied().max_by_key(|id| (row_of(*id).produced_at, *id)));
    deciding.map_or(Current::None, Current::Fails)
}

/// The current state of `review_approved` on one commit (evidence-producers EVP-D4). The question is not answered by one row: each reviewer's
/// latest decision on the commit stands, and the requirement is closed when at least one of those is a person's approval and none is a
/// request for changes. A request for changes stays until the same reviewer decides again. An approval by an agent is a decision that
/// closes nothing and cancels nothing. Two decisions of one reviewer at the same instant that disagree stand as the request.
fn review_current(requirement: &ProductProcessRequirement, rows: &[&Evidence]) -> Current {
    let is_request = |row: &Evidence| row.predicate["state"] == "changes_requested";
    let mut reviewers: Vec<&str> = rows.iter().map(|row| row.predicate["reviewer"].as_str().unwrap_or("")).collect();
    reviewers.sort_unstable();
    reviewers.dedup();
    let mut standing: Vec<&Evidence> = Vec::new();
    for reviewer in reviewers {
        let own: Vec<&Evidence> = rows.iter().copied().filter(|row| row.predicate["reviewer"].as_str().unwrap_or("") == reviewer).collect();
        let latest = own.iter().map(|row| row.produced_at).max().expect("a reviewer in the list has a row");
        let mut tied: Vec<&Evidence> = own.into_iter().filter(|row| row.produced_at == latest).collect();
        tied.sort_by_key(|row| row.id);
        standing.push(tied.iter().copied().find(|row| is_request(row)).or_else(|| tied.iter().copied().find(|row| closes(requirement, row))).unwrap_or(tied[0]));
    }
    let latest_of = |mut list: Vec<&Evidence>| {
        list.sort_by_key(|row| (row.produced_at, row.id));
        list.last().map(|row| row.id)
    };
    if let Some(id) = latest_of(standing.iter().copied().filter(|row| is_request(row)).collect()) {
        return Current::Fails(id);
    }
    match latest_of(standing.iter().copied().filter(|row| closes(requirement, row)).collect()) {
        Some(id) => Current::Closes(id),
        None => Current::Fails(latest_of(standing).expect("a commit with rows has a standing decision")),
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
        ProductProcessRequirement::DevVerified {} => row.predicate_type == "dev_verification.completed",
        ProductProcessRequirement::ReviewApproved {} => row.predicate_type == "review.submitted",
    }
}

fn closes(requirement: &ProductProcessRequirement, row: &Evidence) -> bool {
    satisfies(row).iter().any(|answer| match (requirement, answer) {
        (ProductProcessRequirement::CheckPassed { context }, Satisfied::CheckPassed { context: closed }) => context == closed,
        (ProductProcessRequirement::ValidationPassed {}, Satisfied::ValidationPassed { implementation_sha }) => *implementation_sha == row.subject_ref,
        (ProductProcessRequirement::DevVerified {}, Satisfied::DevVerified { commit }) => *commit == row.subject_ref,
        (ProductProcessRequirement::ReviewApproved {}, Satisfied::ReviewApproved { .. }) => true,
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
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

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

    fn dev(commit: &str, status: &str, versions_match: bool, second: i64) -> Evidence {
        row("commit", commit, "dev_verification.completed", json!({ "status": status, "versions_match": versions_match, "session_id": Uuid::new_v4() }), second)
    }

    fn decision(commit: &str, reviewer: &str, state: &str, author_kind: &str, second: i64) -> Evidence {
        row("commit", commit, "review.submitted", json!({ "state": state, "author_kind": author_kind, "reviewer": reviewer, "mr_id": Uuid::nil() }), second)
    }

    fn dev_verified() -> Vec<ProductProcessRequirement> {
        vec![ProductProcessRequirement::DevVerified {}]
    }

    fn review_approved() -> Vec<ProductProcessRequirement> {
        vec![ProductProcessRequirement::ReviewApproved {}]
    }

    fn is_met(requires: &[ProductProcessRequirement], list: &[&str], evidence: &[Evidence]) -> bool {
        unmet_requirements(requires, &commits(list), evidence).is_empty()
    }

    /// evidence-producers REQ-EVP-003, EVP-D3: closed only by a verification that succeeded and found the versions it asked for.
    #[test]
    fn dev_verified_is_closed_by_a_succeeded_verification_whose_versions_match_and_by_nothing_else() {
        assert!(is_met(&dev_verified(), &[A], &[dev(A, "succeeded", true, 1)]));
        for (status, versions_match) in [("succeeded", false), ("contaminated", false), ("contaminated", true), ("failed", false), ("unknown", false)] {
            let evidence = [dev(A, status, versions_match, 1)];
            let unmet = unmet_requirements(&dev_verified(), &commits(&[A]), &evidence);
            assert_eq!(unmet.len(), 1, "{status}/{versions_match} must not close dev_verified");
            assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NotPassed { commit: A.to_owned(), evidence_id: evidence[0].id }] }, "{status}/{versions_match}");
        }
        // No statement at all is a different gap from a statement that says no.
        let unmet = unmet_requirements(&dev_verified(), &commits(&[A]), &[]);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: A.to_owned() }] });
    }

    #[test]
    fn the_last_dev_verification_of_a_commit_decides_and_another_commit_does_not_count() {
        assert!(!is_met(&dev_verified(), &[A], &[dev(A, "succeeded", true, 1), dev(A, "contaminated", false, 2)]), "a later contaminated stand cancels an earlier success");
        assert!(is_met(&dev_verified(), &[A], &[dev(A, "failed", false, 1), dev(A, "succeeded", true, 2)]), "a later success closes an earlier failure");
        assert!(!is_met(&dev_verified(), &[A, B], &[dev(A, "succeeded", true, 1)]), "every linked commit needs its own verification");
        assert!(is_met(&dev_verified(), &[A, B], &[dev(A, "succeeded", true, 1), dev(B, "succeeded", true, 2)]));
        assert!(!is_met(&dev_verified(), &[B], &[dev(A, "succeeded", true, 1)]), "a verification of another commit says nothing about this one");
    }

    #[test]
    fn an_agent_report_and_a_check_close_neither_new_kind() {
        let noise = [
            reported("success", 1),
            row("commit", A, "agent.reported", json!({ "outcome": "success", "status": "succeeded", "versions_match": true, "state": "approved", "author_kind": "human", "reviewer": "bob" }), 2),
            check(A, "ci/unit", "success", 3),
        ];
        assert!(!is_met(&dev_verified(), &[A], &noise));
        assert!(!is_met(&review_approved(), &[A], &noise));
    }

    /// evidence-producers REQ-EVP-003, EVP-D4: a person's approval closes it, an agent's does not, a reviewer's latest word counts.
    #[test]
    fn review_approved_needs_a_human_approval_and_an_agent_approval_alone_does_not_close_it() {
        assert!(is_met(&review_approved(), &[A], &[decision(A, "bob", "approved", "human", 1)]));
        let agent_only = [decision(A, "bot", "approved", "agent", 1)];
        let unmet = unmet_requirements(&review_approved(), &commits(&[A]), &agent_only);
        assert_eq!(unmet.len(), 1, "an approval by an agent must not close review_approved");
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NotPassed { commit: A.to_owned(), evidence_id: agent_only[0].id }] });
        assert!(is_met(&review_approved(), &[A], &[decision(A, "bot", "approved", "agent", 1), decision(A, "bob", "approved", "human", 2)]), "an agent next to a person does not hurt");
        let unmet = unmet_requirements(&review_approved(), &commits(&[A]), &[]);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: A.to_owned() }] });
    }

    #[test]
    fn a_reviewers_latest_decision_counts_and_a_request_for_changes_cancels_an_approval() {
        // The same reviewer approves, then asks for changes: the request stands. Then approves again: the approval stands.
        assert!(!is_met(&review_approved(), &[A], &[decision(A, "bob", "approved", "human", 1), decision(A, "bob", "changes_requested", "human", 2)]));
        assert!(is_met(&review_approved(), &[A], &[decision(A, "bob", "changes_requested", "human", 1), decision(A, "bob", "approved", "human", 2)]));
        // Another reviewer's request for changes is still open next to a person's approval; their own later approval lifts it.
        let carol_asks = [decision(A, "bob", "approved", "human", 1), decision(A, "carol", "changes_requested", "human", 2)];
        assert!(!is_met(&review_approved(), &[A], &carol_asks));
        let mut lifted = carol_asks.to_vec();
        lifted.push(decision(A, "carol", "approved", "human", 3));
        assert!(is_met(&review_approved(), &[A], &lifted));
        // An agent's request for changes counts like anyone's: the work is not accepted while it stands.
        assert!(!is_met(&review_approved(), &[A], &[decision(A, "bob", "approved", "human", 1), decision(A, "bot", "changes_requested", "agent", 2)]));
        // Two decisions of one reviewer at the same instant that disagree decide against the requirement.
        assert!(!is_met(&review_approved(), &[A], &[decision(A, "bob", "approved", "human", 1), decision(A, "bob", "changes_requested", "human", 1)]));
    }

    #[test]
    fn an_approval_of_an_older_head_does_not_close_the_requirement_for_the_new_one() {
        let evidence = [decision(A, "bob", "approved", "human", 1)];
        assert!(is_met(&review_approved(), &[A], &evidence));
        let unmet = unmet_requirements(&review_approved(), &commits(&[B]), &evidence);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: B.to_owned() }] });
        assert!(!is_met(&review_approved(), &[A, B], &evidence), "every linked commit needs its own approval");
    }

    #[test]
    fn the_row_that_closes_review_approved_is_a_human_approval_of_the_commit() {
        let evidence = [decision(A, "bot", "approved", "agent", 1), decision(A, "bob", "approved", "human", 2), decision(A, "carol", "approved", "human", 3)];
        let statuses = evaluate_requirements(&review_approved(), &commits(&[A]), &evidence);
        match &statuses[0].state {
            RequirementState::Met { evidence_ids } => assert_eq!(evidence_ids, &vec![evidence[2].id], "the latest human approval is the row that closes it"),
            other => panic!("expected Met, got {other:?}"),
        }
    }

    fn covered(pairs: &[(&str, &[&str])]) -> ReviewCoverage {
        pairs.iter().map(|(commit, heads)| ((*commit).to_owned(), heads.iter().map(|head| (*head).to_owned()).collect())).collect()
    }

    fn unmet_covered(requires: &[ProductProcessRequirement], list: &[&str], evidence: &[Evidence], coverage: &ReviewCoverage) -> Vec<RequirementStatus> {
        unmet_requirements_covered(requires, &commits(list), evidence, coverage)
    }

    /// review-approval-covers-ancestors REQ-EVP-003 (EVR-D1, EVR-D5): the approval of the head closes its ancestor, and the row that closes
    /// the ancestor is the row of the head.
    #[test]
    fn an_approval_of_a_head_closes_its_ancestor_by_the_row_of_the_head() {
        let evidence = [decision(B, "bob", "approved", "human", 1)];
        let coverage = covered(&[(A, &[B])]);
        assert!(unmet_covered(&review_approved(), &[A, B], &evidence, &coverage).is_empty());
        let statuses = evaluate_requirements_covered(&review_approved(), &commits(&[A, B]), &evidence, &coverage);
        assert_eq!(statuses[0].state, RequirementState::Met { evidence_ids: vec![evidence[0].id, evidence[0].id] }, "one row per commit, the head's for both");
        assert!(!is_met(&review_approved(), &[A, B], &evidence), "without coverage the ancestor has no statement, as before");
    }

    #[test]
    fn the_row_of_the_commit_itself_closes_it_before_the_row_of_a_head() {
        let evidence = [decision(A, "bob", "approved", "human", 1), decision(B, "bob", "approved", "human", 2)];
        let statuses = evaluate_requirements_covered(&review_approved(), &commits(&[A, B]), &evidence, &covered(&[(A, &[B])]));
        assert_eq!(statuses[0].state, RequirementState::Met { evidence_ids: vec![evidence[0].id, evidence[1].id] });
    }

    /// A commit added after the approved head is open until a head that contains it is approved.
    #[test]
    fn a_commit_after_the_approved_head_stays_open() {
        let evidence = [decision(A, "bob", "approved", "human", 1)];
        let coverage = covered(&[(B, &[])]);
        let unmet = unmet_covered(&review_approved(), &[A, B], &evidence, &coverage);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: B.to_owned() }] });
    }

    /// A request for changes on the head takes the closing back from its ancestors, and the refusal names the row of the request.
    #[test]
    fn a_request_for_changes_on_the_head_opens_its_ancestors() {
        let evidence = [decision(B, "bob", "approved", "human", 1), decision(B, "carol", "changes_requested", "human", 2)];
        let coverage = covered(&[(A, &[B])]);
        let unmet = unmet_covered(&review_approved(), &[A, B], &evidence, &coverage);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![
            RequirementGap::NotPassed { commit: A.to_owned(), evidence_id: evidence[1].id },
            RequirementGap::NotPassed { commit: B.to_owned(), evidence_id: evidence[1].id },
        ] });
    }

    /// Another head approved on its own closes the ancestor, whatever a request on a different head says about that head (EVR-D1 item 3).
    #[test]
    fn an_ancestor_is_closed_by_any_approved_head_that_contains_it() {
        let evidence = [decision(B, "carol", "changes_requested", "human", 2), decision(C, "bob", "approved", "human", 3)];
        let coverage = covered(&[(A, &[B, C])]);
        let unmet = unmet_covered(&review_approved(), &[A, B, C], &evidence, &coverage);
        assert_eq!(unmet.len(), 1);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NotPassed { commit: B.to_owned(), evidence_id: evidence[0].id }] }, "only B is open");
    }

    /// With no head closed, the refusal names the head with a standing request for changes, even when a later decision on another head
    /// closes nothing either (EVR-D1 item 4).
    #[test]
    fn the_refusal_names_the_standing_request_before_a_later_decision_that_closes_nothing() {
        let evidence = [decision(B, "carol", "changes_requested", "human", 1), decision(C, "bot", "approved", "agent", 3)];
        let unmet = unmet_covered(&review_approved(), &[A, B, C], &evidence, &covered(&[(A, &[B, C])]));
        let RequirementState::Unmet { gaps } = &unmet[0].state else { panic!("{unmet:?}") };
        assert_eq!(gaps[0], RequirementGap::NotPassed { commit: A.to_owned(), evidence_id: evidence[0].id });
    }

    /// A head that is not a commit of the change does not close anything (EVR-D3), and an agent approval of a head closes nothing.
    #[test]
    fn a_head_outside_the_change_and_an_agent_approval_do_not_cover() {
        let outside = [decision(B, "bob", "approved", "human", 1)];
        let unmet = unmet_covered(&review_approved(), &[A], &outside, &covered(&[(A, &[B])]));
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: A.to_owned() }] });
        let agent = [decision(B, "bot", "approved", "agent", 1)];
        let unmet = unmet_covered(&review_approved(), &[A, B], &agent, &covered(&[(A, &[B])]));
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![
            RequirementGap::NotPassed { commit: A.to_owned(), evidence_id: agent[0].id },
            RequirementGap::NotPassed { commit: B.to_owned(), evidence_id: agent[0].id },
        ] });
    }

    /// The coverage is for `review_approved` alone: a Dev verification or a check of the head does not close the ancestor.
    #[test]
    fn the_coverage_does_not_reach_dev_verified_or_check_passed() {
        let coverage = covered(&[(A, &[B])]);
        let verified = [dev(B, "succeeded", true, 1)];
        let unmet = unmet_covered(&dev_verified(), &[A, B], &verified, &coverage);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: A.to_owned() }] }, "dev_verified stays per commit");
        let green = [check(B, "ci/unit", "success", 1)];
        let unmet = unmet_covered(&needs_check("ci/unit"), &[A, B], &green, &coverage);
        assert_eq!(unmet[0].state, RequirementState::Unmet { gaps: vec![RequirementGap::NoStatement { commit: A.to_owned() }] }, "check_passed stays per commit");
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
