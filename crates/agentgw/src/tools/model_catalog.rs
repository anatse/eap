use crate::*;
use metadata::ModelCatalogRepository as _;

impl AgentGateway {
    pub(crate) async fn list_provider_models_impl(
        &self,
        params: ListProviderModelsParams,
        parts: http::request::Parts,
    ) -> Result<Json<ListProviderModelsOutput>, McpError> {
        let (claims, _) = self.authenticate_with_kind(&parts).await?;
        self.check_tool_allowed(&claims, "list_provider_models")?;
        let organization_id = OrgId::new(params.organization_id);
        self.authorizer.enforce(&claims, Resource::Organization(organization_id), Action::Admin).await
            .map_err(|_| McpError::invalid_request("not authorized to administer this organization", None))?;
        let service = self.model_catalog_write_service.as_ref()
            .ok_or_else(|| McpError::internal_error("model catalog service is unavailable", None))?;
        let models = service.list_provider_models(organization_id.as_uuid(), &params.provider_slug).await
            .map_err(|error| McpError::invalid_request(error.message(), None))?;
        Ok(Json(ListProviderModelsOutput { models }))
    }

    pub(crate) async fn list_model_catalog_impl(
        &self,
        params: ListModelCatalogParams,
        parts: http::request::Parts,
    ) -> Result<Json<ListModelCatalogOutput>, McpError> {
        let (claims, _) = self.authenticate_with_kind(&parts).await?;
        self.check_tool_allowed(&claims, "list_model_catalog")?;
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
        let entities = if params.include_deleted {
            catalog
                .list_with_deleted(Some(organization_id.as_uuid()), None)
                .await
        } else {
            catalog.list(Some(organization_id.as_uuid()), None).await
        }
        .map_err(|error| {
            McpError::internal_error(
                format!("failed to load organization model catalog: {error}"),
                None,
            )
        })?;

        let entities = entities
            .into_iter()
            .map(|mut entity| {
                model_catalog_service::project_catalog_entity_for_agent(&mut entity);
                ModelCatalogEntityOutput {
                    id: entity.id,
                    org_id: entity.org_id,
                    kind: entity.kind.as_str().to_owned(),
                    slug: entity.slug,
                    version: entity.version,
                    body: entity.body,
                    created_by: entity.created_by,
                    changed_by: entity.changed_by,
                    changed_at: entity.changed_at,
                }
            })
            .collect();

        Ok(Json(ListModelCatalogOutput {
            organization_id: organization_id.as_uuid(),
            entities,
        }))
    }
}
