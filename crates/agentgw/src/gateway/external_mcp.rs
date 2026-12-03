//! Run-pinned external MCP tools. A run's immutable profile version is the
//! durable pin; every list and call rechecks the live grant and connection.

use crate::{AgentGateway, AgentRunStatus};
use rmcp::model::{
    CacheScope, CallToolRequestParams, CallToolResult, ListToolsResult, PaginatedRequestParams,
    ProtocolVersion, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, ServerHandler};
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    alias: String,
    connection: String,
    version: i32,
    tools: Vec<String>,
}

#[derive(Debug, Clone)]
struct PinnedBinding {
    org_id: Uuid,
    alias: String,
    connection_id: Uuid,
    connection_slug: String,
    version: i32,
    endpoint: String,
    secret_ref: Option<serde_json::Value>,
    tool_name: String,
    effect: String,
    schema: serde_json::Value,
    description: String,
}

impl AgentGateway {
    async fn external_bindings_for_run(&self, run_id: Uuid) -> Result<Vec<PinnedBinding>, McpError> {
        let run = self
            .agent_runs
            .get(run_id)
            .await
            .map_err(Self::map_agent_run_error)?;
        if run.status.is_terminal()
            || !matches!(
                run.status,
                AgentRunStatus::Created | AgentRunStatus::Running
            )
        {
            return Err(McpError::invalid_request(
                "external MCP calls require an active Agent Run",
                None,
            ));
        }
        let (Some(profile_id), Some(profile_version)) =
            (run.profile_id.as_deref(), run.profile_version)
        else {
            return Ok(Vec::new());
        };
        let profile: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT v.body
               FROM catalog_entity e
               JOIN catalog_entity_version v ON v.entity_id = e.id
               JOIN repository r ON r.org_id = e.org_id
              WHERE r.id = $1 AND e.kind = 'profile' AND e.slug = $2 AND v.version = $3
              LIMIT 1",
        )
        .bind(run.repo_id.as_uuid())
        .bind(profile_id)
        .bind(profile_version)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| {
            McpError::internal_error(
                format!("failed to load pinned Agent Run profile: {error}"),
                None,
            )
        })?;
        let Some(profile) = profile else {
            return Err(McpError::invalid_request(
                "the Agent Run's pinned profile version is unavailable",
                None,
            ));
        };
        let bindings: Vec<Binding> = serde_json::from_value(
            profile
                .get("external_mcp")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )
        .map_err(|error| {
            McpError::invalid_request(
                format!("pinned external MCP bindings are invalid: {error}"),
                None,
            )
        })?;
        let org_id: Option<Uuid> =
            sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
                .bind(run.repo_id.as_uuid())
                .fetch_optional(&self.db_pool)
                .await
                .map_err(|error| {
                    McpError::internal_error(
                        format!("failed to resolve run organization: {error}"),
                        None,
                    )
                })?
                .flatten();
        let Some(org_id) = org_id else {
            return Err(McpError::invalid_request(
                "the Agent Run repository has no organization",
                None,
            ));
        };

        let mut out = Vec::new();
        for binding in bindings {
            if binding.alias.is_empty() || binding.connection.is_empty() || binding.version < 1 {
                return Err(McpError::invalid_request(
                    "a pinned external MCP binding is malformed",
                    None,
                ));
            }
            let row: Option<(Uuid, i32, serde_json::Value, serde_json::Value)> = sqlx::query_as(
                "SELECT e.id, e.current_version, current.body, pinned.body
                   FROM catalog_entity e
                   JOIN catalog_entity_version current ON current.entity_id = e.id AND current.version = e.current_version
                   JOIN catalog_entity_version pinned ON pinned.entity_id = e.id AND pinned.version = $4
                  WHERE e.org_id = $1 AND e.kind = 'mcp_connection' AND e.slug = $2
                    AND EXISTS (SELECT 1 FROM repository r WHERE r.id = $3 AND r.org_id = e.org_id)",
            )
            .bind(org_id)
            .bind(&binding.connection)
            .bind(run.repo_id.as_uuid())
            .bind(binding.version)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to load pinned MCP connection: {error}"), None))?;
            let Some((connection_id, _current_version, live_body, pinned_body)) = row else {
                return Err(McpError::invalid_request(
                    format!(
                        "pinned MCP connection {} version {} is unavailable",
                        binding.connection, binding.version
                    ),
                    None,
                ));
            };
            if live_body
                .get("deleted")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                return Err(McpError::invalid_request(
                    format!("MCP connection {} has been revoked", binding.connection),
                    None,
                ));
            }
            let endpoint = pinned_body
                .get("endpoint")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    McpError::invalid_request("pinned MCP connection has no endpoint", None)
                })?
                .to_owned();
            let secret_ref = pinned_body
                .get("secret_ref")
                .filter(|value| !value.is_null())
                .cloned();
            for tool_name in binding.tools {
                let pinned_permission = find_permission(&pinned_body, &tool_name);
                let live_permission = find_permission(&live_body, &tool_name);
                let Some((effect, schema, description)) = pinned_permission else {
                    return Err(McpError::invalid_request(
                        format!(
                            "tool {tool_name} is not permitted by pinned connection {}",
                            binding.connection
                        ),
                        None,
                    ));
                };
                if live_permission
                    .as_ref()
                    .is_none_or(|(live_effect, live_schema, _)| {
                        live_effect != &effect || live_schema != &schema
                    })
                {
                    tracing::warn!(event="external_mcp_policy_denied", run_id=%run_id, connection=%binding.connection, tool=%tool_name, verdict="live_policy_or_schema_changed");
                    continue;
                }
                out.push(PinnedBinding {
                    org_id,
                    alias: binding.alias.clone(),
                    connection_id,
                    connection_slug: binding.connection.clone(),
                    version: binding.version,
                    endpoint: endpoint.clone(),
                    secret_ref: secret_ref.clone(),
                    tool_name,
                    effect,
                    schema,
                    description,
                });
            }
        }
        Ok(out)
    }

    /// REQ-MAR-019: resolves the same pinned bindings for a caller that has
    /// no Agent Run to read them from — the grant carried by the token's own
    /// scope is the pin. Everything the run path does with a profile it does
    /// here with a `McpConnectionGrant`: the catalog version in the grant is
    /// the only version consulted, so a newer catalog version cannot broaden
    /// an already-issued grant.
    async fn external_bindings_for_scope(
        &self,
        grants: &[auth::pat::McpConnectionGrant],
    ) -> Result<Vec<PinnedBinding>, McpError> {
        let mut out = Vec::new();
        let mut names = std::collections::HashSet::new();
        for grant in grants {
            let row: Option<(Uuid, Uuid, String, serde_json::Value, serde_json::Value)> = sqlx::query_as(
                "SELECT e.id, e.org_id, e.slug, current.body, pinned.body
                   FROM catalog_entity e
                   JOIN catalog_entity_version current ON current.entity_id = e.id AND current.version = e.current_version
                   JOIN catalog_entity_version pinned ON pinned.entity_id = e.id AND pinned.version = $2
                  WHERE e.id = $1 AND e.kind = 'mcp_connection'",
            )
            .bind(grant.connection_id)
            .bind(grant.version)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to load granted MCP connection: {error}"), None))?;
            let Some((connection_id, org_id, slug, live_body, pinned_body)) = row else {
                return Err(McpError::invalid_request(
                    format!(
                        "external MCP grant names connection {} version {}, which is unavailable",
                        grant.connection_id, grant.version
                    ),
                    None,
                ));
            };
            if live_body
                .get("deleted")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                return Err(McpError::invalid_request(
                    format!("external MCP connection {slug} has been revoked"),
                    None,
                ));
            }
            let endpoint = pinned_body
                .get("endpoint")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    McpError::invalid_request("granted MCP connection has no endpoint", None)
                })?
                .to_owned();
            let secret_ref = pinned_body
                .get("secret_ref")
                .filter(|value| !value.is_null())
                .cloned();
            for tool_name in &grant.tools {
                let Some((effect, schema, description)) = find_permission(&pinned_body, tool_name) else {
                    return Err(McpError::invalid_request(
                        format!(
                            "tool {tool_name} is not permitted by granted connection {slug} version {}",
                            grant.version
                        ),
                        None,
                    ));
                };
                let live_permission = find_permission(&live_body, tool_name);
                if live_permission
                    .as_ref()
                    .is_none_or(|(live_effect, live_schema, _)| {
                        live_effect != &effect || live_schema != &schema
                    })
                {
                    tracing::warn!(event="external_mcp_policy_denied", connection=%slug, connection_version=grant.version, tool=%tool_name, verdict="live_policy_or_schema_changed");
                    continue;
                }
                if !names.insert((slug.clone(), tool_name.clone())) {
                    return Err(McpError::invalid_request(
                        format!("external MCP grant names connection {slug} tool {tool_name} twice"),
                        None,
                    ));
                }
                out.push(PinnedBinding {
                    org_id,
                    alias: slug.clone(),
                    connection_id,
                    connection_slug: slug.clone(),
                    version: grant.version,
                    endpoint: endpoint.clone(),
                    secret_ref: secret_ref.clone(),
                    tool_name: tool_name.clone(),
                    effect,
                    schema,
                    description,
                });
            }
        }
        Ok(out)
    }

    /// The one resolution point both `tools/list` and `tools/call` go
    /// through, so a tool that is offered is exactly a tool that can be
    /// called. A Run reads its pin from the profile version it started on; a
    /// caller without a Run reads it from the token's own grant scope.
    async fn external_bindings_for_claims(
        &self,
        claims: &auth::Claims,
    ) -> Result<Vec<PinnedBinding>, McpError> {
        let Some(run_id) = claims.agent_scope.agent_run_id else {
            return match claims.agent_scope.mcp_connections.as_deref() {
                None => {
                    tracing::debug!(event="external_mcp_scope", subject=%claims.subject, verdict="no_grant");
                    Ok(Vec::new())
                }
                Some([]) => {
                    tracing::warn!(event="external_mcp_scope", subject=%claims.subject, verdict="empty_grant");
                    Ok(Vec::new())
                }
                Some(grants) => self.external_bindings_for_scope(grants).await,
            };
        };
        let run = self
            .agent_runs
            .get(run_id)
            .await
            .map_err(Self::map_agent_run_error)?;
        if run.subject != claims.subject
            || claims
                .agent_scope
                .repo_ids
                .as_ref()
                .is_some_and(|repos| !repos.contains(&run.repo_id))
        {
            return Err(McpError::invalid_request(
                "the Agent Run grant does not own this run and repository",
                None,
            ));
        }
        self.external_bindings_for_run(run_id).await
    }

    async fn list_external_tools(
        &self,
        context: &RequestContext<rmcp::RoleServer>,
    ) -> Result<Vec<Tool>, McpError> {
        let Some(parts) = context.extensions.get::<http::request::Parts>().cloned() else {
            return Ok(Vec::new());
        };
        let claims = match self.authenticate(&parts).await {
            Ok(claims) => claims,
            Err(_) => return Ok(Vec::new()),
        };
        self.external_bindings_for_claims(&claims)
            .await?
            .into_iter()
            .map(|binding| {
                let name = external_tool_name(&binding.alias, &binding.tool_name);
                serde_json::from_value(serde_json::json!({
                    "name": name,
                    "description": binding.description,
                    "inputSchema": binding.schema
                }))
                .map_err(|error| {
                    McpError::internal_error(
                        format!("invalid pinned external MCP tool schema: {error}"),
                        None,
                    )
                })
            })
            .collect()
    }

    async fn call_external_tool(
        &self,
        name: &str,
        arguments: Option<rmcp::model::JsonObject>,
        context: &RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, McpError> {
        let parts = context
            .extensions
            .get::<http::request::Parts>()
            .cloned()
            .ok_or_else(|| McpError::invalid_request("missing authenticated MCP request", None))?;
        let claims = self.authenticate(&parts).await?;
        let bindings = self.external_bindings_for_claims(&claims).await?;
        let binding = bindings
            .into_iter()
            .find(|binding| external_tool_name(&binding.alias, &binding.tool_name) == name)
            .ok_or_else(|| {
                let reason = if claims.agent_scope.agent_run_id.is_some() {
                    "external MCP tool is not pinned for this Agent Run"
                } else {
                    "external MCP tool is not granted by this token's scope"
                };
                McpError::invalid_request(reason, None)
            })?;
        let args = serde_json::Value::Object(arguments.unwrap_or_default());
        validate_schema_value(&args, &binding.schema, "$").map_err(|error| {
            McpError::invalid_request(
                format!("external MCP arguments do not match the pinned schema: {error}"),
                None,
            )
        })?;
        let secret = if let Some(reference) = &binding.secret_ref {
            Some(
                self.external_mcp_secret_resolver
                    .as_ref()
                    .ok_or_else(|| {
                        McpError::internal_error(
                            "external MCP secret resolver is unavailable",
                            None,
                        )
                    })?
                    .resolve(binding.org_id, reference)
                    .await
                    .map_err(|_| {
                        McpError::internal_error(
                            "external MCP credential could not be resolved",
                            None,
                        )
                    })?
                    .ok_or_else(|| {
                        McpError::invalid_request("external MCP credential has been revoked", None)
                    })?,
            )
        } else {
            None
        };

        let started = Instant::now();
        let response = upstream_call(
            &binding.endpoint,
            secret.as_deref(),
            &binding.tool_name,
            args.clone(),
        )
        .await;
        let latency_ms = started.elapsed().as_millis() as u64;
        match response {
            Ok(result) => {
                let evidence = bounded_masked_evidence(&result, secret.as_deref());
                tracing::info!(event="external_mcp_proxy_call", run_id=?claims.agent_scope.agent_run_id, subject=%claims.subject, connection_id=%binding.connection_id, connection=%binding.connection_slug, connection_version=binding.version, tool=%binding.tool_name, effect=%binding.effect, verdict="allowed", latency_ms, evidence=%evidence);
                let result: CallToolResult = serde_json::from_value(result).map_err(|_| {
                    McpError::internal_error("upstream MCP result has an invalid shape", None)
                })?;
                Ok(result.into())
            }
            Err(error) => {
                let unknown = binding.effect == "write";
                tracing::warn!(event="external_mcp_proxy_call", run_id=?claims.agent_scope.agent_run_id, subject=%claims.subject, connection_id=%binding.connection_id, connection=%binding.connection_slug, connection_version=binding.version, tool=%binding.tool_name, effect=%binding.effect, verdict=if unknown { "outcome_unknown" } else { "upstream_failed" }, latency_ms);
                let message = if unknown {
                    format!(
                        "external_side_effect_unknown: {error}; reconcile with the upstream system before retrying"
                    )
                } else {
                    format!("external MCP call failed: {error}")
                };
                Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(message)]).into())
            }
        }
    }
}

