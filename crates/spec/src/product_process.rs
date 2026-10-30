//! Git-authored product-process definitions (`ai-product-lifecycle-workbench`, task 1.1).
//!
//! This validates a finite description of existing platform adapters and gates.
//! It does not execute user-defined code or grant access to referenced roles.

use metadata::Role;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use thiserror::Error;
use uuid::Uuid;

pub const MAX_PRODUCT_PROCESS_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductProcessDefinition {
    pub schema_version: u16,
    #[serde(default)]
    pub execution_mode: ProductProcessExecutionMode,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub entry_stage: String,
    pub stages: Vec<ProductProcessStage>,
    pub transitions: Vec<ProductProcessTransition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductProcessStage {
    pub id: String,
    pub track: ProductProcessTrack,
    pub adapter: ProductProcessAdapter,
    pub role: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before_skills: Vec<ProductProcessSkillsetBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after_skills: Vec<ProductProcessSkillsetBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<ProductProcessAgentBinding>,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    pub join: ProductProcessJoin,
    pub gate: ProductProcessGate,
}

/// V1 definitions and their pinned executions remain observational. V2 opts
/// into controller ownership explicitly at publication time.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductProcessExecutionMode {
    #[default]
    Observation,
    ControllerDriven,
}

/// A pinned reference to an existing, versioned skill-set catalog entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductProcessSkillsetBinding {
    pub skillset: String,
    pub version: u32,
}

