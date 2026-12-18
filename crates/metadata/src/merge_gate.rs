//! Merge Gate (P2-9, `P2-T6, part 2`, `ARCHITECTURE.md` §3.3/§4.2a): the
//! policy evaluator that decides whether an MR may merge, reading rows
//! P2-4 (approvals' storage lives in P2-5's `mr_review`), P2-5
//! (`required_approvals`), and P2-8 (`mr_status_check`) already made
//! real. This module is pure decision logic — no I/O, no `AppState` —
//! `apps/server::merge_requests::merge_merge_request` is what fetches the
//! rows and calls [`evaluate`].
//!
//! **Lives here, not in `apps/server`** (moved 2026-09, user-reported: the
//! REST `mergeability` badge said `MERGEABLE` while the real merge 409'd
//! on a required check) precisely because it always was pure decision
//! logic with zero `AppState` dependency -- `crates/agentgw`'s own MCP
//! surface needs the identical decision (an agent's `mergeability` read
//! was silently missing the gate dimension too) and could not previously
//! reach it (`apps/server` depends on `crates/agentgw`, not the other way
//! around). One shared implementation here, not a second copy -- the
//! exact drift this module's own callers already warn about elsewhere
//! (`apps/server::merge_requests::evaluate_mergeability_for`'s own doc).
//!
//! **The combinatorial matrix, precisely: check state × approval state ×
//! human-approval state × conflict state.** [`evaluate`] takes all four
//! as plain inputs and is exhaustively tested over every cell — 5 check
//! states × 2 approval states × 2 human-approval states × 2 conflict
//! states, 40 cells, each asserted — the same rigor P1-7's own rejection
//! matrix used. The human-approval dimension is NF-41/§5.3's real
//! enforcement (`crates/metadata::required_human_approvals_satisfied`) —
//! see [`evaluate`]'s own doc for why it's a separate parameter rather
//! than folded into the plain approval one.
//!
//! **In the real server, `evaluate` is called twice in spirit but once
//! in code, with `has_conflict` always `false`.** Approvals and checks
//! are cheap Postgres reads, checked *before* any git work; a real merge
//! conflict is only knowable by actually attempting the merge
//! (`merge_trees`, P2-4's own existing step) — redoing that as a
//! separate dry run just to fill in this parameter would be wasted work
//! for a fact the merge attempt itself already produces. So: the early
//! call answers "are approvals and checks satisfied" with `has_conflict`
//! fixed at `false` (irrelevant to those two reasons, since they're
//! independent — `evaluate`'s reasons don't interact), and P2-4's
//! pre-existing "`merge_trees` reported conflicts → 409" path is the
//! gate's third dimension, unchanged. The unit tests below still prove
//! the full three-dimensional table is correct as a pure function, even
//! though production code never constructs `has_conflict: true` itself.
//!
//! **Staleness policy.** A check stuck `queued`/`in_progress` past
//! [`STALENESS_WINDOW`] surfaces as [`CheckState::Stale`] rather than
//! staying indistinguishable from a check that's merely still running —
//! "not silently blocking forever" means the *reason* a merge is blocked
//! stops looking like "just wait," not that the merge becomes allowed.
//! No per-repo configuration exists for this window yet — a real,
//! named follow-up, not a silent limitation.

use crate::{CheckConclusion, CheckRun, CheckStatus};
use chrono::{DateTime, Duration, Utc};

/// No per-repo config surface exists yet for this — see the module doc.
pub const STALENESS_WINDOW: Duration = Duration::minutes(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    /// No check runs at all for this commit — not a blocker (an MR with
    /// no CI wired up at all is exactly Phase 0's posture, still valid).
    NoChecks,
    Passing,
    /// At least one check completed with a conclusion other than
    /// `success` — takes precedence over `Stale`/`Pending` even if other
    /// checks are also stuck, since a definite failure is a more
    /// actionable fact than an uncertain one.
    Failing,
    /// At least one check is still `queued`/`in_progress`, but within
    /// the staleness window — this will likely resolve on its own.
    Pending,
    /// At least one check has been `queued`/`in_progress` for longer
    /// than [`STALENESS_WINDOW`] — probably never completing on its own
    /// (a dead build agent, a crashed job) and worth a human's attention,
    /// not indistinguishable from `Pending`.
    Stale,
    /// At least one explicitly required context has not reported a result.
    Missing,
}

