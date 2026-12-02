//! Shared model-catalog projection for controller and product-process callers.
//! Selection uses agent_controller_core::DispatchCatalog; admission facts are
//! supplied by the existing deployment verification and role admission stores.

use crate::{CatalogEntity, CatalogKind, ModelCatalogRepository, PostgresModelCatalogRepository};
use agent_controller_core::{
    AgentProfile, CommandOutputProfile, DispatchCatalog, DispatchError, DispatchRequest,
    DispatchSelection, HistoryProfile, InputBudgetProfile, IsolationClass, MaskingProfile,
    ModelDeployment, ProfileAssignment, ProfileAssignmentEffect, ProfileAssignmentScope,
    ProfileRole, ProfileRuntime, SecretRef, SkillProfile, TaskRequirements,
};
use common::{Error, RepoId, Result};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Loads the same current organization catalog used by the controller feed for one repository.
/// Product-process Start uses this snapshot to resolve an immutable profile binding before it
/// writes execution/task/outbox rows.
pub async fn current_dispatch_catalog(
    pool: &PgPool,
    repo_id: RepoId,
) -> Result<(Option<Uuid>, DispatchCatalog)> {
    let org_id: Option<Uuid> = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
        .bind(repo_id.as_uuid())
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to resolve repository organization for agent catalog: {error}"
            ))
        })?
        .flatten();
    let Some(org_id) = org_id else {
        return Ok((None, DispatchCatalog::default()));
    };
    let repository = PostgresModelCatalogRepository::new(pool.clone());
    let entities = repository.list(Some(org_id), None).await?;
    let entities = expand_subtree_assignments(pool, entities).await?;
    let ready = ready_deployments(pool, &entities).await?;
    let catalog = build_catalog(
        &entities,
        &HashSet::new(),
        &HashSet::new(),
        &ready,
        &BTreeMap::new(),
    );
    Ok((Some(org_id), catalog))
}

/// Resolves a product-process profile against the exact catalog version pinned
/// in its imported definition while retaining current runtimes, assignments,
/// images, and deployments.
pub async fn dispatch_catalog_for_profile_version(
    pool: &PgPool,
    repo_id: RepoId,
    profile_slug: &str,
    profile_version: u32,
) -> Result<(Option<Uuid>, DispatchCatalog)> {
    let (organization_id, _) = current_dispatch_catalog(pool, repo_id).await?;
    let Some(organization_id) = organization_id else {
        return Ok((None, DispatchCatalog::default()));
    };
    let repository = PostgresModelCatalogRepository::new(pool.clone());
    let mut entities = repository.list(Some(organization_id), None).await?;
    let current = entities
        .iter()
        .find(|entity| entity.kind == CatalogKind::Profile && entity.slug == profile_slug)
        .ok_or_else(|| Error::NotFound(format!("agent profile {profile_slug}")))?;
    let historical = repository
        .get_version(
            current.id,
            i32::try_from(profile_version).map_err(|_| {
                Error::Other("pinned profile version exceeds the catalog range".into())
            })?,
        )
        .await?;
    entities.retain(|entity| !(entity.kind == CatalogKind::Profile && entity.slug == profile_slug));
    entities.push(historical);
    let entities = expand_subtree_assignments(pool, entities).await?;
    let ready = ready_deployments(pool, &entities).await?;
    let catalog = build_catalog(
        &entities,
        &HashSet::new(),
        &HashSet::new(),
        &ready,
        &BTreeMap::new(),
    );
    Ok((Some(organization_id), catalog))
}

