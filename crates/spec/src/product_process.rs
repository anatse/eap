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
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    pub join: ProductProcessJoin,
    pub gate: ProductProcessGate,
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
    pub intent_sha: String,
    pub spec_sha: String,
    pub sources: Vec<ProductProcessDiscoverySource>,
    pub recorded_by: String,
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
    if definition.schema_version != 1 {
        return Err(ProductProcessError(format!(
            "unsupported schema_version {}",
            definition.schema_version
        )));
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
                forward
                    .entry(transition.from.as_str())
                    .or_default()
                    .push(transition.to.as_str());
            }
            ProductProcessTransitionKind::Rework => {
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
}