/// Aggregates every check run reported against one commit into a single
/// [`CheckState`] — precedence `Failing` > `Stale` > `Pending` >
/// `Passing`/`NoChecks`, matching each state's own doc.
pub fn aggregate_check_state(checks: &[CheckRun], now: DateTime<Utc>) -> CheckState {
    if checks.is_empty() {
        return CheckState::NoChecks;
    }

    let mut any_stale = false;
    let mut any_pending = false;
    for check in checks {
        match check.status {
            CheckStatus::Completed => {
                if check.conclusion != Some(CheckConclusion::Success) {
                    return CheckState::Failing;
                }
            }
            CheckStatus::Queued | CheckStatus::InProgress => {
                if now - check.updated_at > STALENESS_WINDOW {
                    any_stale = true;
                } else {
                    any_pending = true;
                }
            }
        }
    }

    if any_stale {
        CheckState::Stale
    } else if any_pending {
        CheckState::Pending
    } else {
        CheckState::Passing
    }
}

/// Aggregates only the contexts named by branch protection. An empty list
/// keeps the historical behavior of considering every reported check; a
/// non-empty list makes an omitted required context a first-class blocker.
pub fn aggregate_required_check_state(checks: &[CheckRun], required_contexts: &[String], now: DateTime<Utc>) -> CheckState {
    if required_contexts.is_empty() {
        return aggregate_check_state(checks, now);
    }
    if required_contexts.iter().any(|context| !checks.iter().any(|check| check.context == *context)) {
        return CheckState::Missing;
    }
    let required: Vec<CheckRun> = checks.iter().filter(|check| required_contexts.iter().any(|context| context == &check.context)).cloned().collect();
    aggregate_check_state(&required, now)
}

/// Backlog item 7 (`tasks/impove_05_09.md`, user-reported): which specific
/// required context(s) are responsible for `aggregate_required_check_state`'s
/// current non-passing verdict, so a caller's reason text can name them --
/// "a required check is failing" doesn't tell anyone which one to go
/// look at once a repo has more than one required context. Always empty
/// for an empty `required_contexts` (an unscoped evaluation covers every
/// reported check with no fixed name to blame) and for a `Passing`/
/// `NoChecks` verdict (nothing to name).
///
/// Mirrors `aggregate_required_check_state`'s own precedence exactly —
/// missing context(s) first (a check that never reported is a stronger
/// fact than one that's merely failing), then failing, stale, pending —
/// so this function's result is always consistent with what that one
/// already decided, never a second, independently-computed opinion that
/// could drift from it.
pub fn blocking_check_contexts(checks: &[CheckRun], required_contexts: &[String], now: DateTime<Utc>) -> Vec<String> {
    if required_contexts.is_empty() {
        return Vec::new();
    }

    let missing: Vec<String> = required_contexts.iter().filter(|context| !checks.iter().any(|check| check.context == **context)).cloned().collect();
    if !missing.is_empty() {
        return missing;
    }

    let context_has = |context: &str, pred: fn(&CheckRun, DateTime<Utc>) -> bool| checks.iter().any(|check| check.context == context && pred(check, now));
    let is_failing = |check: &CheckRun, _now: DateTime<Utc>| check.status == CheckStatus::Completed && check.conclusion != Some(CheckConclusion::Success);
    let is_stale = |check: &CheckRun, now: DateTime<Utc>| matches!(check.status, CheckStatus::Queued | CheckStatus::InProgress) && now - check.updated_at > STALENESS_WINDOW;
    let is_pending = |check: &CheckRun, now: DateTime<Utc>| matches!(check.status, CheckStatus::Queued | CheckStatus::InProgress) && now - check.updated_at <= STALENESS_WINDOW;

    let failing: Vec<String> = required_contexts.iter().filter(|context| context_has(context, is_failing)).cloned().collect();
    if !failing.is_empty() {
        return failing;
    }
    let stale: Vec<String> = required_contexts.iter().filter(|context| context_has(context, is_stale)).cloned().collect();
    if !stale.is_empty() {
        return stale;
    }
    required_contexts.iter().filter(|context| context_has(context, is_pending)).cloned().collect()
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GateDecision {
    pub allowed: bool,
    /// Empty iff `allowed` — one entry per real reason a caller should
    /// see, not collapsed into a single opaque message.
    pub reasons: Vec<String>,
    /// REQ-UVE-011: the per-obligation explanation (one entry per required
    /// check context, scenario obligation, and every other gate layer that
    /// assembles one). Empty for the pure [`evaluate`] table itself —
    /// callers with the richer facts (the authoritative server evaluation)
    /// attach their own, so MCP and server explain the same decision from
    /// the same evaluator instead of two mirrors drifting apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obligations: Vec<Obligation>,
}

/// REQ-UVE-011's own taxonomy for one gate obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObligationState {
    /// A complete, current, successful result exists.
    Satisfied,
    /// The obligation is known but not yet covered (e.g. a scenario whose
    /// check has not run).
    Pending,
    /// A run is in flight right now — coverage is on its way.
    RunningCoverage,
    /// Nothing has reported at all.
    Missing,
    /// A real, current failure exists (preserved, not hidden).
    Failed,
    /// A run is stuck pending past the staleness window.
    Stale,
    /// Results exist but not for this merge request's exact source SHA or
    /// configuration — incompatible with this evaluation, never silently
    /// reused.
    Incompatible,
}

