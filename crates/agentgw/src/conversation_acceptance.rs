//! The acceptance of a change in a conversation, as the MCP tool `submit_conversation_action` sees it.
//!
//! Whether a person may accept a change is decided from facts in the server's database and in git (a merged scope with a real diff, a green
//! check on the exact commit, a Dev deployment that observed it), and the acceptance is a statement in Evidence (REQ-EVK-002). Both live in
//! `apps/server`; this port is how the tool reaches them, so the tool is the same acceptance as the REST action route and not a second,
//! unchecked one (follow-up 3a835703). A gateway without the port refuses an acceptance.

use common::{Error, RepoId};
use uuid::Uuid;

/// What a person accepts: one commit of one change.
#[derive(Debug, Clone)]
pub struct AcceptanceTarget {
    pub repository_change_id: Uuid,
    pub commit_sha: String,
}

/// The conversation version and request an acceptance belongs to.
#[derive(Debug, Clone)]
pub struct AcceptanceRequest {
    pub session_id: Uuid,
    pub intent_sha: String,
    pub spec_sha: String,
    pub client_event_id: String,
}

#[async_trait::async_trait]
pub trait ConversationAcceptanceService: Send + Sync {
    /// The facts still missing for this acceptance, by name; empty means the change may be accepted.
    async fn missing(&self, repo_id: RepoId, target: &AcceptanceTarget, request: &AcceptanceRequest) -> Result<Vec<String>, Error>;

    /// Writes the `human.accepted` statement for `accepted_by` once the acceptance event exists. Writing it again for the same
    /// acceptance changes nothing, which is also how a replay completes an acceptance whose first attempt stopped after the event.
    async fn record(&self, repo_id: RepoId, target: &AcceptanceTarget, accepted_by: &str) -> Result<(), Error>;
}
