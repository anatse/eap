use agentgw::run_scope_for_chain;
use auth::pat::AgentScope;
use common::RepoId;

/// `managed-mr-ai-review` 1.5: a reviewer task gets read-only tools even when its profile names
/// `*`, and never the coding write tools or the review follow-up powers.
#[test]
fn a_reviewer_run_is_read_only_even_when_its_profile_names_every_tool() {
    let repo = RepoId::generate();
    let wildcard = ["*".to_string()];
    let grant = run_scope_for_chain(repo, &AgentScope::default(), &["reviewer".to_string()], Some(&wildcard), None).tool_allowlist.unwrap();

    for read in ["get_file_content", "search_code", "semantic_search_files", "get_requirement"] {
        assert!(grant.iter().any(|tool| tool == read), "a reviewer keeps the read tool {read}: {grant:?}");
    }
    for write in ["propose_file_change", "open_merge_request", "create_task", "claim_task", "complete_task", "post_comment", "mark_ready"] {
        assert!(!grant.iter().any(|tool| tool == write), "a reviewer must not get {write}: {grant:?}");
    }
}

#[test]
fn a_reviewer_cannot_widen_the_callers_grant() {
    let repo = RepoId::generate();
    let caller = AgentScope { tool_allowlist: Some(vec!["search_code".to_string()]), ..AgentScope::default() };
    let grant = run_scope_for_chain(repo, &caller, &["reviewer".to_string()], None, None).tool_allowlist.unwrap();
    assert!(grant.iter().any(|tool| tool == "search_code"));
    assert!(!grant.iter().any(|tool| tool == "get_file_content"), "the caller's own narrowing still applies: {grant:?}");
}
