//! The readiness of a set of merge requests (`multi-repo-orchestration` 1.2, REQ-MRO-002; before it REQ-AGENT-SDD-019).
//!
//! One function for both kinds of set: the one a coordinated workspace opened and the one read from the trace of a change's tasks. The caller
//! gathers the facts of each member (its merge request, the status of the merge request, the verdict of the Merge Gate on an open one) and this
//! function says what the set is. Nothing here is stored, and no stored status is consulted: a merge request merged outside the platform's own
//! set operation shows up on the next read.

use common::{Error, Result};
use serde::Serialize;
use uuid::Uuid;

use crate::store::SpecStore;

/// What the Merge Gate said about an open merge request, or why it could not be asked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateVerdict {
    pub allowed: bool,
    pub reasons: Vec<String>,
}

/// One member of a set: a repository and the merge request that stands for it. A repository without a merge request has `merge_request_id: None`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetMember {
    pub repo_id: Uuid,
    pub merge_request_id: Option<Uuid>,
    /// The status of the merge request as `merge_request.status` holds it: `open`, `merged` or `closed`. `None` when it could not be read.
    pub merge_request_status: Option<String>,
    /// A draft merge request cannot be merged, whatever the gate says. Only an open one can be a draft.
    pub is_draft: bool,
    /// Asked only of an open merge request.
    pub gate: Option<GateVerdict>,
}

/// What a merge request closed without merging means for the set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClosedMergeRequest {
    /// The set was opened as a whole (a coordinated workspace): a closed merge request leaves its repository unfinished.
    Blocks,
    /// The set is read from the trace (`multi-repo-orchestration` MRO-D4): a closed merge request is shown, and is neither merged nor blocking.
    Ignored,
}

/// A member that has not merged yet, named with the reasons it has not.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Outstanding {
    pub repo_id: Uuid,
    /// `OPEN` (mergeable, not yet merged), `BLOCKED`, `CLOSED` or `NO_MERGE_REQUEST`.
    pub state: String,
    pub reasons: Vec<String>,
}

/// `MERGED`, `PARTIALLY_MERGED`, `READY` or `BLOCKED`, and every member that has not merged yet. A set that merged in part is never `MERGED`.
pub fn readiness(members: &[SetMember], closed: ClosedMergeRequest) -> (String, Vec<Outstanding>) {
    let mut outstanding = Vec::new();
    let mut merged = 0usize;
    for member in members {
        let repo_id = member.repo_id;
        if member.merge_request_id.is_none() {
            outstanding.push(Outstanding { repo_id, state: "NO_MERGE_REQUEST".into(), reasons: vec!["no merge request has been opened for this repository yet".into()] });
            continue;
        }
        match member.merge_request_status.as_deref() {
            Some("merged") => merged += 1,
            Some("closed") => {
                if closed == ClosedMergeRequest::Blocks {
                    outstanding.push(Outstanding { repo_id, state: "CLOSED".into(), reasons: vec!["this repository's merge request was closed without merging".into()] });
                }
            }
            _ => {
                // An open merge request the gate allows is still listed: "ready to merge" is not "merged", and an unready set must name the
                // repository that is still outstanding, not only the ones that are broken.
                let (state, mut reasons) = match &member.gate {
                    Some(verdict) if verdict.allowed => ("OPEN", vec!["this repository's merge request is open and its merge gate allows it, but it has not been merged yet".to_owned()]),
                    Some(verdict) => ("BLOCKED", verdict.reasons.clone()),
                    None => ("BLOCKED", vec!["this repository's merge request could not be read".to_owned()]),
                };
                // The Merge Gate does not look at the draft flag, and a draft cannot be merged: the set must not read ready, nor start merging, while one is in it.
                let state = if member.is_draft {
                    reasons.retain(|reason| !reason.contains("has not been merged yet"));
                    reasons.push("this repository's merge request is still a draft: mark it ready before the set can merge".to_owned());
                    "BLOCKED"
                } else {
                    state
                };
                outstanding.push(Outstanding { repo_id, state: state.into(), reasons });
            }
        }
    }
    let readiness = if members.is_empty() {
        "BLOCKED"
    } else if outstanding.is_empty() {
        "MERGED"
    } else if merged > 0 {
        // "Some of this set has already landed" is the fact a reader most needs, so it outranks BLOCKED.
        "PARTIALLY_MERGED"
    } else if outstanding.iter().all(|member| member.state == "OPEN") {
        "READY"
    } else {
        "BLOCKED"
    };
    (readiness.to_owned(), outstanding)
}