/// A stage's assigned agent profile and one of the supported execution adapters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductProcessAgentBinding {
    pub profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_version: Option<u32>,
    pub backend: ProductProcessExecutionBackend,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skillsets: Vec<ProductProcessSkillsetBinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductProcessExecutionBackend {
    KubernetesJob,
    Jenkins,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProductProcessTrack {
    Discovery,
    Delivery,
}

/// Fixed adapters from design D4. New adapter behavior requires platform code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductProcessAdapter {
    DiscussionIntent,
    ApprovedSpecification,
    TaskPlan,
    ManagedCodingChain,
    Checks,
    DevVerification,
    Review,
    HumanAcceptanceArchive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProductProcessJoin {
    All,
    Any,
}

/// Fixed references to existing durable object states. `None` means no gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductProcessGate {
    None,
    SpecificationApproved,
    ChecksPassed,
    DevVerified,
    ReviewResolved,
    HumanAcceptance,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductProcessTransition {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: ProductProcessTransitionKind,
    pub condition: ProductProcessCondition,
    #[serde(default)]
    pub human_decision: Option<ProductProcessHumanDecision>,
    /// Evidence the transition waits for. Empty means the transition is decided by `condition` alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<ProductProcessRequirement>,
}

/// One kind of Evidence a transition can wait for. The set is closed: an unknown kind is rejected at publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProductProcessRequirement {
    CheckPassed { context: String },
    ValidationPassed {},
    /// A Dev verification of the commit ended `succeeded` with the versions the stand reported equal to the ones asked for.
    DevVerified {},
    /// A person approved the merge request head that is this commit, and no reviewer's latest decision on it asks for changes.
    ReviewApproved {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductProcessCondition {
    Always,
    SpecificationApproved,
    ChecksPassed,
    DevVerified,
    ReviewResolved,
    HumanAcceptance,
    Archived,
    ReworkRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProductProcessTransitionKind {
    Forward,
    Rework,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductProcessHumanDecision {
    SpecificationRework,
    ReviewRework,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct ProductProcessError(String);

/// Parsed definition and identity of its exact Git document bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProductProcess {
    pub definition: ProductProcessDefinition,
    pub content_sha: String,
}

/// A typed link to a durable source supporting one Discovery output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProductProcessDiscoverySource {
    GitDocument { sha: String, path: String },
    ConversationEvent { session_id: Uuid, event_id: Uuid },
    DevVerification { session_id: Uuid },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProductProcessDiscoveryOutcome {
    Positive,
    Negative,
    Unknown,
}

/// One append-only result for a declared output of a Discovery stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductProcessDiscoveryResult {
    pub id: Uuid,
    pub execution_id: Uuid,
    pub stage_id: String,
    pub output: String,
    pub outcome: ProductProcessDiscoveryOutcome,
    pub summary: String,
    pub reason: Option<String>,
    pub intent_sha: Option<String>,
    pub spec_sha: String,
    pub sources: Vec<ProductProcessDiscoverySource>,
    pub recorded_by: String,
    pub source_run_id: Option<Uuid>,
    pub visit_number: Option<i32>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Parses one real process document and validates its references and graph.
pub fn parse_product_process(
    expected_slug: &str,
    content: &str,
) -> Result<ParsedProductProcess, ProductProcessError> {
    if content.len() > MAX_PRODUCT_PROCESS_BYTES {
        return Err(ProductProcessError(format!(
            "document exceeds {MAX_PRODUCT_PROCESS_BYTES} bytes"
        )));
    }
    let definition: ProductProcessDefinition = serde_yaml::from_str(content)
        .map_err(|error| ProductProcessError(format!("invalid YAML document: {error}")))?;
    validate_product_process(expected_slug, &definition)?;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(content.as_bytes());
    let content_sha = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(ParsedProductProcess {
        definition,
        content_sha,
    })
}

/// Shared contract validator for imported Git documents and future publishers.
pub fn validate_product_process(
    expected_slug: &str,
    definition: &ProductProcessDefinition,
) -> Result<(), ProductProcessError> {
    if !matches!(definition.schema_version, 1 | 2) {
        return Err(ProductProcessError(format!(
            "unsupported schema_version {}",
            definition.schema_version
        )));
    }
    match (definition.schema_version, definition.execution_mode) {
        (1, ProductProcessExecutionMode::Observation) => {
            if definition.stages.iter().any(|stage| {
                stage.agent.is_some() || !stage.before_skills.is_empty() || !stage.after_skills.is_empty()
            }) {
                return Err(ProductProcessError(
                    "schema_version 1 is observation-only and cannot declare agent or skill bindings".to_owned(),
                ));
            }
        }
        (2, ProductProcessExecutionMode::ControllerDriven) => {}
        (1, ProductProcessExecutionMode::ControllerDriven) => {
            return Err(ProductProcessError(
                "schema_version 1 is observation-only".to_owned(),
            ));
        }
        (2, ProductProcessExecutionMode::Observation) => {
            return Err(ProductProcessError(
                "schema_version 2 requires execution_mode controller_driven".to_owned(),
            ));
        }
        _ => unreachable!("schema version was restricted above"),
    }
    if definition.slug != expected_slug || !crate::is_valid_slug(&definition.slug) {
        return Err(ProductProcessError(format!(
            "document slug {:?} does not match valid path slug {expected_slug:?}",
            definition.slug
        )));
    }
    if definition.name.trim().is_empty() {
        return Err(ProductProcessError("name must not be empty".to_owned()));
    }
    if definition.stages.is_empty() {
        return Err(ProductProcessError("stages must not be empty".to_owned()));
    }

    let mut stage_ids = HashSet::with_capacity(definition.stages.len());
    let mut stages = HashMap::with_capacity(definition.stages.len());
    for stage in &definition.stages {
        if !crate::is_valid_slug(&stage.id) || !stage_ids.insert(stage.id.as_str()) {
            return Err(ProductProcessError(format!(
                "stage id {:?} is invalid or duplicated",
                stage.id
            )));
        }
        Role::parse(&stage.role).map_err(|_| {
            ProductProcessError(format!(
                "stage {:?} references unknown role {:?}",
                stage.id, stage.role
            ))
        })?;
        if stage.agent.is_none()
            && (!stage.before_skills.is_empty() || !stage.after_skills.is_empty())
        {
            return Err(ProductProcessError(format!(
                "stage {:?} before_skills and after_skills require an agent profile",
                stage.id
            )));
        }
        if let Some(agent) = &stage.agent {
            if !crate::is_valid_slug(&agent.profile_id) {
                return Err(ProductProcessError(format!(
                    "stage {:?} has invalid agent profile id {:?}",
                    stage.id, agent.profile_id
                )));
            }
            if agent.profile_version == Some(0) {
                return Err(ProductProcessError(format!(
                    "stage {:?} agent profile_version must be greater than zero",
                    stage.id
                )));
            }
        }
        let main_skillsets = stage.agent.as_ref().map(|agent| agent.skillsets.as_slice()).unwrap_or(&[]);
        for (field, bindings) in [
            ("agent.skillsets", main_skillsets),
            ("before_skills", stage.before_skills.as_slice()),
            ("after_skills", stage.after_skills.as_slice()),
        ] {
            let mut seen = HashSet::with_capacity(bindings.len());
            for binding in bindings {
                if !crate::is_valid_slug(&binding.skillset) || binding.version == 0 || binding.version > i32::MAX as u32 {
                    return Err(ProductProcessError(format!(
                        "stage {:?} has invalid {field} skill-set reference {:?} version {}",
                        stage.id, binding.skillset, binding.version
                    )));
                }
                if !seen.insert((binding.skillset.as_str(), binding.version)) {
                    return Err(ProductProcessError(format!(
                        "stage {:?} repeats {field} skill-set {:?} version {}",
                        stage.id, binding.skillset, binding.version
                    )));
                }
            }
        }
        stages.insert(stage.id.as_str(), stage);
        for (field, artifacts) in [("inputs", &stage.inputs), ("outputs", &stage.outputs)] {
            let mut seen = HashSet::with_capacity(artifacts.len());
            for artifact in artifacts {
                if !crate::is_valid_slug(artifact) || !seen.insert(artifact.as_str()) {
                    return Err(ProductProcessError(format!(
                        "stage {:?} has invalid or duplicate {field} artifact {artifact:?}",
                        stage.id
                    )));
                }
            }
        }
    }
    if !stages.contains_key(definition.entry_stage.as_str()) {
        return Err(ProductProcessError(format!(
            "entry_stage {:?} does not exist",
            definition.entry_stage
        )));
    }

    let mut transition_ids = HashSet::with_capacity(definition.transitions.len());
    let mut all_ids = stage_ids;
    let mut forward = HashMap::<&str, Vec<&str>>::new();
    for transition in &definition.transitions {
        if !crate::is_valid_slug(&transition.id)
            || !transition_ids.insert(transition.id.as_str())
            || all_ids.contains(transition.id.as_str())
        {
            return Err(ProductProcessError(format!(
                "transition id {:?} is invalid or ambiguous",
                transition.id
            )));
        }
        all_ids.insert(transition.id.as_str());
        if !stages.contains_key(transition.from.as_str())
            || !stages.contains_key(transition.to.as_str())
        {
            return Err(ProductProcessError(format!(
                "transition {:?} references an unknown stage",
                transition.id
            )));
        }
        match transition.kind {
            ProductProcessTransitionKind::Forward => {
                if transition.human_decision.is_some() {
                    return Err(ProductProcessError(format!(
                        "forward transition {:?} must not declare human_decision",
                        transition.id
                    )));
                }
                if transition.condition == ProductProcessCondition::ReworkRequested {
                    return Err(ProductProcessError(format!(
                        "forward transition {:?} cannot use rework_requested",
                        transition.id
                    )));
                }
                for requirement in &transition.requires {
                    if matches!(requirement, ProductProcessRequirement::CheckPassed { context } if context.trim().is_empty()) {
                        return Err(ProductProcessError(format!(
                            "transition {:?} has a check_passed requirement with an empty context",
                            transition.id
                        )));
                    }
                }
                // condition-to-requires CTR-D1: a label that names a fact the platform has Evidence for must declare the wait as `requires`.
                // `checks_passed` waits for check runs (checks-by-check-runs CBC-D1): the stage `checks` never writes `validation.completed`.
                let (label, expected) = match transition.condition {
                    ProductProcessCondition::ChecksPassed => ("checks_passed", Some("check_passed")),
                    ProductProcessCondition::DevVerified => ("dev_verified", Some("dev_verified")),
                    ProductProcessCondition::ReviewResolved => ("review_resolved", Some("review_approved")),
                    _ => ("", None),
                };
                if let Some(expected) = expected {
                    let declared = transition.requires.iter().any(|requirement| match requirement {
                        ProductProcessRequirement::ValidationPassed {} => false,
                        ProductProcessRequirement::DevVerified {} => expected == "dev_verified",
                        ProductProcessRequirement::ReviewApproved {} => expected == "review_approved",
                        ProductProcessRequirement::CheckPassed { .. } => expected == "check_passed",
                    });
                    if !declared {
                        return Err(ProductProcessError(format!(
                            "forward transition {:?} has condition {label} and must declare a {expected} requirement",
                            transition.id
                        )));
                    }
                }
                forward
                    .entry(transition.from.as_str())
                    .or_default()
                    .push(transition.to.as_str());
            }
            ProductProcessTransitionKind::Rework => {
                if !transition.requires.is_empty() {
                    return Err(ProductProcessError(format!(
                        "rework transition {:?} cannot declare requires",
                        transition.id
                    )));
                }
                if transition.human_decision.is_none()
                    || transition.condition != ProductProcessCondition::ReworkRequested
                {
                    return Err(ProductProcessError(format!(
                        "rework transition {:?} requires rework_requested and an explicit human_decision",
                        transition.id
                    )));
                }
            }
        }
    }

    if has_forward_cycle(&definition.entry_stage, &forward) {
        return Err(ProductProcessError(
            "forward transitions contain a cycle".to_owned(),
        ));
    }
    let mut reachable = HashSet::new();
    visit_forward(&definition.entry_stage, &forward, &mut reachable);
    if let Some(unreachable) = definition
        .stages
        .iter()
        .find(|stage| !reachable.contains(stage.id.as_str()))
    {
        return Err(ProductProcessError(format!(
            "stage {:?} is unreachable from entry_stage",
            unreachable.id
        )));
    }
    Ok(())
}

fn has_forward_cycle<'a>(entry: &'a str, edges: &HashMap<&'a str, Vec<&'a str>>) -> bool {
    fn visit<'a>(
        node: &'a str,
        edges: &HashMap<&'a str, Vec<&'a str>>,
        active: &mut HashSet<&'a str>,
        done: &mut HashSet<&'a str>,
    ) -> bool {
        if done.contains(node) {
            return false;
        }
        if !active.insert(node) {
            return true;
        }
        if edges
            .get(node)
            .is_some_and(|next| next.iter().any(|target| visit(target, edges, active, done)))
        {
            return true;
        }
        active.remove(node);
        done.insert(node);
        false
    }
    visit(entry, edges, &mut HashSet::new(), &mut HashSet::new())
}

fn visit_forward<'a>(
    node: &'a str,
    edges: &HashMap<&'a str, Vec<&'a str>>,
    reachable: &mut HashSet<&'a str>,
) {
    if !reachable.insert(node) {
        return;
    }
    if let Some(next) = edges.get(node) {
        for target in next {
            visit_forward(target, edges, reachable);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `checks_passed` transition of the checked-in document with its two named contexts (checks-by-check-runs, REQ-CTR-011).
    const CHECKS_BLOCK: &str = "condition: checks_passed\n    requires:\n      - kind: check_passed\n        context: architecture/conformance\n      - kind: check_passed\n        context: spec/traceability\n";
    const REAL_DOCUMENT: &str =
        include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");

    #[test]
    fn validates_the_checked_in_product_process_document() {
        let parsed = parse_product_process("ai-product-lifecycle", REAL_DOCUMENT)
            .expect("the checked-in document uses the accepted contract");
        assert_eq!(parsed.definition.stages.len(), 9);
        assert_eq!(parsed.definition.slug, "ai-product-lifecycle");
        assert_eq!(parsed.content_sha.len(), 64);
    }

    #[test]
    fn imports_controller_bindings_and_ordered_hooks_from_the_real_document() {
        let controller_document = REAL_DOCUMENT
            .replacen(
                "schema_version: 1",
                "schema_version: 2\nexecution_mode: controller_driven",
                1,
            )
            .replacen(
                "      profile_id: openai-compatible-explore-worker\n      backend: kubernetes_job",
                "      profile_id: discovery-worker\n      profile_version: 3\n      backend: kubernetes_job\n    before_skills:\n      - skillset: discovery-brief\n        version: 2\n    after_skills:\n      - skillset: verify-discovery\n        version: 1",
                1,
            );

        let parsed = parse_product_process("ai-product-lifecycle", &controller_document)
            .expect("schema v2 agent and hook bindings on the Git document must import");
        let definition = serde_json::to_value(parsed.definition).unwrap();
        assert_eq!(definition["schema_version"], 2);
        assert_eq!(definition["execution_mode"], "controller_driven");
        let stage = &definition["stages"][0];
        assert_eq!(stage["role"], "reader", "the access role remains independent of the agent profile");
        assert_eq!(stage["agent"]["profile_id"], "discovery-worker");
        assert_eq!(stage["agent"]["profile_version"], 3);
        assert_eq!(stage["agent"]["backend"], "kubernetes_job");
        assert_eq!(stage["before_skills"][0]["skillset"], "discovery-brief");
        assert_eq!(stage["before_skills"][0]["version"], 2);
        assert_eq!(stage["after_skills"][0]["skillset"], "verify-discovery");
        assert_eq!(stage["after_skills"][0]["version"], 1);
    }

    #[test]
    fn imports_main_phase_skillsets_as_distinct_ordered_catalog_bindings() {
        let controller_document = REAL_DOCUMENT.replacen(
            "      backend: kubernetes_job\n    inputs: []",
            "      backend: kubernetes_job\n      skillsets:\n        - skillset: existing-one\n          version: 2\n        - skillset: existing-two\n          version: 1\n    before_skills:\n      - skillset: setup-hook\n        version: 1\n    after_skills:\n      - skillset: cleanup-hook\n        version: 3\n    inputs: []",
            1,
        );

        let parsed = parse_product_process("ai-product-lifecycle", &controller_document)
            .expect("main phase skillsets are valid schema bindings");
        let stage = serde_json::to_value(&parsed.definition).unwrap();
        let stage = &stage["stages"][0];
        assert_eq!(stage["agent"]["skillsets"][0]["skillset"], "existing-one");
        assert_eq!(stage["agent"]["skillsets"][0]["version"], 2);
        assert_eq!(stage["agent"]["skillsets"][1]["skillset"], "existing-two");
        assert_eq!(stage["before_skills"][0]["skillset"], "setup-hook");
        assert_eq!(stage["after_skills"][0]["skillset"], "cleanup-hook");
    }

    #[test]
    fn human_stage_after_hooks_require_a_stage_agent_profile() {
        let document = REAL_DOCUMENT.replacen(
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    inputs: [dev_evidence]\n    outputs: [review_decision]\n    join: all\n    gate: review_resolved",
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: review-summary\n        version: 1\n    inputs: [dev_evidence]\n    outputs: [review_decision]\n    join: all\n    gate: review_resolved",
            1,
        );
        let error = parse_product_process("ai-product-lifecycle", &document)
            .expect_err("a human-stage hook needs its own pinned execution profile");
        assert!(error.to_string().contains("after_skills require an agent profile"), "{error}");
    }

    #[test]
    fn profile_binding_without_version_remains_an_unpinned_reference() {
        let controller_document = REAL_DOCUMENT.replace("      profile_version: 45\n", "");
        let parsed = parse_product_process("ai-product-lifecycle", &controller_document).unwrap();
        assert_eq!(parsed.definition.stages[0].agent.as_ref().unwrap().profile_version, None);
        let serialized = serde_json::to_value(parsed.definition).unwrap();
        assert!(serialized["stages"][0]["agent"].get("profile_version").is_none());
    }

    #[test]
    fn schema_v1_remains_observation_only_and_rejects_execution_bindings() {
        let legacy_document = REAL_DOCUMENT
            .replacen(
                "schema_version: 2\nexecution_mode: controller_driven\n",
                "schema_version: 1\n",
                1,
            )
            .replace(
                "    agent:\n      profile_id: openai-compatible-explore-worker\n      backend: kubernetes_job\n",
                "",
            );
        let parsed = parse_product_process("ai-product-lifecycle", &legacy_document)
            .expect("the existing v1 Git document must remain valid");
        assert_eq!(serde_json::to_value(parsed.definition).unwrap()["execution_mode"], "observation");

        let upgraded_binding_without_schema_bump = legacy_document.replacen(
            "    role: reader\n    inputs: []",
            "    role: reader\n    agent:\n      profile_id: discovery-worker\n      profile_version: 1\n      backend: kubernetes_job\n    inputs: []",
            1,
        );
        assert!(parse_product_process("ai-product-lifecycle", &upgraded_binding_without_schema_bump)
            .unwrap_err()
            .to_string()
            .contains("schema_version 1"));
    }

    #[test]
    fn schema_v2_requires_controller_mode_and_rejects_unknown_execution_backends() {
        let missing_mode = REAL_DOCUMENT.replace("execution_mode: controller_driven\n", "");
        assert!(parse_product_process("ai-product-lifecycle", &missing_mode)
            .unwrap_err()
            .to_string()
            .contains("requires execution_mode controller_driven"));

        let controller_document = REAL_DOCUMENT.replace(
            "backend: kubernetes_job",
            "backend: unsupported_executor",
        );
        assert!(parse_product_process("ai-product-lifecycle", &controller_document)
            .unwrap_err()
            .to_string()
            .contains("unknown variant"));
    }

    #[test]
    fn rejects_unknown_roles_and_gates_in_a_real_document_variant() {
        let unknown_role = REAL_DOCUMENT.replacen("role: reader", "role: product_admin", 1);
        assert!(
            parse_product_process("ai-product-lifecycle", &unknown_role)
                .unwrap_err()
                .to_string()
                .contains("unknown role")
        );

        let unknown_gate = REAL_DOCUMENT.replacen(
            "condition: specification_approved",
            "condition: magic_gate",
            1,
        );
        assert!(
            parse_product_process("ai-product-lifecycle", &unknown_gate)
                .unwrap_err()
                .to_string()
                .contains("unknown variant")
        );
    }

    #[test]
    fn rejects_forward_cycles_and_unreachable_stages_in_a_real_document_variant() {
        let cycle = REAL_DOCUMENT.replacen(
            "id: hypothesis_to_specification\n    from: hypothesis\n    to: specification\n    kind: forward\n    condition: always",
            "id: hypothesis_to_specification\n    from: hypothesis\n    to: problem\n    kind: forward\n    condition: always",
            1,
        );
        assert!(
            parse_product_process("ai-product-lifecycle", &cycle)
                .unwrap_err()
                .to_string()
                .contains("cycle")
        );

        let unreachable = REAL_DOCUMENT.replacen(
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
            "id: task_plan_to_coding\n    from: task_plan\n    to: acceptance\n    kind: forward\n    condition: always",
            1,
        );
        assert!(
            parse_product_process("ai-product-lifecycle", &unreachable)
                .unwrap_err()
                .to_string()
                .contains("unreachable")
        );
    }

    /// condition-to-requires CTR-D1 (REQ-CTR-007): a forward transition whose label says what it waits for must declare that wait as
    /// `requires`, so the label cannot drift from what the platform checks.
    #[test]
    fn a_label_that_names_a_waited_for_fact_needs_the_matching_requires() {
        // The checked-in document declares the matching `requires` on its three labelled transitions. Taking one away must be refused,
        // and only that one: the others keep theirs, so a refusal can only come from the transition under test.
        let labelled = [("checks_to_dev_verification", "checks_passed", "check_passed"), ("dev_verification_to_review", "dev_verified", "dev_verified"), ("review_to_acceptance", "review_resolved", "review_approved")];
        parse_product_process("ai-product-lifecycle", REAL_DOCUMENT).expect("the checked-in document is consistent");
        for (transition, condition, requirement) in labelled {
            let block = if condition == "checks_passed" { CHECKS_BLOCK.to_owned() } else { format!("condition: {condition}\n    requires:\n      - kind: {requirement}\n") };
            let document = REAL_DOCUMENT.replacen(&block, &format!("condition: {condition}\n"), 1);
            assert_ne!(document, REAL_DOCUMENT, "the variant must actually change the real document: {transition}");
            let error = parse_product_process("ai-product-lifecycle", &document).expect_err(&format!("{transition} labelled {condition} without requires must be refused"));
            let message = error.to_string();
            assert!(message.contains(transition) && message.contains(condition) && message.contains(requirement), "the message names the transition, the label and the requirement: {message}");
            // A requirement of another kind does not stand in for the matching one.
            let other = if requirement == "check_passed" { "validation_passed\n" } else { "check_passed\n        context: ci/unit\n" };
            let wrong = REAL_DOCUMENT.replacen(&block, &format!("condition: {condition}\n    requires:\n      - kind: {other}"), 1);
            assert!(parse_product_process("ai-product-lifecycle", &wrong).is_err(), "{transition}: another kind does not replace {requirement}");
        }
        // Labels without a kind of Evidence stay labels: `always`, `specification_approved` and `rework_requested` pass without `requires`
        // (the checked-in document has all three and is accepted above).
    }

    #[test]
    fn requires_accepts_known_kinds_and_rejects_unknown_ones_at_publication() {
        let with_requires = REAL_DOCUMENT.replacen(
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always\n    requires:\n      - kind: check_passed\n        context: ci/unit\n      - kind: validation_passed",
            1,
        );
        assert_ne!(with_requires, REAL_DOCUMENT, "the variant must actually change the real document");
        let parsed = parse_product_process("ai-product-lifecycle", &with_requires)
            .expect("known requirement kinds are accepted");
        let transition = parsed.definition.transitions.iter().find(|t| t.id == "task_plan_to_coding").unwrap();
        assert_eq!(
            transition.requires,
            vec![
                ProductProcessRequirement::CheckPassed { context: "ci/unit".to_owned() },
                ProductProcessRequirement::ValidationPassed {},
            ]
        );

        for (name, bad) in [
            ("unknown kind", with_requires.replacen("kind: validation_passed", "kind: vibes_passed", 1)),
            ("missing context", with_requires.replacen("kind: check_passed\n        context: ci/unit", "kind: check_passed", 1)),
            ("extra field", with_requires.replacen("kind: validation_passed", "kind: validation_passed\n        context: ci/unit", 1)),
            ("empty context", with_requires.replacen("context: ci/unit", "context: \"  \"", 1)),
        ] {
            assert!(parse_product_process("ai-product-lifecycle", &bad).is_err(), "{name} must be rejected at publication");
        }
    }

    #[test]
    fn requires_accepts_dev_verified_and_review_approved_and_still_rejects_what_is_not_a_kind() {
        let with_new_kinds = REAL_DOCUMENT.replacen(
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always\n    requires:\n      - kind: dev_verified\n      - kind: review_approved",
            1,
        );
        assert_ne!(with_new_kinds, REAL_DOCUMENT, "the variant must actually change the real document");
        let parsed = parse_product_process("ai-product-lifecycle", &with_new_kinds).expect("the new kinds are accepted");
        let transition = parsed.definition.transitions.iter().find(|t| t.id == "task_plan_to_coding").unwrap();
        assert_eq!(transition.requires, vec![ProductProcessRequirement::DevVerified {}, ProductProcessRequirement::ReviewApproved {}]);

        for (name, bad) in [
            ("unknown kind", with_new_kinds.replacen("kind: review_approved", "kind: review_vibes", 1)),
            ("extra field on dev_verified", with_new_kinds.replacen("kind: dev_verified", "kind: dev_verified\n        context: dev", 1)),
            ("extra field on review_approved", with_new_kinds.replacen("kind: review_approved", "kind: review_approved\n        approvals: 2", 1)),
        ] {
            assert!(parse_product_process("ai-product-lifecycle", &bad).is_err(), "{name} must be rejected at publication");
        }
    }

    /// evidence-human-kinds REQ-EVK-003 (EVK-D6): the approval of a specification and a person's acceptance are statements in Evidence, not
    /// kinds a transition can wait for. A definition that asks for them is a typo for a kind the platform does not have.
    #[test]
    fn requires_rejects_the_human_statements_as_kinds() {
        let with_requires = REAL_DOCUMENT.replacen(
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
            "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always\n    requires:\n      - kind: validation_passed",
            1,
        );
        assert_ne!(with_requires, REAL_DOCUMENT, "the variant must actually change the real document");
        assert!(parse_product_process("ai-product-lifecycle", &with_requires).is_ok(), "the variant is a valid document before the kind is changed");
        for kind in ["spec_approved", "human_accepted", "specification_approved", "human_acceptance"] {
            let bad = with_requires.replacen("kind: validation_passed", &format!("kind: {kind}"), 1);
            let error = parse_product_process("ai-product-lifecycle", &bad).expect_err(&format!("kind {kind} must be rejected at publication")).to_string();
            assert!(error.contains("unknown variant"), "{kind}: {error}");
        }
    }

    #[test]
    fn requires_on_a_rework_transition_is_rejected() {
        let rework = REAL_DOCUMENT.replacen(
            "kind: rework",
            "kind: rework\n    requires:\n      - kind: validation_passed",
            1,
        );
        assert_ne!(rework, REAL_DOCUMENT);
        assert!(parse_product_process("ai-product-lifecycle", &rework)
            .unwrap_err()
            .to_string()
            .contains("cannot declare requires"));
    }

    /// checks-by-check-runs CBC-D1 (REQ-CTR-010): `checks_passed` waits for check runs. Only `validate_proposed_change` writes
    /// `validation.completed`, so a `validation_passed` requirement on this label would never close for an ordinary change.
    #[test]
    fn checks_passed_waits_for_check_runs_not_for_a_validation() {
        let validation = "condition: checks_passed\n    requires:\n      - kind: validation_passed\n";
        let only_validation = REAL_DOCUMENT.replacen(CHECKS_BLOCK, validation, 1);
        assert_ne!(only_validation, REAL_DOCUMENT, "the variant must actually change the real document");
        parse_product_process("ai-product-lifecycle", REAL_DOCUMENT).expect("the checked-in document is consistent");
        let refused = parse_product_process("ai-product-lifecycle", &only_validation).expect_err("checks_passed with validation_passed must be refused");
        let message = refused.to_string();
        assert!(message.contains("checks_to_dev_verification") && message.contains("checks_passed") && message.contains("check_passed"), "the message names the transition, the label and the requirement: {message}");
        // One `check_passed` is enough for the shape; the real document names two contexts (REQ-CTR-011).
        let one = only_validation.replacen(validation, "condition: checks_passed\n    requires:\n      - kind: check_passed\n        context: architecture/conformance\n", 1);
        parse_product_process("ai-product-lifecycle", &one).expect("a check_passed requirement stands for checks_passed");
        // A validation next to a check run is allowed: the rule demands a check run, it does not forbid other requirements.
        let both = only_validation.replacen(validation, "condition: checks_passed\n    requires:\n      - kind: check_passed\n        context: architecture/conformance\n      - kind: validation_passed\n", 1);
        parse_product_process("ai-product-lifecycle", &both).expect("a check_passed next to a validation_passed is accepted");
    }

    #[test]
    fn a_definition_without_requires_serializes_without_the_field() {
        // The checked-in document declares `requires` since condition-to-requires; a definition that declares none is the same document
        // with the labels that demand one set back to `always`.
        let mut without_requires = REAL_DOCUMENT.to_owned();
        without_requires = without_requires.replacen(CHECKS_BLOCK, "condition: always\n", 1);
        for (condition, requirement) in [("dev_verified", "dev_verified"), ("review_resolved", "review_approved")] {
            without_requires = without_requires.replacen(&format!("condition: {condition}\n    requires:\n      - kind: {requirement}\n"), "condition: always\n", 1);
        }
        assert!(!without_requires.contains("requires"), "no requires is left in the variant");
        let parsed = parse_product_process("ai-product-lifecycle", &without_requires).unwrap();
        assert!(parsed.definition.transitions.iter().all(|t| t.requires.is_empty()));
        let json = serde_json::to_string(&parsed.definition).unwrap();
        assert!(!json.contains("requires"), "pinned definitions of existing processes keep their bytes");
    }
}