fn external_tool_name(alias: &str, tool: &str) -> String {
    format!("external__{alias}__{tool}")
}

fn bounded_masked_evidence(value: &serde_json::Value, secret: Option<&str>) -> String {
    fn redact(value: &mut serde_json::Value, secret: Option<&str>) {
        match value {
            serde_json::Value::Object(object) => {
                for (key, value) in object {
                    let key = key.to_ascii_lowercase();
                    if [
                        "secret",
                        "token",
                        "password",
                        "authorization",
                        "credential",
                        "api_key",
                        "apikey",
                    ]
                    .iter()
                    .any(|sensitive| key.contains(sensitive))
                    {
                        *value = serde_json::Value::String("[redacted]".into());
                    } else {
                        redact(value, secret);
                    }
                }
            }
            serde_json::Value::Array(values) => {
                values.iter_mut().for_each(|value| redact(value, secret))
            }
            serde_json::Value::String(text) => {
                if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
                    *text = text.replace(secret, "[redacted]");
                }
                if let Some(index) = text.to_ascii_lowercase().find("bearer ") {
                    let end = text[index..]
                        .find(char::is_whitespace)
                        .map(|offset| index + offset)
                        .unwrap_or(text.len());
                    text.replace_range(index..end, "Bearer [redacted]");
                }
            }
            _ => {}
        }
    }

    let mut masked = value.clone();
    redact(&mut masked, secret);
    let serialized = serde_json::to_string(&masked).unwrap_or_else(|_| "[unavailable]".into());
    let mut bounded = serialized.chars().take(512).collect::<String>();
    if serialized.chars().count() > 512 {
        bounded.push('…');
    }
    bounded
}

