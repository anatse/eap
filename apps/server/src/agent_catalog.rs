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
use std::collections::BTreeMap;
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

fn strings(body: &Value, key: &str) -> Vec<String> {
    body.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// Projects catalog entities into the controller's document. Pure: the same
/// entities always give the same document.
///
/// A deployment or runtime that cannot be expressed (its provider or
/// deployment is missing, which the repository refuses to create but a later
/// change could in principle orphan) is left out rather than emitted half-formed.
pub fn build_catalog(entities: &[CatalogEntity]) -> DispatchCatalog {
    let of = |kind: CatalogKind| entities.iter().filter(move |e| e.kind == kind);
    let providers: BTreeMap<&str, &CatalogEntity> = of(CatalogKind::Provider).map(|e| (e.slug.as_str(), e)).collect();
    let deployments_by_slug: BTreeMap<&str, &CatalogEntity> = of(CatalogKind::Deployment).map(|e| (e.slug.as_str(), e)).collect();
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
        })
        .collect();

    let deployments = of(CatalogKind::Deployment)
        .filter_map(|e| {
            let provider = providers.get(text(&e.body, "provider").as_str())?;
            let secret = provider.body.get("secret_ref")?;
            let skills = e.body.get("skills").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value::<SkillProfile>(v.clone()).ok());
            let history = e.body.get("history").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value::<HistoryProfile>(v.clone()).ok());
            Some(ModelDeployment {
                id: e.slug.clone(),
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
                ready: flag(&e.body, "enabled") && flag(&provider.body, "enabled"),
                max_concurrency: number(&e.body, "max_concurrency") as u32,
            })
        })
        .collect();

    let runtimes = of(CatalogKind::Runtime)
        .filter(|e| flag(&e.body, "enabled"))
        .filter_map(|e| {
            let deployment = deployments_by_slug.get(text(&e.body, "deployment").as_str())?;
            let profile_version = *profile_versions.get(text(&e.body, "profile_id").as_str())?;
            Some(ProfileRuntime {
                profile_id: text(&e.body, "profile_id"),
                profile_version,
                role: if text(&e.body, "role") == "explore" { ProfileRole::Explore } else { ProfileRole::Coding },
                deployment_id: deployment.slug.clone(),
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

    DispatchCatalog { profiles, deployments, runtimes, assignments }
}

/// The ETag: a digest of exactly what this caller would be served -- the
/// (entity, version) of every entity in its scope. Every change is a new
/// version, so any change the caller could see moves it, and a write in an
/// organization the caller cannot see does not. (The catalog-wide revision
/// counter is not used: it moves on every write anywhere, which would make a
/// poll refetch for changes that are none of the caller's business.)
fn etag(scoped: &[CatalogEntity]) -> String {
    let mut keys: Vec<(Uuid, i32)> = scoped.iter().map(|e| (e.id, e.version)).collect();
    keys.sort();
    let mut hasher = Sha256::new();
    for (id, version) in keys {
        hasher.update(id.as_bytes());
        hasher.update(version.to_be_bytes());
    }
    let digest = hasher.finalize();
    let tag: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("\"{tag}\"")
}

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
    let tag = etag(&scoped);
    let matches = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v == tag);
    let mut response = if matches { StatusCode::NOT_MODIFIED.into_response() } else { Json(build_catalog(&scoped)).into_response() };
    response.headers_mut().insert(header::ETAG, HeaderValue::from_str(&tag).expect("an ETag is ASCII"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    /// An edited profile is a new version, but a runtime or rule written earlier
    /// still says "version 1". Dispatch matches on the exact version, so the feed
    /// must refer to the profile the controller is actually given -- as it already
    /// does for a runtime's deployment -- or a worker-image update silently makes
    /// the profile undispatchable.
    #[test]
    fn a_runtime_and_a_rule_follow_the_profile_edited_since_they_were_written() {
        let catalog = build_catalog(&catalog_after_a_profile_edit());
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

    #[test]
    fn a_runtime_or_rule_of_a_profile_that_no_longer_exists_is_left_out() {
        let mut entities = catalog_after_a_profile_edit();
        entities.retain(|e| e.kind != CatalogKind::Profile);
        let catalog = build_catalog(&entities);
        assert!(catalog.runtimes.is_empty() && catalog.assignments.is_empty(), "nothing may refer to a profile the feed does not contain");
    }
}