/// A merge request the tasks of a change left a trace of.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TracedMergeRequest {
    pub id: Uuid,
    /// `merge_request.status`: `open`, `merged` or `closed`.
    pub status: String,
    pub target_branch: String,
}

/// The merge requests of one repository of a change, oldest first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryMergeRequests {
    pub repository_change_id: Uuid,
    pub repo_id: Uuid,
    pub merge_requests: Vec<TracedMergeRequest>,
}

impl SpecStore {
    /// The id of the change `slug` of a System, or `None` when the System has no such change.
    pub async fn change_id(&self, system_id: Uuid, slug: &str) -> Result<Option<Uuid>> {
        sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
            .bind(system_id)
            .bind(slug)
            .fetch_optional(self.pool())
            .await
            .map_err(|e| Error::Other(format!("failed to read the change: {e}")))
    }

    /// The set of a change read from the trace (REQ-MRO-001), repository by repository in the order `scope.yaml` declared (`repo_id` breaks a tie). A
    /// merge request is in the set when an agent opened it under a repository change of this change (`agent_provenance`, action `open_merge_request`)
    /// or a task of that repository change is linked to it. `None`: the System has no such change. Both the REST route and the MCP tool read it here, so
    /// that the two cannot disagree about what the set is.
    pub async fn traced_merge_requests(&self, system_id: Uuid, slug: &str) -> Result<Option<Vec<RepositoryMergeRequests>>> {
        let read = |what: &'static str| move |e: sqlx::Error| Error::Other(format!("failed to read {what}: {e}"));
        let Some(spec_change_id) = self.change_id(system_id, slug).await? else { return Ok(None) };
        let repository_changes: Vec<(Uuid, Uuid)> = sqlx::query_as("SELECT id, repo_id FROM repository_change WHERE spec_change_id = $1 ORDER BY position, repo_id")
            .bind(spec_change_id)
            .fetch_all(self.pool())
            .await
            .map_err(read("the repositories of the change"))?;
        let mut repositories = Vec::with_capacity(repository_changes.len());
        for (repository_change_id, repo_id) in repository_changes {
            let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
                "SELECT mr.id, mr.status, mr.target_branch FROM merge_request mr WHERE mr.id IN ( \
                     SELECT ap.merge_request_id FROM agent_provenance ap WHERE ap.repository_change_id = $1 AND ap.action = 'open_merge_request' AND ap.merge_request_id IS NOT NULL \
                     UNION SELECT t.merge_request_id FROM agent_task t WHERE t.repository_change_id = $1 AND t.merge_request_id IS NOT NULL) \
                 ORDER BY mr.created_at, mr.id",
            )
            .bind(repository_change_id)
            .fetch_all(self.pool())
            .await
            .map_err(read("the merge requests of the change"))?;
            let merge_requests = rows.into_iter().map(|(id, status, target_branch)| TracedMergeRequest { id, status, target_branch }).collect();
            repositories.push(RepositoryMergeRequests { repository_change_id, repo_id, merge_requests });
        }
        Ok(Some(repositories))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(status: Option<&str>, allowed: Option<bool>) -> SetMember {
        SetMember {
            repo_id: Uuid::new_v4(),
            merge_request_id: Some(Uuid::new_v4()),
            merge_request_status: status.map(str::to_owned),
            is_draft: false,
            gate: allowed.map(|allowed| GateVerdict { allowed, reasons: if allowed { Vec::new() } else { vec!["a required check failed".into()] } }),
        }
    }

    fn states(members: &[SetMember], closed: ClosedMergeRequest) -> (String, Vec<String>) {
        let (readiness, outstanding) = readiness(members, closed);
        (readiness, outstanding.into_iter().map(|entry| entry.state).collect())
    }

    #[test]
    fn a_draft_merge_request_the_gate_allows_still_blocks_the_set_and_says_why() {
        let draft = SetMember { is_draft: true, ..member(Some("open"), Some(true)) };
        let members = [member(Some("open"), Some(true)), draft];
        let (readiness, outstanding) = readiness(&members, ClosedMergeRequest::Ignored);
        assert_eq!(readiness, "BLOCKED");
        assert_eq!(outstanding[1].state, "BLOCKED");
        assert!(outstanding[1].reasons.iter().any(|reason| reason.contains("draft")), "{:?}", outstanding[1].reasons);
        assert_eq!(outstanding[0].state, "OPEN", "the member that is not a draft stays open");
    }

