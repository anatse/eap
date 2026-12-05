//! `GET /repos/{id}/architecture` (task 8a-7, `ARCHITECTURE.md` §4.14,
//! plan §2.2's three-tier read). Reads the stored projection
//! (`architecture::ArchitectureStore::get_model`, not a fresh git parse
//! — the whole point of `8a-5`'s projection is that a read never touches
//! git) and applies the two tiers this route actually surfaces:
//!
//! | tier | requires | this route's own behavior on denial |
//! |---|---|---|
//! | shape (element names, the relation graph) | `read` on the model's own project node | the whole request 403s — `1a-R3` |
//! | one binding's own repo name + path glob | `read` on *that* specific repository | that one binding's `repo`/`path_glob` come back `null`, `visible: false` — the element itself, and the fact that it has *a* binding, stays; `1a-R1`/`1a-R2`, plan §8.10 |
//!
//! **Tier 3 (deployment `address`/`deployed_version`, plan §2.2's third
//! row) has no data to gate yet** — `deployment_unit` isn't built until
//! `8c`. [`any_repo_readable`] exists and is tested (`S-28`: "the rule is
//! new, the mechanism is old") so the *mechanism* — read on at least one
//! of an element's bound repos — is ready for whichever future route
//! needs it, without this route calling it on nothing.
//!
//! **A caller with an org-less source repo** (`arch_source.org_id IS
//! NULL` — the repo had no org at import time, per `8a-5`'s own import
//! path, which never requires one) has no project node to check tier 1
//! against; falls back to `read` on the source repository itself, the
//! same `Decision::AllowedUnscoped` Phase-0 default `Authorizer::enforce`
//! already applies to any org-less resource.
//!
//! **`S-29`** ("the UI, this route, and `locate_component` apply the
//! same visibility rule") holds by construction today, not by a second
//! implementation staying in sync with this one: [`binding_is_visible`]
//! and [`any_repo_readable`] are the only code that ever decides binding/
//! deployment visibility, and nothing else exists yet to diverge from
//! them — `crates/agentgw`'s own `locate_component` and a future UI page
//! are expected to call these same functions once they're built, not
//! reimplement the check (see `tasks/phase-8-context.md`'s 2026-08-25
//! entry for why this is recorded as a real, revisit-worthy expectation
//! rather than something enforced by any test today).

