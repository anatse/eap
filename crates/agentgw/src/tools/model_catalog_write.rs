use crate::*;
use metadata::ModelCatalogRepository as _;

impl AgentGateway {
    pub(crate) async fn create_model_catalog_entity_impl(
        &self,
        params: CreateModelCatalogEntityParams,
        parts: http::request::Parts,
    ) -> Result<Json<ModelCatalogEntityOutput>, McpError> {
        let (claims, token_kind) = self.authenticate_with_kind(&parts).await?;
        self.check_tool_allowed(&claims, "create_model_catalog_entity")?;
        let organization_id = OrgId::new(params.organization_id);
        self.authorizer.enforce(&claims, Resource::Organization(organization_id), Action::Admin).await
            .map_err(|_| McpError::invalid_request("not authorized to administer this organization", None))?;
        let kind = metadata::CatalogKind::parse(&params.kind)
            .map_err(|error| McpError::invalid_params(error.to_string(), None))?;
        let service = self.model_catalog_write_service.as_ref()
            .ok_or_else(|| McpError::internal_error("model catalog write service is unavailable", None))?;
        let entity = service.create_catalog_entity(&claims.subject, model_catalog_service::CatalogCreateSpec {
            org_id: organization_id.as_uuid(), kind, slug: params.slug, body: params.body,
            accept_unverified: false, reason: None,
            actor_kind: catalog_actor_kind(token_kind),
        }).await.map_err(catalog_write_error)?;
        Ok(Json(catalog_entity_output(entity)))
    }

    pub(crate) async fn update_model_catalog_entity_impl(
        &self,
        params: UpdateModelCatalogEntityParams,
        parts: http::request::Parts,
    ) -> Result<Json<ModelCatalogEntityOutput>, McpError> {
        let (claims, token_kind) = self.authenticate_with_kind(&parts).await?;
        self.check_tool_allowed(&claims, "update_model_catalog_entity")?;
        let catalog = metadata::PostgresModelCatalogRepository::new(self.db_pool.clone());
        let current = catalog.get(params.id).await.map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        self.authorizer.enforce(&claims, Resource::Organization(OrgId::new(current.org_id)), Action::Admin).await
            .map_err(|_| McpError::invalid_request("not authorized to administer this organization", None))?;
        let service = self.model_catalog_write_service.as_ref()
            .ok_or_else(|| McpError::internal_error("model catalog write service is unavailable", None))?;
        let entity = service.new_catalog_entity_version(&claims.subject, &current, model_catalog_service::CatalogVersionSpec {
            expected_version: params.expected_version, body: params.body, accept_unverified: false, reason: None,
            actor_kind: catalog_actor_kind(token_kind),
        }).await.map_err(catalog_write_error)?;
        Ok(Json(catalog_entity_output(entity)))
    }

    pub(crate) async fn verify_model_deployment_impl(
        &self,
        params: VerifyModelDeploymentParams,
        parts: http::request::Parts,
    ) -> Result<Json<serde_json::Value>, McpError> {
        let (claims, _) = self.authenticate_with_kind(&parts).await?;
        self.check_tool_allowed(&claims, "verify_model_deployment")?;
        let catalog = metadata::PostgresModelCatalogRepository::new(self.db_pool.clone());
        let entity = catalog.get(params.id).await.map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        self.authorizer.enforce(&claims, Resource::Organization(OrgId::new(entity.org_id)), Action::Admin).await
            .map_err(|_| McpError::invalid_request("not authorized to administer this organization", None))?;
        if entity.kind != metadata::CatalogKind::Deployment {
            return Err(McpError::invalid_params("only a deployment can be verified", None));
        }
        let service = self.model_catalog_write_service.as_ref()
            .ok_or_else(|| McpError::internal_error("model catalog write service is unavailable", None))?;
        service.verify_model_deployment(&claims.subject, &entity).await
            .map(Json).map_err(|error| McpError::internal_error(error.to_string(), None))
    }
}

fn catalog_actor_kind(kind: auth::pat::TokenKind) -> model_catalog_service::CatalogActorKind {
    if kind == auth::pat::TokenKind::Agent {
        model_catalog_service::CatalogActorKind::Agent
    } else {
        model_catalog_service::CatalogActorKind::Human
    }
}

fn catalog_write_error(error: common::Error) -> McpError {
    match error {
        common::Error::InvalidInput(message) | common::Error::Unprocessable(message) | common::Error::Conflict(message) | common::Error::NotFound(message) => McpError::invalid_request(message, None),
        common::Error::Forbidden(_) => McpError::invalid_request("not authorized to administer this organization", None),
        _ => McpError::internal_error("model catalog write failed", None),
    }
}

fn catalog_entity_output(entity: metadata::CatalogEntity) -> ModelCatalogEntityOutput {
    let mut entity = entity;
    model_catalog_service::project_catalog_entity_for_agent(&mut entity);
    ModelCatalogEntityOutput {
        id: entity.id, org_id: entity.org_id, kind: entity.kind.as_str().to_owned(), slug: entity.slug,
        version: entity.version, body: entity.body, created_by: entity.created_by,
        changed_by: entity.changed_by, changed_at: entity.changed_at,
    }
}
