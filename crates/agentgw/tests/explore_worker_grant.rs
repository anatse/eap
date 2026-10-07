use agentgw::run_scope_for_chain;
use auth::pat::AgentScope;
use common::RepoId;

#[test]
fn explore_worker_helpers_survive_profile_and_process_narrowing_without_widening_caller() {
    let repo = RepoId::generate();
    let profile = ["semantic_search_files".to_string()];
    let process = ["semantic_search_files".to_string()];
    let grant = run_scope_for_chain(
        repo,
        &AgentScope::default(),
        &["explore".to_string()],
        Some(&profile),
        Some(&process),
    )
    .tool_allowlist
    .unwrap();

    assert!(
        grant.iter().any(|tool| tool == "get_tool_skills"),
        "the worker must load descriptions for its offered tools: {grant:?}"
    );
    assert!(
        grant.iter().any(|tool| tool == "publish_explore_result"),
        "the worker must publish its grounded result: {grant:?}"
    );
    assert!(
        grant.iter().any(|tool| tool == "semantic_search_files"),
        "the model keeps the process and profile's read tool: {grant:?}"
    );
    assert!(
        !grant.iter().any(|tool| tool == "get_file_content"),
        "profile and process narrowing still applies to model tools: {grant:?}"
    );

    let caller = AgentScope {
        tool_allowlist: Some(vec!["semantic_search_files".to_string()]),
        ..AgentScope::default()
    };
    let restricted = run_scope_for_chain(
        repo,
        &caller,
        &["explore".to_string()],
        Some(&profile),
        Some(&process),
    )
    .tool_allowlist
    .unwrap();
    assert!(
        !restricted
            .iter()
            .any(|tool| tool == "get_tool_skills" || tool == "publish_explore_result"),
        "worker helpers cannot widen the caller scope: {restricted:?}"
    );
}