use crate::authn;
use crate::role_bindings::error_response;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{OrgId, RepoId, RepoPath};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct BindingResponse {
    pub visible: bool,
    pub repo: Option<String>,
    pub path_glob: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ElementResponse {
    pub stable_id: Option<String>,
    pub name: String,
    pub kind: architecture::ElementKind,
    pub parent: Option<String>,
    pub bindings: Vec<BindingResponse>,
}

#[derive(Debug, Serialize)]
pub struct RelationResponse {
    pub from: String,
    pub to: String,
    pub kind: Option<String>,
    pub protocol: Option<String>,
    pub port: Option<String>,
    pub data: Option<String>,
}

/// Task 8b: one `architecture::DiagramNode`, plus its own `node_href`
/// (task 8a-6) — an internal `#arch-node-{id}` anchor, never a link into
/// code (that's `ElementResponse::bindings`' own job, already gated by
/// tier 2). `element_name` is what the frontend matches a clicked node
/// back to its own entry in `ArchitectureResponse::elements`.
#[derive(Debug, Serialize)]
pub struct DiagramNodeResponse {
    pub id: String,
    pub href: String,
    pub element_name: String,
}

#[derive(Debug, Serialize)]
pub struct DiagramResponse {
    pub mermaid_source: String,
    pub nodes: Vec<DiagramNodeResponse>,
}

/// Real user feedback on the live architecture UI: `environments:` in
/// `architecture.yaml` declared stands that were otherwise invisible —
/// a name with no visible content, sources that "look like dead links."
/// This is the real, already-imported `environment_source` data
/// (`8e`/`8f`), not a second discovery mechanism — `path`/`dialect`/
/// `layer_index`/`git_ref` are exactly what `architecture.yaml` itself
/// declared, `repo`/`visible`/`editable` are this route's own read-time
/// facts about *where* that source actually lives. Deliberately no
/// decoded config *values* here — `config_key` never stores them
/// (§10.1), only keys and digests; showing real values would need a
/// fresh git read+decode at request time, real, separate work.
#[derive(Debug, Serialize)]
pub struct SourceResponse {
    pub path: String,
    pub dialect: String,
    pub layer_index: i32,
    pub git_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha: Option<String>,
    /// `None` for a same-repo source (the common case, and the only
    /// kind this route ever marks `editable`). `Some(name)` for a
    /// cross-repo source whose target repo the caller can actually
    /// read — `None` again (with `visible: false`) when they can't,
    /// the same "the fact of a binding survives, its own repo name
    /// doesn't" posture `BindingResponse` already established.
    pub repo: Option<String>,
    pub visible: bool,
    pub editable: bool,
    pub last_import_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct EnvironmentResponse {
    pub name: String,
    pub sources: Vec<SourceResponse>,
    pub deployment: Option<DeploymentBindingResponse>,
}

#[derive(Debug, Serialize)]
pub struct DeploymentBindingResponse {
    pub source_ref: String,
    #[serde(flatten)]
    pub binding: architecture::DeploymentBinding,
}

#[derive(Debug, Serialize)]
pub struct ArchitectureResponse {
    pub source_sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
    pub parse_error: Option<String>,
    pub elements: Vec<ElementResponse>,
    pub relations: Vec<RelationResponse>,
    pub diagram: DiagramResponse,
    pub environments: Vec<EnvironmentResponse>,
}

/// Tier 1: `read` on the model's own project node, or — for an org-less
/// source repo — `read` on the source repository itself (see this
/// module's own doc for why).
///
/// `Result<(), Response>`'s `Err` is the same `axum::response::Response`
/// every other `authorize`-shaped helper in `apps/server` already returns
/// (`repo_role_bindings::authorize`, `branch_protection::authorize`,
/// `orgs::authorize`, ...).
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize_shape(state: &AppState, claims: &Claims, repo_id: RepoId, org_id: Option<Uuid>) -> Result<(), Response> {
    let resource = match org_id {
        Some(org_id) => Resource::Organization(OrgId::new(org_id)),
        None => Resource::Repository(repo_id),
    };
    state.authorizer.enforce(claims, resource, Action::Read).await.map(|_| ()).map_err(authn::forbidden)
}

/// Tier 2: whether `claims` may see one binding's own `repo`/`path_glob`
/// — `read` on the repository that name resolves to, scoped to the same
/// org the architecture model itself belongs to (`org_id`; `None` for an
/// org-less model, matching `MetadataRepository::resolve_path`'s own
/// narrowing). An unparseable or unresolvable repo name is simply not
/// visible — the same "skip, don't reject" posture `codeowners.rs`/
/// `git::glob` already take for a pattern or path they can't use, applied
/// here to a name instead of a glob.
pub(crate) async fn binding_is_visible(state: &AppState, claims: &Claims, org_id: Option<Uuid>, repo_name: &str) -> bool {
    let Ok(path) = RepoPath::new(repo_name) else {
        return false;
    };
    let Ok(resolved_id) = state.metadata.resolve_path(path, org_id).await else {
        return false;
    };
    state.authorizer.enforce(claims, Resource::Repository(resolved_id), Action::Read).await.is_ok()
}

/// Tier 3 (plan §2.2's third row): whether `claims` has `read` on *at
/// least one* of `repo_ids` — the same `enforce`-per-repository mechanism
/// tier 2 already uses, aggregated with "any" instead of "this one
/// specific repository". See this module's own doc for why no route
/// calls it yet.
#[allow(dead_code)]
pub(crate) async fn any_repo_readable(state: &AppState, claims: &Claims, repo_ids: &[RepoId]) -> bool {
    for id in repo_ids {
        if state.authorizer.enforce(claims, Resource::Repository(*id), Action::Read).await.is_ok() {
            return true;
        }
    }
    false
}

#[derive(Deserialize, Default)]
pub struct ArchitectureLineQuery {
    #[serde(rename = "ref")]
    line_ref: Option<String>,
}

pub async fn get_architecture(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<ArchitectureLineQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let stored = if let Some(line_ref) = query.line_ref.as_deref() {
        let repository = match state.metadata.get_repository(repo_id).await {
            Ok(repository) => repository,
            Err(error) => return error_response(error),
        };
        if let Err(response) = authorize_shape(&state, &claims, repo_id, repository.org_id).await {
            return response;
        }
        let sha = match crate::spec_api::resolve_line_ref(&state, repo_id, line_ref).await {
            Ok(sha) => sha,
            Err(response) => return *response,
        };
        let bytes = match state
            .git_backend
            .read_blob_at_path(repo_id, sha.clone(), "architecture.yaml")
            .await
        {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    "selected branch has no architecture.yaml",
                )
                    .into_response();
            }
            Err(error) => {
                tracing::error!(%error, %repo_id, %sha, "failed to read selected architecture");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to read selected architecture",
                )
                    .into_response();
            }
        };
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "architecture.yaml is not valid UTF-8",
                )
                    .into_response();
            }
        };
        let model = match architecture::parse(&content) {
            Ok(model) => model,
            Err(error) => {
                return (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()).into_response();
            }
        };
        architecture::StoredModel {
            org_id: repository.org_id,
            source_sha: sha.to_string(),
            last_good_sha: Some(sha.to_string()),
            parse_error: None,
            model,
        }
    } else {
        match state.architecture.get_model(repo_id).await {
            Ok(Some(stored)) => stored,
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    "this repository has never declared an architecture.yaml",
                )
                    .into_response();
            }
            Err(e) => return error_response(e),
        }
    };

    if query.line_ref.is_none()
        && let Err(response) = authorize_shape(&state, &claims, repo_id, stored.org_id).await
    {
        return response;
    }

    let mut elements = Vec::with_capacity(stored.model.elements.len());
    for element in &stored.model.elements {
        let mut bindings = Vec::with_capacity(element.bindings.len());
        for binding in &element.bindings {
            if binding_is_visible(&state, &claims, stored.org_id, &binding.repo).await {
                bindings.push(BindingResponse {
                    visible: true,
                    repo: Some(binding.repo.clone()),
                    path_glob: binding.path_glob.clone(),
                });
            } else {
                bindings.push(BindingResponse {
                    visible: false,
                    repo: None,
                    path_glob: None,
                });
            }
        }
        elements.push(ElementResponse {
            stable_id: element.stable_id.clone(),
            name: element.name.clone(),
            kind: element.kind,
            parent: element.parent.clone(),
            bindings,
        });
    }
    let relations = stored
        .model
        .relations
        .iter()
        .map(|r| RelationResponse {
            from: r.from.clone(),
            to: r.to.clone(),
            kind: r.kind.clone(),
            protocol: r.protocol.clone(),
            port: r.port.clone(),
            data: r.data.clone(),
        })
        .collect();

    // Task 8b: the same `stored.model` `elements`/`relations` were just
    // built from, rendered through `8a-6`'s own diagram module -- never
    // a second, independently-derived model. A `parse_error` with no
    // prior good model (`1a-I7`) naturally renders an empty diagram, not
    // a special case here: `stored.model.elements` is already empty in
    // that state.
    let rendered = architecture::render_diagram(&stored.model);
    let diagram = DiagramResponse {
        mermaid_source: rendered.mermaid_source,
        nodes: rendered
            .nodes
            .into_iter()
            .map(|n| DiagramNodeResponse {
                href: architecture::node_href(&n.id),
                id: n.id,
                element_name: n.element_name,
            })
            .collect(),
    };

    let environments = if let Some(line_ref) = query.line_ref.as_deref() {
        match selected_environment_responses(
            &state,
            &claims,
            repo_id,
            stored.org_id,
            &stored.model,
            line_ref,
            &stored.source_sha,
        )
        .await
        {
            Ok(v) => v,
            Err(response) => return *response,
        }
    } else {
        match environment_responses(&state, &claims, repo_id).await {
            Ok(v) => v,
            Err(e) => return error_response(e),
        }
    };

    Json(ArchitectureResponse {
        source_sha: stored.source_sha,
        line_ref: query.line_ref,
        parse_error: stored.parse_error,
        elements,
        relations,
        diagram,
        environments,
    })
    .into_response()
}