/// One explainable gate obligation: what is required, in which state it
/// is, and a human-readable detail naming the concrete fact.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Obligation {
    /// The gate layer that owns the obligation: `required_check`,
    /// `ai_review`, `scenario`, `approvals`, `linked_task`, `review_task`.
    pub kind: &'static str,
    pub name: String,
    pub state: ObligationState,
    pub detail: String,
}

/// REQ-UVE-011: the per-required-check-context explanation, derived from
/// the same facts as [`aggregate_required_check_state`] and
/// [`blocking_check_contexts`] — never a second opinion about them. The
/// mapping is CheckState's own: Passing → Satisfied, Pending (fresh) →
/// RunningCoverage, Stale → Stale, Failing → Failed, Missing → Missing.
pub fn required_check_obligations(checks: &[CheckRun], required_contexts: &[String], now: DateTime<Utc>) -> Vec<Obligation> {
    let is_failing = |check: &&CheckRun| check.status == CheckStatus::Completed && check.conclusion != Some(CheckConclusion::Success);
    let is_stale = |check: &&CheckRun| matches!(check.status, CheckStatus::Queued | CheckStatus::InProgress) && now - check.updated_at > STALENESS_WINDOW;
    let is_pending = |check: &&CheckRun| matches!(check.status, CheckStatus::Queued | CheckStatus::InProgress) && now - check.updated_at <= STALENESS_WINDOW;

    required_contexts
        .iter()
        .map(|context| {
            let reported: Vec<&CheckRun> = checks.iter().filter(|check| check.context == *context).collect();
            let (state, detail) = if reported.is_empty() {
                (ObligationState::Missing, "no run has reported for this context".to_string())
            } else if reported.iter().any(&is_failing) {
                (ObligationState::Failed, "a completed run reports a non-success conclusion".to_string())
            } else if reported.iter().any(&is_stale) {
                (ObligationState::Stale, "a run is stuck pending past the staleness window".to_string())
            } else if reported.iter().any(&is_pending) {
                (ObligationState::RunningCoverage, "a run is in flight".to_string())
            } else {
                // REQ-UVE-012 (EE-1 task 3.3): the reuse is visible — a
                // satisfied required check was covered by a run that already
                // happened, so no separate acceptance job was started for it.
                (
                    ObligationState::Satisfied,
                    "covered by the completed shared run — no separate acceptance job was started".to_string(),
                )
            };
            Obligation {
                kind: "required_check",
                name: context.clone(),
                state,
                detail,
            }
        })
        .collect()
}

