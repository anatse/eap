//! Organization-owned Streamable HTTP MCP connection administration.

// Axum handlers use `Response` as their idiomatic ready-to-send error value.
#![allow(clippy::result_large_err)]

use crate::{authn, model_catalog, state::AppState};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use common::{Error, SecretId};
use metadata::{CatalogEntity, CatalogKind};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) struct GatewaySecretResolver {
    pool: sqlx::PgPool,
    store: std::sync::Arc<dyn secrets::SecretStore>,
}

impl GatewaySecretResolver {
    pub(crate) fn new(pool: sqlx::PgPool, store: std::sync::Arc<dyn secrets::SecretStore>) -> Self {
        Self { pool, store }
    }
}

#[async_trait::async_trait]
impl agentgw::ExternalMcpSecretResolver for GatewaySecretResolver {
    async fn resolve(&self, org_id: Uuid, reference: &Value) -> Result<Option<String>, String> {
        if reference.get("store").and_then(Value::as_str) != Some("platform") {
            return Err("MCP secret reference must use the platform store".into());
        }
        let name = reference.get("name").and_then(Value::as_str).ok_or("MCP secret reference has no name")?;
        let version = reference.get("version").and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok()).filter(|value| *value > 0)
            .ok_or("MCP secret reference has an invalid version")?;
        let secret_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3",
        ).bind(org_id).bind(name).bind(version).fetch_optional(&self.pool).await
            .map_err(|_| "MCP secret reference could not be loaded")?;
        let Some(secret_id) = secret_id else { return Ok(None) };
        let secret = self.store.resolve(common::SecretId::new(secret_id)).await
            .map_err(|_| "MCP secret could not be resolved")?;
        let value = String::from_utf8(secret.as_bytes().to_vec()).map_err(|_| "MCP secret is not valid UTF-8")?;
        Ok(Some(value))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateConnection {
    slug: String,
    endpoint: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    secret_ref: Option<SecretRef>,
    allowed_tools: Vec<AllowedTool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRef {
    store: String,
    name: String,
    version: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowedTool {
    name: String,
    effect: String,
}

fn body(entity: &CatalogEntity) -> Value {
    json!({"id":entity.id,"org_id":entity.org_id,"kind":entity.kind.as_str(),"slug":entity.slug,"version":entity.version,"body":entity.body,"created_by":entity.created_by,"changed_by":entity.changed_by,"changed_at":entity.changed_at})
}

async fn admin(
    state: &AppState,
    headers: &HeaderMap,
    org_id: Uuid,
    entity: Option<&CatalogEntity>,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    model_catalog::require_admin(state, claims, org_id, entity).await
}

fn error(error: Error) -> Response {
    model_catalog::error_response(error)
}

async fn secret_value(
    state: &AppState,
    org_id: Uuid,
    reference: &SecretRef,
) -> Result<secrets::SecretValue, Response> {
    let secret_id = secret_id(state, org_id, reference).await?;
    state
        .secret_store
        .resolve(SecretId::new(secret_id))
        .await
        .map_err(error)
}

async fn secret_id(
    state: &AppState,
    org_id: Uuid,
    reference: &SecretRef,
) -> Result<Uuid, Response> {
    if reference.store != "platform" || reference.version < 1 {
        return Err(error(Error::InvalidInput(
            "secret_ref must name a versioned platform secret".into(),
        )));
    }
    let row: Option<(Uuid,)> = sqlx::query_as(
        "SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3",
    )
    .bind(org_id)
    .bind(&reference.name)
    .bind(reference.version)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|e| error(Error::Other(e.to_string())))?;
    row.map(|(id,)| id).ok_or_else(|| {
        error(Error::InvalidInput(
            "secret_ref does not identify a current secret in this organization".into(),
        ))
    })
}

pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(org_id): Path<Uuid>,
) -> Result<Json<Vec<Value>>, Response> {
    admin(&state, &headers, org_id, None).await?;
    let agent = crate::agent_runs::token_kind(&state, &headers).await == "agent";
    let entities = state
        .model_catalog
        .list(Some(org_id), Some(CatalogKind::McpConnection))
        .await
        .map_err(error)?;
    Ok(Json(entities.into_iter().map(|mut entity| {
        if agent {
            agentgw::model_catalog_service::project_catalog_entity_for_agent(&mut entity);
        }
        body(&entity)
    }).collect()))
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(org_id): Path<Uuid>,
    Json(request): Json<CreateConnection>,
) -> Result<(StatusCode, Json<Value>), Response> {
    let claims = admin(&state, &headers, org_id, None).await?;
    model_catalog::require_human_catalog_action(&state, &headers, org_id, &claims.subject, "only a person may create an MCP connection").await?;
    let endpoint = reqwest::Url::parse(&request.endpoint).map_err(|_| {
        error(Error::InvalidInput(
            "endpoint must be an absolute http(s) URL".into(),
        ))
    })?;
    if !matches!(endpoint.scheme(), "http" | "https")
        || endpoint.host_str().is_none()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(error(Error::InvalidInput(
            "endpoint must be an http(s) URL without embedded credentials or fragment".into(),
        )));
    }
    if let Some(reference) = &request.secret_ref {
        let _ = secret_id(&state, org_id, reference).await?;
    }
    let allowed_tools = request
        .allowed_tools
        .iter()
        .map(|tool| json!({"name":tool.name,"effect":tool.effect}))
        .collect::<Vec<_>>();
    let secret_ref = request
        .secret_ref
        .map(|secret| json!({"store":secret.store,"name":secret.name,"version":secret.version}));
    let config = json!({"display_name":request.display_name.unwrap_or_else(|| request.slug.clone()),"endpoint":request.endpoint,"secret_ref":secret_ref,"allowed_tools":allowed_tools,"discovered_tools":[],"health":null});
    let entity = state
        .model_catalog
        .create(
            org_id,
            CatalogKind::McpConnection,
            &request.slug,
            &config,
            &claims.subject,
        )
        .await
        .map_err(error)?;
    model_catalog::record(&state, org_id, Some(&entity), "created", &claims.subject).await;
    Ok((StatusCode::CREATED, Json(body(&entity))))
}