/// Every environment this repo's own `architecture.yaml` declares
/// sources for, grouped by name in declared (layer) order. A same-repo
/// source (`repo_id` absent, or equal to `repo_id`) is always visible
/// and editable; a cross-repo one is gated the same way an element
/// binding already is — `read` on the target repository — but checked
/// directly against the real `RepoId` this row already carries rather
/// than round-tripping through `binding_is_visible`'s own name-based
/// resolution, which exists for a *raw config string* (`Binding.repo`),
/// not a value this table already stores as a resolved foreign key.
async fn environment_responses(state: &AppState, claims: &Claims, repo_id: RepoId) -> Result<Vec<EnvironmentResponse>, common::Error> {
    let rows = state.architecture.get_environment_sources_for_repo(repo_id).await?;
    let bindings = state.architecture.get_deployment_bindings_for_repo(repo_id).await?
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();

    let mut by_env: std::collections::BTreeMap<String, Vec<SourceResponse>> = std::collections::BTreeMap::new();
    for (env_name, source) in rows {
        let response = match source.repo_id {
            None => SourceResponse { path: source.path, dialect: source.dialect, layer_index: source.layer_index, git_ref: source.git_ref, source_sha: None, repo: None, visible: true, editable: true, last_import_error: source.last_import_error },
            Some(source_repo_id) if source_repo_id == repo_id => {
                SourceResponse { path: source.path, dialect: source.dialect, layer_index: source.layer_index, git_ref: source.git_ref, source_sha: None, repo: None, visible: true, editable: true, last_import_error: source.last_import_error }
            }
            Some(source_repo_id) => {
                let can_read = state.authorizer.enforce(claims, Resource::Repository(source_repo_id), Action::Read).await.is_ok();
                if can_read {
                    let name = state.metadata.get_repository(source_repo_id).await.ok().map(|r| r.path.to_string());
                    SourceResponse { path: source.path, dialect: source.dialect, layer_index: source.layer_index, git_ref: source.git_ref, source_sha: None, repo: name, visible: true, editable: false, last_import_error: source.last_import_error }
                } else {
                    SourceResponse { path: source.path, dialect: source.dialect, layer_index: source.layer_index, git_ref: source.git_ref, source_sha: None, repo: None, visible: false, editable: false, last_import_error: None }
                }
            }
        };
        by_env.entry(env_name).or_default().push(response);
    }

    Ok(by_env.into_iter().map(|(name, sources)| {
        let deployment = bindings.get(&name).map(|stored| DeploymentBindingResponse { source_ref: stored.source_ref.clone(), binding: stored.binding.clone() });
        EnvironmentResponse { name, sources, deployment }
    }).collect())
}

