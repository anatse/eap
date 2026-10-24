use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListAgentProfilesParams {
    pub organization_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentProfileRuntimeSummary {
    pub role: Option<String>,
    pub deployment: Option<String>,
    pub profile_version: Option<i64>,
    pub enabled: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentProfileAssignmentSummary {
    pub scope_kind: Option<String>,
    pub scope_id: Option<String>,
    pub effect: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentProfileSummary {
    pub id: String,
    pub version: i32,
    pub display_name: Option<String>,
    pub purpose: Option<String>,
    pub declared_ready: bool,
    pub image: Option<String>,
    pub isolation: Option<String>,
    pub capabilities: Vec<String>,
    pub runtimes: Vec<AgentProfileRuntimeSummary>,
    pub assignments: Vec<AgentProfileAssignmentSummary>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListAgentProfilesOutput {
    pub organization_id: Uuid,
    pub profiles: Vec<AgentProfileSummary>,
}
