//! `POST /orgs/{id}/model-catalog/import`: loads a controller catalog (the JSON
//! `scripts/run-agent-controller-k8s.sh` puts in the ConfigMap) into the
//! platform's own catalog (`model-provider-admin` task 1.3, MPA4).
//!
//! The body is the controller's own `DispatchCatalog`, parsed by its own type,
//! so what the platform accepts here is exactly what the controller accepts.
//! The load only adds what is missing. An entity the platform already holds is
//! never overwritten: whatever an administrator has set on the models page
//! (a model, a history budget, a concurrency limit) outranks the file, and a
//! difference is reported under `diverged` instead of being applied. A document that carries a
//! profile is refused (D17: a profile runs an image of the catalog, and the document
//! only has a digest). Order is providers, profiles,
//! deployments, runtimes, so a re-run after a failure finishes the job.

use crate::{authn, model_catalog::require_admin, state::AppState};
use agent_controller_core::{DispatchCatalog, ProfileRole};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use metadata::CatalogKind;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Serialize, Default)]
pub struct ImportSummary {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
    /// Entities that differ from the file and were left as the platform holds them.
    pub diverged: Vec<String>,
    /// Entities of the file the import does not write, with the reason: a profile (D17, it carries a digest, not an image of the catalog)
    /// and a runtime whose profile is not in the catalog. Nothing is dropped silently: the operator reads here what did not arrive.
    pub skipped: Vec<String>,
}

/// One entity to write: kind, slug, body.
pub type Planned = (CatalogKind, String, Value);

/// The deployment settings the platform keeps and the controller's catalog does not know. The strict parser of the controller's catalog would
/// refuse them, so they are taken out before it reads the file and put back into the planned body, where the catalog's validator judges them.
const PLATFORM_DEPLOYMENT_SETTINGS: [&str; 3] =
    ["gateway_mode", "output_cap_parameter", "context_mode"];

/// Parse the controller catalog while preserving platform-only deployment settings.
fn plan_import_payload(payload: &[u8]) -> Result<(DispatchCatalog, Vec<Planned>), String> {
    let mut document: Value = serde_json::from_slice(payload).map_err(|error| error.to_string())?;
    // (deployment id, setting name) -> the value as written, even a value the validator will refuse.
    let mut platform_settings: BTreeMap<(String, &str), Value> = BTreeMap::new();
    if let Some(deployments) = document
        .get_mut("deployments")
        .and_then(Value::as_array_mut)
    {
        for deployment in deployments {
            if let Some(object) = deployment.as_object_mut() {
                for name in PLATFORM_DEPLOYMENT_SETTINGS {
                    if let Some(value) = object.remove(name) {
                        let id = object.get("id").and_then(Value::as_str).ok_or_else(|| {
                            format!("deployment with {name} must have a string id")
                        })?;
                        platform_settings.insert((id.to_owned(), name), value);
                    }
                }
            }
        }
    }
    let catalog = DispatchCatalog::from_json(
        &serde_json::to_vec(&document).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("not a controller catalog: {error}"))?;
    let mut planned = plan(&catalog)?;
    for (kind, slug, body) in &mut planned {
        if *kind == CatalogKind::Deployment {
            for name in PLATFORM_DEPLOYMENT_SETTINGS {
                if let Some(value) = platform_settings.remove(&(slug.clone(), name)) {
                    body[name] = value;
                }
            }
        }
    }
    Ok((catalog, planned))
}

fn slugify(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    let cut: String = trimmed.chars().take(63).collect();
    cut.trim_end_matches('-').to_owned()
}

/// A provider outside the platform's own network. Mirrors the models page.
fn is_external(url: &str) -> bool {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".local")
        || host.ends_with(".svc")
        || host.ends_with(".internal")
        || host.contains(".svc.")
        || !host.contains('.')
    {
        return false;
    }
    let octets: Vec<u32> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    if let [a, b, _, _] = octets.as_slice() {
        let (a, b) = (*a, *b);
        return !(a == 10
            || a == 127
            || (a == 192 && b == 168)
            || (a == 172 && (16..=31).contains(&b)));
    }
    true
}