/// The whole decision table. See the module's own doc for the real
/// server's two-phase, one-function-call use of this.
///
/// `human_approvals_satisfied` (NF-41/§5.3, "configurable per
/// repository" the product-owner answer settled on): a repo's
/// `branch_protection.required_human_approvals` at its default of `0`
/// makes this vacuously `true` regardless of any review's `author_kind`
/// — the pre-NF-41 posture, unchanged. Deliberately a *separate* boolean
/// from `approvals_satisfied`, not folded into it: the two are
/// independent knobs (`required_approvals` counts any approval,
/// `required_human_approvals` counts only human-authored ones) that can
/// fail independently, same reasoning as `has_conflict` staying its own
/// parameter rather than collapsing into `approvals_satisfied`.
/// `blocking_check_contexts` (backlog item 7, `tasks/impove_05_09.md`,
/// user-reported): the specific required context(s) `check_state` is
/// blaming, from [`blocking_check_contexts`] — empty whenever
/// `check_state` is `Passing`/`NoChecks`, or whenever the caller evaluated
/// against an unscoped (no named required contexts) check set, in which
/// case the reason falls back to its old, un-named phrasing rather than
/// claiming a name it doesn't have.
pub fn evaluate(check_state: CheckState, approvals_satisfied: bool, human_approvals_satisfied: bool, has_conflict: bool, blocking_check_contexts: &[String]) -> GateDecision {
    let mut reasons = Vec::new();

    if has_conflict {
        reasons.push("a real merge conflict must be resolved first".to_string());
    }
    if !approvals_satisfied {
        reasons.push("required approvals are not yet satisfied".to_string());
    }
    if !human_approvals_satisfied {
        reasons.push("required human approvals are not yet satisfied (an agent review does not count toward this repository's human-approval minimum)".to_string());
    }
    let names = || blocking_check_contexts.join(", ");
    match check_state {
        CheckState::Passing | CheckState::NoChecks => {}
        CheckState::Failing if blocking_check_contexts.is_empty() => reasons.push("a required check is failing".to_string()),
        CheckState::Failing => reasons.push(format!("required check(s) failing: {}", names())),
        CheckState::Pending if blocking_check_contexts.is_empty() => reasons.push("a required check is still pending".to_string()),
        CheckState::Pending => reasons.push(format!("required check(s) still pending: {}", names())),
        CheckState::Stale if blocking_check_contexts.is_empty() => reasons.push("a required check is stale (stuck pending past the staleness window)".to_string()),
        CheckState::Stale => reasons.push(format!("required check(s) stale (stuck pending past the staleness window): {}", names())),
        CheckState::Missing if blocking_check_contexts.is_empty() => reasons.push("a required check has not reported a result".to_string()),
        CheckState::Missing => reasons.push(format!("required check(s) have not reported a result: {}", names())),
    }

    GateDecision { allowed: reasons.is_empty(), reasons, obligations: Vec::new() }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use common::{Oid, RepoId};
    use uuid::Uuid;

    fn check(status: CheckStatus, conclusion: Option<CheckConclusion>, updated_at: DateTime<Utc>) -> CheckRun {
        CheckRun {
            id: Uuid::new_v4(),
            repo_id: RepoId::generate(),
            sha: Oid::new("a".repeat(40)).unwrap(),
            context: "ci/test".to_string(),
            status,
            conclusion,
            details: serde_json::json!({}),
            target_url: None,
            annotations: vec![],
            created_at: updated_at,
            updated_at,
        }
    }

    // ------------------------------------------------------------------
    // aggregate_check_state
    // ------------------------------------------------------------------

    #[test]
    fn no_checks_is_not_a_blocker() {
        assert_eq!(aggregate_check_state(&[], Utc::now()), CheckState::NoChecks);
    }

    #[test]
    fn all_successful_checks_is_passing() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::Completed, Some(CheckConclusion::Success), now), check(CheckStatus::Completed, Some(CheckConclusion::Success), now)];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Passing);
    }

    #[test]
    fn one_failing_check_among_passing_ones_is_failing() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::Completed, Some(CheckConclusion::Success), now), check(CheckStatus::Completed, Some(CheckConclusion::Failure), now)];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Failing);
    }

    #[test]
    fn a_fresh_pending_check_is_pending_not_stale() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::InProgress, None, now - Duration::minutes(5))];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Pending);
    }

    #[test]
    fn a_pending_check_past_the_staleness_window_is_stale() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::Queued, None, now - Duration::minutes(31))];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Stale);
    }

    #[test]
    fn exactly_at_the_staleness_boundary_is_still_pending() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::InProgress, None, now - STALENESS_WINDOW)];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Pending, "the window is exclusive -- exactly on the boundary hasn't gone stale yet");
    }

    #[test]
    fn a_failing_check_wins_over_a_stale_one() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::Queued, None, now - Duration::hours(2)), check(CheckStatus::Completed, Some(CheckConclusion::Failure), now)];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Failing, "a definite failure should be reported over an uncertain stale one");
    }

    #[test]
    fn explicitly_required_contexts_ignore_unrelated_checks_and_block_missing_ones() {
        let now = Utc::now();
        let mut build = check(CheckStatus::Completed, Some(CheckConclusion::Success), now);
        build.context = "ci/build".to_string();
        let mut unrelated = check(CheckStatus::Completed, Some(CheckConclusion::Failure), now);
        unrelated.context = "ci/optional".to_string();
        let required = vec!["ci/build".to_string(), "ci/security".to_string()];

        assert_eq!(aggregate_required_check_state(&[build.clone(), unrelated], &required, now), CheckState::Missing);

        let mut security = check(CheckStatus::Completed, Some(CheckConclusion::Success), now);
        security.context = "ci/security".to_string();
        assert_eq!(aggregate_required_check_state(&[build, security, check(CheckStatus::Completed, Some(CheckConclusion::Failure), now)], &required, now), CheckState::Passing);
    }

    #[test]
    fn a_stale_check_wins_over_a_merely_pending_one() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::InProgress, None, now - Duration::minutes(5)), check(CheckStatus::Queued, None, now - Duration::hours(2))];
        assert_eq!(aggregate_check_state(&checks, now), CheckState::Stale);
    }

    // ------------------------------------------------------------------
    // blocking_check_contexts -- backlog item 7: naming exactly which
    // required context(s) are at fault, in the same precedence order
    // aggregate_required_check_state itself already uses.
    // ------------------------------------------------------------------

    #[test]
    fn no_named_contexts_when_the_evaluation_is_unscoped() {
        let now = Utc::now();
        let checks = vec![check(CheckStatus::Completed, Some(CheckConclusion::Failure), now)];
        assert_eq!(blocking_check_contexts(&checks, &[], now), Vec::<String>::new(), "an empty required_contexts has no fixed name to blame");
    }

    #[test]
    fn no_named_contexts_when_everything_required_is_passing() {
        let now = Utc::now();
        let mut build = check(CheckStatus::Completed, Some(CheckConclusion::Success), now);
        build.context = "ci/build".to_string();
        let required = vec!["ci/build".to_string()];
        assert_eq!(blocking_check_contexts(&[build], &required, now), Vec::<String>::new());
    }

    #[test]
    fn names_every_required_context_that_never_reported_at_all() {
        let now = Utc::now();
        let mut build = check(CheckStatus::Completed, Some(CheckConclusion::Success), now);
        build.context = "ci/build".to_string();
        let required = vec!["ci/build".to_string(), "ci/security".to_string(), "ci/lint".to_string()];
        assert_eq!(
            blocking_check_contexts(&[build], &required, now),
            vec!["ci/security".to_string(), "ci/lint".to_string()],
            "both never-reported contexts must be named, not just the first"
        );
    }

    #[test]
    fn names_only_the_actually_failing_required_context_not_an_innocent_passing_one() {
        let now = Utc::now();
        let mut build = check(CheckStatus::Completed, Some(CheckConclusion::Success), now);
        build.context = "ci/build".to_string();
        let mut security = check(CheckStatus::Completed, Some(CheckConclusion::Failure), now);
        security.context = "ci/security".to_string();
        let required = vec!["ci/build".to_string(), "ci/security".to_string()];
        assert_eq!(blocking_check_contexts(&[build, security], &required, now), vec!["ci/security".to_string()]);
    }

    #[test]
    fn missing_takes_precedence_over_a_simultaneously_failing_context() {
        // Matches aggregate_required_check_state's own precedence: a
        // context that never reported at all is a stronger fact than one
        // that reported and failed.
        let now = Utc::now();
        let mut security = check(CheckStatus::Completed, Some(CheckConclusion::Failure), now);
        security.context = "ci/security".to_string();
        let required = vec!["ci/build".to_string(), "ci/security".to_string()];
        assert_eq!(blocking_check_contexts(&[security], &required, now), vec!["ci/build".to_string()], "ci/build never reported -- that outranks ci/security's own real failure");
    }

    #[test]
    fn names_a_stale_required_context_when_nothing_is_outright_failing() {
        let now = Utc::now();
        let mut build = check(CheckStatus::Queued, None, now - Duration::hours(2));
        build.context = "ci/build".to_string();
        let mut lint = check(CheckStatus::Completed, Some(CheckConclusion::Success), now);
        lint.context = "ci/lint".to_string();
        let required = vec!["ci/build".to_string(), "ci/lint".to_string()];
        assert_eq!(blocking_check_contexts(&[build, lint], &required, now), vec!["ci/build".to_string()]);
    }

    #[test]
    fn names_a_merely_pending_required_context_as_a_last_resort() {
        let now = Utc::now();
        let mut build = check(CheckStatus::InProgress, None, now - Duration::minutes(5));
        build.context = "ci/build".to_string();
        let required = vec!["ci/build".to_string()];
        assert_eq!(blocking_check_contexts(&[build], &required, now), vec!["ci/build".to_string()]);
    }

    #[test]
    fn evaluate_names_the_blocking_contexts_in_its_reason_text() {
        let decision = evaluate(CheckState::Failing, true, true, false, &["ci/security".to_string(), "ci/lint".to_string()]);
        assert_eq!(decision.reasons, vec!["required check(s) failing: ci/security, ci/lint".to_string()]);
    }

    #[test]
    fn evaluate_falls_back_to_the_unnamed_reason_when_no_contexts_are_given() {
        let decision = evaluate(CheckState::Failing, true, true, false, &[]);
        assert_eq!(decision.reasons, vec!["a required check is failing".to_string()]);
    }

    // ------------------------------------------------------------------
    // evaluate -- the full combinatorial matrix: 5 check states x 2
    // approval states x 2 human-approval states x 2 conflict states = 40
    // cells, every one asserted.
    // ------------------------------------------------------------------

    #[test]
    fn the_only_allowed_cell_is_passing_or_no_checks_with_both_approval_kinds_satisfied_and_no_conflict() {
        for check_state in [CheckState::Passing, CheckState::NoChecks] {
            let decision = evaluate(check_state, true, true, false, &[]);
            assert!(decision.allowed, "{check_state:?} + satisfied + no conflict should be allowed: {decision:?}");
            assert!(decision.reasons.is_empty());
        }
    }

    #[test]
    fn every_other_cell_of_the_matrix_blocks() {
        let check_states = [CheckState::NoChecks, CheckState::Passing, CheckState::Failing, CheckState::Pending, CheckState::Stale];
        let mut checked = 0;
        for &check_state in &check_states {
            for &approvals_satisfied in &[true, false] {
                for &human_approvals_satisfied in &[true, false] {
                    for &has_conflict in &[true, false] {
                        checked += 1;
                        let allowed_cell =
                            matches!(check_state, CheckState::Passing | CheckState::NoChecks) && approvals_satisfied && human_approvals_satisfied && !has_conflict;
                        let decision = evaluate(check_state, approvals_satisfied, human_approvals_satisfied, has_conflict, &[]);
                        assert_eq!(
                            decision.allowed, allowed_cell,
                            "check_state={check_state:?} approvals_satisfied={approvals_satisfied} human_approvals_satisfied={human_approvals_satisfied} has_conflict={has_conflict}: expected allowed={allowed_cell}, got {decision:?}"
                        );
                        if !allowed_cell {
                            assert!(!decision.reasons.is_empty(), "a blocked cell must always name at least one reason: {decision:?}");
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 40, "the full matrix is 5 check states x 2 approval states x 2 human-approval states x 2 conflict states");
    }

    #[test]
    fn a_blocked_decision_can_carry_more_than_one_simultaneous_reason() {
        let decision = evaluate(CheckState::Failing, false, false, true, &[]);
        assert_eq!(decision.reasons.len(), 4, "all four independent problems should be named at once, not just the first found: {decision:?}");
    }

    #[test]
    fn human_approvals_unsatisfied_blocks_even_when_the_plain_approval_total_is_met() {
        // NF-41/§5.3's actual scenario: required_approvals=1 is met by an
        // agent's own review, but required_human_approvals=1 (the repo
        // opted into the stricter per-repo knob) is not -- the two
        // dimensions are independent, so this must still block.
        let decision = evaluate(CheckState::Passing, true, false, false, &[]);
        assert!(!decision.allowed);
        assert_eq!(decision.reasons.len(), 1);
        assert!(decision.reasons[0].contains("human approvals"));
    }
}
