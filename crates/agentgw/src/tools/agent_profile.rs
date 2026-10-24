use crate::*;
use metadata::ModelCatalogRepository as _;

fn project_profiles(entities: &[metadata::CatalogEntity]) -> Vec<AgentProfileSummary> {
    entities
        .iter()
        .filter(|entity| entity.kind == metadata::CatalogKind::Profile)
        .map(|profile| {
            let body = &profile.body;
            let runtimes = entities
                .iter()
                .filter(|entity| {
                    entity.kind == metadata::CatalogKind::Runtime
                        && entity.body["profile_id"].as_str() == Some(profile.slug.as_str())
                })
                .map(|runtime| AgentProfileRuntimeSummary {
                    role: runtime.body["role"].as_str().map(str::to_owned),
                    deployment: runtime.body["deployment"].as_str().map(str::to_owned),
                    profile_version: runtime.body["profile_version"].as_i64(),
                    enabled: runtime.body["enabled"].as_bool().unwrap_or(false),
                })
                .collect();
            let assignments = entities
                .iter()
                .filter(|entity| {
                    entity.kind == metadata::CatalogKind::Assignment
                        && entity.body["profile_id"].as_str() == Some(profile.slug.as_str())
                })
                .map(|assignment| AgentProfileAssignmentSummary {
                    scope_kind: assignment.body["scope"]["kind"].as_str().map(str::to_owned),
                    scope_id: assignment.body["scope"]["id"].as_str().map(str::to_owned),
                    effect: assignment.body["effect"].as_str().map(str::to_owned),
                    enabled: assignment.body["enabled"].as_bool().unwrap_or(false),
                })
                .collect();
            AgentProfileSummary {
                id: profile.slug.clone(),
                version: profile.version,
                display_name: body["display_name"].as_str().map(str::to_owned),
                purpose: body["purpose"].as_str().map(str::to_owned),
                declared_ready: body["ready"].as_bool().unwrap_or(false),
                image: body["image"].as_str().map(str::to_owned),
                isolation: body["isolation"].as_str().map(str::to_owned),
                capabilities: body["capabilities"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                runtimes,
                assignments,
            }
        })
        .collect()
}

impl AgentGateway {
    pub(crate) async fn list_agent_profiles_impl(
        &self,
        params: ListAgentProfilesParams,
        parts: http::request::Parts,
    ) -> Result<Json<ListAgentProfilesOutput>, McpError> {
        let (claims, _) = self.authenticate_with_kind(&parts).await?;
        self.check_tool_allowed(&claims, "list_agent_profiles")?;
        let organization_id = OrgId::new(params.organization_id);
        self.authorizer
            .enforce(
                &claims,
                Resource::Organization(organization_id),
                Action::Admin,
            )
            .await
            .map_err(|_| {
                McpError::invalid_request("not authorized to administer this organization", None)
            })?;

        let catalog = metadata::PostgresModelCatalogRepository::new(self.db_pool.clone());
        let entities = catalog
            .list(Some(organization_id.as_uuid()), None)
            .await
            .map_err(|error| {
                McpError::internal_error(
                    format!("failed to load organization agent profiles: {error}"),
                    None,
                )
            })?;

        let profiles = project_profiles(&entities);

        Ok(Json(ListAgentProfilesOutput {
            organization_id: organization_id.as_uuid(),
            profiles,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    #[test]
    fn profile_catalog_projects_dispatch_metadata_without_secret_fields() {
        let org_id = Uuid::new_v4();
        let entity = |kind, slug: &str, body| metadata::CatalogEntity {
            id: Uuid::new_v4(),
            org_id,
            kind,
            slug: slug.to_owned(),
            version: 15,
            body,
            created_by: "admin".to_owned(),
            changed_by: "admin".to_owned(),
            changed_at: Utc::now(),
        };
        let entities = vec![
            entity(
                metadata::CatalogKind::Profile,
                "coding-propose",
                json!({
                    "display_name": "Propose", "purpose": "proposal", "ready": true,
                    "image": "worker:sha256:abc", "isolation": "standard",
                    "capabilities": ["propose"], "allowed_tools": ["submit_proposal"],
                    "secret_ref": {"name": "provider-key"}, "api_key": "must-not-be-returned"
                }),
            ),
            entity(
                metadata::CatalogKind::Runtime,
                "propose-runtime",
                json!({
                    "profile_id": "coding-propose", "profile_version": 15, "role": "propose",
                    "deployment": "deepseek-v4-flash", "enabled": true
                }),
            ),
            entity(
                metadata::CatalogKind::Assignment,
                "org-assignment",
                json!({
                    "profile_id": "coding-propose", "scope": {"kind": "organization", "id": org_id},
                    "effect": "allow", "enabled": true
                }),
            ),
        ];

        let projected = project_profiles(&entities);
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].id, "coding-propose");
        assert_eq!(
            projected[0].runtimes[0].deployment.as_deref(),
            Some("deepseek-v4-flash")
        );
        assert_eq!(projected[0].assignments[0].effect.as_deref(), Some("allow"));
        let serialized = serde_json::to_string(&projected).expect("profile summary serializes");
        assert!(!serialized.contains("secret_ref"));
        assert!(!serialized.contains("provider-key"));
        assert!(!serialized.contains("api_key"));
        assert!(!serialized.contains("must-not-be-returned"));
    }
}
