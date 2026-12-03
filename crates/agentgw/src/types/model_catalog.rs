use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListModelCatalogParams {
    pub organization_id: Uuid,
    #[serde(default)]
    pub include_deleted: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ModelCatalogEntityOutput {
    pub id: Uuid,
    pub org_id: Uuid,
    pub kind: String,
    pub slug: String,
    pub version: i32,
    pub body: serde_json::Value,
    pub created_by: String,
    pub changed_by: String,
    pub changed_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListModelCatalogOutput {
    pub organization_id: Uuid,
    pub entities: Vec<ModelCatalogEntityOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListProviderModelsParams {
    pub organization_id: Uuid,
    pub provider_slug: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListProviderModelsOutput {
    pub models: Vec<String>,
}

/// A `serde_json::Value` is declared as the bare schema `true`; an MCP client then sends the body as a
/// JSON string. The body of a catalog entity is always an object.
fn entity_body_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "object"})
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateModelCatalogEntityParams {
    pub organization_id: Uuid,
    pub kind: String,
    pub slug: String,
    #[schemars(schema_with = "entity_body_schema")]
    pub body: serde_json::Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateModelCatalogEntityParams {
    pub id: Uuid,
    pub expected_version: i32,
    #[schemars(schema_with = "entity_body_schema")]
    pub body: serde_json::Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyModelDeploymentParams {
    pub id: Uuid,
}
