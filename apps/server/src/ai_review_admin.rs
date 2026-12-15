//! The repo-level AI review rule over REST (`managed-mr-ai-review` 2.2): the settings a person
//! needs to configure before the feature can run at all.
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/ai-review-rule` | `read` on the repo |
//! | `PUT /repos/{id}/ai-review-rule` | `admin` on the repo |
//!
//! `read` is enough to see how a repository is configured; only an admin changes it, the same bar
//! `default_reviewers.rs` and `branch_protection.rs` already set for this settings page. A
//! repository with no rule answers the disabled default rather than 404: that *is* its setting.

use crate::authn;
use crate::merge_requests::resolve_branch_tip;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use common::{Error, RepoId};
use metadata::ai_review_policy::{
    AiReviewDataPolicy, AiReviewDataPolicyConfig, PostgresAiReviewDataPolicyRepository,
};
use metadata::{
    AiReviewRule, AiReviewRuleConfig, AiReviewRuleRepository, AiReviewSequenceMode,
    AiReviewTriggerMode, CatalogKind, MergeRequestStatus, NewAiReviewReviewer,
    PostgresAiReviewRuleRepository,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const REVIEW_PRESETS: [(&str, &str, &str, &str); 6] = [
    (
        "dba",
        "DBA",
        "reviewer",
        "Review database schemas, migrations, indexes, locks, query plans, and data compatibility.",
    ),
    (
        "developer",
        "Developer",
        "reviewer",
        "Review correctness, boundaries, error handling, tests, and readability.",
    ),
    (
        "architect",
        "Software Architect",
        "reviewer",
        "Review module boundaries, contracts, dependencies, scalability, and architectural invariants.",
    ),
    (
        "support-devops",
        "Support Engineer / DevOps",
        "reviewer",
        "Review deployment, configuration, observability, rollback, and operational risks.",
    ),
    (
        "security",
        "CyberSecurity Engineer",
        "reviewer",
        "Review access control, secrets, injection, untrusted input, and data leaks.",
    ),
    (
        "review-supervisor",
        "Review supervisor",
        "supervisor",
        "Synthesize reviewer findings, remove duplicates, preserve provenance, and do not review code independently.",
    ),
];

#[derive(Debug, Serialize)]
pub struct AiReviewPresetProfileResponse {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub role: String,
    pub origin: &'static str,
}

pub async fn install_ai_review_profile_presets(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(response) = state
        .authorizer
        .enforce(
            &claims,
            Resource::Organization(common::OrgId::new(id)),
            Action::Admin,
        )
        .await
        .map_err(authn::forbidden)
    {
        return response;
    }
    match ensure_ai_review_profile_presets(&state, id, &claims.subject).await {
        Ok(profiles) => Json(profiles).into_response(),
        Err(error) => error_response(error),
    }
}

async fn ensure_ai_review_profile_presets(
    state: &AppState,
    org_id: Uuid,
    actor: &str,
) -> Result<Vec<AiReviewPresetProfileResponse>, Error> {
    let catalog = &state.model_catalog;
    let mut profiles = catalog
        .list(Some(org_id), Some(CatalogKind::Profile))
        .await?;
    let images = catalog.list(Some(org_id), Some(CatalogKind::Image)).await?;
    let template = profiles
        .iter()
        .filter(|profile| {
            profile
                .body
                .get("ready")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        })
        .filter_map(|profile| {
            let image_slug = profile.body.get("image")?.as_str()?;
            let image_supports_review = images.iter().any(|image| {
                image.slug == image_slug
                    && ["reviewer", "supervisor"].iter().all(|role| {
                        image
                            .body
                            .get("roles")
                            .and_then(serde_json::Value::as_array)
                            .is_some_and(|roles| {
                                roles.iter().any(|value| value.as_str() == Some(role))
                            })
                    })
            });
            image_supports_review.then_some(((*profile).clone(), image_slug.to_owned()))
        })
        .min_by(|left, right| left.0.slug.cmp(&right.0.slug));
    let mut installed = Vec::with_capacity(REVIEW_PRESETS.len());
    for (slug, display_name, role, purpose) in REVIEW_PRESETS {
        let preset_slug = format!("ai-review-{slug}");
        let profile = match profiles
            .iter()
            .find(|profile| profile.slug == preset_slug)
            .cloned()
        {
            Some(profile) => profile,
            None => {
                let (template, image_slug) = template.as_ref().ok_or_else(|| Error::InvalidInput(
                    "AI review presets need a ready organization profile whose image supports reviewer and supervisor roles".to_owned(),
                ))?;
                let body = review_preset_body(
                    &template.body,
                    image_slug,
                    slug,
                    display_name,
                    role,
                    purpose,
                )?;
                match crate::model_catalog_write::create_catalog_entity(
                    state,
                    actor,
                    crate::model_catalog_write::CatalogCreateSpec {
                        org_id,
                        kind: CatalogKind::Profile,
                        slug: preset_slug.clone(),
                        body,
                        accept_unverified: false,
                        reason: None,
                        actor_kind: crate::model_catalog_write::CatalogActorKind::Human,
                    },
                )
                .await
                {
                    Ok(profile) => {
                        profiles.push(profile.clone());
                        profile
                    }
                    Err(Error::Conflict(_)) => {
                        let profile = catalog
                        .list(Some(org_id), Some(CatalogKind::Profile))
                        .await?
                        .into_iter()
                        .find(|profile| profile.slug == preset_slug)
                        .ok_or_else(|| Error::Conflict(format!("catalog slug {preset_slug} was claimed during preset installation")))?;
                        profiles.push(profile.clone());
                        profile
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        let capabilities = profile
            .body
            .get("capabilities")
            .and_then(serde_json::Value::as_array);
        if profile
            .body
            .get("review_preset")
            .and_then(serde_json::Value::as_str)
            != Some(slug)
            || !capabilities.is_some_and(|items| {
                items.iter().any(|item| item.as_str() == Some(role))
                    && items.iter().any(|item| item.as_str() == Some("read-only"))
            })
            || profile
                .body
                .get("allowed_tools")
                .and_then(serde_json::Value::as_array)
                .is_none_or(|tools| tools.is_empty())
        {
            return Err(Error::Conflict(format!(
                "catalog profile slug {preset_slug} is reserved for the managed review preset"
            )));
        }
        installed.push(AiReviewPresetProfileResponse {
            id: profile.id,
            slug: profile.slug,
            display_name: profile
                .body
                .get("display_name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(display_name)
                .to_owned(),
            role: role.to_owned(),
            origin: "predefined",
        });
    }
    Ok(installed)
}

fn review_preset_body(
    template: &serde_json::Value,
    image: &str,
    preset: &str,
    display_name: &str,
    role: &str,
    purpose: &str,
) -> Result<serde_json::Value, Error> {
    let required = |key: &str| {
        template.get(key).cloned().ok_or_else(|| {
            Error::InvalidInput(format!("worker profile is missing required field {key}"))
        })
    };
    let deadline = template
        .get("deadline_seconds")
        .and_then(serde_json::Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| {
            Error::InvalidInput("worker profile needs a positive deadline_seconds".to_owned())
        })?
        .min(600);
    Ok(serde_json::json!({
        "display_name": display_name,
        "purpose": purpose,
        "review_preset": preset,
        "ready": true,
        "capabilities": [role, "read-only"],
        "allowed_tools": agent_controller_core::REVIEW_CONTEXT_TOOLS,
        "isolation": required("isolation")?,
        "image": image,
        "service_account": required("service_account")?,
        "cpu_limit": required("cpu_limit")?,
        "memory_limit": required("memory_limit")?,
        "deadline_seconds": deadline,
        "max_attempts": 1,
        "max_model_rounds": 16,
        "max_tool_calls": 64,
        "max_model_limit_wait_seconds": 0,
        "provider_retry_delay_seconds": 0
    }))
}

#[derive(Debug, Serialize)]
pub struct AiReviewProcessResponse {
    pub preflight: Option<metadata::ai_review::AiReviewPreflight>,
    pub id: Uuid,
    pub tag: String,
    pub org_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub stages: Vec<metadata::ai_review::AiReviewProcessStage>,
    pub tree: metadata::ai_review::AiReviewBlock,
    pub supervisor_profile_id: Uuid,
    pub version: i32,
    pub updated_by: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub inherited: bool,
}

pub async fn get_ai_review_processes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let repo = match state.metadata.get_repository(repo_id).await {
        Ok(repo) => repo,
        Err(e) => return error_response(e),
    };
    let repository = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
    let local = match repository.list_processes(None, Some(repo_id)).await {
        Ok(rows) => rows,
        Err(e) => return error_response(e),
    };
    let Some(org_id) = repo.org_id else {
        return Json(
            local
                .into_iter()
                .map(|p| process_json(p, false))
                .collect::<Vec<_>>(),
        )
        .into_response();
    };
    let mut organizations = match state
        .organizations
        .list_ancestors(common::OrgId::new(org_id))
        .await
    {
        Ok(ancestors) => ancestors
            .into_iter()
            .map(|org| org.id.as_uuid())
            .collect::<Vec<_>>(),
        Err(e) => return error_response(e),
    };
    organizations.push(org_id);
    let mut effective = std::collections::BTreeMap::new();
    for ancestor_id in organizations {
        let processes = match repository.list_processes(Some(ancestor_id), None).await {
            Ok(rows) => rows,
            Err(e) => return error_response(e),
        };
        for process in processes {
            effective.insert(process.tag.clone(), process_json(process, true));
        }
    }
    for process in local {
        effective.insert(process.tag.clone(), process_json(process, false));
    }
    Json(effective.into_values().collect::<Vec<_>>()).into_response()
}

fn process_json(
    process: metadata::ai_review::AiReviewProcess,
    inherited: bool,
) -> AiReviewProcessResponse {
    AiReviewProcessResponse {
        preflight: process.preflight,
        id: process.id,
        tag: process.tag,
        org_id: process.org_id,
        repo_id: process.repo_id.map(|repo_id| repo_id.as_uuid()),
        stages: process.stages,
        tree: process.tree,
        supervisor_profile_id: process.supervisor_profile_id,
        version: process.version,
        updated_by: process.updated_by,
        updated_at: process.updated_at,
        inherited,
    }
}

fn legacy_process_tree(
    stages: &[metadata::ai_review::AiReviewProcessStage],
    supervisor: Uuid,
) -> metadata::ai_review::AiReviewBlock {
    metadata::ai_review::AiReviewBlock::Sequence {
        blocks: stages
            .iter()
            .map(|stage| metadata::ai_review::AiReviewBlock::Stage {
                id: Uuid::new_v4(),
                reviewers: stage.clone(),
                supervisor_profile_id: supervisor,
            })
            .collect(),
    }
}

async fn process_response(
    state: &AppState,
    org_id: Option<Uuid>,
    repo_id: Option<RepoId>,
    inherited: Option<bool>,
) -> Response {
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone())
        .list_processes(org_id, repo_id)
        .await
    {
        Ok(rows) => Json(
            rows.into_iter()
                .map(|p| process_json(p, inherited.unwrap_or(false)))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[allow(clippy::result_large_err)]
async fn authorize_org(
    state: &AppState,
    headers: &HeaderMap,
    id: Uuid,
    action: Action,
) -> Result<(), Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(
            &claims,
            Resource::Organization(common::OrgId::new(id)),
            action,
        )
        .await
        .map(|_| ())
        .map_err(authn::forbidden)
}

pub async fn put_ai_review_process(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<AiReviewProcessRequest>,
) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let repo = RepoId::new(id);
    if let Err(r) = state
        .authorizer
        .enforce(&claims, Resource::Repository(repo), Action::Admin)
        .await
        .map_err(authn::forbidden)
    {
        return r;
    }
    let profile_org_id = match state.metadata.get_repository(repo).await {
        Ok(repository) => repository.org_id,
        Err(e) => return error_response(e),
    };
    if let Err(e) = validate_process_profiles(&state, profile_org_id, true, &body).await {
        return error_response(e);
    }
    let tree = body
        .tree
        .clone()
        .unwrap_or_else(|| legacy_process_tree(&body.stages, body.supervisor_profile_id));
    let config = metadata::ai_review::AiReviewProcessConfig {
        preflight: body.preflight,
        org_id: None,
        repo_id: Some(repo),
        tag: body.tag,
        stages: body.stages,
        tree: Some(tree),
        supervisor_profile_id: body.supervisor_profile_id,
        updated_by: claims.subject,
    };
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone())
        .save_process(config)
        .await
    {
        Ok(p) => Json(process_json(p, false)).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AiReviewProcessRequest {
    #[serde(default)]
    pub preflight: Option<metadata::ai_review::AiReviewPreflight>,
    pub tag: String,
    #[serde(default)]
    pub stages: Vec<metadata::ai_review::AiReviewProcessStage>,
    #[serde(default)]
    pub tree: Option<metadata::ai_review::AiReviewBlock>,
    pub supervisor_profile_id: Uuid,
}

pub async fn get_org_ai_review_processes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    if let Err(response) = authorize_org(&state, &headers, id, Action::Read).await {
        return response;
    }
    process_response(&state, Some(id), None, Some(false)).await
}

pub async fn put_org_ai_review_process(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<AiReviewProcessRequest>,
) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = state
        .authorizer
        .enforce(
            &claims,
            Resource::Organization(common::OrgId::new(id)),
            Action::Admin,
        )
        .await
        .map_err(authn::forbidden)
    {
        return r;
    }
    if let Err(e) = validate_process_profiles(&state, Some(id), false, &body).await {
        return error_response(e);
    }
    let tree = body
        .tree
        .clone()
        .unwrap_or_else(|| legacy_process_tree(&body.stages, body.supervisor_profile_id));
    let config = metadata::ai_review::AiReviewProcessConfig {
        preflight: body.preflight,
        org_id: Some(id),
        repo_id: None,
        tag: body.tag,
        stages: body.stages,
        tree: Some(tree),
        supervisor_profile_id: body.supervisor_profile_id,
        updated_by: claims.subject,
    };
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone())
        .save_process(config)
        .await
    {
        Ok(p) => Json(process_json(p, false)).into_response(),
        Err(e) => error_response(e),
    }
}

async fn validate_process_profiles(
    state: &AppState,
    org_id: Option<Uuid>,
    include_ancestors: bool,
    body: &AiReviewProcessRequest,
) -> Result<(), Error> {
    let Some(org_id) = org_id else {
        return Err(Error::InvalidInput(
            "review processes require an organization-owned repository".to_owned(),
        ));
    };
    let mut scope = if include_ancestors {
        state
            .organizations
            .list_ancestors(common::OrgId::new(org_id))
            .await?
            .into_iter()
            .map(|organization| organization.id.as_uuid())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    scope.push(org_id);
    let mut profiles = Vec::new();
    let mut runtimes = Vec::new();
    for scope_org_id in scope {
        profiles.extend(
            state
                .model_catalog
                .list(Some(scope_org_id), Some(metadata::CatalogKind::Profile))
                .await?,
        );
        runtimes.extend(
            state
                .model_catalog
                .list(Some(scope_org_id), Some(metadata::CatalogKind::Runtime))
                .await?,
        );
    }
    let runtime_profiles = |role| {
        runtimes
            .iter()
            .filter(|runtime| {
                runtime.body.get("role").and_then(serde_json::Value::as_str) == Some(role)
                    && runtime
                        .body
                        .get("enabled")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
            .filter_map(|runtime| {
                runtime
                    .body
                    .get("profile_id")
                    .and_then(serde_json::Value::as_str)
                    .map(|slug| (runtime.org_id, slug.to_owned()))
            })
            .collect::<std::collections::HashSet<_>>()
    };
    let reviewer_profiles = runtime_profiles("reviewer");
    let supervisor_profiles = runtime_profiles("supervisor");
    let ready_profiles: Vec<_> = profiles
        .into_iter()
        .filter(|profile| {
            profile
                .body
                .get("ready")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        })
        .collect();
    let reviewers: std::collections::HashSet<Uuid> = ready_profiles
        .iter()
        .filter(|profile| reviewer_profiles.contains(&(profile.org_id, profile.slug.clone())))
        .map(|profile| profile.id)
        .collect();
    let supervisors: std::collections::HashSet<Uuid> = ready_profiles
        .iter()
        .filter(|profile| supervisor_profiles.contains(&(profile.org_id, profile.slug.clone())))
        .map(|profile| profile.id)
        .collect();
    let tree = body
        .tree
        .clone()
        .unwrap_or_else(|| legacy_process_tree(&body.stages, body.supervisor_profile_id));
    if tree.validate().is_err() || !valid_tree_profiles(&tree, &reviewers, &supervisors) {
        return Err(Error::InvalidInput("stage profiles need an active reviewer runtime and the supervisor needs an active supervisor runtime".to_owned()));
    }
    Ok(())
}

fn valid_tree_profiles(
    tree: &metadata::ai_review::AiReviewBlock,
    reviewers: &std::collections::HashSet<Uuid>,
    supervisors: &std::collections::HashSet<Uuid>,
) -> bool {
    use metadata::ai_review::AiReviewBlock;
    match tree {
        AiReviewBlock::Stage {
            reviewers: group,
            supervisor_profile_id,
            ..
        } => {
            supervisors.contains(supervisor_profile_id)
                && group.profiles.iter().all(|id| reviewers.contains(id))
        }
        AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => blocks
            .iter()
            .all(|block| valid_tree_profiles(block, reviewers, supervisors)),
        AiReviewBlock::Branch { cases, default } => {
            cases
                .iter()
                .all(|case| valid_tree_profiles(&case.block, reviewers, supervisors))
                && valid_tree_profiles(default, reviewers, supervisors)
        }
    }
}

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "ai-review-rule API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    id: RepoId,
    action: Action,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Serialize)]
pub struct AiReviewReviewerResponse {
    pub position: i16,
    pub model: String,
    pub focus: String,
    pub skills: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AiReviewRuleResponse {
    pub auto_fix_categories: Vec<metadata::ai_review::AiReviewFindingCategory>,
    pub enabled: bool,
    pub trigger_mode: String,
    pub sequence_mode: String,
    pub synthesizer_model: Option<String>,
    pub token_budget: Option<i64>,
    pub follow_up_tasks: bool,
    pub reviewers: Vec<AiReviewReviewerResponse>,
}

impl From<AiReviewRule> for AiReviewRuleResponse {
    fn from(rule: AiReviewRule) -> Self {
        Self {
            enabled: rule.enabled,
            trigger_mode: rule.trigger_mode.as_str().to_owned(),
            sequence_mode: rule.sequence_mode.as_str().to_owned(),
            synthesizer_model: rule.synthesizer_model,
            token_budget: rule.token_budget,
            follow_up_tasks: rule.follow_up_tasks,
            auto_fix_categories: rule.auto_fix_categories,
            reviewers: rule
                .reviewers
                .into_iter()
                .map(|reviewer| AiReviewReviewerResponse {
                    position: reviewer.position,
                    model: reviewer.model,
                    focus: reviewer.focus,
                    skills: reviewer.skills,
                })
                .collect(),
        }
    }
}

fn disabled_default() -> AiReviewRuleResponse {
    AiReviewRuleResponse {
        enabled: false,
        trigger_mode: "title".to_owned(),
        sequence_mode: "sequential".to_owned(),
        synthesizer_model: None,
        token_budget: None,
        follow_up_tasks: false,
        auto_fix_categories: Vec::new(),
        reviewers: Vec::new(),
    }
}

pub async fn get_ai_review_rule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone())
        .get_rule(repo_id)
        .await
    {
        Ok(Some(rule)) => Json(AiReviewRuleResponse::from(rule)).into_response(),
        Ok(None) => Json(disabled_default()).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AiReviewReviewerRequest {
    pub model: String,
    #[serde(default)]
    pub focus: String,
    #[serde(default)]
    pub skills: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct AiReviewRuleRequest {
    pub auto_fix_categories: Option<Vec<metadata::ai_review::AiReviewFindingCategory>>,
    pub enabled: bool,
    #[serde(default)]
    pub trigger_mode: Option<String>,
    pub sequence_mode: String,
    #[serde(default)]
    pub synthesizer_model: Option<String>,
    #[serde(default)]
    pub token_budget: Option<i64>,
    #[serde(default)]
    pub follow_up_tasks: bool,
    #[serde(default)]
    pub reviewers: Vec<AiReviewReviewerRequest>,
}

#[derive(Debug, Serialize)]
pub struct AiReviewDataPolicyResponse {
    pub configured: bool,
    pub provider_ids: Vec<Uuid>,
    pub allowed_regions: Vec<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl From<AiReviewDataPolicy> for AiReviewDataPolicyResponse {
    fn from(policy: AiReviewDataPolicy) -> Self {
        Self {
            configured: true,
            provider_ids: policy.provider_ids,
            allowed_regions: policy.allowed_regions,
            updated_by: Some(policy.updated_by),
            updated_at: Some(policy.updated_at),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct AiReviewDataPolicyRequest {
    pub provider_ids: Vec<Uuid>,
    pub allowed_regions: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct AiReviewLanguageSetting {
    language: metadata::AiReviewLanguage,
}

pub async fn get_org_ai_review_language(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    if let Err(response) = authorize_org(&state, &headers, id, Action::Read).await {
        return response;
    }
    match sqlx::query_scalar::<_, String>("SELECT ai_review_language FROM organization WHERE id = $1")
        .bind(id).fetch_optional(&state.db_pool).await
    {
        Ok(Some(language)) => Json(serde_json::json!({ "language": language })).into_response(),
        Ok(None) => error_response(Error::NotFound(format!("organization {id}"))),
        Err(error) => error_response(Error::Other(format!("failed to read organization AI review language: {error}"))),
    }
}

pub async fn put_org_ai_review_language(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(setting): Json<AiReviewLanguageSetting>,
) -> Response {
    if let Err(response) = authorize_org(&state, &headers, id, Action::Admin).await {
        return response;
    }
    match sqlx::query("UPDATE organization SET ai_review_language = $2 WHERE id = $1")
        .bind(id).bind(setting.language.as_str()).execute(&state.db_pool).await
    {
        Ok(result) if result.rows_affected() == 1 => Json(setting).into_response(),
        Ok(_) => error_response(Error::NotFound(format!("organization {id}"))),
        Err(error) => error_response(Error::Other(format!("failed to update organization AI review language: {error}"))),
    }
}

pub async fn get_org_ai_review_data_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    if let Err(response) = authorize_org(&state, &headers, id, Action::Read).await {
        return response;
    }
    match PostgresAiReviewDataPolicyRepository::new(state.db_pool.clone())
        .get(id)
        .await
    {
        Ok(Some(policy)) => Json(AiReviewDataPolicyResponse::from(policy)).into_response(),
        Ok(None) => Json(AiReviewDataPolicyResponse {
            configured: false,
            provider_ids: Vec::new(),
            allowed_regions: Vec::new(),
            updated_by: None,
            updated_at: None,
        })
        .into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn put_org_ai_review_data_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<AiReviewDataPolicyRequest>,
) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(response) = state
        .authorizer
        .enforce(
            &claims,
            Resource::Organization(common::OrgId::new(id)),
            Action::Admin,
        )
        .await
        .map_err(authn::forbidden)
    {
        return response;
    }
    let config = AiReviewDataPolicyConfig {
        provider_ids: request.provider_ids,
        allowed_regions: request
            .allowed_regions
            .into_iter()
            .map(|region| region.trim().to_ascii_lowercase())
            .collect(),
        updated_by: claims.subject,
    };
    match PostgresAiReviewDataPolicyRepository::new(state.db_pool.clone())
        .save(id, config)
        .await
    {
        Ok(policy) => Json(AiReviewDataPolicyResponse::from(policy)).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn put_ai_review_rule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<AiReviewRuleRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Admin).await {
        return response;
    }
    let trigger_mode =
        match AiReviewTriggerMode::parse(req.trigger_mode.as_deref().unwrap_or("title")) {
            Ok(mode) => mode,
            Err(_) => {
                return (
                    StatusCode::BAD_REQUEST,
                    "trigger_mode must be title or tags",
                )
                    .into_response();
            }
        };
    let sequence_mode = match AiReviewSequenceMode::parse(&req.sequence_mode) {
        Ok(mode) => mode,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                format!(
                    "sequence_mode must be sequential or parallel, got {:?}",
                    req.sequence_mode
                ),
            )
                .into_response();
        }
    };
    let config = AiReviewRuleConfig {
        enabled: req.enabled,
        trigger_mode,
        sequence_mode,
        synthesizer_model: req
            .synthesizer_model
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty()),
        token_budget: req.token_budget,
        follow_up_tasks: req.follow_up_tasks,
        auto_fix_categories: req.auto_fix_categories,
        reviewers: req
            .reviewers
            .into_iter()
            .map(|reviewer| NewAiReviewReviewer {
                model: reviewer.model.trim().to_owned(),
                focus: reviewer.focus.trim().to_owned(),
                skills: reviewer.skills,
            })
            .collect(),
    };
    if let Err(error) = metadata::ai_review::validate_ai_review_rule(&config) {
        return error_response(error);
    }
    if config.enabled {
        if !agent_controller_core::review_redaction::is_available() {
            return error_response(Error::Conflict(
                "managed review cannot be enabled because request redaction is unavailable".into(),
            ));
        }
        let models = config
            .reviewers
            .iter()
            .map(|reviewer| reviewer.model.as_str())
            .chain(config.synthesizer_model.iter().map(String::as_str));
        for model in models {
            if let Err(reason) =
                crate::ai_review_worker::resolve_deployment(&state.db_pool, repo_id, model).await
            {
                return error_response(Error::InvalidInput(format!(
                    "managed review cannot be enabled: {reason}"
                )));
            }
        }
    }
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone())
        .save_rule(repo_id, config)
        .await
    {
        Ok(rule) => Json(AiReviewRuleResponse::from(rule)).into_response(),
        Err(e) => error_response(e),
    }
}

/// Requests a manual review rerun. Repeating one Idempotency-Key returns the same run.
#[derive(Serialize, sqlx::FromRow)]
struct ReviewProcessAttempt {
    stage: i16,
    stage_id: Option<Uuid>,
    kind: String,
    profile_id: Uuid,
    profile: String,
    task_status: String,
    run_id: Option<Uuid>,
    run_status: Option<String>,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    finished_at: Option<chrono::DateTime<chrono::Utc>>,
    cost_micros: Option<i64>,
}

pub async fn confirm_ai_review_finding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, mr_id, comment_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Response {
    let repo = RepoId::new(repo);
    let claims = match authorize(&state, &headers, repo, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if claims.token_kind != auth::pat::TokenKind::Human {
        return error_response(Error::Forbidden("only a human can confirm a review finding".into()));
    }
    match record_ai_review_confirmation(&state, repo, mr_id, comment_id, &claims.subject).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => error_response(error),
    }
}

pub(crate) async fn record_ai_review_confirmation(
    state: &AppState,
    repo: RepoId,
    mr_id: Uuid,
    comment_id: Uuid,
    subject: &str,
) -> Result<(), Error> {
    fn db_error(error: sqlx::Error) -> Error {
        Error::Other(format!("failed to record AI review confirmation: {error}"))
    }

    let mr = state.merge_requests.get(mr_id).await?;
    if mr.target_repo_id != repo {
        return Err(Error::NotFound(format!("merge request {mr_id}")));
    }
    let mut tx = metadata::ref_lock::acquire_many(
        &state.db_pool, &[repo.as_uuid(), mr.source_repo_id.as_uuid()],
    ).await.map_err(db_error)?;
    type ConfirmationSnapshot = (String, String, String, String, String, Option<Uuid>);
    let current: Option<ConfirmationSnapshot> = sqlx::query_as(
        "SELECT review.head_sha, review.base_sha, mr.source_branch, mr.target_branch, mr.title, review.process_id
         FROM ai_review_finding finding
         JOIN ai_review_run review ON review.id = finding.review_run_id
         JOIN merge_request mr ON mr.id = review.mr_id
         JOIN ai_review_generation generation ON generation.repo_id = review.repo_id AND generation.mr_id = mr.id
         JOIN commit_comment comment ON comment.id = finding.comment_id
         WHERE finding.comment_id = $1 AND review.repo_id = $2 AND mr.id = $3
           AND mr.target_repo_id = $2 AND mr.source_repo_id = $4 AND comment.mr_id = $3
           AND mr.status = 'open' AND NOT mr.is_draft
           AND comment.review_state = 'open' AND comment.category = 'issue'
           AND review.state = 'published' AND NOT review.dry_run
           AND generation.marker_present AND generation.generation = review.generation
           AND (review.process_id IS NULL OR review.selected_tag = ANY(mr.tags))
           AND review.id = (
               SELECT latest.id FROM ai_review_run latest
               WHERE latest.repo_id = $2 AND latest.mr_id = $3 AND NOT latest.dry_run
               ORDER BY latest.created_at DESC, latest.id DESC LIMIT 1
           )
         FOR SHARE OF review, mr, generation, comment
         FOR UPDATE OF finding",
    )
    .bind(comment_id).bind(repo.as_uuid()).bind(mr_id).bind(mr.source_repo_id.as_uuid())
    .fetch_optional(&mut *tx).await.map_err(db_error)?;
    let Some((head_sha, base_sha, source_branch, target_branch, title, process)) = current else {
        return Err(Error::Conflict("the finding is not open in the current published review".into()));
    };
    if process.is_none() && !crate::ai_review_trigger::title_carries_marker(&title) {
        return Err(Error::Conflict("the merge request no longer carries the AI Review marker".into()));
    }
    let head = resolve_branch_tip(state.git_backend.as_ref(), mr.source_repo_id, &source_branch).await?;
    let target = resolve_branch_tip(state.git_backend.as_ref(), repo, &target_branch).await?;
    let base = state.git_backend.merge_base(repo, target, head.clone(), None).await?;
    if head.as_str() != head_sha || base.as_str() != base_sha {
        return Err(Error::Conflict("the review head or merge base has changed".into()));
    }
    sqlx::query(
        "UPDATE ai_review_finding SET confirmed_by = $2, confirmed_at = now()
         WHERE comment_id = $1 AND confirmed_at IS NULL",
    )
    .bind(comment_id).bind(subject)
    .execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    if let Err(error) = crate::ai_review_fix::enqueue(state, repo, mr_id, Some(comment_id)).await {
        tracing::warn!(%repo, %mr_id, %comment_id, %error, "confirmed AI review fix could not be enqueued");
    }
    Ok(())
}

pub async fn get_mr_ai_review_process(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let run: Option<(Uuid, String, String, Uuid, i32)> = match sqlx::query_as(
        "SELECT id, state, selected_tag, process_id, process_version FROM ai_review_run
         WHERE repo_id = $1 AND mr_id = $2 AND NOT dry_run
           AND process_id IS NOT NULL AND process_version IS NOT NULL
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(id)
    .bind(mr_id)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(run) => run,
        Err(error) => return error_response(Error::Other(format!("failed to read MR review run: {error}"))),
    };
    let Some((run_id, state_name, tag, process_id, version)) = run else {
        return Json(serde_json::Value::Null).into_response();
    };
    let rules = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
    let process = match rules.get_process_version(process_id, version).await {
        Ok(Some(process)) => process,
        Ok(None) => return error_response(Error::NotFound(format!("AI review process {process_id} version {version}"))),
        Err(error) => return error_response(error),
    };
    let blocks: Vec<(Vec<i32>, String, Option<i32>)> = match sqlx::query_as(
        "SELECT block_path, status, selected_case FROM ai_review_block_task WHERE run_id = $1 ORDER BY block_path",
    )
    .bind(run_id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return error_response(Error::Other(format!("failed to read MR review blocks: {error}"))),
    };
    let attempts: Vec<ReviewProcessAttempt> = match sqlx::query_as(
        "SELECT binding.stage, binding.stage_id, binding.kind, binding.profile_id,
                COALESCE(profile.slug, binding.profile_id::text) AS profile,
                task.status AS task_status, run.id AS run_id, run.status AS run_status,
                run.started_at, run.finished_at, run.reported_cost_micros AS cost_micros
         FROM ai_review_process_task binding
         JOIN agent_task task ON task.id = binding.agent_task_id
         LEFT JOIN catalog_entity profile ON profile.id = binding.profile_id
         LEFT JOIN agent_run run ON run.agent_task_id = task.id AND run.repo_id = task.repo_id
         WHERE binding.review_run_id = $1
         ORDER BY binding.stage, (binding.kind = 'supervisor'), binding.position, run.created_at, run.id",
    )
    .bind(run_id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return error_response(Error::Other(format!("failed to read MR review attempts: {error}"))),
    };
    Json(serde_json::json!({
        "run_id": run_id,
        "state": state_name,
        "tag": tag,
        "process_version": version,
        "tree": process.tree,
        "blocks": blocks.into_iter().map(|(path, status, selected_case)| serde_json::json!({
            "path": path, "status": status, "selected_case": selected_case,
        })).collect::<Vec<_>>(),
        "attempts": attempts,
    })).into_response()
}

#[derive(Deserialize)]
pub struct RetryAiReviewStage {
    run_id: Uuid,
    stage_id: Uuid,
}

pub async fn retry_mr_ai_review_stage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<RetryAiReviewStage>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let Some(key) = headers.get("idempotency-key").and_then(|value| value.to_str().ok()).map(str::trim) else {
        return error_response(Error::InvalidInput("Idempotency-Key header is required".to_owned()));
    };
    let rules = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
    let run = match rules.get_run(request.run_id).await {
        Ok(Some(run)) if run.repo_id == repo_id && run.mr_id == mr_id => run,
        Ok(_) => return error_response(Error::NotFound(format!("AI review run {}", request.run_id))),
        Err(error) => return error_response(error),
    };
    let mr = match state.merge_requests.get(mr_id).await {
        Ok(mr) if mr.target_repo_id == repo_id => mr,
        Ok(_) => return error_response(Error::NotFound(format!("merge request {mr_id}"))),
        Err(error) => return error_response(error),
    };
    let git = state.git_backend.as_ref();
    let head = match resolve_branch_tip(git, mr.source_repo_id, &mr.source_branch).await {
        Ok(head) => head,
        Err(error) => return error_response(error),
    };
    let target = match resolve_branch_tip(git, mr.target_repo_id, &mr.target_branch).await {
        Ok(target) => target,
        Err(error) => return error_response(error),
    };
    let base = match git.merge_base(mr.target_repo_id, target, head.clone(), None).await {
        Ok(base) => base,
        Err(error) => return error_response(error),
    };
    if head.as_str() != run.head_sha || base.as_str() != run.base_sha {
        return error_response(Error::Conflict("the review snapshot has been superseded".to_owned()));
    }
    match rules.retry_stage(&run, request.stage_id, &claims.subject, key).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn rerun_ai_review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> Response {
    start_ai_review_run(state, headers, id, mr_id, false).await
}

#[derive(Deserialize)]
pub struct AiReviewDryRunRequest {
    source_run_id: Option<Uuid>,
}

/// Queues a managed preview. Selecting a source run replays its saved snapshot.
pub async fn dry_run_ai_review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<AiReviewDryRunRequest>>,
) -> Response {
    match body.and_then(|Json(body)| body.source_run_id) {
        Some(source_run_id) => start_historical_dry_run(&state, &headers, RepoId::new(id), mr_id, source_run_id).await,
        None => start_ai_review_run(state, headers, id, mr_id, true).await,
    }
}

async fn start_historical_dry_run(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
    mr_id: Uuid,
    source_run_id: Uuid,
) -> Response {
    let claims = match authorize(state, headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let Some(key) = headers.get("idempotency-key").and_then(|value| value.to_str().ok()).map(str::trim) else {
        return error_response(Error::InvalidInput("Idempotency-Key header is required".to_owned()));
    };
    let runs = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
    match runs.replay_review(mr_id, repo_id, source_run_id, &claims.subject, key).await {
        Ok(run) => review_run_response(&run, true),
        Err(error) => error_response(error),
    }
}

async fn start_ai_review_run(
    state: AppState,
    headers: HeaderMap,
    id: Uuid,
    mr_id: Uuid,
    dry_run: bool,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    let Some(key) = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
    else {
        return (
            StatusCode::BAD_REQUEST,
            "Idempotency-Key header is required",
        )
            .into_response();
    };
    let mr = match state.merge_requests.get(mr_id).await {
        Ok(mr) => mr,
        Err(error) => return error_response(error),
    };
    if mr.target_repo_id != repo_id || mr.source_repo_id != repo_id {
        return error_response(Error::InvalidInput(
            "AI review reruns require a same-repository merge request".to_owned(),
        ));
    }
    if mr.status != MergeRequestStatus::Open || mr.is_draft {
        return error_response(Error::Conflict(
            "AI review can only be rerun for an open, non-draft merge request".to_owned(),
        ));
    }
    let rules = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
    let trigger_mode = if dry_run {
        AiReviewTriggerMode::Tags
    } else {
        match rules.get_rule(repo_id).await {
            Ok(Some(rule)) if rule.enabled => rule.trigger_mode,
            Ok(_) => return error_response(Error::Conflict(
                "AI review is not enabled for this repository".to_owned(),
            )),
            Err(error) => return error_response(error),
        }
    };
    let (selected_tag, process) = match trigger_mode {
        AiReviewTriggerMode::Title if crate::ai_review_trigger::title_carries_marker(&mr.title) => {
            (
                crate::ai_review_trigger::AI_REVIEW_TITLE_TAG.to_owned(),
                None,
            )
        }
        AiReviewTriggerMode::Title => {
            return error_response(Error::Conflict(
                "the merge request no longer carries the AI Review title marker".to_owned(),
            ));
        }
        AiReviewTriggerMode::Tags => {
            let deps = crate::ai_review_trigger::AiReviewTriggerDeps {
                rules: &rules,
                merge_requests: state.merge_requests.as_ref(),
                git_backend: state.git_backend.as_ref(),
                metadata: state.metadata.as_ref(),
                organizations: state.organizations.as_ref(),
                check_runs: state.check_runs.as_ref(),
            };
            match crate::ai_review_trigger::select_tagged_process(&deps, repo_id, &mr.tags).await {
                Ok(Some((process, tag))) => (tag, Some(process)),
                Ok(None) => {
                    return error_response(Error::Conflict(
                        "no configured AI review process matches the merge request tags".to_owned(),
                    ));
                }
                Err(error) => return error_response(Error::Other(error)),
            }
        }
    };
    let head = match resolve_branch_tip(
        state.git_backend.as_ref(),
        mr.source_repo_id,
        &mr.source_branch,
    )
    .await
    {
        Ok(head) => head,
        Err(error) => return error_response(error),
    };
    let target = match resolve_branch_tip(
        state.git_backend.as_ref(),
        mr.target_repo_id,
        &mr.target_branch,
    )
    .await
    {
        Ok(target) => target,
        Err(error) => return error_response(error),
    };
    let base = match state
        .git_backend
        .merge_base(mr.target_repo_id, target, head.clone(), None)
        .await
    {
        Ok(base) => base,
        Err(error) => return error_response(error),
    };
    let process_id = process.as_ref().map(|process| process.id);
    let process_version = process.as_ref().map(|process| process.version);
    let request = metadata::ManualAiReviewRerun {
        id: Uuid::new_v4(),
        repo_id,
        mr_id,
        idempotency_key: key,
        trigger_mode,
        head_sha: head.as_str(),
        base_sha: base.as_str(),
        selected_tag: &selected_tag,
        process_id,
        process_version,
    };
    if dry_run && process_id.is_none() {
        return error_response(Error::Conflict(
            "AI review dry-run requires a configured tag process".to_owned(),
        ));
    }
    let run_result = if dry_run {
        rules.enqueue_dry_run(request).await
    } else {
        rules.manual_rerun(request).await
    };
    let run = match run_result {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if !dry_run
        && let Err(error) = rules
            .cancel_runs_except_identity(
                repo_id,
                mr_id,
                &run.head_sha,
                &run.base_sha,
                run.generation,
                &run.selected_tag,
            )
            .await
    {
        return error_response(error);
    }
    review_run_response(&run, dry_run)
}

fn review_run_response(run: &metadata::AiReviewRun, dry_run: bool) -> Response {
    Json(serde_json::json!({
        "run_id": run.id,
        "dry_run": dry_run,
        "generation": run.generation,
        "state": run.state.as_str(),
        "head_sha": run.head_sha,
        "base_sha": run.base_sha,
        "process_id": run.process_id,
        "process_version": run.process_version,
        "selected_tag": run.selected_tag
    }))
    .into_response()
}

pub async fn get_ai_review_dry_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo_id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let row: Option<(bool, Option<serde_json::Value>)> = match sqlx::query_as(
        "SELECT dry_run, dry_run_result FROM ai_review_run WHERE id = $1 AND repo_id = $2",
    )
    .bind(run_id)
    .bind(repo_id.as_uuid())
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            return error_response(Error::Other(format!(
                "failed to read AI review dry-run: {error}"
            )));
        }
    };
    let Some((true, result)) = row else {
        return error_response(Error::NotFound(format!("AI review dry-run {run_id}")));
    };
    let blocks: Vec<(Vec<i32>, String, Option<i32>)> = match sqlx::query_as(
        "SELECT block_path, status, selected_case FROM ai_review_block_task WHERE run_id = $1 ORDER BY block_path",
    )
    .bind(run_id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return error_response(Error::Other(format!("failed to read AI review dry-run blocks: {error}"))),
    };
    let run = match PostgresAiReviewRuleRepository::new(state.db_pool.clone())
        .get_run(run_id)
        .await
    {
        Ok(Some(run)) => run,
        Ok(None) => return error_response(Error::NotFound(format!("AI review dry-run {run_id}"))),
        Err(error) => return error_response(error),
    };
    let source_run: Option<(Uuid, String)> = match sqlx::query_as(
        "SELECT source_run_id, requested_by FROM ai_review_dry_run WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(row) => row,
        Err(error) => return error_response(Error::Other(format!("failed to read dry-run audit: {error}"))),
    };
    let usage: serde_json::Value = match sqlx::query_scalar(
        "SELECT jsonb_build_object(
             'agent_runs', count(*),
             'runs_with_cost', count(agent.reported_cost_micros),
             'input_tokens', sum(agent.input_tokens),
             'output_tokens', sum(agent.output_tokens),
             'cost_micros', sum(agent.reported_cost_micros))
         FROM ai_review_process_task task
         JOIN agent_run agent ON agent.agent_task_id = task.agent_task_id
         WHERE task.review_run_id = $1",
    )
    .bind(run_id)
    .fetch_one(&state.db_pool)
    .await
    {
        Ok(row) => row,
        Err(error) => return error_response(Error::Other(format!("failed to read dry-run usage: {error}"))),
    };
    Json(serde_json::json!({
        "run_id": run_id,
        "state": run.state.as_str(),
        "head_sha": run.head_sha,
        "base_sha": run.base_sha,
        "process_id": run.process_id,
        "process_version": run.process_version,
        "audit": source_run.map(|(source_run_id, requested_by)| serde_json::json!({ "source_run_id": source_run_id, "requested_by": requested_by })),
        "usage": usage,
        "selected_blocks": blocks.into_iter().map(|(block_path, status, selected_case)| serde_json::json!({
            "block_path": block_path,
            "status": status,
            "selected_case": selected_case,
        })).collect::<Vec<_>>(),
        "findings": result.unwrap_or_else(|| serde_json::json!([])),
    })).into_response()
}
