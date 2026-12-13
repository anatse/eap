//! The scenarios a task proves and the `.platform/tasks.yaml` task that runs each check (scenario-evidence-contract
//! REQ-SEC-001, SEC-D1).
//!
//! Computed once, at adoption, from three things read at known commits: the delta specs of the change, the accepted
//! specs, and the repository's task graph. A requirement the delta changes is read from the delta only; a requirement
//! the delta does not mention is read from the accepted spec, so a task naming a scenario that is already accepted is
//! not blocked for "missing" it. A binding that cannot be resolved does not fail the adoption: it is recorded, and a
//! blocking one makes the task `blocked (evidence_unresolved)`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Capability, RequirementId, ScenarioRef, TaskFields, parse_repository_task_graph, scenario_key, scenario_requires_verification, scenario_verifications};

/// Where the requirement of a bound scenario was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BindingSource {
    Delta,
    Accepted,
}

/// One scenario of a task and the check that proves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BoundScenario {
    pub requirement_id: String,
    pub scenario_name: String,
    pub scenario_key: String,
    /// CAG REQ-CAG-003: the stable canonical identity (allocated `scenario-id` token, else provisional). Distinct from
    /// `scenario_key`, which is a content hash used for the evidence check-run context.
    pub canonical_scenario_id: String,
    /// CAG REQ-CAG-003 (D4): the versioned content fingerprint from the one shared implementation — a changed
    /// text/verify/requiredness is visible here without changing the identity.
    pub scenario_fingerprint: String,
    /// The `verify: context=` of the scenario.
    pub context: String,
    /// The id of the `.platform/tasks.yaml` task whose `contexts` list that context.
    pub repository_task_id: String,
    /// The scenario opts into blocking acceptance (`<!-- acceptance: required -->`).
    pub required: bool,
    pub source: BindingSource,
}

/// A scenario the platform could not bind, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UnresolvedScenario {
    pub requirement_id: Option<String>,
    pub scenario_name: Option<String>,
    pub reason: String,
    /// A blocking entry makes the task `blocked (evidence_unresolved)`; a non-blocking one is only shown.
    pub blocking: bool,
}

/// The two revisions a binding was resolved from: the approved task plan whose checklist line
/// named the work, and the accepted specification revision the delta and `.platform/tasks.yaml`
/// were read at. Recorded so a later reader can tell which accepted state resolved a binding
/// without re-reading git, and so an advanced binding is visibly different from one resolved
/// against a single revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EvidenceSources {
    /// The approved tasks.md revision the line fields were read at.
    pub task_plan_sha: String,
    /// The accepted specification revision the delta and the task graph were read at.
    pub evidence_source_sha: String,
    /// `None` when both are the same revision; otherwise why they differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advanced: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EvidenceBinding {
    pub scenarios: Vec<BoundScenario>,
    pub unresolved: Vec<UnresolvedScenario>,
    /// Provenance of the two inputs; absent on bindings written before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<EvidenceSources>,
}

impl EvidenceBinding {
    /// The reasons that block the task, joined for a message; `None` when nothing blocks it.
    pub fn blocking_reason(&self) -> Option<String> {
        let reasons: Vec<String> = self
            .unresolved
            .iter()
            .filter(|entry| entry.blocking)
            .map(|entry| match (&entry.requirement_id, &entry.scenario_name) {
                (Some(requirement), Some(name)) => format!("{requirement} «{name}»: {}", entry.reason),
                _ => entry.reason.clone(),
            })
            .collect();
        (!reasons.is_empty()).then(|| reasons.join("; "))
    }

    pub fn is_empty(&self) -> bool {
        self.scenarios.is_empty() && self.unresolved.is_empty()
    }
}

fn canonical(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn requirement_id_of(id: &RequirementId) -> &str {
    match id {
        RequirementId::Stable(value) | RequirementId::Provisional(value) => value,
    }
}

/// The check contexts, resolved against the task graph; `Err` carries why none could be.
enum Graph {
    Absent,
    Invalid(String),
    Tasks(Vec<(String, Vec<String>)>),
}

fn read_graph(task_graph: Option<&[u8]>) -> Graph {
    match task_graph {
        None => Graph::Absent,
        Some(bytes) => match parse_repository_task_graph(bytes) {
            Ok(graph) => Graph::Tasks(graph.tasks.into_iter().map(|task| (task.id, task.contexts)).collect()),
            Err(error) => Graph::Invalid(error),
        },
    }
}

fn resolve_context(graph: &Graph, context: &str) -> Result<String, String> {
    match graph {
        Graph::Absent => Err(format!("check context {context:?} cannot resolve: the repository has no .platform/tasks.yaml")),
        Graph::Invalid(error) => Err(format!("check context {context:?} cannot resolve: .platform/tasks.yaml is invalid: {error}")),
        Graph::Tasks(tasks) => {
            let matching: Vec<&str> = tasks.iter().filter(|(_, contexts)| contexts.iter().any(|candidate| candidate == context)).map(|(id, _)| id.as_str()).collect();
            match matching.as_slice() {
                [only] => Ok((*only).to_owned()),
                [] => Err(format!("check context {context:?} resolves to no task of .platform/tasks.yaml")),
                many => Err(format!("check context {context:?} resolves to more than one task of .platform/tasks.yaml: {}", many.join(", "))),
            }
        }
    }
}

struct ScenarioSite<'a> {
    requirement_id: &'a str,
    scenario_name: &'a str,
    text: &'a str,
    requirement_text: &'a str,
    source: BindingSource,
}