pub async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, Response> {
    // Authenticate before the lookup: a gated route must answer 401 to a
    // credential-less caller, not 404 for an id it has not been authorized to
    // ask about (`every_gated_route_rejects_an_unauthenticated_request`).
    let claims = authn::authenticate(&state, &headers).await?;
    let mut entity = state.model_catalog.get(id).await.map_err(error)?;
    if entity.kind != CatalogKind::McpConnection {
        return Err(error(Error::NotFound(format!("MCP connection {id}"))));
    }
    model_catalog::require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        agentgw::model_catalog_service::project_catalog_entity_for_agent(&mut entity);
    }
    Ok(Json(body(&entity)))
}

async fn request_json(
    client: &reqwest::Client,
    endpoint: &str,
    session: Option<&str>,
    bearer: Option<&secrets::SecretValue>,
    id: Option<u64>,
    method: &str,
    params: Value,
) -> Result<(Value, Option<String>), String> {
    let mut request = client
        .post(endpoint)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-03-26");
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    if let Some(secret) = bearer {
        let mut bearer = b"Bearer ".to_vec();
        bearer.extend_from_slice(secret.as_bytes());
        let header_result = reqwest::header::HeaderValue::from_bytes(&bearer);
        bearer.fill(0);
        let mut header = header_result
            .map_err(|_| "stored MCP bearer credential is not a valid HTTP header".to_owned())?;
        header.set_sensitive(true);
        request = request.header(reqwest::header::AUTHORIZATION, header);
    }
    let payload = if let Some(id) = id {
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    } else {
        json!({"jsonrpc":"2.0","method":method,"params":params})
    };
    let response = request
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("MCP transport failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("MCP endpoint returned HTTP {}", response.status()));
    }
    let session = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .or_else(|| session.map(str::to_owned));
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("MCP response could not be read: {e}"))?;
    if id.is_none() {
        return Ok((Value::Null, session));
    }
    let value = if content_type.starts_with("text/event-stream") {
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim)
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .next_back()
            .ok_or_else(|| "MCP SSE response contained no JSON-RPC message".to_owned())?
    } else {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| format!("MCP response was not JSON: {e}"))?
    };
    if let Some(error) = value.get("error") {
        return Err(format!(
            "MCP request was refused: {}",
            error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("remote error")
        ));
    }
    Ok((
        value
            .get("result")
            .cloned()
            .ok_or_else(|| "MCP response omitted result".to_owned())?,
        session,
    ))
}