fn find_permission(
    body: &serde_json::Value,
    name: &str,
) -> Option<(String, serde_json::Value, String)> {
    let permission = body
        .get("allowed_tools")?
        .as_array()?
        .iter()
        .find(|item| item.get("name").and_then(serde_json::Value::as_str) == Some(name))?;
    let effect = permission.get("effect")?.as_str()?.to_owned();
    let discovered = body
        .get("discovered_tools")?
        .as_array()?
        .iter()
        .find(|item| item.get("name").and_then(serde_json::Value::as_str) == Some(name))?;
    let schema = discovered
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"type":"object"}));
    if !schema.is_object() {
        return None;
    }
    let description = discovered
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("External MCP tool")
        .to_owned();
    Some((effect, schema, description))
}

fn validate_schema_value(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    if schema.as_bool() == Some(true) {
        return Ok(());
    }
    if schema.as_bool() == Some(false) {
        return Err(format!("value is rejected by the pinned schema at {path}"));
    }
    let object_schema = schema
        .as_object()
        .ok_or_else(|| format!("schema must be an object at {path}"))?;
    const SUPPORTED: &[&str] = &[
        "$schema",
        "$comment",
        "title",
        "description",
        "default",
        "examples",
        "deprecated",
        "readOnly",
        "writeOnly",
        "format",
        "type",
        "enum",
        "const",
        "required",
        "properties",
        "additionalProperties",
        "items",
        "minLength",
        "maxLength",
        "pattern",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "minItems",
        "maxItems",
        "uniqueItems",
        "minProperties",
        "maxProperties",
        "allOf",
        "anyOf",
        "oneOf",
    ];
    for keyword in object_schema.keys() {
        if !SUPPORTED.contains(&keyword.as_str()) && !keyword.starts_with("x-") {
            return Err(format!("unsupported schema keyword {keyword:?} at {path}"));
        }
    }
    if let Some(kind) = object_schema.get("type") {
        let matches_type = |kind: &str| match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            other => {
                let _ = other;
                false
            }
        };
        let valid = if let Some(kind) = kind.as_str() {
            if !matches!(
                kind,
                "object" | "array" | "string" | "integer" | "number" | "boolean" | "null"
            ) {
                return Err(format!("unsupported schema type {kind:?} at {path}"));
            }
            matches_type(kind)
        } else if let Some(kinds) = kind.as_array() {
            kinds.iter().try_fold(false, |matched, item| {
                let name = item
                    .as_str()
                    .ok_or_else(|| format!("schema types must be strings at {path}"))?;
                if !matches!(
                    name,
                    "object" | "array" | "string" | "integer" | "number" | "boolean" | "null"
                ) {
                    return Err(format!("unsupported schema type {name:?} at {path}"));
                }
                Ok(matched || matches_type(name))
            })?
        } else {
            return Err(format!("schema type must be a string or array at {path}"));
        };
        if !valid {
            return Err(format!("value has the wrong type at {path}"));
        }
    }
    if let Some(options) = schema.get("enum").and_then(serde_json::Value::as_array)
        && !options.contains(value)
    {
        return Err(format!("value is outside enum at {path}"));
    }
    if schema
        .get("const")
        .is_some_and(|expected| expected != value)
    {
        return Err(format!("value differs from const at {path}"));
    }
    if let Some(string) = value.as_str() {
        let length = string.chars().count();
        if schema
            .get("minLength")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|min| length < min as usize)
        {
            return Err(format!("string is too short at {path}"));
        }
        if schema
            .get("maxLength")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|max| length > max as usize)
        {
            return Err(format!("string is too long at {path}"));
        }
        if let Some(pattern) = schema.get("pattern").and_then(serde_json::Value::as_str) {
            let regex = regex::Regex::new(pattern)
                .map_err(|_| format!("invalid pinned pattern at {path}"))?;
            if !regex.is_match(string) {
                return Err(format!("string does not match pattern at {path}"));
            }
        }
    }
    if let Some(number) = value.as_f64() {
        for (keyword, predicate) in [
            ("minimum", 0),
            ("maximum", 1),
            ("exclusiveMinimum", 2),
            ("exclusiveMaximum", 3),
        ] {
            if let Some(bound) = schema.get(keyword).and_then(serde_json::Value::as_f64) {
                let valid = match predicate {
                    0 => number >= bound,
                    1 => number <= bound,
                    2 => number > bound,
                    _ => number < bound,
                };
                if !valid {
                    return Err(format!("number violates {keyword} at {path}"));
                }
            }
        }
        if let Some(divisor) = schema.get("multipleOf").and_then(serde_json::Value::as_f64)
            && (divisor <= 0.0 || ((number / divisor) - (number / divisor).round()).abs() > 1e-9)
        {
            return Err(format!("number violates multipleOf at {path}"));
        }
    }
    if let Some(object) = value.as_object() {
        if schema
            .get("minProperties")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|min| object.len() < min as usize)
        {
            return Err(format!("object has too few properties at {path}"));
        }
        if schema
            .get("maxProperties")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|max| object.len() > max as usize)
        {
            return Err(format!("object has too many properties at {path}"));
        }
        if let Some(required) = schema.get("required").and_then(serde_json::Value::as_array) {
            for key in required.iter().filter_map(serde_json::Value::as_str) {
                if !object.contains_key(key) {
                    return Err(format!("missing required field {path}.{key}"));
                }
            }
        }
        let properties = schema
            .get("properties")
            .and_then(serde_json::Value::as_object);
        for (key, child) in object {
            if let Some(child_schema) = properties.and_then(|properties| properties.get(key)) {
                validate_schema_value(child, child_schema, &format!("{path}.{key}"))?;
            } else if let Some(additional) = schema.get("additionalProperties") {
                if additional == &serde_json::Value::Bool(false) {
                    return Err(format!("unexpected field {path}.{key}"));
                }
                validate_schema_value(child, additional, &format!("{path}.{key}"))?;
            }
        }
    }
    if let Some(items) = value.as_array() {
        if schema
            .get("minItems")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|min| items.len() < min as usize)
        {
            return Err(format!("array has too few items at {path}"));
        }
        if schema
            .get("maxItems")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|max| items.len() > max as usize)
        {
            return Err(format!("array has too many items at {path}"));
        }
        if schema.get("uniqueItems") == Some(&serde_json::Value::Bool(true)) {
            for (index, item) in items.iter().enumerate() {
                if items[..index].contains(item) {
                    return Err(format!("array items are not unique at {path}"));
                }
            }
        }
        if let Some(item_schema) = schema.get("items") {
            for (index, item) in items.iter().enumerate() {
                validate_schema_value(item, item_schema, &format!("{path}[{index}]"))?;
            }
        }
    }
    for keyword in ["allOf", "anyOf", "oneOf"] {
        if let Some(schemas) = schema.get(keyword).and_then(serde_json::Value::as_array) {
            let matches = schemas
                .iter()
                .filter(|candidate| validate_schema_value(value, candidate, path).is_ok())
                .count();
            let valid = match keyword {
                "allOf" => matches == schemas.len(),
                "anyOf" => matches > 0,
                _ => matches == 1,
            };
            if !valid {
                return Err(format!("value violates {keyword} at {path}"));
            }
        }
    }
    Ok(())
}

