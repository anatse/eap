//! Deterministic risk policy primitives for the pilot control plane.
//!
//! This module deliberately contains no model or network call.  The caller
//! supplies facts observed by the platform (changed paths, repository scope,
//! branch protection and required checks); the policy returns the same result
//! for the same facts.  A future model may recommend a higher class, but it
//! must never be allowed to lower this result.

use serde::{Deserialize, Serialize};

pub const RISK_POLICY_VERSION: &str = "risk-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RiskClass {
    Low,
    Medium,
    High,
}

impl RiskClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
        }
    }

    fn max(self, other: Self) -> Self {
        if self >= other {
            self
        } else {
            other
        }
    }
}

impl PartialOrd for RiskClass {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RiskClass {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}

/// Facts collected from the repository/change/workspace by the platform.
/// Path booleans are intentionally explicit: this makes the policy decision
/// auditable and prevents a caller from hiding a sensitive path in a score.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskFacts {
    pub repository_count: u32,
    pub file_count: u32,
    pub sensitive_path_count: u32,
    pub changes_security: bool,
    pub changes_infrastructure: bool,
    pub changes_public_api: bool,
    pub changes_shared_dependency: bool,
    pub protected_branch: bool,
    pub required_check_count: u32,
    /// Exact branch-protection contexts when available. The count remains
    /// for compatibility with policy rows written before context names were
    /// persisted; new callers should populate both from one rule.
    #[serde(default)]
    pub required_check_contexts: Vec<String>,
    pub contains_deletion: bool,
    pub contains_binary: bool,
    pub changes_permission_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskDecision {
    pub policy_version: String,
    pub risk_class: RiskClass,
    pub allow: bool,
    pub human_gate_required: bool,
    pub reasons: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub allowed_path_globs: Vec<String>,
    pub sandbox_profile: String,
    pub budget_profile: String,
    pub required_checks: Vec<String>,
}

/// Add server-observed file facts to a run-level policy input. The matcher is
/// deliberately conservative: a false positive escalates a change for human
/// attention, while a false negative would weaken the pilot boundary.
pub fn observe_changed_paths(facts: &mut RiskFacts, paths: &[String]) {
    facts.file_count = facts.file_count.max(paths.len() as u32);
    for path in paths {
        let normalized = path.trim_start_matches('/').to_ascii_lowercase();
        if normalized == ".env"
            || normalized.starts_with(".env.")
            || normalized.contains("secret")
            || normalized.contains("credential")
            || normalized.contains("password")
            || normalized.contains("private_key")
            || normalized.ends_with(".pem")
            || normalized.ends_with(".key")
        {
            facts.sensitive_path_count = facts.sensitive_path_count.saturating_add(1);
        }
        if path_has_segment(&normalized, &["auth", "security", "crypto"]) {
            facts.changes_security = true;
        }
        if normalized.starts_with("k8s/")
            || normalized.starts_with("kubernetes/")
            || normalized.starts_with("terraform/")
            || normalized.starts_with("helm/")
            || normalized.starts_with("deploy/")
            || normalized.starts_with("infra/")
            || normalized.starts_with(".github/workflows/")
            || normalized == "dockerfile"
        {
            facts.changes_infrastructure = true;
        }
        if normalized.contains("openapi")
            || normalized.contains("swagger")
            || normalized.starts_with("api/")
            || normalized.starts_with("src/api/")
            || normalized.contains("/routes/")
        {
            facts.changes_public_api = true;
        }
        if matches!(
            normalized.as_str(),
            "cargo.toml"
                | "cargo.lock"
                | "package.json"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "go.mod"
                | "go.sum"
        ) {
            facts.changes_shared_dependency = true;
        }
    }
}

fn path_has_segment(path: &str, segments: &[&str]) -> bool {
    path.split('/').any(|part| segments.contains(&part))
}

/// Evaluate the platform's minimum risk.  The thresholds are intentionally
/// conservative and named here so a policy decision can be reproduced from
/// its stored facts and version, without relying on an LLM explanation.
pub fn evaluate(facts: &RiskFacts) -> RiskDecision {
    let mut class = RiskClass::Low;
    let mut reasons = Vec::new();

    let high_facts = [
        (facts.sensitive_path_count > 0, "sensitive path"),
        (facts.changes_security, "security change"),
        (facts.changes_infrastructure, "infrastructure change"),
        (facts.changes_public_api, "public API change"),
        (facts.changes_shared_dependency, "shared dependency impact"),
        (facts.protected_branch, "protected target branch"),
        (facts.contains_deletion, "deletion"),
        (facts.contains_binary, "binary change"),
        (facts.changes_permission_mode, "permission-mode change"),
    ];
    for (condition, reason) in high_facts {
        if condition {
            class = class.max(RiskClass::High);
            reasons.push(reason.to_string());
        }
    }

    if facts.repository_count > 1 {
        class = class.max(RiskClass::Medium);
        reasons.push("multi-repository change".to_string());
    }
    if facts.file_count > 20 {
        class = class.max(RiskClass::Medium);
        reasons.push("more than 20 changed files".to_string());
    }
    if facts.required_check_count > 0 {
        class = class.max(RiskClass::Medium);
        reasons.push("target branch requires checks".to_string());
    }
    if reasons.is_empty() {
        reasons.push("ordinary scoped source change".to_string());
    }

    let high = class == RiskClass::High;
    RiskDecision {
        policy_version: RISK_POLICY_VERSION.to_string(),
        risk_class: class,
        // v1 never grants an unrestricted action. HIGH is held for a human;
        // LOW/MEDIUM may proceed inside the run-scoped grant and checks.
        allow: !high,
        human_gate_required: high,
        reasons,
        // LOW and MEDIUM share one behavioral tier here (the module doc's
        // own "LOW/MEDIUM may proceed" framing) -- only `high` forks tool
        // access; `class` still forks `budget_profile` below, which is
        // this decision's real three-way distinction.
        allowed_tools: if high {
            vec!["get_agent_run".to_string(), "get_context_pack".to_string()]
        } else {
            vec![
                "get_context_pack".to_string(),
                "get_workspace_context".to_string(),
                "propose_file_change".to_string(),
                "apply_review_fix".to_string(),
                "commit_workspace_changes".to_string(),
                "open_merge_request".to_string(),
                "update_merge_request_tags".to_string(),
                "validate_proposed_change".to_string(),
                // The same validation, started without waiting for the Job (durable-validation-runtime REQ-VAL-001).
                "start_validation".to_string(),
                // Required scenarios use the same isolated validation boundary.
                "run_required_acceptance".to_string(),
                // ACI28: the attempt's own task's declared checks, on its base, in the same Job.
                "prove_task_evidence".to_string(),
                "submit_review".to_string(),
                "post_check_run".to_string(),
            ]
        },
        allowed_path_globs: if high {
            Vec::new()
        } else {
            vec!["src/**".to_string(), "tests/**".to_string()]
        },
        sandbox_profile: if high {
            "isolated-human-gated"
        } else {
            "isolated"
        }
        .to_string(),
        budget_profile: match class {
            RiskClass::Low => "pilot-low".to_string(),
            RiskClass::Medium => "pilot-medium".to_string(),
            RiskClass::High => "pilot-high-human-gated".to_string(),
        },
        required_checks: if !facts.required_check_contexts.is_empty() {
            facts.required_check_contexts.clone()
        } else if facts.required_check_count > 0 {
            // Compatibility representation for decisions created before
            // exact context names became part of RiskFacts.
            vec!["required-target-branch-checks".to_string()]
        } else {
            Vec::new()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{evaluate, observe_changed_paths, RiskClass, RiskFacts, RISK_POLICY_VERSION};

    #[test]
    fn ordinary_scoped_change_is_low_and_allowed() {
        let decision = evaluate(&RiskFacts {
            file_count: 2,
            ..RiskFacts::default()
        });
        assert_eq!(decision.risk_class, RiskClass::Low);
        assert!(decision.allow);
        assert!(!decision.human_gate_required);
        assert_eq!(decision.policy_version, RISK_POLICY_VERSION);
        assert_eq!(decision.reasons, ["ordinary scoped source change"]);
    }

    #[test]
    fn required_acceptance_shares_the_existing_validation_risk_boundary() {
        for (facts, expected_class, allowed) in [
            (RiskFacts::default(), RiskClass::Low, true),
            (
                RiskFacts { required_check_count: 1, ..RiskFacts::default() },
                RiskClass::Medium,
                true,
            ),
            (
                RiskFacts { changes_security: true, ..RiskFacts::default() },
                RiskClass::High,
                false,
            ),
        ] {
            let decision = evaluate(&facts);
            assert_eq!(decision.risk_class, expected_class);
            assert_eq!(decision.allow, allowed);
            assert_eq!(decision.human_gate_required, !allowed);
            for tool in ["validate_proposed_change", "start_validation", "run_required_acceptance"] {
                assert_eq!(
                    decision.allowed_tools.iter().any(|entry| entry == tool),
                    allowed,
                    "{expected_class:?}: {tool}"
                );
            }
        }
    }

    #[test]
    fn multi_repo_or_large_change_is_medium() {
        let decision = evaluate(&RiskFacts {
            repository_count: 2,
            file_count: 21,
            ..RiskFacts::default()
        });
        assert_eq!(decision.risk_class, RiskClass::Medium);
        assert!(decision.allow);
        assert!(!decision.human_gate_required);
        assert_eq!(decision.reasons.len(), 2);
    }

    #[test]
    fn required_check_contexts_are_preserved_in_the_policy_decision() {
        let decision = evaluate(&RiskFacts {
            required_check_count: 2,
            required_check_contexts: vec!["ci/build".to_string(), "spec/traceability".to_string()],
            ..RiskFacts::default()
        });
        assert_eq!(decision.required_checks, ["ci/build", "spec/traceability"]);
    }

    #[test]
    fn sensitive_facts_are_high_and_cannot_be_lowered() {
        let decision = evaluate(&RiskFacts {
            repository_count: 3,
            changes_security: true,
            required_check_count: 2,
            ..RiskFacts::default()
        });
        assert_eq!(decision.risk_class, RiskClass::High);
        assert!(!decision.allow);
        assert!(decision.human_gate_required);
        assert!(decision
            .reasons
            .iter()
            .any(|reason| reason == "security change"));
        assert!(decision
            .reasons
            .iter()
            .any(|reason| reason == "multi-repository change"));
    }

    #[test]
    fn every_high_signal_is_recorded_as_a_reason() {
        let facts = RiskFacts {
            sensitive_path_count: 1,
            changes_security: true,
            changes_infrastructure: true,
            changes_public_api: true,
            changes_shared_dependency: true,
            protected_branch: true,
            contains_deletion: true,
            contains_binary: true,
            changes_permission_mode: true,
            ..RiskFacts::default()
        };
        let decision = evaluate(&facts);
        assert_eq!(decision.risk_class, RiskClass::High);
        assert_eq!(decision.reasons.len(), 9);
        assert!(decision
            .allowed_tools
            .contains(&"get_agent_run".to_string()));
        assert!(decision.allowed_path_globs.is_empty());
    }

    #[test]
    fn changed_paths_raise_conservative_platform_facts() {
        let mut facts = RiskFacts::default();
        observe_changed_paths(
            &mut facts,
            &[
                "src/auth/session.rs".to_string(),
                "k8s/deployment.yaml".to_string(),
                "openapi.yaml".to_string(),
                "Cargo.toml".to_string(),
                ".env.production".to_string(),
            ],
        );
        assert_eq!(facts.file_count, 5);
        assert_eq!(facts.sensitive_path_count, 1);
        assert!(facts.changes_security);
        assert!(facts.changes_infrastructure);
        assert!(facts.changes_public_api);
        assert!(facts.changes_shared_dependency);
    }
}
