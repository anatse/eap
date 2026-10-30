//! The acceptance of a change in a conversation, presented to the MCP tool `submit_conversation_action` through
//! [`agentgw::ConversationAcceptanceService`] (follow-up 3a835703). The facts and the statement are the ones the REST action route uses
//! (`crate::mvp_acceptance`): the tool is a presenter over them, not a second copy.

use crate::state::AppState;
use common::{Error, RepoId};

pub(crate) struct AppStateConversationAcceptance {
    state: AppState,
}

impl AppStateConversationAcceptance {
    pub(crate) fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl agentgw::ConversationAcceptanceService for AppStateConversationAcceptance {
    async fn missing(&self, repo_id: RepoId, target: &agentgw::conversation_acceptance::AcceptanceTarget, request: &agentgw::conversation_acceptance::AcceptanceRequest) -> Result<Vec<String>, Error> {
        let asked = crate::mvp_acceptance::HumanAcceptanceRequest {
            conversation_session_id: Some(request.session_id),
            intent_sha: Some(request.intent_sha.clone()),
            spec_sha: Some(request.spec_sha.clone()),
            commit_sha: target.commit_sha.clone(),
            client_event_id: request.client_event_id.clone(),
        };
        let verdict = crate::mvp_acceptance::evaluate_human_acceptance(&self.state, repo_id, target.repository_change_id, &asked).await?;
        Ok(verdict.missing.iter().map(|item| item.as_str().to_owned()).collect())
    }

    async fn record(&self, repo_id: RepoId, target: &agentgw::conversation_acceptance::AcceptanceTarget, accepted_by: &str) -> Result<(), Error> {
        crate::mvp_acceptance::record_human_accepted_after_event(&self.state, repo_id, target.repository_change_id, &target.commit_sha, accepted_by).await
    }
}
