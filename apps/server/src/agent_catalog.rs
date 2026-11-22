//! `GET /agent-catalog`: the model catalog as the controller's own
//! [`DispatchCatalog`] (`model-provider-admin`, REQ-MPA-004; design.md §5).
//!
//! One format, one parser: the document is built from the controller crate's
//! own types, so nothing here can drift from what `DispatchCatalog::from_json`
//! accepts. The revision travels only in the `ETag`; the body must not carry
//! accepts. The revision travels only in the `ETag`; the body must not carry
//! it, because `DispatchCatalog` denies unknown fields.

use crate::{authn, state::AppState};
#[cfg(test)]
use agent_controller_core::{IsolationClass, ProfileRole};
use auth::authz::{Action, Resource};
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::OrgId;
use metadata::{CatalogEntity, CatalogKind};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

pub use metadata::agent_catalog::{build_catalog, resolve_skill_set};

/// The ETag: a digest of exactly what this caller would be served -- the
/// (entity, version) of every entity in its scope. Every change is a new
/// version, so any change the caller could see moves it, and a write in an
/// organization the caller cannot see does not. (The catalog-wide revision
/// counter is not used: it moves on every write anywhere, which would make a
/// poll refetch for changes that are none of the caller's business.)
///
/// Role admission and current deployment verification are part of what is
/// served, so either status changing moves the tag although no entity changed.
fn etag(
    scoped: &[CatalogEntity],
    admitted_for_propose: &HashSet<Uuid>,
    admitted_for_coding: &HashSet<Uuid>,
    ready_deployments: &HashSet<Uuid>,
    stack_dictionaries: &BTreeMap<Uuid, Vec<String>>,
) -> String {
    let mut admitted: Vec<Uuid> = scoped.iter().map(|e| e.id).filter(|id| admitted_for_propose.contains(id)).collect();
    admitted.sort();
    let mut admitted_coding: Vec<Uuid> = scoped.iter().map(|e| e.id).filter(|id| admitted_for_coding.contains(id)).collect();
    admitted_coding.sort();
    let mut keys: Vec<(Uuid, i32, String)> = scoped.iter().map(|e| (e.id, e.version, e.body.to_string())).collect();
    keys.sort();
    let mut hasher = Sha256::new();
    for (id, version, body) in keys {
        hasher.update(id.as_bytes());
        hasher.update(version.to_be_bytes());
        hasher.update(body.as_bytes());
    }
    for id in admitted {
        hasher.update(b"propose");
        hasher.update(id.as_bytes());
    }
    for id in admitted_coding {
        hasher.update(b"coding");
        hasher.update(id.as_bytes());
    }
    let mut ready: Vec<Uuid> = scoped
        .iter()
        .filter(|e| e.kind == CatalogKind::Deployment && ready_deployments.contains(&e.id))
        .map(|e| e.id)
        .collect();
    ready.sort();
    for id in ready {
        hasher.update(b"ready-deployment");
        hasher.update(id.as_bytes());
    }
    // The stack dictionaries are served too (REQ-ARI-004): an administrator adding a tag changes which task tags are requirements.
    for (org, tags) in stack_dictionaries {
        hasher.update(b"stack-dictionary");
        hasher.update(org.as_bytes());
        for tag in tags {
            hasher.update(tag.as_bytes());
            hasher.update([0]);
        }
    }
    let digest = hasher.finalize();
    let tag: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("\"{tag}\"")
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn get(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let all = state.model_catalog.list(None, None).await.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    // The caller sees the organizations it administers, and only those.
    let mut visible: Vec<Uuid> = Vec::new();
    let mut seen: Vec<Uuid> = all.iter().map(|e| e.org_id).collect();
    seen.sort();
    seen.dedup();
    for org in seen {
        if state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org)), Action::Admin).await.is_ok() {
            visible.push(org);
        }
    }
    let scoped: Vec<CatalogEntity> = all.into_iter().filter(|e| visible.contains(&e.org_id)).collect();
    let expanded = expand_subtree_assignments(&state, scoped).await?;
    let admitted = crate::model_catalog::admitted_for_propose(&state, &expanded).await.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let admitted_coding = crate::model_catalog::admitted_for_coding(&state, &expanded).await.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let ready = crate::model_catalog::ready_deployments(&state, &expanded).await.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let dictionaries = stack_dictionaries(&state, &visible).await?;
    let tag = etag(&expanded, &admitted, &admitted_coding, &ready, &dictionaries);
    let matches = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v == tag);
    let mut response = if matches { StatusCode::NOT_MODIFIED.into_response() } else { Json(build_catalog(&expanded, &admitted, &admitted_coding, &ready, &dictionaries)).into_response() };
    response.headers_mut().insert(header::ETAG, HeaderValue::from_str(&tag).expect("an ETag is ASCII"));
    Ok(response)
}

