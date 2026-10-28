//! The body of the tool that reads Evidence. The rule for what a statement proves is `metadata::evidence::satisfies`; this only
//! authorizes and shapes the answer, the way `apps/server::evidence_api` does for REST.

use crate::*;
use metadata::evidence::{self, EvidenceFilter};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

impl AgentGateway {
    pub(crate) async fn list_evidence_impl(&self, params: ListEvidenceParams, parts: http::request::Parts) -> Result<Json<ListEvidenceOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_evidence", path: None, resource_ref: "" }).await?;
        if params.sha.as_deref().is_some_and(|sha| sha.is_empty() || sha.len() > 255) {
            return Err(McpError::invalid_params("sha must contain 1 to 255 characters", None));
        }
        let filter = EvidenceFilter {
            sha: params.sha,
            repository_change_id: params.repository_change_id,
            predicate_type: params.predicate_type,
            limit: params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
        };
        let rows = evidence::list(&self.db_pool, repo_id, &filter).await.map_err(|e| McpError::internal_error(format!("failed to list evidence: {e}"), None))?;
        let evidence = rows
            .into_iter()
            .map(|row| {
                let satisfies = evidence::satisfies(&row).iter().map(|satisfied| serde_json::to_value(satisfied).unwrap_or(serde_json::Value::Null)).collect();
                EvidenceItem {
                    id: row.id,
                    digest: row.digest,
                    subject_kind: row.subject_kind,
                    subject_ref: row.subject_ref,
                    predicate_type: row.predicate_type,
                    predicate: row.predicate,
                    produced_by_kind: row.produced_by_kind,
                    produced_by_id: row.produced_by_id,
                    repository_change_id: row.repository_change_id,
                    agent_task_id: row.agent_task_id,
                    produced_at: row.produced_at,
                    satisfies,
                }
            })
            .collect();
        Ok(Json(ListEvidenceOutput { evidence }))
    }
}
