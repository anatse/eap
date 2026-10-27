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