/// Binds the checks of one scenario. `implicit` is a scenario found through its requirement, not named by the line:
/// only a scenario that opts into blocking acceptance may then block the task.
fn bind_scenario(binding: &mut EvidenceBinding, graph: &Graph, site: &ScenarioSite<'_>, implicit: bool) {
    let verifications = scenario_verifications(site.text);
    let reference = (Some(site.requirement_id.to_owned()), Some(site.scenario_name.to_owned()));
    if verifications.is_empty() {
        if !implicit || scenario_requires_verification(site.text) {
            binding.unresolved.push(UnresolvedScenario {
                requirement_id: reference.0,
                scenario_name: reference.1,
                reason: "the scenario declares no `verify: context=` check".to_owned(),
                blocking: true,
            });
        }
        return;
    }
    let key = scenario_key(site.requirement_id, site.requirement_text, site.scenario_name, site.text);
    let canonical_id = crate::scenario_identity::scenario_id(site.requirement_id, site.scenario_name, site.text);
    let fingerprint_inputs: Vec<crate::scenario_identity::FingerprintVerification> = verifications
        .iter()
        .map(|v| crate::scenario_identity::FingerprintVerification { context: v.context.clone(), command: v.command.clone() })
        .collect();
    let fingerprint = crate::scenario_identity::scenario_fingerprint(
        site.requirement_id,
        &canonical_id,
        site.scenario_name,
        site.text,
        scenario_requires_verification(site.text),
        &fingerprint_inputs,
    );
    for verification in verifications {
        match resolve_context(graph, &verification.context) {
            Ok(task) => binding.scenarios.push(BoundScenario {
                requirement_id: site.requirement_id.to_owned(),
                scenario_name: site.scenario_name.to_owned(),
                scenario_key: key.clone(),
                canonical_scenario_id: canonical_id.clone(),
                scenario_fingerprint: fingerprint.clone(),
                context: verification.context,
                repository_task_id: task,
                required: verification.required,
                source: site.source,
            }),
            Err(reason) => binding.unresolved.push(UnresolvedScenario {
                requirement_id: reference.0.clone(),
                scenario_name: reference.1.clone(),
                reason,
                blocking: !implicit || verification.required,
            }),
        }
    }
}

/// What `fields` of one task line proves. `delta` are the capabilities of the change's delta specs, `accepted` those of
/// the accepted specs; `task_graph` is the bytes of `.platform/tasks.yaml`, `None` when the repository has none.
pub fn bind_task_evidence(fields: &TaskFields, delta: &[Capability], accepted: &[Capability], task_graph: Option<&[u8]>) -> EvidenceBinding {
    let graph = read_graph(task_graph);
    let mut binding = EvidenceBinding::default();
    if let Some(error) = &fields.scenario_error {
        binding.unresolved.push(UnresolvedScenario {
            requirement_id: None,
            scenario_name: None,
            reason: format!("a scenario field does not read as `сценарий: REQ-ID «name»`: {error}"),
            blocking: true,
        });
    }

    // A requirement the delta mentions is read from the delta only.
    let in_delta: BTreeSet<&str> = delta.iter().flat_map(|capability| capability.requirements.iter().map(|requirement| requirement_id_of(&requirement.id))).collect();
    let requirements = delta
        .iter()
        .flat_map(|capability| capability.requirements.iter().map(|requirement| (requirement, BindingSource::Delta)))
        .chain(
            accepted
                .iter()
                .flat_map(|capability| capability.requirements.iter().map(|requirement| (requirement, BindingSource::Accepted)))
                .filter(|(requirement, _)| !in_delta.contains(requirement_id_of(&requirement.id))),
        );
    let requirements: Vec<_> = requirements.collect();
    let capability_of = |wanted: &str| -> Option<&Capability> {
        delta.iter().chain(accepted.iter()).find(|capability| capability.requirements.iter().any(|requirement| requirement_id_of(&requirement.id) == wanted))
    };

    if !fields.scenarios.is_empty() {
        for ScenarioRef { requirement_id, name } in &fields.scenarios {
            let found = requirements.iter().find(|(requirement, _)| requirement_id_of(&requirement.id) == requirement_id).and_then(|(requirement, source)| {
                requirement.scenarios.iter().find(|scenario| canonical(&scenario.name) == canonical(name)).map(|scenario| (*requirement, *source, scenario))
            });
            match found {
                Some((requirement, source, scenario)) => bind_scenario(&mut binding, &graph, &ScenarioSite { requirement_id, scenario_name: &scenario.name, text: &scenario.text, requirement_text: &requirement.text, source }, false),
                None => binding.unresolved.push(UnresolvedScenario {
                    requirement_id: Some(requirement_id.clone()),
                    scenario_name: Some(name.clone()),
                    reason: if capability_of(requirement_id).is_some() {
                        "the requirement has no such scenario in the change delta or the accepted specification".to_owned()
                    } else {
                        "no such requirement in the change delta or the accepted specification".to_owned()
                    },
                    blocking: true,
                }),
            }
        }
    } else if fields.scenario_error.is_none() {
        for requirement_id in &fields.requirements {
            for (requirement, source) in requirements.iter().filter(|(requirement, _)| requirement_id_of(&requirement.id) == requirement_id) {
                for scenario in &requirement.scenarios {
                    if !scenario_verifications(&scenario.text).is_empty() || scenario_requires_verification(&scenario.text) {
                        bind_scenario(&mut binding, &graph, &ScenarioSite { requirement_id, scenario_name: &scenario.name, text: &scenario.text, requirement_text: &requirement.text, source: *source }, true);
                    }
                }
            }
        }
    }
    binding
}