/// The stack tag dictionary of each organization the caller sees (REQ-ARI-004).
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn stack_dictionaries(state: &AppState, organizations: &[Uuid]) -> Result<BTreeMap<Uuid, Vec<String>>, Response> {
    let rows: Vec<(Uuid, Vec<String>)> = sqlx::query_as("SELECT id, stack_tags FROM organization WHERE id = ANY($1)")
        .bind(organizations)
        .fetch_all(&state.db_pool)
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response())?;
    Ok(rows.into_iter().map(|(org, mut tags)| { tags.sort(); (org, tags) }).collect())
}

/// The dispatch contract matches exact organization ids. Expand a catalog
/// subtree assignment to its current members at read time so that org moves
/// and newly-created descendants take effect without rewriting the assignment.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
async fn expand_subtree_assignments(state: &AppState, entities: Vec<CatalogEntity>) -> Result<Vec<CatalogEntity>, Response> {
    metadata::agent_catalog::expand_subtree_assignments(&state.db_pool, entities)
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response())
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use agent_controller_core::DispatchCatalog;
    use serde_json::json;
    use serde_json::Value;
    use std::collections::BTreeMap;

    fn build_test_catalog(entities: &[CatalogEntity], admitted: &HashSet<Uuid>) -> DispatchCatalog {
        let ready = entities
            .iter()
            .filter(|entity| entity.kind == CatalogKind::Deployment)
            .map(|entity| entity.id)
            .collect();
        build_catalog(entities, admitted, &HashSet::new(), &ready, &BTreeMap::new())
    }

    fn entity(kind: CatalogKind, slug: &str, version: i32, body: Value) -> CatalogEntity {
        CatalogEntity {
            id: Uuid::new_v4(),
            org_id: Uuid::nil(),
            kind,
            slug: slug.to_owned(),
            version,
            body,
            created_by: "t".into(),
            changed_by: "t".into(),
            changed_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn etag_changes_when_a_resolved_subtree_assignment_changes_members() {
        let id = Uuid::new_v4();
        let make = |organization_id: Uuid| CatalogEntity {
            id,
            org_id: Uuid::new_v4(),
            kind: CatalogKind::Assignment,
            slug: "profile-v1-allow-organization".to_owned(),
            version: 1,
            body: json!({ "profile_id": "worker", "profile_version": 1, "scope": { "kind": "organization", "id": organization_id }, "effect": "allow", "enabled": true }),
            created_by: "t".into(),
            changed_by: "t".into(),
            changed_at: chrono::Utc::now(),
        };
        let no_admissions = HashSet::new();
        assert_ne!(etag(&[make(Uuid::new_v4())], &no_admissions, &no_admissions, &no_admissions, &BTreeMap::new()), etag(&[make(Uuid::new_v4())], &no_admissions, &no_admissions, &no_admissions, &BTreeMap::new()));
    }

    fn catalog_after_a_profile_edit() -> Vec<CatalogEntity> {
        // The stand's history: the runtime and the rule were written when the
        // profile was at version 1 (their bodies keep saying so); the profile has
        // since been edited (a new worker image), so it is now at version 2.
        vec![
            entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Deployment, "qwen", 3, json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})),
            entity(CatalogKind::Image, "worker-img", 1, json!({"display_name": "w", "registry": "r", "reference": "reg/img@sha256:new", "roles": ["explore"], "stack_tags": [], "tags": []})),
            entity(CatalogKind::Profile, "explore-worker", 2, json!({"ready": true, "capabilities": ["explore"], "allowed_tools": [], "isolation": "standard", "image": "worker-img", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})),
            entity(CatalogKind::Runtime, "explore-qwen", 1, json!({"profile_id": "explore-worker", "profile_version": 1, "role": "explore", "deployment": "qwen", "priority": 1, "max_concurrency": 1, "enabled": true})),
            entity(CatalogKind::Assignment, "rule-1", 1, json!({"profile_id": "explore-worker", "profile_version": 1, "scope": {"kind": "organization", "id": "org-7"}, "effect": "allow", "enabled": true})),
        ]
    }

    /// REQ-ACI-016, live stand 2026-10-01: the profile names its advisor by slug, but the feed's deployments
    /// are identified by catalog id. The controller finds the advisor by that id, so the feed must carry it --
    /// with the slug no advisor was ever found and every run went without one.
    #[test]
    fn a_profiles_advisor_is_carried_as_the_id_the_feeds_deployments_have() {
        let mut entities = catalog_after_a_profile_edit();
        let (advisor, org) = entities.iter().find(|e| e.kind == CatalogKind::Deployment).map(|e| (e.id, e.org_id)).unwrap();
        let profile = entities.iter_mut().find(|e| e.kind == CatalogKind::Profile).unwrap();
        profile.org_id = org;
        profile.body["advisor_deployment"] = json!("qwen");
        let catalog = build_test_catalog(&entities, &HashSet::new());
        let named = catalog.profiles[0].advisor_deployment.clone().expect("the profile has an advisor");
        assert_eq!(named, advisor.to_string());
        assert!(catalog.deployments.iter().any(|deployment| deployment.id == named), "the controller finds it among the feed's deployments");
        // A slug no deployment answers to is no advisor, never a guess.
        entities.iter_mut().find(|e| e.kind == CatalogKind::Profile).unwrap().body["advisor_deployment"] = json!("no-such");
        assert_eq!(build_test_catalog(&entities, &HashSet::new()).profiles[0].advisor_deployment, None);
    }

    #[test]
    fn deployments_with_the_same_slug_keep_distinct_organization_scoped_ids() {
        let (org_one, org_two) = (Uuid::new_v4(), Uuid::new_v4());
        let entity = |org_id, kind, slug: &str, body| CatalogEntity {
            id: Uuid::new_v4(), org_id, kind, slug: slug.into(), version: 1, body,
            created_by: "test".into(), changed_by: "test".into(), changed_at: chrono::Utc::now(),
        };
        let entities = vec![
            entity(org_one, CatalogKind::Provider, "provider-one", json!({"kind": "openai-compatible", "base_url": "http://one/v1", "secret_ref": {"store": "k", "name": "one"}, "enabled": true})),
            entity(org_two, CatalogKind::Provider, "provider-two", json!({"kind": "openai-compatible", "base_url": "http://two/v1", "secret_ref": {"store": "k", "name": "two"}, "enabled": true})),
            entity(org_one, CatalogKind::Deployment, "shared", json!({"provider": "provider-one", "model_id": "m1", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})),
            entity(org_two, CatalogKind::Deployment, "shared", json!({"provider": "provider-two", "model_id": "m2", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})),
            entity(org_one, CatalogKind::Profile, "profile-one", json!({"ready": true})),
            entity(org_two, CatalogKind::Profile, "profile-two", json!({"ready": true})),
            entity(org_one, CatalogKind::Runtime, "runtime-one", json!({"profile_id": "profile-one", "role": "explore", "deployment": "shared", "max_concurrency": 1, "enabled": true})),
            entity(org_two, CatalogKind::Runtime, "runtime-two", json!({"profile_id": "profile-two", "role": "explore", "deployment": "shared", "max_concurrency": 1, "enabled": true})),
        ];
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(catalog.deployments.len(), 2);
        assert_ne!(catalog.deployments[0].id, catalog.deployments[1].id);
        assert!(catalog.deployments.iter().any(|d| d.model_id == "m1"));
        assert!(catalog.deployments.iter().any(|d| d.model_id == "m2"));
        for runtime in &catalog.runtimes {
            assert!(catalog.deployments.iter().any(|d| d.id == runtime.deployment_id));
        }
    }

    /// An edited profile is a new version, but a runtime or rule written earlier
    /// still says "version 1". Dispatch matches on the exact version, so the feed
    /// must refer to the profile the controller is actually given -- as it already
    /// does for a runtime's deployment -- or a worker-image update silently makes
    /// the profile undispatchable.
    #[test]
    fn a_runtime_and_a_rule_follow_the_profile_edited_since_they_were_written() {
        let catalog = build_test_catalog(&catalog_after_a_profile_edit(), &HashSet::new());
        assert_eq!(catalog.profiles[0].version, 2);
        assert_eq!(catalog.runtimes[0].profile_version, 2, "the runtime must point at the profile version in the feed");
        assert_eq!(catalog.assignments[0].profile_version, 2, "and so must the rule");
        let selection = catalog
            .dispatch(&agent_controller_core::DispatchRequest {
                repo_id: "r".into(),
                organization_id: Some("org-7".into()),
                role: ProfileRole::Explore,
                requirements: agent_controller_core::TaskRequirements { required_capabilities: vec!["explore".into()], optional_capabilities: vec![], minimum_isolation: IsolationClass::Standard },
                in_flight: BTreeMap::new(),
            })
            .expect("an explore question must still be dispatchable after the profile was edited");
        assert_eq!(selection.profile.image_digest, "reg/img@sha256:new", "the Job must get the edited profile's image");
    }

    fn with_a_set(notes: &str, set_version: i32) -> Vec<CatalogEntity> {
        vec![
            entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Skillset, "rules", set_version, json!({"display_name": "Rules", "notes": notes, "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]})),
            entity(CatalogKind::Deployment, "qwen", 3, json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "set": "rules"}, "capabilities": [], "max_concurrency": 1, "enabled": true})),
        ]
    }

    /// A deployment's `request_timeout_seconds` is the worker's silence limit for its model: it reaches the controller in the feed
    /// as typed, and a deployment that sets none reaches it as `None` (the worker then keeps its 180 s); the document parses in the
    /// controller as before.
    #[test]
    fn a_deployments_request_timeout_reaches_the_controller_in_the_feed() {
        let with = |extra: Option<u64>| {
            let mut body = json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true});
            if let Some(seconds) = extra { body["request_timeout_seconds"] = json!(seconds); }
            vec![
                entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
                entity(CatalogKind::Deployment, "qwen", 3, body),
            ]
        };
        let slow = build_test_catalog(&with(Some(900)), &HashSet::new());
        assert_eq!(slow.deployments[0].request_timeout_seconds, Some(900));
        let unset = build_test_catalog(&with(None), &HashSet::new());
        assert_eq!(unset.deployments[0].request_timeout_seconds, None);
        let document = serde_json::to_vec(&slow).unwrap();
        assert_eq!(DispatchCatalog::from_json(&document).unwrap().deployments[0].request_timeout_seconds, Some(900));
    }

    /// `model-gateway` REQ-MGW-006: the name of the response limit is the gateway's own setting. A deployment that carries it still reaches the
    /// controller as a document the controller parses, and the setting is not in it (the controller's catalog denies unknown fields).
    #[test]
    fn a_deployments_output_cap_parameter_does_not_reach_the_controller_feed() {
        let entities = vec![
            entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Deployment, "qwen", 3, json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true, "output_cap_parameter": "max_completion_tokens"})),
        ];
        let catalog = build_test_catalog(&entities, &HashSet::new());
        let document = serde_json::to_vec(&catalog).unwrap();
        assert!(!String::from_utf8(document.clone()).unwrap().contains("output_cap_parameter"));
        assert_eq!(DispatchCatalog::from_json(&document).unwrap().deployments.len(), 1);
    }

    /// `skill-sets` REQ-SKS-003: the controller is given a plain skills profile. The
    /// reference is resolved here, so what the controller parses (and it denies
    /// unknown fields) never sees a `set`.
    #[test]
    fn a_deployment_that_uses_a_set_reaches_the_controller_with_the_sets_notes_and_tools() {
        let catalog = build_test_catalog(&with_a_set("For requirements call the requirement search first.", 1), &HashSet::new());
        let skills = catalog.deployments[0].skills.as_ref().expect("the deployment keeps a skills profile");
        assert_eq!(skills.notes.as_deref(), Some("For requirements call the requirement search first."));
        assert_eq!(skills.tools.as_deref(), Some(&["mcp__semantic_search_specifications".to_owned(), "mcp__get_requirement".to_owned()][..]));
        assert_eq!((skills.max_chars, skills.form), (4000, agent_controller_core::SkillForm::JsonCall), "the budget and form stay the deployment's own");
        assert!(catalog.deployments[0].ready);
        // The document parses in the controller exactly as before.
        let document = serde_json::to_vec(&catalog).unwrap();
        assert!(DispatchCatalog::from_json(&document).is_ok());
    }

    /// REQ-ACI-003/020: a stage's variants reach the controller with the notes of the skill-sets they name,
    /// so the document a chain is pinned to holds the text its attempts walk.
    #[test]
    fn a_process_stage_carries_its_variants_and_their_notes() {
        let entities = vec![
            entity(CatalogKind::Skillset, "edit-plain", 1, json!({"display_name": "plain", "notes": "just edit"})),
            entity(CatalogKind::Skillset, "edit-compiler", 1, json!({"display_name": "compiler", "notes": "read the compiler output first"})),
            entity(CatalogKind::Process, "weak-model-cycle", 1, json!({"display_name": "p", "stages": [
                {"name": "edit", "kind": "model", "skills": ["edit-plain", "edit-compiler"], "variants": {"compile_error": "edit-compiler"}},
            ]})),
        ];
        let catalog = build_test_catalog(&entities, &HashSet::new());
        let stage = &catalog.processes[0].stages[0];
        assert_eq!(stage.variant_for(Some("compile_error")), Some(("edit-compiler", "read the compiler output first")));
        assert_eq!(stage.variant_for(Some("test_failed")), Some(("edit-plain", "just edit")));
    }

    /// REQ-ACI-018: a `process-definition` entity feeds the controller
    /// document with its stages intact, and a profile that names one gets
    /// `process_ref`; a profile that does not names none (the controller
    /// falls back to its own built-in default -- `DispatchCatalog::process_for`,
    /// not this projection).
    #[test]
    fn a_process_definition_reaches_the_controller_and_a_profile_may_name_it() {
        let entities = vec![
            entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Process, "weak-model-cycle", 2, json!({"display_name": "Weak model cycle", "stages": [
                {"name": "locate", "kind": "platform"},
                {"name": "plan", "kind": "model", "skills": ["plan-v1", "plan-v2"], "tools": ["find_code_references"]},
            ]})),
            entity(CatalogKind::Deployment, "qwen", 3, json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})),
            entity(CatalogKind::Image, "img-a", 1, json!({"display_name": "a", "registry": "r", "reference": "reg/img@sha256:a", "roles": ["coding"], "stack_tags": [], "tags": []})),
            entity(CatalogKind::Image, "img-b", 1, json!({"display_name": "b", "registry": "r", "reference": "reg/img@sha256:b", "roles": ["coding"], "stack_tags": [], "tags": []})),
            entity(CatalogKind::Profile, "with-process", 1, json!({"ready": true, "capabilities": [], "allowed_tools": [], "isolation": "standard", "image": "img-a", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256, "process_ref": "weak-model-cycle"})),
            entity(CatalogKind::Profile, "without-process", 1, json!({"ready": true, "capabilities": [], "allowed_tools": [], "isolation": "standard", "image": "img-b", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})),
        ];
        let catalog = build_test_catalog(&entities, &HashSet::new());

        let process = catalog.processes.iter().find(|p| p.id == "weak-model-cycle").expect("the process definition reaches the catalog");
        assert_eq!(process.version, 2);
        assert_eq!(process.stages.len(), 2);
        assert_eq!(process.stages[0].name, "locate");
        assert_eq!(process.stages[0].kind, agent_controller_core::ProcessStageKind::Platform);
        assert_eq!(process.stages[1].skills, vec!["plan-v1", "plan-v2"]);
        assert_eq!(process.stages[1].tools, vec!["find_code_references"]);

        let with = catalog.profiles.iter().find(|p| p.id == "with-process").unwrap();
        assert_eq!(with.process_ref.as_deref(), Some("weak-model-cycle"));
        let without = catalog.profiles.iter().find(|p| p.id == "without-process").unwrap();
        assert_eq!(without.process_ref, None);

        // The document parses in the controller exactly as before.
        let document = serde_json::to_vec(&catalog).unwrap();
        assert!(DispatchCatalog::from_json(&document).is_ok());
    }

    /// run-time-limits 2.2 (REQ-RTL-001, REQ-RTL-002): the run limits are the profile's settings in the live catalog, the defaults
    /// (900 s without progress, a 4 hour ceiling) when it names none, and the controller accepts the document.
    #[test]
    fn profile_run_limits_are_in_the_live_catalog_with_defaults() {
        let before = catalog_after_a_profile_edit();
        let mut after = before.clone();
        let profile = after.iter_mut().find(|entity| entity.kind == CatalogKind::Profile).unwrap();
        profile.version += 1;
        profile.body["idle_seconds"] = json!(1_200);
        profile.body["hard_ceiling_seconds"] = json!(21_600);

        let old_catalog = build_test_catalog(&before, &HashSet::new());
        let new_catalog = build_test_catalog(&after, &HashSet::new());

        assert_eq!((old_catalog.profiles[0].idle_seconds, old_catalog.profiles[0].hard_ceiling_seconds), (900, 14_400));
        assert_eq!((new_catalog.profiles[0].idle_seconds, new_catalog.profiles[0].hard_ceiling_seconds), (1_200, 21_600));
        let parsed = DispatchCatalog::from_json(&serde_json::to_vec(&new_catalog).unwrap()).expect("the live controller accepts the limits");
        assert_eq!((parsed.profiles[0].idle_seconds, parsed.profiles[0].hard_ceiling_seconds), (1_200, 21_600));
    }

    #[test]
    fn profile_iteration_settings_are_in_the_live_catalog_and_change_its_etag() {
        let before = catalog_after_a_profile_edit();
        let mut after = before.clone();
        let profile = after.iter_mut().find(|entity| entity.kind == CatalogKind::Profile).unwrap();
        profile.version += 1;
        profile.body["max_attempts"] = json!(5);
        profile.body["escalation_depth"] = json!(0);
        profile.body["advisor_consultations_per_attempt"] = json!(2);
        profile.body["provider_retry_delay_seconds"] = json!(900);

        let old_catalog = build_test_catalog(&before, &HashSet::new());
        let new_catalog = build_test_catalog(&after, &HashSet::new());
        assert_eq!((old_catalog.profiles[0].max_attempts, old_catalog.profiles[0].escalation_depth, old_catalog.profiles[0].advisor_consultations_per_attempt), (3, 1, 1));
        assert_eq!((old_catalog.profiles[0].provider_retry_delay_seconds, new_catalog.profiles[0].provider_retry_delay_seconds), (300, 900), "the pause before a provider retry is the profile's setting, 300 s when it names none");
        assert_eq!((new_catalog.profiles[0].max_attempts, new_catalog.profiles[0].escalation_depth, new_catalog.profiles[0].advisor_consultations_per_attempt), (5, 0, 2));
        assert_eq!(old_catalog.deployments[0].version, new_catalog.deployments[0].version, "editing the profile does not require a deployment edit");
        assert_ne!(etag(&before, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new()), etag(&after, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new()), "the controller's next conditional poll must observe the new profile version");
        let document = serde_json::to_vec(&new_catalog).unwrap();
        let parsed = DispatchCatalog::from_json(&document).expect("the live controller accepts the updated profile");
        assert_eq!(parsed.profiles[0].max_attempts, 5);
    }

    #[test]
    fn only_a_deployment_verified_for_its_current_configuration_is_dispatch_ready() {
        let entities = catalog_after_a_profile_edit();
        let deployment_id = entities.iter().find(|entity| entity.kind == CatalogKind::Deployment).unwrap().id;
        let not_verified = build_catalog(&entities, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new());
        assert!(!not_verified.deployments[0].ready);
        let verified = build_catalog(&entities, &HashSet::new(), &HashSet::new(), &HashSet::from([deployment_id]), &BTreeMap::new());
        assert!(verified.deployments[0].ready);
        assert_ne!(
            etag(&entities, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new()),
            etag(&entities, &HashSet::new(), &HashSet::new(), &HashSet::from([deployment_id]), &BTreeMap::new()),
            "verification changes the controller feed even when no catalog entity changed",
        );
    }

    /// Editing the set is a new version of the set and nothing else: the feed's
    /// validator moves, the deployment's own version does not, and the next Job
    /// gets the new words.
    #[test]
    fn editing_a_set_changes_what_the_deployment_gets_and_the_feeds_etag_but_not_the_deployments_version() {
        let before = with_a_set("Old words.", 1);
        let mut after = with_a_set("New words.", 2);
        // The same entities, edited: identical ids, one version up.
        for (old, new) in before.iter().zip(after.iter_mut()) {
            new.id = old.id;
        }
        let (a, b) = (build_test_catalog(&before, &HashSet::new()), build_test_catalog(&after, &HashSet::new()));
        assert_eq!(a.deployments[0].skills.as_ref().unwrap().notes.as_deref(), Some("Old words."));
        assert_eq!(b.deployments[0].skills.as_ref().unwrap().notes.as_deref(), Some("New words."));
        assert_eq!(a.deployments[0].version, b.deployments[0].version, "the deployment itself was not edited");
        assert_ne!(etag(&before, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new()), etag(&after, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new()), "a controller polling with the old validator must fetch again");
    }

    /// A reference to a set the feed does not contain must be visible, not a
    /// deployment that quietly runs without the words it was given.
    #[test]
    fn a_deployment_whose_set_is_missing_from_the_feed_is_not_ready_rather_than_silently_without_notes() {
        let mut entities = with_a_set("Words.", 1);
        entities.retain(|e| e.kind != CatalogKind::Skillset);
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert!(!catalog.deployments[0].ready, "it must not be dispatched");
        assert_eq!(catalog.deployments[0].skills.as_ref().and_then(|s| s.notes.clone()), None);
    }

    #[test]
    fn a_deployment_with_its_own_notes_and_no_set_is_unchanged() {
        let mut entities = with_a_set("Set words.", 1);
        entities.retain(|e| e.kind != CatalogKind::Skillset);
        for e in entities.iter_mut().filter(|e| e.kind == CatalogKind::Deployment) {
            e.body["skills"] = json!({"max_chars": 4000, "form": "json-call", "notes": "Own words."});
        }
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(catalog.deployments[0].skills.as_ref().unwrap().notes.as_deref(), Some("Own words."));
        assert!(catalog.deployments[0].ready);
    }

    /// REQ-HTE-001 (task 1.2): the masking window on the deployment card is what the controller's catalog holds.
    #[test]
    fn the_masking_window_of_a_deployment_reaches_the_controller_catalog() {
        let mut entities = with_a_set("Set words.", 1);
        assert_eq!(build_test_catalog(&entities, &HashSet::new()).deployments[0].masking, None, "no field: the default window");
        for e in entities.iter_mut().filter(|e| e.kind == CatalogKind::Deployment) {
            e.body["masking"] = json!({"window_rounds": 2, "min_chars": 700});
        }
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(catalog.deployments[0].masking, Some(agent_controller_core::MaskingProfile { window_rounds: 2, min_chars: 700 }));
    }

    /// REQ-MAR-001: a profile of a deployment (`skills`, `history`, `masking`) that this version cannot parse -- a field it does not know,
    /// the controller and the server being of different versions -- makes the deployment not ready with the reason `configuration` and the
    /// name of the field. It is not dropped quietly, leaving a deployment that is ready and runs a Job without its profile. The feed is
    /// the real `build_catalog`; the unknown field is the one the `deny_unknown_fields` of the profile types exist to catch.
    #[test]
    fn a_deployment_profile_the_catalog_cannot_parse_is_not_ready_and_names_the_field() {
        let profiles = [
            ("skills", json!({"max_chars": 4000, "form": "json-call", "future_field": 1})),
            ("history", json!({"max_chars": 100, "future_field": 1})),
            ("masking", json!({"window_rounds": 2, "min_chars": 700, "future_field": 1})),
            ("input_budget", json!({"high_chars": 200_000, "low_chars": 150_000, "future_field": 1})),
            ("command_output", json!({"max_bytes": 20_000, "future_field": 1})),
        ];
        for (name, bad) in profiles {
            let mut entities = with_a_set("Set words.", 1);
            for e in entities.iter_mut().filter(|e| e.kind == CatalogKind::Deployment) {
                e.body["skills"] = json!({"max_chars": 4000, "form": "json-call", "notes": "Own words."});
            }
            let ready = build_test_catalog(&entities, &HashSet::new());
            assert!(ready.deployments[0].ready, "{name}: the deployment is ready before the profile is spoiled");
            assert_eq!(serde_json::to_value(&ready.deployments[0]).unwrap()["unready_reason"], Value::Null);

            for e in entities.iter_mut().filter(|e| e.kind == CatalogKind::Deployment) {
                e.body[name] = bad.clone();
            }
            let catalog = build_test_catalog(&entities, &HashSet::new());
            let served = serde_json::to_value(&catalog.deployments[0]).unwrap();
            assert_eq!(served["ready"], json!(false), "{name}: a profile the catalog cannot parse must not be dispatched, not run without the profile: {served}");
            assert_eq!(served["unready_reason"], json!(format!("configuration:{name}.future_field")), "{served}");
            assert!(DispatchCatalog::from_json(&serde_json::to_vec(&catalog).unwrap()).is_ok(), "{name}: the controller accepts the feed that says so");
        }
    }

    /// REQ-MAR-006 (task 6.8): the input marks on the deployment card are what the controller's catalog holds; without them the field is
    /// absent from the feed, so a controller older than the field still reads it.
    #[test]
    fn the_input_budget_of_a_deployment_reaches_the_controller_catalog() {
        let mut entities = with_a_set("Set words.", 1);
        let before = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(before.deployments[0].input_budget, None, "no field: the default marks");
        assert!(!serde_json::to_string(&before).unwrap().contains("input_budget"), "no marks add no key to the feed");
        for e in entities.iter_mut().filter(|e| e.kind == CatalogKind::Deployment) {
            e.body["input_budget"] = json!({"high_chars": 200_000, "low_chars": 150_000});
        }
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(catalog.deployments[0].input_budget, Some(agent_controller_core::InputBudgetProfile { high_chars: 200_000, low_chars: 150_000 }));
        assert!(DispatchCatalog::from_json(&serde_json::to_vec(&catalog).unwrap()).is_ok());
    }

    /// REQ-HTE-005 (task 4.5): the command output limit on the deployment card is what the controller's catalog holds; without it the field is
    /// absent from the feed, so a controller older than the field still reads it.
    #[test]
    fn the_command_output_limit_of_a_deployment_reaches_the_controller_catalog() {
        let mut entities = with_a_set("Set words.", 1);
        let before = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(before.deployments[0].command_output, None, "no field: the default limit");
        assert!(!serde_json::to_string(&before).unwrap().contains("command_output"), "no limit adds no key to the feed");
        for e in entities.iter_mut().filter(|e| e.kind == CatalogKind::Deployment) {
            e.body["command_output"] = json!({"max_bytes": 20_000});
        }
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert_eq!(catalog.deployments[0].command_output, Some(agent_controller_core::CommandOutputProfile { max_bytes: 20_000 }));
        assert!(DispatchCatalog::from_json(&serde_json::to_vec(&catalog).unwrap()).is_ok());
    }

    #[test]
    fn a_runtime_or_rule_of_a_profile_that_no_longer_exists_is_left_out() {
        let mut entities = catalog_after_a_profile_edit();
        entities.retain(|e| e.kind != CatalogKind::Profile);
        let catalog = build_test_catalog(&entities, &HashSet::new());
        assert!(catalog.runtimes.is_empty() && catalog.assignments.is_empty(), "nothing may refer to a profile the feed does not contain");
    }

    fn propose_catalog() -> Vec<CatalogEntity> {
        let mut entities = catalog_after_a_profile_edit();
        entities.push(entity(CatalogKind::Runtime, "propose-qwen", 1, json!({"profile_id": "explore-worker", "profile_version": 2, "role": "propose", "deployment": "qwen", "enabled": true, "priority": 1, "max_concurrency": 1, "allowed_networks": []})));
        entities
    }

    /// REQ-AAP-008: a `propose` runtime is dispatchable only for an admitted
    /// deployment, and when it is it is a `propose` runtime, not a coding one.
    #[test]
    fn a_propose_runtime_reaches_the_feed_only_for_an_admitted_deployment_and_as_propose() {
        let entities = propose_catalog();
        let roles = |admitted: &HashSet<Uuid>| build_test_catalog(&entities, admitted).runtimes.iter().map(|r| r.role).collect::<Vec<_>>();
        assert_eq!(roles(&HashSet::new()), vec![ProfileRole::Explore], "not admitted: no propose runtime, and never a coding one");
        let deployment = entities.iter().find(|e| e.kind == CatalogKind::Deployment).unwrap().id;
        assert_eq!(roles(&HashSet::from([deployment])), vec![ProfileRole::Explore, ProfileRole::Propose]);
    }

    #[test]
    fn an_admission_moves_the_etag_although_no_entity_changed() {
        let entities = propose_catalog();
        let deployment = entities.iter().find(|e| e.kind == CatalogKind::Deployment).unwrap().id;
        assert_ne!(etag(&entities, &HashSet::new(), &HashSet::new(), &HashSet::new(), &BTreeMap::new()), etag(&entities, &HashSet::from([deployment]), &HashSet::new(), &HashSet::new(), &BTreeMap::new()));
    }
}