async fn discover(
    endpoint: &str,
    bearer: Option<&secrets::SecretValue>,
) -> Result<Vec<Value>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let (initialized, session) = request_json(&client, endpoint, None, bearer, Some(1), "initialize", json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"enterprise-git-platform","version":env!("CARGO_PKG_VERSION")}})).await?;
    if initialized
        .get("protocolVersion")
        .and_then(Value::as_str)
        .is_none()
    {
        return Err("MCP initialize omitted protocolVersion".into());
    }
    let _ = request_json(
        &client,
        endpoint,
        session.as_deref(),
        bearer,
        None,
        "notifications/initialized",
        json!({}),
    )
    .await?;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for index in 0..128_u64 {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |cursor| json!({"cursor":cursor}));
        let (result, _) = request_json(
            &client,
            endpoint,
            session.as_deref(),
            bearer,
            Some(index + 2),
            "tools/list",
            params,
        )
        .await?;
        let page = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| "MCP tools/list omitted tools".to_owned())?;
        if tools.len().saturating_add(page.len()) > 4096 {
            return Err("MCP server exceeded the 4096 discovered tool limit".into());
        }
        tools.extend(page.iter().cloned());
        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if cursor.is_none() {
            return Ok(tools);
        }
    }
    Err("MCP server exceeded the 128-page tools/list limit".into())
}

pub async fn probe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, Response> {
    // Same order as `get`: the auth boundary comes before any lookup, so an
    // unauthenticated probe is 401 rather than a 404 that reports whether the
    // connection exists.
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error)?;
    if entity.kind != CatalogKind::McpConnection {
        return Err(error(Error::NotFound(format!("MCP connection {id}"))));
    }
    model_catalog::require_admin(&state, claims.clone(), entity.org_id, Some(&entity)).await?;
    let bearer = if let Some(reference) = entity
        .body
        .get("secret_ref")
        .filter(|value| !value.is_null())
    {
        let reference: SecretRef = serde_json::from_value(reference.clone())
            .map_err(|e| error(Error::InvalidInput(format!("invalid secret_ref: {e}"))))?;
        Some(secret_value(&state, entity.org_id, &reference).await?)
    } else {
        None
    };
    let endpoint = entity
        .body
        .get("endpoint")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let discovered = discover(endpoint, bearer.as_ref()).await;
    let (tools, health) = match discovered {
        Ok(tools) => {
            let found: std::collections::HashSet<&str> = tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .collect();
            let allowed = entity
                .body
                .get("allowed_tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>();
            let missing = allowed
                .into_iter()
                .filter(|name| !found.contains(name))
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                (
                    None,
                    json!({"status":"unhealthy","diagnostic":format!("configured tools are missing: {}", missing.join(", ")),"checked_at":chrono::Utc::now()}),
                )
            } else {
                (
                    Some(tools),
                    json!({"status":"healthy","diagnostic":null,"checked_at":chrono::Utc::now()}),
                )
            }
        }
        Err(diagnostic) => (
            None,
            json!({"status":"unhealthy","diagnostic":diagnostic,"checked_at":chrono::Utc::now()}),
        ),
    };
    let mut updated = entity.body.clone();
    let Some(updated) = updated.as_object_mut() else {
        return Err(error(Error::Other(
            "MCP connection catalog body is not an object".into(),
        )));
    };
    updated.insert("health".into(), health);
    if let Some(tools) = tools {
        updated.insert("discovered_tools".into(), Value::Array(tools));
    }
    let entity = state
        .model_catalog
        .new_version(
            entity.id,
            entity.version,
            &Value::Object(updated.clone()),
            &claims.subject,
        )
        .await
        .map_err(error)?;
    model_catalog::record(
        &state,
        entity.org_id,
        Some(&entity),
        "versioned",
        &claims.subject,
    )
    .await;
    let is_healthy = entity
        .body
        .get("health")
        .and_then(|health| health.get("status"))
        .and_then(Value::as_str)
        == Some("healthy");
    if !is_healthy {
        return Err((StatusCode::BAD_GATEWAY, Json(body(&entity))).into_response());
    }
    Ok(Json(body(&entity)))
}