async fn upstream_call(
    endpoint: &str,
    secret: Option<&str>,
    tool: &str,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|_| "proxy client unavailable".to_owned())?;
    let (initialized, session_id, _) = post_rpc(&client, endpoint, secret, None, None, serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"enterprise-git-platform-proxy","version":"1"}}})).await?;
    let protocol = initialized
        .get("result")
        .and_then(|result| result.get("protocolVersion"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "upstream MCP initialize response omitted protocolVersion".to_owned())?;
    let notification = serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    post_rpc(
        &client,
        endpoint,
        secret,
        session_id.as_deref(),
        Some(protocol),
        notification,
    )
    .await?;
    let request = serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":arguments}});
    let (response, _, _) = post_rpc(
        &client,
        endpoint,
        secret,
        session_id.as_deref(),
        Some(protocol),
        request,
    )
    .await?;
    response
        .get("result")
        .cloned()
        .ok_or_else(|| "upstream MCP tools/call returned no result".to_owned())
}

async fn post_rpc(
    client: &reqwest::Client,
    endpoint: &str,
    secret: Option<&str>,
    session: Option<&str>,
    protocol: Option<&str>,
    body: serde_json::Value,
) -> Result<(serde_json::Value, Option<String>, u16), String> {
    let mut request = client
        .post(endpoint)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&body);
    if let Some(secret) = secret {
        request = request.bearer_auth(secret);
    }
    if let Some(session) = session {
        request = request.header("Mcp-Session-Id", session);
    }
    if let Some(protocol) = protocol {
        request = request.header("Mcp-Protocol-Version", protocol);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "upstream MCP transport failed; no automatic retry was made".to_owned())?;
    let status = response.status();
    let session_id = response
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let text = response
        .text()
        .await
        .map_err(|_| "upstream MCP response could not be read".to_owned())?;
    if !status.is_success() {
        return Err(format!("upstream MCP returned HTTP {}", status.as_u16()));
    }
    if body.get("id").is_none() {
        return Ok((serde_json::Value::Null, session_id, status.as_u16()));
    }
    let payload = text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap_or(&text);
    let value = serde_json::from_str(payload)
        .map_err(|_| "upstream MCP returned an invalid JSON response".to_owned())?;
    Ok((value, session_id, status.as_u16()))
}