async fn selected_environment_responses(
    state: &AppState,
    claims: &Claims,
    declaring_repo: RepoId,
    org_id: Option<Uuid>,
    model: &architecture::Model,
    line_ref: &str,
    declaring_sha: &str,
) -> Result<Vec<EnvironmentResponse>, Box<Response>> {
    let mut result = Vec::new();
    for env in &model.environments {
        let mut sources = Vec::new();
        for (index, source) in env.sources.iter().enumerate() {
            let target_repo = match source.repo.as_deref() {
                None => declaring_repo,
                Some(name) => {
                    let path = RepoPath::new(name).map_err(|_| {
                        (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "invalid architecture source repository path",
                        )
                            .into_response()
                    })?;
                    state
                        .metadata
                        .resolve_path(path, org_id)
                        .await
                        .map_err(error_response)?
                }
            };
            let visible = target_repo == declaring_repo
                || state
                    .authorizer
                    .enforce(claims, Resource::Repository(target_repo), Action::Read)
                    .await
                    .is_ok();
            if !visible {
                sources.push(SourceResponse {
                    path: source.path.clone(),
                    dialect: source.dialect.clone(),
                    layer_index: index as i32,
                    git_ref: source.git_ref.clone(),
                    source_sha: None,
                    repo: None,
                    visible: false,
                    editable: false,
                    last_import_error: None,
                });
                continue;
            }
            let sha = match source.git_ref.as_deref() {
                Some(reference) => crate::architecture_import::resolve_ref_to_oid(
                    state.git_backend.as_ref(),
                    target_repo,
                    reference,
                )
                .await
                .map_err(|_| {
                    (
                        StatusCode::NOT_FOUND,
                        "architecture source ref does not exist",
                    )
                        .into_response()
                })?,
                None if target_repo == declaring_repo => common::Oid::new(declaring_sha.to_owned())
                    .map_err(|_| {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "invalid architecture source SHA",
                        )
                            .into_response()
                    })?,
                None => {
                    let full = format!("refs/heads/{}", line_ref.trim_start_matches("refs/heads/"));
                    state
                        .git_backend
                        .list_refs(target_repo)
                        .await
                        .map_err(error_response)?
                        .into_iter()
                        .find(|r| r.name == full)
                        .map(|r| r.target)
                        .ok_or_else(|| {
                            (
                                StatusCode::NOT_FOUND,
                                "mapped branch is missing in architecture source repository",
                            )
                                .into_response()
                        })?
                }
            };
            if state
                .git_backend
                .read_blob_at_path(target_repo, sha.clone(), &source.path)
                .await
                .map_err(error_response)?
                .is_none()
            {
                return Err(Box::new((
                    StatusCode::NOT_FOUND,
                    "architecture source file is missing at selected ref",
                )
                    .into_response()));
            }
            let repo_name = if target_repo == declaring_repo {
                None
            } else {
                state
                    .metadata
                    .get_repository(target_repo)
                    .await
                    .ok()
                    .map(|repo| repo.path.to_string())
            };
            sources.push(SourceResponse {
                path: source.path.clone(),
                dialect: source.dialect.clone(),
                layer_index: index as i32,
                git_ref: source.git_ref.clone(),
                source_sha: Some(sha.to_string()),
                repo: repo_name,
                visible: true,
                editable: false,
                last_import_error: None,
            });
        }
        result.push(EnvironmentResponse {
            name: env.name.clone(),
            sources,
            deployment: env
                .deployment
                .clone()
                .map(|binding| DeploymentBindingResponse {
                    source_ref: line_ref.to_owned(),
                    binding,
                }),
        });
    }
    Ok(result)
}
