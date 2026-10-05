//! `GET /agent-catalog`: the model catalog as the controller's own
//! [`DispatchCatalog`] (`model-provider-admin`, REQ-MPA-004; design.md §5).
//!
//! One format, one parser: the document is built from the controller crate's
//! own types, so nothing here can drift from what `DispatchCatalog::from_json`
//! accepts. The revision travels only in the `ETag`; the body must not carry
//! it, because `DispatchCatalog` denies unknown fields.

use crate::{authn, state::AppState};
use agent_controller_core::{
    AgentProfile, DispatchCatalog, IsolationClass, HistoryProfile, ModelDeployment, ProfileAssignment, ProfileAssignmentEffect, ProfileAssignmentScope, ProfileRole, ProfileRuntime, SecretRef, SkillProfile,
};
use auth::authz::{Action, Resource};
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::OrgId;
use metadata::{CatalogEntity, CatalogKind};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

fn text(body: &Value, key: &str) -> String {
    body.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn flag(body: &Value, key: &str) -> bool {
    body.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn number(body: &Value, key: &str) -> u64 {
    body.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn number_or(body: &Value, key: &str, default: u64) -> u64 {
    body.get(key).and_then(Value::as_u64).unwrap_or(default)
}

fn strings(body: &Value, key: &str) -> Vec<String> {
    body.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// The skills profile the controller is given for a deployment, and whether the
/// skill set it names is missing from the feed (`skill-sets` REQ-SKS-003). The set
/// supplies `notes` and `tools`; the form and the budget stay the deployment's own
/// because they depend on the model's window. The `set` key never leaves this
/// function.
pub(crate) fn resolve_skill_set(skills: Option<&Value>, sets: &BTreeMap<&str, &CatalogEntity>) -> (Option<Value>, bool) {
    let Some(skills) = skills.filter(|v| !v.is_null()) else {
        return (None, false);
    };
    let mut profile = skills.clone();
    let Some(name) = profile.as_object_mut().and_then(|map| map.remove("set")).and_then(|v| v.as_str().map(str::to_owned)) else {
        return (Some(profile), false);
    };
    let Some(set) = sets.get(name.as_str()) else {
        return (Some(profile), true);
    };
    if let Some(map) = profile.as_object_mut() {
        for key in ["notes", "tools"] {
            if let Some(value) = set.body.get(key).filter(|v| !v.is_null()) {
                map.insert(key.to_owned(), value.clone());
            }
        }
    }
    (Some(profile), false)
}

/// Projects catalog entities into the controller's document. Pure: the same
/// entities always give the same document.
///
/// A deployment or runtime that cannot be expressed (its provider or
/// deployment is missing, which the repository refuses to create but a later
/// change could in principle orphan) is left out rather than emitted half-formed.
///
/// A runtime for the `propose` role is emitted only when its deployment stands
/// admitted (`admitted_for_propose`): a model that has not written a valid
/// proposal for the fixture conversation is not given real ones (REQ-AAP-008).
pub fn build_catalog(
    entities: &[CatalogEntity],
    admitted_for_propose: &HashSet<Uuid>,
    admitted_for_coding: &HashSet<Uuid>,
    ready_deployments: &HashSet<Uuid>,
) -> DispatchCatalog {
    let of = |kind: CatalogKind| entities.iter().filter(move |e| e.kind == kind);
    let providers: BTreeMap<&str, &CatalogEntity> = of(CatalogKind::Provider).map(|e| (e.slug.as_str(), e)).collect();
    let deployments_by_slug: BTreeMap<(Uuid, &str), &CatalogEntity> = of(CatalogKind::Deployment).map(|e| ((e.org_id, e.slug.as_str()), e)).collect();
    // Skill sets a deployment may name (`skills.set`). Slugs are unique per kind.
    let skillsets: BTreeMap<&str, &CatalogEntity> = of(CatalogKind::Skillset).map(|e| (e.slug.as_str(), e)).collect();
    // A runtime or a rule names a profile by slug. Its stored `profile_version` is
    // the version current when it was written, and every edit of the profile is a
    // new version, so following the stored number would leave it pointing at a
    // profile the feed no longer contains. The feed refers to the profile it
    // actually serves, as it already does for a runtime's deployment.
    let profile_versions: BTreeMap<&str, u32> = of(CatalogKind::Profile).map(|e| (e.slug.as_str(), e.version as u32)).collect();

    let profiles = of(CatalogKind::Profile)
        .map(|e| AgentProfile {
            id: e.slug.clone(),
            version: e.version as u32,
            ready: flag(&e.body, "ready"),
            capabilities: strings(&e.body, "capabilities"),
            allowed_tools: strings(&e.body, "allowed_tools"),
            isolation: if text(&e.body, "isolation") == "kata" { IsolationClass::Kata } else { IsolationClass::Standard },
            image_digest: text(&e.body, "image_digest"),
            service_account: text(&e.body, "service_account"),
            cpu_limit: text(&e.body, "cpu_limit"),
            memory_limit: text(&e.body, "memory_limit"),
            deadline_seconds: number(&e.body, "deadline_seconds"),
            max_attempts: number_or(&e.body, "max_attempts", 3) as u32,
            escalation_depth: number_or(&e.body, "escalation_depth", 1) as u32,
            advisor_consultations_per_attempt: number_or(&e.body, "advisor_consultations_per_attempt", 1) as u32,
            provider_retry_delay_seconds: number_or(&e.body, "provider_retry_delay_seconds", 300) as u32,
            max_model_limit_wait_seconds: number_or(&e.body, "max_model_limit_wait_seconds", 172_800).min(604_800) as u32,
            process_ref: e.body.get("process_ref").and_then(Value::as_str).map(str::to_owned),
            // The profile names its advisor by slug; the feed's deployments carry the stable catalog id, as a
            // runtime's `deployment_id` does. A slug that names no deployment of the org gives no advisor.
            advisor_deployment: e.body.get("advisor_deployment").and_then(Value::as_str).filter(|slug| !slug.is_empty())
                .and_then(|slug| deployments_by_slug.get(&(e.org_id, slug))).map(|deployment| deployment.id.to_string()),
        })
        .collect();

    let deployments = of(CatalogKind::Deployment)
        .filter_map(|e| {
            let provider = providers.get(text(&e.body, "provider").as_str())?;
            let secret = provider.body.get("secret_ref")?;
            // A deployment may name a skill set instead of carrying its own notes and
            // tools. The controller denies unknown fields, so the reference is resolved
            // here and it is given an ordinary profile.
            let (skills_body, set_missing) = resolve_skill_set(e.body.get("skills"), &skillsets);
            let skills = skills_body.and_then(|v| serde_json::from_value::<SkillProfile>(v).ok());
            let history = e.body.get("history").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value::<HistoryProfile>(v.clone()).ok());
            Some(ModelDeployment {
                // Runs and budgets use the stable organization-scoped catalog identity.
                id: e.id.to_string(),
                version: e.version as u32,
                // The controller's `provider` is the kind of provider (which transport
                // adapter speaks to it), not the platform's name for the entity.
                provider: text(&provider.body, "kind"),
                model_id: text(&e.body, "model_id"),
                base_url: text(&provider.body, "base_url"),
                compatibility_profile: text(&e.body, "compatibility_profile"),
                credential_ref: SecretRef { store: text(secret, "store"), name: text(secret, "name"), version: secret.get("version").and_then(Value::as_u64).map(|v| v as u32) },
                skills,
                history,
                capabilities: strings(&e.body, "capabilities"),
                // A deployment whose set is not in the feed must be seen not to run, not
                // run quietly without the words it was given.
                ready: flag(&e.body, "enabled")
                    && flag(&provider.body, "enabled")
                    && !set_missing
                    && ready_deployments.contains(&e.id),
                max_concurrency: number(&e.body, "max_concurrency") as u32,
            })
        })
        .collect();

    let runtimes = of(CatalogKind::Runtime)
        .filter(|e| flag(&e.body, "enabled"))
        .filter_map(|e| {
            let deployment_slug = text(&e.body, "deployment");
            let deployment = deployments_by_slug.get(&(e.org_id, deployment_slug.as_str()))?;
            let profile_version = *profile_versions.get(text(&e.body, "profile_id").as_str())?;
            let role = match text(&e.body, "role").as_str() {
                "explore" => ProfileRole::Explore,
                "propose" if admitted_for_propose.contains(&deployment.id) => ProfileRole::Propose,
                "propose" => return None,
                // agent-coding-iteration REQ-ACI-024: coding, like propose,
                // dispatches only an admitted deployment -- run `1c237fa8`
                // (7B, zero edit calls, still reported completion) is exactly
                // what this fixture refuses before dispatch, not after.
                _ if admitted_for_coding.contains(&deployment.id) => ProfileRole::Coding,
                _ => return None,
            };
            Some(ProfileRuntime {
                profile_id: text(&e.body, "profile_id"),
                profile_version,
                role,
                deployment_id: deployment.id.to_string(),
                deployment_version: deployment.version as u32,
                priority: e.body.get("priority").and_then(Value::as_i64).unwrap_or(0) as i32,
                max_concurrency: number(&e.body, "max_concurrency") as u32,
                allowed_networks: strings(&e.body, "allowed_networks"),
            })
        })
        .collect();

    // Once one assignment exists the controller treats the list as closed by
    // default: only assigned profiles are dispatched. Disabled ones are absent.
    let assignments = of(CatalogKind::Assignment)
        .filter(|e| flag(&e.body, "enabled"))
        .filter_map(|e| {
            let scope = e.body.get("scope")?;
            let id = text(scope, "id");
            let profile_version = *profile_versions.get(text(&e.body, "profile_id").as_str())?;
            Some(ProfileAssignment {
                profile_id: text(&e.body, "profile_id"),
                profile_version,
                scope: if text(scope, "kind") == "repository" { ProfileAssignmentScope::Repository { repo_id: id } } else { ProfileAssignmentScope::Organization { organization_id: id } },
                effect: if text(&e.body, "effect") == "deny" { ProfileAssignmentEffect::Deny } else { ProfileAssignmentEffect::Allow },
            })
        })
        .collect();

    // agent-coding-iteration REQ-ACI-018: named stage sequences, projected
    // the same structural way a skill set's `tools` already is -- a
    // malformed body cannot reach this point (the repository's
    // `validate_body` refused it at write time), so a stage list that fails
    // to parse here is left out rather than panicking the feed.
    let processes = of(CatalogKind::Process)
        .filter_map(|e| {
            let mut stages: Vec<agent_controller_core::ProcessStage> = serde_json::from_value(e.body.get("stages")?.clone()).ok()?;
            // REQ-ACI-003/020: a stage carries the notes of the skill-sets it names, so the document a
            // chain is pinned to holds the exact text its attempts walk.
            for stage in &mut stages {
                stage.notes = stage
                    .skills
                    .iter()
                    .filter_map(|slug| Some((slug.clone(), skillsets.get(slug.as_str())?.body.get("notes")?.as_str()?.to_owned())))
                    .collect();
            }
            Some(agent_controller_core::ProcessDefinition { id: e.slug.clone(), version: e.version as u32, stages })
        })
        .collect();

    DispatchCatalog { profiles, deployments, runtimes, assignments, processes }
}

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
    let tag = etag(&expanded, &admitted, &admitted_coding, &ready);
    let matches = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v == tag);
    let mut response = if matches { StatusCode::NOT_MODIFIED.into_response() } else { Json(build_catalog(&expanded, &admitted, &admitted_coding, &ready)).into_response() };
    response.headers_mut().insert(header::ETAG, HeaderValue::from_str(&tag).expect("an ETag is ASCII"));
    Ok(response)
}

/// The dispatch contract matches exact organization ids. Expand a catalog
/// subtree assignment to its current members at read time so that org moves
/// and newly-created descendants take effect without rewriting the assignment.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
async fn expand_subtree_assignments(state: &AppState, entities: Vec<CatalogEntity>) -> Result<Vec<CatalogEntity>, Response> {
    let subtree_roots: Vec<Uuid> = entities
        .iter()
        .filter(|entity| entity.kind == CatalogKind::Assignment && entity.body["scope"]["kind"] == "subtree")
        .map(|entity| {
            entity.body["scope"]["id"].as_str().and_then(|value| Uuid::parse_str(value).ok()).ok_or_else(|| {
                (StatusCode::INTERNAL_SERVER_ERROR, "invalid subtree assignment scope id".to_owned()).into_response()
            })
        })
        .collect::<Result<_, _>>()?;
    let mut subtree_members = BTreeMap::<Uuid, Vec<Uuid>>::new();
    if !subtree_roots.is_empty() {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT root.id, descendant.id FROM organization root JOIN organization descendant ON descendant.path <@ root.path WHERE root.id = ANY($1) ORDER BY root.id, nlevel(descendant.path), descendant.path",
        )
        .bind(&subtree_roots)
        .fetch_all(&state.db_pool)
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response())?;
        for (root_id, org_id) in rows {
            subtree_members.entry(root_id).or_default().push(org_id);
        }
    }

    let mut expanded = Vec::with_capacity(entities.len());
    for entity in entities {
        if entity.kind != CatalogKind::Assignment || entity.body["scope"]["kind"] != "subtree" {
            expanded.push(entity);
            continue;
        }
        let scope_id = Uuid::parse_str(entity.body["scope"]["id"].as_str().unwrap_or_default()).map_err(|_| {
            (StatusCode::INTERNAL_SERVER_ERROR, "invalid subtree assignment scope id".to_owned()).into_response()
        })?;
        let org_ids = subtree_members.get(&scope_id).map(Vec::as_slice).unwrap_or_default();
        for org_id in org_ids {
            let mut assignment = entity.clone();
            assignment.body["scope"] = serde_json::json!({ "kind": "organization", "id": org_id });
            expanded.push(assignment);
        }
    }
    Ok(expanded)
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build_test_catalog(entities: &[CatalogEntity], admitted: &HashSet<Uuid>) -> DispatchCatalog {
        let ready = entities
            .iter()
            .filter(|entity| entity.kind == CatalogKind::Deployment)
            .map(|entity| entity.id)
            .collect();
        build_catalog(entities, admitted, &HashSet::new(), &ready)
    }

    fn entity(kind: CatalogKind, slug: &str, version: i32, body: Value) -> CatalogEntity {
        CatalogEntity {
            id: Uuid::new_v4(),
            org_id: Uuid::new_v4(),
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
        assert_ne!(etag(&[make(Uuid::new_v4())], &no_admissions, &no_admissions, &no_admissions), etag(&[make(Uuid::new_v4())], &no_admissions, &no_admissions, &no_admissions));
    }

    fn catalog_after_a_profile_edit() -> Vec<CatalogEntity> {
        // The stand's history: the runtime and the rule were written when the
        // profile was at version 1 (their bodies keep saying so); the profile has
        // since been edited (a new worker image), so it is now at version 2.
        vec![
            entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Deployment, "qwen", 3, json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})),
            entity(CatalogKind::Profile, "explore-worker", 2, json!({"ready": true, "capabilities": ["explore"], "allowed_tools": [], "isolation": "standard", "image_digest": "img@sha256:new", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})),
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
        assert_eq!(selection.profile.image_digest, "img@sha256:new", "the Job must get the edited profile's image");
    }

    fn with_a_set(notes: &str, set_version: i32) -> Vec<CatalogEntity> {
        vec![
            entity(CatalogKind::Provider, "ollama", 1, json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Skillset, "rules", set_version, json!({"display_name": "Rules", "notes": notes, "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]})),
            entity(CatalogKind::Deployment, "qwen", 3, json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "set": "rules"}, "capabilities": [], "max_concurrency": 1, "enabled": true})),
        ]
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
            entity(CatalogKind::Profile, "with-process", 1, json!({"ready": true, "capabilities": [], "allowed_tools": [], "isolation": "standard", "image_digest": "img@sha256:a", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "process_ref": "weak-model-cycle"})),
            entity(CatalogKind::Profile, "without-process", 1, json!({"ready": true, "capabilities": [], "allowed_tools": [], "isolation": "standard", "image_digest": "img@sha256:b", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})),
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
        assert_ne!(etag(&before, &HashSet::new(), &HashSet::new(), &HashSet::new()), etag(&after, &HashSet::new(), &HashSet::new(), &HashSet::new()), "the controller's next conditional poll must observe the new profile version");
        let document = serde_json::to_vec(&new_catalog).unwrap();
        let parsed = DispatchCatalog::from_json(&document).expect("the live controller accepts the updated profile");
        assert_eq!(parsed.profiles[0].max_attempts, 5);
    }

    #[test]
    fn only_a_deployment_verified_for_its_current_configuration_is_dispatch_ready() {
        let entities = catalog_after_a_profile_edit();
        let deployment_id = entities.iter().find(|entity| entity.kind == CatalogKind::Deployment).unwrap().id;
        let not_verified = build_catalog(&entities, &HashSet::new(), &HashSet::new(), &HashSet::new());
        assert!(!not_verified.deployments[0].ready);
        let verified = build_catalog(&entities, &HashSet::new(), &HashSet::new(), &HashSet::from([deployment_id]));
        assert!(verified.deployments[0].ready);
        assert_ne!(
            etag(&entities, &HashSet::new(), &HashSet::new(), &HashSet::new()),
            etag(&entities, &HashSet::new(), &HashSet::new(), &HashSet::from([deployment_id])),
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
        assert_ne!(etag(&before, &HashSet::new(), &HashSet::new(), &HashSet::new()), etag(&after, &HashSet::new(), &HashSet::new(), &HashSet::new()), "a controller polling with the old validator must fetch again");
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
        assert_ne!(etag(&entities, &HashSet::new(), &HashSet::new(), &HashSet::new()), etag(&entities, &HashSet::from([deployment]), &HashSet::new(), &HashSet::new()));
    }
}