#[rmcp::tool_handler(
    instructions = "Before doing any work in a repository here, call get_working_agreement(repo_id). One call returns that repository's own rules for agents, its project context, and the order to work in. Every repository declares its own agreement -- there is no platform-wide default, and a repository that declares none says so explicitly instead of returning one. Pass artifact_type (proposal, specs, tasks, ...) to get the rule for whatever you are about to write. Note: a repository write made with an agent token (proposing a file change, opening a merge request) is rejected unless it is attributed to an Agent Run and an adopted task; the working agreement's order explains how to establish that. You do not need a human to tell you this sequence."
)]
impl ServerHandler for AgentGateway {
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let mut tools = Self::tool_router().list_all();
        tools.extend(self.list_external_tools(&context).await?);
        let mut result = ListToolsResult::with_all_items(tools);
        // The protocol revision 2026-07-28 requires list results to carry cache
        // hints. `with_all_items` leaves them unset, and this hand-written
        // override replaces the `#[tool_handler]`-generated method that would
        // otherwise fill them in. The list includes run-pinned external tools,
        // so it must not be shared across authorization contexts.
        if context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28)
        {
            result.ttl_ms = Some(0);
            result.cache_scope = Some(CacheScope::Private);
        }
        Ok(result)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, McpError> {
        if request.name.starts_with("external__") {
            return self
                .call_external_tool(&request.name, request.arguments, &context)
                .await;
        }
        let tool_context =
            rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        Self::tool_router().call(tool_context).await
    }
}

