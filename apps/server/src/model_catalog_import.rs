//! `POST /orgs/{id}/model-catalog/import`: loads a controller catalog (the JSON
//! `scripts/run-agent-controller-k8s.sh` puts in the ConfigMap) into the
//! platform's own catalog (`model-provider-admin` task 1.3, MPA4).
//!
//! The body is the controller's own `DispatchCatalog`, parsed by its own type,
//! so what the platform accepts here is exactly what the controller accepts.
//! The load only adds what is missing. An entity the platform already holds is
//! never overwritten: whatever an administrator has set on the models page
//! (a model, a history budget, a concurrency limit) outranks the file, and a
//! difference is reported under `diverged` instead of being applied. The one
//! exception is a profile whose *image digest* differs: that is how a new worker
//! image is rolled out, so the profile gets a new version with the new digest and
//! keeps everything else it already had. Order is providers, profiles,
//! deployments, runtimes, so a re-run after a failure finishes the job.

use crate::{authn, model_catalog::require_admin, state::AppState};
use agent_controller_core::{DispatchCatalog, ProfileRole};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use metadata::CatalogKind;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Serialize, Default)]
pub struct ImportSummary {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
    /// Entities that differ from the file and were left as the platform holds them.
    pub diverged: Vec<String>,
}

/// One entity to write: kind, slug, body.
pub type Planned = (CatalogKind, String, Value);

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
    let host = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".local") || host.ends_with(".svc") || host.ends_with(".internal") || host.contains(".svc.") || !host.contains('.') {
        return false;
    }
    let octets: Vec<u32> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    if let [a, b, _, _] = octets.as_slice() {
        let (a, b) = (*a, *b);
        return !(a == 10 || a == 127 || (a == 192 && b == 168) || (a == 172 && (16..=31).contains(&b)));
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
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub fn plan(catalog: &DispatchCatalog) -> Result<Vec<Planned>, String> {
    if !catalog.assignments.is_empty() {
        return Err("the catalog carries profile assignments, which this import does not hold; refusing to drop them".into());
    }
    let mut planned: Vec<Planned> = Vec::new();

    // providers: one per distinct (url, credential)
    let mut provider_of: BTreeMap<(String, String, String, Option<u32>, String), String> = BTreeMap::new();
    for d in &catalog.deployments {
        let key = (d.base_url.clone(), d.credential_ref.store.clone(), d.credential_ref.name.clone(), d.credential_ref.version, d.provider.clone());
        if provider_of.contains_key(&key) {
            continue;
        }
        let mut slug = slugify(d.base_url.split("://").nth(1).unwrap_or(&d.base_url).split('/').next().unwrap_or(&d.base_url));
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

    for p in &catalog.profiles {
        planned.push((
            CatalogKind::Profile,
            p.id.clone(),
            json!({"ready": p.ready, "capabilities": p.capabilities, "allowed_tools": p.allowed_tools, "isolation": serde_json::to_value(p.isolation).map_err(|e| e.to_string())?, "image_digest": p.image_digest, "service_account": p.service_account, "cpu_limit": p.cpu_limit, "memory_limit": p.memory_limit, "deadline_seconds": p.deadline_seconds}),
        ));
    }

    for d in &catalog.deployments {
        let key = (d.base_url.clone(), d.credential_ref.store.clone(), d.credential_ref.name.clone(), d.credential_ref.version, d.provider.clone());
        let provider = provider_of.get(&key).cloned().unwrap_or_default();
        let skills = match &d.skills {
            Some(s) => serde_json::to_value(s).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        let history = match &d.history {
            Some(h) => serde_json::to_value(h).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        planned.push((
            CatalogKind::Deployment,
            d.id.clone(),
            json!({"provider": provider, "model_id": d.model_id, "compatibility_profile": d.compatibility_profile, "skills": skills, "history": history, "capabilities": d.capabilities, "max_concurrency": d.max_concurrency, "enabled": d.ready}),
        ));
    }

    for r in &catalog.runtimes {
        let role = match r.role {
            ProfileRole::Explore => "explore",
            ProfileRole::Coding => "coding",
            ProfileRole::Propose => "propose",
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
pub async fn import(State(state): State<AppState>, headers: axum::http::HeaderMap, Path(org_id): Path<Uuid>, body: axum::body::Bytes) -> Result<Json<ImportSummary>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    // The controller's own parser: what it would refuse, this refuses.
    let catalog = DispatchCatalog::from_json(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("not a controller catalog: {e}")).into_response())?;
    let planned = plan(&catalog).map_err(|e| (StatusCode::BAD_REQUEST, e).into_response())?;
    let existing = state.model_catalog.list(None, None).await.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let mut summary = ImportSummary::default();
    for (kind, slug, body) in planned {
        let label = format!("{}/{slug}", kind.as_str());
        match existing.iter().find(|e| e.kind == kind && e.slug == slug) {
            Some(found) if found.org_id != org_id => {
                return Err((StatusCode::CONFLICT, format!("{label} already exists in another organization")).into_response());
            }
            Some(found) if found.body == body => summary.unchanged.push(label),
            Some(found) if kind == CatalogKind::Profile => {
                let (rolled, differs_elsewhere) = profile_rollout(&found.body, &body);
                if rolled != found.body {
                    let entity = state.model_catalog.new_version(found.id, found.version, &rolled, &claims.subject).await.map_err(crate::model_catalog::error_response)?;
                    crate::model_catalog::record(&state, org_id, Some(&entity), "versioned", &claims.subject).await;
                    summary.updated.push(label.clone());
                }
                if differs_elsewhere {
                    summary.diverged.push(label);
                }
            }
            Some(_) => summary.diverged.push(label),
            None => {
                crate::model_catalog::require_platform_secret(&state, org_id, kind, &body).await?;
                crate::model_catalog::require_known_skill_tools(kind, &body)?;
                let entity = state.model_catalog.create(org_id, kind, &slug, &body, &claims.subject).await.map_err(crate::model_catalog::error_response)?;
                crate::model_catalog::record(&state, org_id, Some(&entity), "created", &claims.subject).await;
                accept_bootstrap(&state, &entity, &claims.subject).await;
                summary.created.push(label);
            }
        }
    }
    Ok(Json(summary))
}

/// What an import may do to a profile that already exists: take the incoming
/// worker image digest and nothing else. Returns the body to store and whether
/// the profile also differs from the file in some other field (which is reported,
/// not applied).
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
fn profile_rollout(existing: &Value, incoming: &Value) -> (Value, bool) {
    let mut rolled = existing.clone();
    if let Some(digest) = incoming.get("image_digest") {
        rolled["image_digest"] = digest.clone();
    }
    let strip = |body: &Value| {
        let mut body = body.clone();
        body["image_digest"] = Value::Null;
        body
    };
    (rolled, strip(existing) != strip(incoming))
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
    let Ok(provider) = crate::model_catalog::provider_body_for_import(state, entity).await else { return };
    let hash = crate::model_catalog::hash_for(&entity.body, &provider);
    crate::model_catalog::accept_unverified(state, entity, &hash, actor, "loaded from the controller catalog (already running); not verified").await;
}