/// The catalog as entities, in write order. Pure.
///
/// A provider is what a deployment points at: the controller's deployment
/// carries the URL and the credential inline, so deployments that share both
/// share one provider. `assignments` (who may use which profile) belong to
/// `agent-profiles-and-access`, not this catalog: a document that carries any
/// is refused rather than silently losing them.
/// The profiles of the document, which the import does not write, with the reason.
pub fn skipped_profiles(catalog: &DispatchCatalog) -> Vec<String> {
    catalog.profiles.iter().map(|profile| format!("profile/{}: carries an image digest, not an image of the catalog; register the image and create the profile on the models page", profile.id)).collect()
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub fn plan(catalog: &DispatchCatalog) -> Result<Vec<Planned>, String> {
    if !catalog.assignments.is_empty() {
        return Err("the catalog carries profile assignments, which this import does not hold; refusing to drop them".into());
    }
    // D17: a profile runs an image of the catalog. The controller's document carries a profile with an image *digest*, which is exactly what
    // the platform no longer accepts, so the import never writes a profile (it reports the profiles of the document as skipped, see
    // [`skipped_profiles`]): the images and the profiles on them are made on the models page.
    let mut planned: Vec<Planned> = Vec::new();

    // providers: one per distinct (url, credential)
    let mut provider_of: BTreeMap<(String, String, String, Option<u32>, String), String> =
        BTreeMap::new();
    for d in &catalog.deployments {
        let key = (
            d.base_url.clone(),
            d.credential_ref.store.clone(),
            d.credential_ref.name.clone(),
            d.credential_ref.version,
            d.provider.clone(),
        );
        if provider_of.contains_key(&key) {
            continue;
        }
        let mut slug = slugify(
            d.base_url
                .split("://")
                .nth(1)
                .unwrap_or(&d.base_url)
                .split('/')
                .next()
                .unwrap_or(&d.base_url),
        );
        if slug.is_empty() {
            slug = "provider".into();
        }
        // the same host with a different credential is a different provider
        let taken: Vec<&String> = provider_of.values().collect();
        let mut candidate = slug.clone();
        let mut n = 2;
        while taken.contains(&&candidate) {
            candidate = format!("{slug}-{n}");
            n += 1;
        }
        let mut secret = json!({"store": d.credential_ref.store, "name": d.credential_ref.name});
        if let Some(version) = d.credential_ref.version {
            secret["version"] = json!(version);
        }
        planned.push((
            CatalogKind::Provider,
            candidate.clone(),
            json!({"display_name": candidate, "kind": d.provider, "base_url": d.base_url, "secret_ref": secret, "external": is_external(&d.base_url), "enabled": true}),
        ));
        provider_of.insert(key, candidate);
    }

    for d in &catalog.deployments {
        let key = (
            d.base_url.clone(),
            d.credential_ref.store.clone(),
            d.credential_ref.name.clone(),
            d.credential_ref.version,
            d.provider.clone(),
        );
        let provider = provider_of.get(&key).cloned().unwrap_or_default();
        let skills = match &d.skills {
            Some(s) => serde_json::to_value(s).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        let history = match &d.history {
            Some(h) => serde_json::to_value(h).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        let masking = match &d.masking {
            Some(m) => serde_json::to_value(m).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        let input_budget = match &d.input_budget {
            Some(b) => serde_json::to_value(b).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        let command_output = match &d.command_output {
            Some(c) => serde_json::to_value(c).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        planned.push((
            CatalogKind::Deployment,
            d.id.clone(),
            json!({"provider": provider, "model_id": d.model_id, "compatibility_profile": d.compatibility_profile, "skills": skills, "history": history, "masking": masking, "input_budget": input_budget, "command_output": command_output, "capabilities": d.capabilities, "max_concurrency": d.max_concurrency, "enabled": d.ready}),
        ));
    }

    for r in &catalog.runtimes {
        let role = match r.role {
            ProfileRole::Explore => "explore",
            ProfileRole::Coding => "coding",
            ProfileRole::Propose => "propose",
            ProfileRole::Reviewer => "reviewer",
            ProfileRole::Supervisor => "supervisor",
        };
        let slug = slugify(&format!("{}-{}-{}", r.profile_id, role, r.deployment_id));
        planned.push((
            CatalogKind::Runtime,
            slug,
            json!({"profile_id": r.profile_id, "profile_version": r.profile_version, "role": role, "deployment": r.deployment_id, "priority": r.priority, "max_concurrency": r.max_concurrency, "allowed_networks": r.allowed_networks, "enabled": true}),
        ));
    }
    Ok(planned)
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn import(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(org_id): Path<Uuid>,
    body: axum::body::Bytes,
) -> Result<Json<ImportSummary>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    crate::model_catalog::require_human_catalog_action(
        &state,
        &headers,
        org_id,
        &claims.subject,
        "only a person may import the model catalog",
    )
    .await?;
    let (catalog, planned) =
        plan_import_payload(&body).map_err(|e| (StatusCode::BAD_REQUEST, e).into_response())?;
    let existing = state
        .model_catalog
        .list(None, None)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let mut summary = ImportSummary {
        skipped: skipped_profiles(&catalog),
        ..ImportSummary::default()
    };
    for (kind, slug, body) in planned {
        let label = format!("{}/{slug}", kind.as_str());
        match existing.iter().find(|e| e.kind == kind && e.slug == slug) {
            Some(found) if found.org_id != org_id => {
                return Err((
                    StatusCode::CONFLICT,
                    format!("{label} already exists in another organization"),
                )
                    .into_response());
            }
            Some(found) if found.body == body => summary.unchanged.push(label),
            Some(_) => summary.diverged.push(label),
            None if kind == CatalogKind::Runtime
                && !profile_in_catalog(
                    &existing,
                    org_id,
                    body.get("profile_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ) =>
            {
                summary.skipped.push(format!("{label}: its profile {} is not in the catalog (profiles are made on the models page)", body.get("profile_id").and_then(Value::as_str).unwrap_or_default()));
            }
            None => {
                crate::model_catalog::require_platform_secret(&state, org_id, kind, &body).await?;
                crate::model_catalog::require_known_skill_tools(kind, &body)?;
                let entity = state
                    .model_catalog
                    .create(org_id, kind, &slug, &body, &claims.subject)
                    .await
                    .map_err(crate::model_catalog::error_response)?;
                crate::model_catalog::record(
                    &state,
                    org_id,
                    Some(&entity),
                    "created",
                    &claims.subject,
                )
                .await;
                accept_bootstrap(&state, &entity, &claims.subject).await;
                summary.created.push(label);
            }
        }
    }
    Ok(Json(summary))
}

/// A profile of the organization, not deleted: what a runtime of the document may name.
fn profile_in_catalog(existing: &[metadata::CatalogEntity], org_id: Uuid, slug: &str) -> bool {
    existing.iter().any(|entity| {
        entity.kind == CatalogKind::Profile
            && entity.org_id == org_id
            && entity.slug == slug
            && entity.body.get("deleted").and_then(Value::as_bool) != Some(true)
    })
}

/// The catalog being loaded describes deployments that already run. Loading it
/// is the administrator's decision to enable them as they are, so an enabled
/// deployment gets a recorded acceptance instead of being blocked on a check
/// nobody has run yet. It is still a deployment that should be verified.
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
async fn accept_bootstrap(state: &AppState, entity: &metadata::CatalogEntity, actor: &str) {
    if entity.kind != CatalogKind::Deployment || entity.body["enabled"].as_bool() != Some(true) {
        return;
    }
    let Ok(provider) = crate::model_catalog::provider_body_for_import(state, entity).await else {
        return;
    };
    let hash = crate::model_catalog::hash_for(&entity.body, &provider);
    crate::model_catalog::accept_unverified(
        state,
        entity,
        &hash,
        actor,
        "loaded from the controller catalog (already running); not verified",
    )
    .await;
}

#[cfg(test)]
mod gateway_mode_import_tests {
    use super::*;

    #[test]
    fn import_preserves_deployment_gateway_mode_for_catalog_validation() {
        let payload = br#"{"profiles":[],"deployments":[{"id":"qwen-local","version":1,"provider":"openai-compatible","model_id":"qwen","base_url":"http://ollama:11434/v1","compatibility_profile":"ollama-json-content-v1","credential_ref":{"store":"kubernetes","name":"model-credentials"},"skills":null,"history":null,"capabilities":[],"ready":true,"max_concurrency":1,"gateway_mode":"enforce"}]}"#;
        let (_, planned) =
            plan_import_payload(payload).expect("valid controller catalog with platform setting");
        let deployment = planned
            .iter()
            .find(|(kind, slug, _)| *kind == CatalogKind::Deployment && slug == "qwen-local")
            .expect("the deployment is planned");
        assert_eq!(deployment.2.get("gateway_mode"), Some(&json!("enforce")));
    }

    /// REQ-HTE-005 (task 4.5): the command output limit of a controller catalog is written to the deployment card by the import, and a catalog
    /// without it writes a null, as for the other profiles.
    #[test]
    fn import_preserves_the_command_output_limit_of_a_deployment() {
        let payload = |setting: &str| {
            format!(
                r#"{{"profiles":[],"deployments":[{{"id":"qwen-local","version":1,"provider":"openai-compatible","model_id":"qwen","base_url":"http://ollama:11434/v1","compatibility_profile":"ollama-json-content-v1","credential_ref":{{"store":"kubernetes","name":"model-credentials"}},"skills":null,"history":null,"capabilities":[],"ready":true,"max_concurrency":1{setting}}}]}}"#
            )
        };
        for (setting, expected) in [
            (
                r#","command_output":{"max_bytes":20000}"#,
                json!({"max_bytes": 20000}),
            ),
            ("", Value::Null),
        ] {
            let (_, planned) =
                plan_import_payload(payload(setting).as_bytes()).expect("valid controller catalog");
            let deployment = planned
                .iter()
                .find(|(kind, slug, _)| *kind == CatalogKind::Deployment && slug == "qwen-local")
                .expect("the deployment is planned");
            assert_eq!(
                deployment.2.get("command_output"),
                Some(&expected),
                "{setting}"
            );
        }
    }

    /// REQ-MGW-006: the name of the response limit survives the import too, and an explicit null is kept for the validator to refuse, not
    /// dropped as if it were absent.
    #[test]
    fn import_preserves_deployment_output_cap_parameter_for_catalog_validation() {
        let payload = |setting: &str| {
            format!(
                r#"{{"profiles":[],"deployments":[{{"id":"qwen-local","version":1,"provider":"openai-compatible","model_id":"qwen","base_url":"http://ollama:11434/v1","compatibility_profile":"ollama-json-content-v1","credential_ref":{{"store":"kubernetes","name":"model-credentials"}},"skills":null,"history":null,"capabilities":[],"ready":true,"max_concurrency":1{setting}}}]}}"#
            )
        };
        for (setting, expected) in [
            (
                r#","output_cap_parameter":"max_completion_tokens""#,
                json!("max_completion_tokens"),
            ),
            (r#","output_cap_parameter":null"#, Value::Null),
        ] {
            let (_, planned) = plan_import_payload(payload(setting).as_bytes())
                .expect("valid controller catalog with a platform setting");
            let deployment = planned
                .iter()
                .find(|(kind, slug, _)| *kind == CatalogKind::Deployment && slug == "qwen-local")
                .expect("the deployment is planned");
            assert_eq!(deployment.2.get("output_cap_parameter"), Some(&expected));
            assert!(deployment.2.get("output_cap_parameter").is_some());
        }
        let (_, planned) = plan_import_payload(payload("").as_bytes())
            .expect("valid controller catalog without the setting");
        let deployment = planned
            .iter()
            .find(|(kind, slug, _)| *kind == CatalogKind::Deployment && slug == "qwen-local")
            .expect("the deployment is planned");
        assert!(
            deployment.2.get("output_cap_parameter").is_none(),
            "a file without the setting writes none"
        );
    }

    /// context-ab-eval REQ-CAB-001: the arm of the context comparison survives the import, and a value that is not an arm is kept for the
    /// validator to refuse, not dropped as if it were absent.
    #[test]
    fn import_preserves_deployment_context_mode_for_catalog_validation() {
        let payload = |setting: &str| {
            format!(
                r#"{{"profiles":[],"deployments":[{{"id":"qwen-local","version":1,"provider":"openai-compatible","model_id":"qwen","base_url":"http://ollama:11434/v1","compatibility_profile":"ollama-json-content-v1","credential_ref":{{"store":"kubernetes","name":"model-credentials"}},"skills":null,"history":null,"capabilities":[],"ready":true,"max_concurrency":1{setting}}}]}}"#
            )
        };
        for (setting, expected) in [
            (r#","context_mode":"legacy""#, json!("legacy")),
            (r#","context_mode":"other""#, json!("other")),
            (r#","context_mode":null"#, Value::Null),
        ] {
            let (_, planned) = plan_import_payload(payload(setting).as_bytes())
                .expect("valid controller catalog with a platform setting");
            let deployment = planned
                .iter()
                .find(|(kind, slug, _)| *kind == CatalogKind::Deployment && slug == "qwen-local")
                .expect("the deployment is planned");
            assert_eq!(
                deployment.2.get("context_mode"),
                Some(&expected),
                "{setting}"
            );
        }
        let (_, planned) = plan_import_payload(payload("").as_bytes())
            .expect("valid controller catalog without the setting");
        let deployment = planned
            .iter()
            .find(|(kind, slug, _)| *kind == CatalogKind::Deployment && slug == "qwen-local")
            .expect("the deployment is planned");
        assert!(
            deployment.2.get("context_mode").is_none(),
            "a file without the setting writes none"
        );
    }
}