/// Selects one binding through the controller's own profile/runtime/assignment rules.
pub fn resolve_current_profile(
    catalog: &DispatchCatalog,
    profile_id: &str,
    profile_version: Option<u32>,
    repo_id: RepoId,
    org_id: Option<Uuid>,
) -> std::result::Result<DispatchSelection, DispatchError> {
    catalog
        .for_profile(profile_id, profile_version)
        .dispatch(&DispatchRequest {
            repo_id: repo_id.to_string(),
            organization_id: org_id.map(|id| id.to_string()),
            role: ProfileRole::Explore,
            requirements: TaskRequirements {
                required_capabilities: vec!["explore".to_owned()],
                optional_capabilities: Vec::new(),
                minimum_isolation: IsolationClass::Standard,
            },
            in_flight: Default::default(),
        })
}

pub async fn expand_subtree_assignments(
    pool: &PgPool,
    entities: Vec<CatalogEntity>,
) -> Result<Vec<CatalogEntity>> {
    let mut roots = Vec::new();
    for entity in entities.iter().filter(|entity| {
        entity.kind == CatalogKind::Assignment && entity.body["scope"]["kind"] == "subtree"
    }) {
        let root = entity.body["scope"]["id"]
            .as_str()
            .and_then(|value| Uuid::parse_str(value).ok())
            .ok_or_else(|| {
                Error::Other("agent profile assignment has an invalid subtree scope id".into())
            })?;
        roots.push(root);
    }
    let descendants: Vec<(Uuid, Uuid)> = if roots.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT root.id, descendant.id FROM organization root JOIN organization descendant ON descendant.path <@ root.path WHERE root.id = ANY($1) ORDER BY root.id, nlevel(descendant.path), descendant.path",
        ).bind(&roots).fetch_all(pool).await
            .map_err(|error| Error::Other(format!("failed to expand profile assignment scopes: {error}")))?
    };
    let mut expanded = Vec::with_capacity(entities.len());
    for entity in entities {
        if entity.kind != CatalogKind::Assignment || entity.body["scope"]["kind"] != "subtree" {
            expanded.push(entity);
            continue;
        }
        let root = entity.body["scope"]["id"]
            .as_str()
            .and_then(|value| Uuid::parse_str(value).ok())
            .ok_or_else(|| {
                Error::Other("agent profile assignment has an invalid subtree scope id".into())
            })?;
        for (_, org_id) in descendants
            .iter()
            .filter(|(candidate, _)| *candidate == root)
        {
            let mut assignment = entity.clone();
            assignment.body["scope"] = serde_json::json!({ "kind": "organization", "id": org_id });
            expanded.push(assignment);
        }
    }
    Ok(expanded)
}

pub async fn ready_deployments(pool: &PgPool, entities: &[CatalogEntity]) -> Result<HashSet<Uuid>> {
    let rows: Vec<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT entity_id, config_hash, usage_confirmed FROM catalog_verification WHERE ok OR accepted_by IS NOT NULL",
    ).fetch_all(pool).await.map_err(|error| Error::Other(format!("failed to load deployment verification for agent catalog: {error}")))?;
    let mut ready = HashSet::new();
    for deployment in entities
        .iter()
        .filter(|entity| entity.kind == CatalogKind::Deployment)
    {
        let Some(provider) = entities.iter().find(|entity| {
            entity.kind == CatalogKind::Provider
                && entity.org_id == deployment.org_id
                && entity.slug == deployment.body["provider"].as_str().unwrap_or_default()
        }) else {
            continue;
        };
        let config_hash = crate::model_catalog::verification_hash(&deployment.body, &provider.body);
        let requires_usage = deployment
            .body
            .get("token_limit")
            .and_then(Value::as_i64)
            .is_some();
        if rows.iter().any(|(id, hash, usage_confirmed)| {
            *id == deployment.id && *hash == config_hash && (!requires_usage || *usage_confirmed)
        }) {
            ready.insert(deployment.id);
        }
    }
    Ok(ready)
}