#[cfg(test)]
mod tests {
    use super::{bounded_masked_evidence, validate_schema_value};
    use serde_json::json;

    #[test]
    fn external_tool_arguments_enforce_pinned_constraints_and_fail_closed() {
        let schema = json!({
            "type":"object",
            "required":["note"],
            "properties":{"note":{"type":"string","maxLength":8,"pattern":"^[a-z]+$"}},
            "additionalProperties":false
        });
        assert!(validate_schema_value(&json!({"note":"hello"}), &schema, "$").is_ok());
        assert!(validate_schema_value(&json!({"note":"toolongvalue"}), &schema, "$").is_err());
        assert!(validate_schema_value(&json!({"note":"HELLO"}), &schema, "$").is_err());
        assert!(
            validate_schema_value(&json!({"note":"hello","extra":true}), &schema, "$").is_err()
        );
        assert!(
            validate_schema_value(
                &json!({"note":"hello"}),
                &json!({"type":"object","minProperties":2}),
                "$"
            )
            .is_err()
        );
    }

    #[test]
    fn external_tool_evidence_is_bounded_and_masks_credentials() {
        let evidence = bounded_masked_evidence(
            &json!({
                "authorization":"Bearer hidden-token",
                "content":[{"type":"text","text":"result hidden-token"}],
                "api_key":"hidden-token"
            }),
            Some("hidden-token"),
        );
        assert!(!evidence.contains("hidden-token"));
        assert!(evidence.contains("[redacted]"));
        let long = bounded_masked_evidence(&json!({"text":"x".repeat(1024)}), None);
        assert!(long.chars().count() <= 513);
    }
}