    #[test]
    fn a_draft_the_gate_also_refuses_keeps_the_gate_reason_beside_the_draft_one() {
        let draft = SetMember { is_draft: true, ..member(Some("open"), Some(false)) };
        let (_, outstanding) = readiness(&[draft], ClosedMergeRequest::Blocks);
        assert!(outstanding[0].reasons.iter().any(|reason| reason == "a required check failed"), "{:?}", outstanding[0].reasons);
        assert!(outstanding[0].reasons.iter().any(|reason| reason.contains("draft")), "{:?}", outstanding[0].reasons);
    }

    #[test]
    fn a_merged_member_is_not_held_by_a_stale_draft_flag() {
        let merged = SetMember { is_draft: true, ..member(Some("merged"), None) };
        assert_eq!(states(&[merged], ClosedMergeRequest::Blocks).0, "MERGED");
    }

    #[test]
    fn a_set_with_every_merge_request_open_and_allowed_is_ready_and_lists_each_as_open() {
        let members = [member(Some("open"), Some(true)), member(Some("open"), Some(true))];
        assert_eq!(states(&members, ClosedMergeRequest::Blocks), ("READY".into(), vec!["OPEN".into(), "OPEN".into()]));
    }

    #[test]
    fn one_blocked_merge_request_blocks_the_set_and_keeps_the_gates_reasons() {
        let members = [member(Some("open"), Some(true)), member(Some("open"), Some(false))];
        let (readiness, outstanding) = readiness(&members, ClosedMergeRequest::Blocks);
        assert_eq!(readiness, "BLOCKED");
        assert_eq!(outstanding[1].reasons, vec!["a required check failed".to_owned()]);
    }

    #[test]
    fn a_set_merged_in_part_is_partially_merged_even_when_the_rest_is_blocked_and_is_never_merged() {
        let members = [member(Some("merged"), None), member(Some("open"), Some(false)), member(Some("open"), Some(true))];
        assert_eq!(states(&members, ClosedMergeRequest::Blocks), ("PARTIALLY_MERGED".into(), vec!["BLOCKED".into(), "OPEN".into()]));
    }

    #[test]
    fn a_set_with_every_merge_request_merged_is_merged_and_an_empty_set_is_blocked() {
        assert_eq!(states(&[member(Some("merged"), None), member(Some("merged"), None)], ClosedMergeRequest::Blocks), ("MERGED".into(), Vec::new()));
        assert_eq!(states(&[], ClosedMergeRequest::Blocks), ("BLOCKED".into(), Vec::new()));
    }

    #[test]
    fn a_repository_without_a_merge_request_is_named() {
        let members = [SetMember { repo_id: Uuid::new_v4(), merge_request_id: None, merge_request_status: None, is_draft: false, gate: None }, member(Some("open"), Some(true))];
        assert_eq!(states(&members, ClosedMergeRequest::Blocks), ("BLOCKED".into(), vec!["NO_MERGE_REQUEST".into(), "OPEN".into()]));
    }

    /// The one place the two kinds of set differ, MRO-D4: a closed merge request blocks a set opened as a whole, and is only shown in a set read from the trace.
    #[test]
    fn a_closed_merge_request_blocks_a_workspace_set_and_does_not_block_a_set_from_the_trace() {
        let members = [member(Some("merged"), None), member(Some("closed"), None)];
        assert_eq!(states(&members, ClosedMergeRequest::Blocks), ("PARTIALLY_MERGED".into(), vec!["CLOSED".into()]));
        assert_eq!(states(&members, ClosedMergeRequest::Ignored), ("MERGED".into(), Vec::new()));
        let only_closed = [member(Some("closed"), None)];
        assert_eq!(states(&only_closed, ClosedMergeRequest::Blocks), ("BLOCKED".into(), vec!["CLOSED".into()]));
        assert_eq!(states(&only_closed, ClosedMergeRequest::Ignored), ("MERGED".into(), Vec::new()), "a caller names a repository with no live merge request itself");
    }

    #[test]
    fn a_merge_request_that_could_not_be_read_blocks_the_set() {
        let members = [SetMember { repo_id: Uuid::new_v4(), merge_request_id: Some(Uuid::new_v4()), merge_request_status: None, is_draft: false, gate: None }];
        assert_eq!(states(&members, ClosedMergeRequest::Blocks), ("BLOCKED".into(), vec!["BLOCKED".into()]));
    }
}
