//! Architecture-driven Dev verification entry point for the MVP execution plan.
//!
//! This is deliberately a thin coordinator seam: the approved execution plan
//! supplies the immutable code revision, the repository's imported
//! `architecture.yaml` supplies the deployment binding, and the durable Dev
//! lease/external-operation records are created before Jenkins is contacted.
//! A caller cannot smuggle a job, URL, or parameter through the request.

use crate::{authn, jenkins_adapter::JenkinsAdapter, state::AppState, verification_lease};
use adapter_contracts::{verify_deployed_versions, DeploymentAdapter, DeploymentRequest, DeploymentState, DeploymentVerification};
use architecture::DeploymentBinding;
use auth::authz::{Action, Resource};
use axum::{extract::{Path, State}, http::{HeaderMap, StatusCode}, response::IntoResponse, Json};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use common::{Error, RepoId};
use metadata::{CheckConclusion, CheckStatus, ExternalOperationStatus};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct StartRequest {
    pub environment: String,
    pub parameters: BTreeMap<String, String>,
    #[serde(default)]
    pub task_id: Option<Uuid>,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub deadline_seconds: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct StartResponse {
    pub plan_id: Uuid,
    pub environment: String,
    pub lease: verification_lease::VerificationLeaseResponse,
    pub operation_id: Option<String>,
    pub status: String,
    pub desired_versions: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub plan_id: Uuid,
    pub environment: String,
    pub operation_id: String,
    pub status: String,
    pub desired_versions: BTreeMap<String, String>,
    pub actual_versions: Option<BTreeMap<String, String>>,
    pub evidence: serde_json::Value,
}

fn error_response(error: Error) -> axum::response::Response {
    match error {
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "Dev verification request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

fn validate_parameters(binding: &DeploymentBinding, parameters: &BTreeMap<String, String>) -> Result<(), Error> {
    let allowed: std::collections::BTreeSet<_> = binding.parameters.iter().map(|parameter| parameter.name.as_str()).collect();
    if let Some(unknown) = parameters.keys().find(|name| !allowed.contains(name.as_str()) && name.as_str() != "code_sha") {
        return Err(Error::InvalidInput(format!("deployment parameter {unknown:?} is not allowed by the architecture binding")));
    }
    for parameter in &binding.parameters {
        if parameter.required && !parameters.contains_key(&parameter.name) {
            return Err(Error::InvalidInput(format!("required deployment parameter {:?} is missing", parameter.name)));
        }
    }
    Ok(())
}

fn params_digest(parameters: &BTreeMap<String, String>) -> String {
    format!("sha256:{}", URL_SAFE_NO_PAD.encode(Sha256::digest(serde_json::to_vec(parameters).expect("BTreeMap serialization cannot fail"))))
}

fn desired_versions(parameters: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    parameters.iter().filter(|(key, _)| key.ends_with("_sha") || key.ends_with("_digest") || key.as_str() == "code_sha").map(|(key, value)| (key.clone(), value.clone())).collect()
}

async fn authorize(state: &AppState, headers: &HeaderMap, repo_id: RepoId) -> Result<(), axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await.map(|_| ()).map_err(authn::forbidden)
}

/// Starts only the architecture-authorized Dev operation for an established
/// execution plan. The lease and intent are durable before the Jenkins call;
/// a queued lease returns without contacting Jenkins.
pub async fn start(State(state): State<AppState>, headers: HeaderMap, Path((id, plan_id)): Path<(Uuid, Uuid)>, Json(request): Json<StartRequest>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await { return response; }
    if request.environment.trim().is_empty() { return error_response(Error::InvalidInput("environment must not be empty".into())); }

    let plan = match sqlx::query_as::<_, (Uuid, Uuid, Uuid)>("SELECT p.id, p.spec_change_id, rc.id FROM spec_execution_plan p JOIN repository_change rc ON rc.spec_change_id = p.spec_change_id WHERE p.id = $1 AND rc.repo_id = $2")
        .bind(plan_id).bind(id).fetch_optional(&state.db_pool).await {
        Ok(Some((_, spec_change_id, _))) => match state.spec.get_execution_plan(spec_change_id).await { Ok(Some(plan)) => plan, Ok(None) => return error_response(Error::NotFound("execution plan not found".into())), Err(error) => return error_response(error) },
        Ok(None) => return error_response(Error::NotFound(format!("execution plan {plan_id}"))),
        Err(error) => return error_response(Error::Other(format!("failed to resolve execution plan: {error}"))),
    };
    let bindings = match state.architecture.get_deployment_bindings_for_repo(repo_id).await { Ok(bindings) => bindings, Err(error) => return error_response(error) };
    let Some((_, stored)) = bindings.into_iter().find(|(name, _)| name == &request.environment) else { return error_response(Error::Conflict(format!("environment {:?} has no architecture deployment binding", request.environment))); };
    if stored.binding.adapter != "jenkins" { return error_response(Error::InvalidInput(format!("unsupported Dev deployment adapter {:?}", stored.binding.adapter))); }
    if stored.binding.job.is_none() || stored.binding.secret_refs.is_empty() { return error_response(Error::Conflict("Jenkins binding is incomplete: job and secret_refs are required".into())); }
    if let Err(error) = validate_parameters(&stored.binding, &request.parameters) { return error_response(error); }

    let scope_key = format!("repo:{id}:environment:{}", request.environment);
    if !request.parameters.contains_key("code_sha") {
        return error_response(Error::InvalidInput("code_sha is required and must identify the exact execution commit".into()));
    }
    let base_url = env::var("APP_JENKINS_BASE_URL").map_err(|_| Error::Conflict("APP_JENKINS_BASE_URL is required for Jenkins Dev verification".into()));
    let base_url = match base_url { Ok(value) => value, Err(error) => return error_response(error) };
    let lease = match verification_lease::request(&state.db_pool, repo_id, &scope_key, &plan.id.to_string(), request.run_id, request.deadline_seconds).await { Ok(row) => row, Err(error) => return error_response(error) };
    let lease_response = verification_lease::response(lease.clone());
    if lease_response.status != "active" {
        return (StatusCode::ACCEPTED, Json(StartResponse { plan_id, environment: request.environment, lease: lease_response, operation_id: None, status: "queued".into(), desired_versions: desired_versions(&request.parameters) })).into_response();
    }

    let operation_id = format!("dev-verify-{plan_id}-{}", lease_response.id);
    let dedup_key = operation_id.clone();
    let callback_token_hash = None;
    let operation = match state.external_operations.record_intent(Uuid::new_v4(), repo_id, request.task_id, &operation_id, &dedup_key, &scope_key, "deployment", &params_digest(&request.parameters), callback_token_hash, None).await { Ok(operation) => operation, Err(error) => return error_response(error) };
    let adapter = match JenkinsAdapter::new(state.http_client.clone(), base_url, stored.binding.job.clone().unwrap_or_default(), env::var("APP_JENKINS_USERNAME").unwrap_or_else(|_| "jenkins".into()), state.secret_store.clone(), state.db_pool.clone(), repo_id, stored.binding.secret_refs[0].clone()) { Ok(adapter) => adapter, Err(error) => return error_response(error) };
    let parameters = request.parameters;
    let desired_versions = desired_versions(&parameters);
    if desired_versions.is_empty() { return error_response(Error::InvalidInput("at least one version-bearing parameter is required".into())); }
    if let Err(error) = sqlx::query("INSERT INTO dev_verification_session (execution_plan_id, repo_id, environment, lease_id, operation_id, desired_parameters, desired_versions, status) VALUES ($1, $2, $3, $4, $5, $6, $7, 'submitted')")
        .bind(plan_id).bind(id).bind(&request.environment).bind(lease_response.id).bind(&operation_id)
        .bind(serde_json::to_value(&parameters).expect("parameters serialize")).bind(serde_json::to_value(&desired_versions).expect("versions serialize"))
        .execute(&state.db_pool).await { return error_response(Error::Other(format!("failed to persist Dev verification session: {error}"))); }
    let deployment = match adapter.trigger(DeploymentRequest { operation_id: operation.operation_id.clone(), idempotency_key: operation.dedup_key.clone(), scope: scope_key.clone(), fencing_epoch: lease_response.fencing_epoch, parameters, callback_url: None }).await {
        Ok(operation) => operation,
        Err(error) => {
            let _ = sqlx::query("UPDATE dev_verification_session SET status = 'failed', evidence = jsonb_build_object('error', $2), updated_at = now() WHERE lease_id = $1").bind(lease_response.id).bind(error.to_string()).execute(&state.db_pool).await;
            let _ = verification_lease::release(&state.db_pool, lease_response.id, "adapter trigger failed").await;
            return error_response(error);
        }
    };
    let updated = match state.external_operations.set_status(repo_id, &operation_id, ExternalOperationStatus::Submitted, Some(&deployment.reference.external_id), Some(&adapter.name().to_string())).await {
        Ok(operation) => operation,
        Err(error) => {
            let _ = sqlx::query("UPDATE dev_verification_session SET status = 'failed', evidence = jsonb_build_object('error', $2), updated_at = now() WHERE lease_id = $1").bind(lease_response.id).bind(error.to_string()).execute(&state.db_pool).await;
            let _ = verification_lease::release(&state.db_pool, lease_response.id, "external operation journal update failed").await;
            return error_response(error);
        }
    };
    let _ = updated;
    (StatusCode::ACCEPTED, Json(StartResponse { plan_id, environment: request.environment, lease: lease_response, operation_id: Some(operation_id), status: "submitted".into(), desired_versions })).into_response()
}

pub async fn status(State(state): State<AppState>, headers: HeaderMap, Path((id, plan_id, operation_id)): Path<(Uuid, Uuid, String)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await { return response; }
    let row = sqlx::query_as::<_, (Uuid, String, Uuid, String, serde_json::Value, serde_json::Value, Option<serde_json::Value>, String, Option<String>, serde_json::Value)>(
        "SELECT id, environment, lease_id, operation_id, desired_parameters, desired_versions, actual_versions, status, external_job_id, evidence FROM dev_verification_session WHERE repo_id = $1 AND execution_plan_id = $2 AND operation_id = $3")
        .bind(id).bind(plan_id).bind(&operation_id).fetch_optional(&state.db_pool).await;
    let Some((session_id, environment, lease_id, operation_id, _desired_parameters, desired_versions, _old_actual, _old_status, external_job_id, _old_evidence)) = (match row { Ok(value) => value, Err(error) => return error_response(Error::Other(format!("failed to read Dev verification session: {error}"))) }) else { return error_response(Error::NotFound("Dev verification session not found".into())); };
    let bindings = match state.architecture.get_deployment_bindings_for_repo(repo_id).await { Ok(value) => value, Err(error) => return error_response(error) };
    let Some((_, binding)) = bindings.into_iter().find(|(name, _)| name == &environment) else { return error_response(Error::Conflict(format!("environment {environment:?} has no architecture binding"))); };
    let base_url = match env::var("APP_JENKINS_BASE_URL") { Ok(value) => value, Err(_) => return error_response(Error::Conflict("APP_JENKINS_BASE_URL is required for Jenkins Dev verification".into())) };
    let Some(job) = binding.binding.job.clone() else { return error_response(Error::Conflict("Jenkins binding has no job".into())); };
    let Some(secret_ref) = binding.binding.secret_refs.first().cloned() else { return error_response(Error::Conflict("Jenkins binding has no secret ref".into())); };
    let adapter = match JenkinsAdapter::new(state.http_client.clone(), base_url, job, env::var("APP_JENKINS_USERNAME").unwrap_or_else(|_| "jenkins".into()), state.secret_store.clone(), state.db_pool.clone(), repo_id, secret_ref) { Ok(value) => value, Err(error) => return error_response(error) };
    let operation = match state.external_operations.get(repo_id, &operation_id).await { Ok(value) => value, Err(error) => return error_response(error) };
    let reference = adapter_contracts::DeploymentOperationRef { external_id: external_job_id.unwrap_or(operation.external_job_id.clone().unwrap_or_default()), idempotency_key: operation.dedup_key.clone() };
    let observed = match adapter.status(&reference).await { Ok(value) => value, Err(error) => return error_response(error) };
    let desired: BTreeMap<String, String> = serde_json::from_value(desired_versions.clone()).unwrap_or_default();
    let actual = (!observed.deployed_versions.is_empty()).then_some(observed.deployed_versions.clone());
    let verification = verify_deployed_versions(&desired, actual.as_ref());
    let (status, conclusion) = match (&observed.state, &verification) {
        (DeploymentState::Succeeded, DeploymentVerification::Matched) => ("succeeded", Some(CheckConclusion::Success)),
        (_, DeploymentVerification::Contaminated { .. }) => ("contaminated", Some(CheckConclusion::Failure)),
        (DeploymentState::Failed | DeploymentState::Cancelled, _) => ("failed", Some(CheckConclusion::Failure)),
        (DeploymentState::Unknown(_), _) | (_, DeploymentVerification::Unknown { .. }) => ("unknown", None),
        _ => ("running", None),
    };
    let evidence = serde_json::json!({"status_url": observed.status_url, "logs_url": observed.logs_url, "message": observed.message, "verification": format!("{verification:?}")});
    sqlx::query("UPDATE dev_verification_session SET actual_versions = $2, status = $3, external_job_id = $4, evidence = $5, updated_at = now() WHERE id = $1")
        .bind(session_id).bind(actual.clone().map(|value| serde_json::json!(value))).bind(status).bind(&observed.reference.external_id).bind(&evidence).execute(&state.db_pool).await.ok();
    if matches!(status, "succeeded" | "failed" | "contaminated" | "unknown") { let _ = verification_lease::release(&state.db_pool, lease_id, status).await; }
    if let Ok(sha) = common::Oid::new(desired.get("code_sha").cloned().unwrap_or_default()) {
        let context = format!("dev-verification/{environment}");
        if let Ok(check) = state.check_runs.upsert_check_run(repo_id, &sha, &context, CheckStatus::Completed, conclusion, serde_json::json!({"session_id": session_id, "desired_versions": desired, "actual_versions": actual, "evidence": evidence}), observed.status_url.as_deref(), &[]).await {
            if let Err(error) = crate::rework::ensure_for_check(&state, repo_id, &sha, &check).await {
                tracing::error!(%error, %repo_id, %sha, context = %context, "failed to create Dev verification rework task");
            }
        }
    }
    (StatusCode::OK, Json(StatusResponse { plan_id, environment, operation_id, status: status.into(), desired_versions: desired, actual_versions: actual, evidence })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding() -> DeploymentBinding { DeploymentBinding { adapter: "jenkins".into(), integration_ref: None, job: Some("dev".into()), secret_refs: vec!["jenkins/dev".into()], parameters: vec![architecture::DeploymentParameter { name: "image_tag".into(), parameter_type: "string".into(), required: true }], status_endpoint: None, logs_endpoint: None, result_policy: None } }
    #[test]
    fn request_parameters_are_restricted_to_the_architecture_binding() { assert!(validate_parameters(&binding(), &BTreeMap::from([(String::from("image_tag"), String::from("v1"))])).is_ok()); assert!(validate_parameters(&binding(), &BTreeMap::from([(String::from("job"), String::from("evil")), (String::from("image_tag"), String::from("v1"))])).is_err()); }
    #[test]
    fn desired_versions_are_explicit_and_not_all_parameters() { let values = BTreeMap::from([(String::from("image_tag"), String::from("v1")), (String::from("service_sha"), String::from("abc"))]); assert_eq!(desired_versions(&values).get("service_sha"), Some(&String::from("abc"))); assert!(!desired_versions(&values).contains_key("image_tag")); }
}