fn text(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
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
    body.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The skills profile the controller is given for a deployment, and whether the
/// skill set it names is missing from the feed (`skill-sets` REQ-SKS-003). The set
/// supplies `notes` and `tools`; the form and the budget stay the deployment's own
/// because they depend on the model's window. The `set` key never leaves this
/// function.
pub fn resolve_skill_set(
    skills: Option<&Value>,
    sets: &BTreeMap<&str, &CatalogEntity>,
) -> (Option<Value>, bool) {
    let Some(skills) = skills.filter(|v| !v.is_null()) else {
        return (None, false);
    };
    let mut profile = skills.clone();
    let Some(name) = profile
        .as_object_mut()
        .and_then(|map| map.remove("set"))
        .and_then(|v| v.as_str().map(str::to_owned))
    else {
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

/// Parses one profile of a deployment. A profile that does not parse gives `None` and the reason
/// `configuration:<profile>.<field>` (`configuration:<profile>` when the error names no field), so the
/// deployment is seen not to run instead of running without it.
fn profile_or_reason<T: serde::de::DeserializeOwned>(
    profile: &str,
    value: Value,
    reasons: &mut Vec<String>,
) -> Option<T> {
    match serde_json::from_value::<T>(value) {
        Ok(parsed) => Some(parsed),
        Err(error) => {
            let message = error.to_string();
            let field = message
                .split('`')
                .nth(1)
                .filter(|field| !field.is_empty() && !field.contains(' '));
            reasons.push(match field {
                Some(field) => format!("configuration:{profile}.{field}"),
                None => format!("configuration:{profile}"),
            });
            None
        }
    }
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
    stack_dictionaries: &BTreeMap<Uuid, Vec<String>>,
) -> DispatchCatalog {
    let of = |kind: CatalogKind| entities.iter().filter(move |e| e.kind == kind);
    let providers: BTreeMap<&str, &CatalogEntity> = of(CatalogKind::Provider)
        .map(|e| (e.slug.as_str(), e))
        .collect();
    let deployments_by_slug: BTreeMap<(Uuid, &str), &CatalogEntity> = of(CatalogKind::Deployment)
        .map(|e| ((e.org_id, e.slug.as_str()), e))
        .collect();
    // Skill sets a deployment may name (`skills.set`). Slugs are unique per kind.
    let skillsets: BTreeMap<&str, &CatalogEntity> = of(CatalogKind::Skillset)
        .map(|e| (e.slug.as_str(), e))
        .collect();
    // A runtime or a rule names a profile by slug. Its stored `profile_version` is
    // the version current when it was written, and every edit of the profile is a
    // new version, so following the stored number would leave it pointing at a
    // profile the feed no longer contains. The feed refers to the profile it
    // actually serves, as it already does for a runtime's deployment.
    let profile_versions: BTreeMap<&str, u32> = of(CatalogKind::Profile)
        .map(|e| (e.slug.as_str(), e.version as u32))
        .collect();

    // The reference of each image, by organization and slug (REQ-ARI-003): a profile that names an image runs the reference the catalog
    // holds now, so editing or re-verifying the image reaches the next Job, and the profile body never carries a copy of it.
    let image_references: BTreeMap<(Uuid, &str), String> = of(CatalogKind::Image)
        .map(|e| ((e.org_id, e.slug.as_str()), text(&e.body, "reference")))
        .collect();
    // The stack tags of each image (REQ-ARI-004): a profile that runs the image carries them as `stack:<tag>` capabilities, which is
    // how a task's stack requirement reaches the existing capability check.
    let image_stacks: BTreeMap<(Uuid, &str), Vec<String>> = of(CatalogKind::Image)
        .map(|e| ((e.org_id, e.slug.as_str()), strings(&e.body, "stack_tags")))
        .collect();
    // A profile written before images existed names none and is not ready (D17).
    fn image_of(e: &CatalogEntity) -> Option<&str> {
        e.body
            .get("image")
            .and_then(Value::as_str)
            .filter(|slug| !slug.is_empty())
    }

    let profiles = of(CatalogKind::Profile)
        .map(|e| AgentProfile {
            id: e.slug.clone(),
            version: e.version as u32,
            // A profile that names no image of the catalog, or whose image is gone, is not ready: it must be seen not to run, not run on a
            // stale copy or on a reference no one chose (D17).
            ready: flag(&e.body, "ready")
                && image_of(e).is_some_and(|slug| image_references.contains_key(&(e.org_id, slug))),
            unready_reason: match image_of(e) {
                None if flag(&e.body, "ready") => Some("no_image".to_owned()),
                Some(slug)
                    if flag(&e.body, "ready")
                        && !image_references.contains_key(&(e.org_id, slug)) =>
                {
                    Some("image_missing".to_owned())
                }
                _ => None,
            },
            capabilities: {
                let mut capabilities = strings(&e.body, "capabilities");
                for tag in image_of(e)
                    .and_then(|slug| image_stacks.get(&(e.org_id, slug)))
                    .into_iter()
                    .flatten()
                {
                    let capability =
                        format!("{}{tag}", agent_controller_core::STACK_CAPABILITY_PREFIX);
                    if !capabilities.contains(&capability) {
                        capabilities.push(capability);
                    }
                }
                capabilities
            },
            allowed_tools: strings(&e.body, "allowed_tools"),
            isolation: if text(&e.body, "isolation") == "kata" {
                IsolationClass::Kata
            } else {
                IsolationClass::Standard
            },
            // Only an image of the catalog gives a Job its reference; a stored `image_digest` string runs nothing any more.
            image_digest: image_of(e)
                .and_then(|slug| image_references.get(&(e.org_id, slug)))
                .cloned()
                .unwrap_or_default(),
            service_account: text(&e.body, "service_account"),
            cpu_limit: text(&e.body, "cpu_limit"),
            memory_limit: text(&e.body, "memory_limit"),
            deadline_seconds: number(&e.body, "deadline_seconds"),
            max_attempts: number_or(&e.body, "max_attempts", 3) as u32,
            escalation_depth: number_or(&e.body, "escalation_depth", 1) as u32,
            advisor_consultations_per_attempt: number_or(
                &e.body,
                "advisor_consultations_per_attempt",
                1,
            ) as u32,
            // managed-agent-operability 6.11 (REQ-MAR-014): the budget is an explicit choice. A body that sets
            // both fields declares its own; one saved before the field was required keeps the historical
            // default and is MARKED with the legacy source rather than silently continuing -- the save path
            // (`model_catalog::validate_body`) refuses a body without the fields, so this arm only ever
            // matches a profile stored before that refusal existed.
            budget_source: if e.body.get("max_model_rounds").is_some_and(Value::is_number)
                && e.body.get("max_tool_calls").is_some_and(Value::is_number)
            {
                agent_controller_core::ProfileBudgetSource::Profile
            } else {
                agent_controller_core::ProfileBudgetSource::LegacyDefault
            },
            max_model_rounds: number_or(&e.body, "max_model_rounds", 32) as u32,
            max_tool_calls: number_or(&e.body, "max_tool_calls", 256) as u32,
            provider_retry_delay_seconds: number_or(&e.body, "provider_retry_delay_seconds", 300)
                as u32,
            max_model_limit_wait_seconds: number_or(
                &e.body,
                "max_model_limit_wait_seconds",
                172_800,
            )
            .min(604_800) as u32,
            idle_seconds: number_or(&e.body, "idle_seconds", 900),
            hard_ceiling_seconds: number_or(&e.body, "hard_ceiling_seconds", 14_400),
            process_ref: e
                .body
                .get("process_ref")
                .and_then(Value::as_str)
                .map(str::to_owned),
            // The profile names its advisor by slug; the feed's deployments carry the stable catalog id, as a
            // runtime's `deployment_id` does. A slug that names no deployment of the org gives no advisor.
            advisor_deployment: e
                .body
                .get("advisor_deployment")
                .and_then(Value::as_str)
                .filter(|slug| !slug.is_empty())
                .and_then(|slug| deployments_by_slug.get(&(e.org_id, slug)))
                .map(|deployment| deployment.id.to_string()),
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
            // A profile this version cannot parse (a field it does not know: the server and the controller are of different
            // versions) is not dropped quietly: the deployment is not ready, and says which profile and field (REQ-MAR-001).
            let mut unreadable: Vec<String> = Vec::new();
            let skills = skills_body
                .and_then(|v| profile_or_reason::<SkillProfile>("skills", v, &mut unreadable));
            let history = e
                .body
                .get("history")
                .filter(|v| !v.is_null())
                .and_then(|v| {
                    profile_or_reason::<HistoryProfile>("history", v.clone(), &mut unreadable)
                });
            let masking = e
                .body
                .get("masking")
                .filter(|v| !v.is_null())
                .and_then(|v| {
                    profile_or_reason::<MaskingProfile>("masking", v.clone(), &mut unreadable)
                });
            let input_budget = e
                .body
                .get("input_budget")
                .filter(|v| !v.is_null())
                .and_then(|v| {
                    profile_or_reason::<InputBudgetProfile>(
                        "input_budget",
                        v.clone(),
                        &mut unreadable,
                    )
                });
            let command_output = e
                .body
                .get("command_output")
                .filter(|v| !v.is_null())
                .and_then(|v| {
                    profile_or_reason::<CommandOutputProfile>(
                        "command_output",
                        v.clone(),
                        &mut unreadable,
                    )
                });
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
                credential_ref: SecretRef {
                    store: text(secret, "store"),
                    name: text(secret, "name"),
                    version: secret
                        .get("version")
                        .and_then(Value::as_u64)
                        .map(|v| v as u32),
                },
                skills,
                history,
                masking,
                input_budget,
                command_output,
                capabilities: strings(&e.body, "capabilities"),
                // A deployment whose set is not in the feed must be seen not to run, not
                // run quietly without the words it was given.
                ready: flag(&e.body, "enabled")
                    && flag(&provider.body, "enabled")
                    && !set_missing
                    && unreadable.is_empty()
                    && ready_deployments.contains(&e.id),
                unready_reason: unreadable.into_iter().next(),
                max_concurrency: number(&e.body, "max_concurrency") as u32,
                request_timeout_seconds: e
                    .body
                    .get("request_timeout_seconds")
                    .and_then(Value::as_u64),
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
                "reviewer" => ProfileRole::Reviewer,
                "supervisor" => ProfileRole::Supervisor,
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
                organization_id: Some(e.org_id.to_string()),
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
                scope: if text(scope, "kind") == "repository" {
                    ProfileAssignmentScope::Repository { repo_id: id }
                } else {
                    ProfileAssignmentScope::Organization {
                        organization_id: id,
                    }
                },
                effect: if text(&e.body, "effect") == "deny" {
                    ProfileAssignmentEffect::Deny
                } else {
                    ProfileAssignmentEffect::Allow
                },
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
            let mut stages: Vec<agent_controller_core::ProcessStage> =
                serde_json::from_value(e.body.get("stages")?.clone()).ok()?;
            // REQ-ACI-003/020: a stage carries the notes of the skill-sets it names, so the document a
            // chain is pinned to holds the exact text its attempts walk.
            for stage in &mut stages {
                stage.notes = stage
                    .skills
                    .iter()
                    .filter_map(|slug| {
                        Some((
                            slug.clone(),
                            skillsets
                                .get(slug.as_str())?
                                .body
                                .get("notes")?
                                .as_str()?
                                .to_owned(),
                        ))
                    })
                    .collect();
            }
            Some(agent_controller_core::ProcessDefinition {
                id: e.slug.clone(),
                version: e.version as u32,
                stages,
            })
        })
        .collect();

    DispatchCatalog {
        profiles,
        deployments,
        runtimes,
        assignments,
        processes,
        stack_dictionaries: stack_dictionaries
            .iter()
            .map(|(org, tags)| (org.to_string(), tags.clone()))
            .collect(),
    }
}
