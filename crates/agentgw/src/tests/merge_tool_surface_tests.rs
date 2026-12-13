    use super::{pilot_agent_run_scope, pilot_continuation_scope, pilot_proposal_scope, process_tool_union, run_scope_for_chain, run_scope_for_task, AgentGateway};
    use auth::pat::AgentScope;
    use common::RepoId;

    #[test]
    fn allows_mark_ready_but_never_exposes_a_merge_tool() {
        let registered = AgentGateway::registered_tool_names();
        assert!(registered.iter().any(|tool| tool.name == "mark_ready"));
        assert!(registered.iter().any(|tool| tool.name == "list_agent_profiles"));
        assert!(!registered.iter().any(|tool| tool.name == "merge" || tool.name.starts_with("merge_")));

        let child = pilot_agent_run_scope(RepoId::generate(), &AgentScope::default());
        let allowed = child.tool_allowlist.expect("child grants have an explicit tool allowlist");
        assert!(allowed.iter().any(|tool| tool == "mark_ready"));
        assert!(allowed.iter().any(|tool| tool == "get_working_agreement"));
        assert!(!allowed.iter().any(|tool| tool == "merge" || tool.starts_with("merge_")));
    }


    #[test]
    fn review_fix_scope_allows_only_the_bound_write_tool() {
        let repo = RepoId::generate();
        let caller = AgentScope::default();
        let tags = vec!["ai-review-fix".into()];
        let profile = vec!["*".into(), "apply_review_fix".into()];
        let guarded = run_scope_for_chain(repo, &caller, &tags, Some(&profile), None);
        let allowed = guarded.tool_allowlist.unwrap();
        assert!(allowed.iter().any(|tool| tool == "apply_review_fix"));
        for tool in ["propose_file_change", "delete_branch", "open_merge_request", "submit_review", "mark_ready", "create_agent_run"] {
            assert!(!allowed.iter().any(|entry| entry == tool), "{tool} is a separate write authority");
        }
        assert_eq!(guarded.repo_ids, Some(vec![repo]));
        for restrictions in [None, Some(&["*".to_owned()][..])] {
            let scope = run_scope_for_chain(repo, &caller, &tags, restrictions, None);
            assert!(!scope.tool_allowlist.unwrap().iter().any(|tool| tool == "apply_review_fix"));
        }
        let scope = run_scope_for_chain(repo, &caller, &[], Some(&profile), None);
        assert!(!scope.tool_allowlist.unwrap().iter().any(|tool| tool == "apply_review_fix"));
    }

    #[test]
    fn every_registered_tool_is_either_in_the_run_scope_or_deliberately_withheld() {
        use super::{AGENT_RUN_TOOLS, AGENT_RUN_WITHHELD_TOOLS};
        let registered: Vec<String> = AgentGateway::registered_tool_names().into_iter().map(|tool| tool.name).collect();
        let unclassified: Vec<&String> = registered
            .iter()
            .filter(|name| !AGENT_RUN_TOOLS.contains(&name.as_str()) && !AGENT_RUN_WITHHELD_TOOLS.contains(&name.as_str()))
            .collect();
        assert!(
            unclassified.is_empty(),
            "these tools are in neither AGENT_RUN_TOOLS nor AGENT_RUN_WITHHELD_TOOLS, so a run-scoped grant silently cannot call them: {unclassified:?}"
        );
        let both: Vec<&&str> = AGENT_RUN_WITHHELD_TOOLS.iter().filter(|name| AGENT_RUN_TOOLS.contains(*name)).collect();
        assert!(both.is_empty(), "a tool cannot be both granted and withheld: {both:?}");
        let stale: Vec<&&str> = AGENT_RUN_TOOLS.iter().chain(AGENT_RUN_WITHHELD_TOOLS.iter()).filter(|name| !registered.iter().any(|r| r == **name)).collect();
        assert!(stale.is_empty(), "listed but no longer registered: {stale:?}");
    }

    /// Pausing, resuming or cancelling a product-process execution, and tying a task to one, is a
    /// decision of a person: an Agent Run must not stop or cancel the process it runs in. Both tools
    /// were once in the run scope and in the withheld list at the same time; the grants that the
    /// code builds are what is checked here, not the two lists.
    #[test]
    fn no_grant_of_an_agent_run_reaches_the_product_process_execution_command_and_link_tools() {
        let repo = RepoId::generate();
        let tools = ["command_product_process_execution", "link_task_to_product_process_execution"];
        let asks = AgentScope { tool_allowlist: Some(tools.iter().map(|t| t.to_string()).chain(["get_file_content".to_string()]).collect()), ..AgentScope::default() };
        let profile: Vec<String> = tools.iter().map(|t| t.to_string()).chain(["get_file_content".to_string()]).collect();
        let union: Vec<String> = tools.iter().map(|t| t.to_string()).collect();

        let grants: Vec<(&str, Vec<String>)> = vec![
            ("the default run scope", pilot_agent_run_scope(repo, &AgentScope::default()).tool_allowlist.unwrap()),
            ("a run scope whose caller asks for the tools", pilot_agent_run_scope(repo, &asks).tool_allowlist.unwrap()),
            ("a continuation scope", pilot_continuation_scope(repo, &AgentScope::default()).tool_allowlist.unwrap()),
            ("a proposal scope", pilot_proposal_scope(repo, &AgentScope::default()).tool_allowlist.unwrap()),
            ("a task scope", run_scope_for_task(repo, &AgentScope::default(), &["explore".to_string()], None).tool_allowlist.unwrap()),
            ("a chain scope whose profile and process name the tools", run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&profile), Some(&union)).tool_allowlist.unwrap()),
        ];
        for (name, granted) in grants {
            for tool in tools {
                assert!(!granted.iter().any(|t| t == tool), "{tool} must not be granted by {name}");
            }
        }
        // They stay registered tools, and a plain token carries no allowlist (`check_tool_allowed` lets every
        // registered tool through then): a person with a plain token still calls them.
        assert!(AgentScope::default().tool_allowlist.is_none(), "a plain token has no tool allowlist");
        let registered: Vec<String> = AgentGateway::registered_tool_names().into_iter().map(|t| t.name).collect();
        for tool in tools {
            assert!(registered.iter().any(|t| t == tool), "{tool} must still be a registered tool");
        }
    }

    #[test]
    fn a_run_scoped_grant_can_call_every_semantic_search_tool_and_no_write_or_human_tool() {
        let allowed = pilot_agent_run_scope(RepoId::generate(), &AgentScope::default()).tool_allowlist.unwrap();
        for tool in ["search_code", "semantic_search_code", "semantic_search_files", "semantic_search_specifications", "semantic_search_architecture", "semantic_search_decisions", "semantic_search_merge_requests"] {
            assert!(allowed.iter().any(|t| t == tool), "{tool} must be callable from a run-scoped grant");
        }
        for tool in ["approve_agent_run_policy", "submit_conversation_action", "delete_branch", "create_agent_run"] {
            assert!(!allowed.iter().any(|t| t == tool), "{tool} must not be in the default run scope");
        }
    }

    /// `agent-authored-proposal` REQ-AAP-001: the run that writes a proposal reads, takes ids from
    /// the platform, checkpoints its own loop and submits; it writes no git and touches no task or approval.
    #[test]
    fn a_proposal_run_can_read_and_submit_and_can_write_nothing_else() {
        let scope = pilot_proposal_scope(RepoId::generate(), &AgentScope::default()).tool_allowlist.unwrap();
        for tool in ["submit_proposal", "request_proposal_input", "get_file_content", "semantic_search_files", "get_requirement", "allocate_requirement_ids", "list_conversation_events", "get_proposal_context", "transition_agent_run", "record_agent_run_usage", "create_checkpoint"] {
            assert!(scope.iter().any(|t| t == tool), "{tool} is what a proposal run works with");
        }
        for tool in ["propose_file_change", "commit_workspace_changes", "open_merge_request", "mark_ready", "create_task", "claim_task", "complete_task", "adopt_spec_change", "record_decision", "post_check_run", "submit_review", "submit_conversation_action", "approve_agent_run_policy", "delete_branch", "create_agent_run", "request_proposal", "ask_explorer"] {
            assert!(!scope.iter().any(|t| t == tool), "{tool} must not be callable from a proposal run");
        }
        let narrowed = pilot_proposal_scope(RepoId::generate(), &AgentScope { tool_allowlist: Some(vec!["get_file_content".to_string(), "propose_file_change".to_string()]), ..AgentScope::default() }).tool_allowlist.unwrap();
        assert_eq!(narrowed, vec!["get_file_content".to_string()], "a caller can only narrow it, never widen it");
    }

    #[test]
    fn the_scope_of_a_run_follows_its_tasks_tags_and_nothing_the_caller_asks_for() {
        let repo = RepoId::generate();
        let plain = run_scope_for_task(repo, &AgentScope::default(), &["explore".to_string()], None).tool_allowlist.unwrap();
        assert!(plain.iter().any(|t| t == "propose_file_change"), "an ordinary run keeps its ordinary scope");
        let proposal = run_scope_for_task(repo, &AgentScope::default(), &[" Propose ".to_string()], None).tool_allowlist.unwrap();
        assert!(!proposal.iter().any(|t| t == "propose_file_change") && proposal.iter().any(|t| t == "submit_proposal"));
    }

    #[test]
    fn review_roles_keep_the_pack_and_read_tools_without_repository_writes() {
        let repo = RepoId::generate();
        let profile = ["get_file_content".to_owned(), "propose_file_change".to_owned()];
        for role in ["reviewer", "supervisor"] {
            let scope = run_scope_for_task(repo, &AgentScope::default(), &[role.to_owned()], Some(&profile))
                .tool_allowlist.unwrap();
            for tool in ["get_file_content", "create_context_pack", "publish_reviewer_result"] {
                assert!(scope.iter().any(|held| held == tool), "{role} is missing {tool}");
            }
            assert!(!scope.iter().any(|held| held == "propose_file_change"), "{role} can write");
        }
    }

    #[test]
    fn a_profile_can_only_narrow_the_task_and_caller_run_grant() {
        let repo = RepoId::generate();
        let scope = run_scope_for_task(
            repo,
            &AgentScope {
                repo_ids: Some(vec![repo]),
                path_globs: Some(vec!["src/**".to_string()]),
                tool_allowlist: Some(vec!["get_file_content".to_string(), "propose_file_change".to_string()]),
                agent_run_id: None,
                mcp_connections: None,
            },
            &["explore".to_string()],
            Some(&["get_file_content".to_string()]),
        );
        assert_eq!(scope.repo_ids, Some(vec![repo]));
        assert_eq!(scope.path_globs, Some(vec!["src/**".to_string()]));
        assert_eq!(scope.tool_allowlist, Some(vec!["get_file_content".to_string()]));
    }

    /// Review follow-up tools are granted only when both the pinned profile and process ask for them;
    /// the grant keeps the caller's restriction and the normal stage narrowing.
    #[test]
    fn review_follow_up_tools_require_explicit_profile_and_keep_scope() {
        let repo = RepoId::generate();
        let review_tools = [
            "get_merge_request",
            "get_merge_request_feedback",
            "get_diff",
            "list_comments",
            "list_replies",
            "list_review_task_history",
            "post_comment",
            "transition_review_task",
        ];
        let ordinary = run_scope_for_chain(repo, &AgentScope::default(), &[], None, None).tool_allowlist.unwrap();
        for tool in review_tools {
            assert!(!ordinary.iter().any(|held| held == tool), "{tool} remains withheld without an explicit profile request");
        }

        let profile = review_tools.iter().map(|tool| (*tool).to_string()).collect::<Vec<_>>();
        let process = profile.clone();
        let explicit = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&profile), Some(&process)).tool_allowlist.unwrap();
        for tool in review_tools {
            assert!(explicit.iter().any(|held| held == tool), "{tool} must be available when both profile and process explicitly request it");
        }

        let caller = AgentScope {
            tool_allowlist: Some(vec!["get_file_content".to_string(), "post_comment".to_string()]),
            ..AgentScope::default()
        };
        let caller_narrowed = run_scope_for_chain(repo, &caller, &[], Some(&profile), Some(&process)).tool_allowlist.unwrap();
        assert!(caller_narrowed.iter().any(|held| held == "post_comment"));
        assert!(!caller_narrowed.iter().any(|held| held == "transition_review_task"), "the profile cannot widen the caller's grant");

        let process_narrowed = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&profile), Some(&["get_file_content".to_string()])).tool_allowlist.unwrap();
        assert!(!process_narrowed.iter().any(|held| review_tools.contains(&held.as_str())), "the process union still narrows review tools");
    }

    /// The tools the coding worker itself calls stay in the grant of a coding run whatever the profile and the
    /// process name (live stand 2026-10-01: a profile without `get_best_checkpoint` and `prove_task_evidence`
    /// broke every attempt at its start); nothing else is let through and nothing the ordinary scope did not
    /// hold is added.
    #[test]
    fn the_tools_the_coding_worker_itself_calls_stay_in_a_coding_grant() {
        let repo = RepoId::generate();
        let own = ["create_context_pack", "create_checkpoint", "get_best_checkpoint", "prove_task_evidence", "transition_agent_run"];
        let profile = vec!["get_file_content".to_string()];
        let process = vec!["find_code_references".to_string()];
        let grant = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&profile), Some(&process)).tool_allowlist.unwrap();
        for tool in own {
            assert!(grant.iter().any(|t| t == tool), "{tool} must stay in the grant");
        }
        assert!(!grant.iter().any(|t| t == "propose_file_change" || t == "open_merge_request"), "a profile's narrowing of the rest still holds: {grant:?}");
        assert!(!grant.iter().any(|t| t == "get_file_content"), "the process union still narrows what the profile allows: {grant:?}");
        // The same for every attempt: the grant is a function of profile, process and tags only.
        assert_eq!(grant, run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&profile), Some(&process)).tool_allowlist.unwrap());
        // A caller that was not given a tool does not get it through this door.
        let asked = AgentScope { tool_allowlist: Some(vec!["get_file_content".to_string()]), ..AgentScope::default() };
        let narrow = run_scope_for_chain(repo, &asked, &[], Some(&profile), None).tool_allowlist.unwrap();
        assert_eq!(narrow, vec!["get_file_content".to_string()], "nothing outside the ordinary scope is added");
        // The proposal worker's checkpoint bookkeeping survives a profile that exposes only proposal submission.
        let proposal_profile = ["submit_proposal".to_string()];
        let proposal = run_scope_for_chain(repo, &AgentScope::default(), &["propose".to_string()], Some(&proposal_profile), None).tool_allowlist.unwrap();
        assert!(proposal.iter().any(|t| t == "create_checkpoint"));
        assert!(!proposal.iter().any(|t| t == "get_file_content"), "the model's read tools remain narrowed: {proposal:?}");
        for tag in ["propose", "explore"] {
            let other = run_scope_for_chain(repo, &AgentScope::default(), &[tag.to_string()], Some(&profile), None).tool_allowlist.unwrap();
            assert!(!other.iter().any(|t| t == "prove_task_evidence"), "{tag}: {other:?}");
            if tag == "explore" { assert!(other.iter().any(|t| t == "create_checkpoint") && other.iter().any(|t| t == "get_explore_context"), "{tag}: {other:?}"); }
        }
    }

    /// A continuation runs the same coding worker, so it performs the same startup bookkeeping before its
    /// first model call. A continuation grant without `get_best_checkpoint` failed its Job at start.
    #[test]
    fn a_continuation_grant_carries_the_tools_the_worker_calls_by_itself() {
        let scope = pilot_continuation_scope(RepoId::generate(), &AgentScope::default()).tool_allowlist.unwrap();
        for tool in ["get_best_checkpoint", "create_context_pack", "compile_context_pack", "create_checkpoint", "prove_task_evidence", "transition_agent_run", "record_agent_run_usage"] {
            assert!(scope.iter().any(|t| t == tool), "{tool} must stay in a continuation grant");
        }
        assert!(!scope.iter().any(|t| t == "create_task" || t == "adopt_spec_change"), "a continuation still cannot mint tasks or adopt changes: {scope:?}");
    }

    /// The tools a worker calls for its own bookkeeping, not at the model's request, stay in its grant whatever tools the profile
    /// names: a profile that lacks one breaks every attempt at its first model answer (live run 6.1, task 8.7 finding 3:
    /// "this token's tool allowlist does not include this tool" for `record_agent_run_usage`).
    #[test]
    fn the_tools_a_worker_calls_for_its_own_bookkeeping_are_granted_in_every_role_whatever_the_profile_names() {
        let repo = RepoId::generate();
        let narrow = ["get_file_content".to_string()];
        for (role, tags) in [("coding", vec![]), ("propose", vec!["propose".to_string()]), ("explore", vec!["explore".to_string()])] {
            for profile in [Some(&narrow[..]), Some(&[][..])] {
                let grant = run_scope_for_chain(repo, &AgentScope::default(), &tags, profile, None).tool_allowlist.unwrap();
                for tool in ["record_agent_run_usage", "transition_agent_run", "create_checkpoint"] {
                    assert!(grant.iter().any(|held| held == tool), "{role}: the worker's own `{tool}` is missing from the grant {grant:?}");
                }
                // Only bookkeeping comes back: the model-facing tools stay narrowed by the profile.
                assert!(!grant.iter().any(|held| held == "propose_file_change" || held == "open_merge_request" || held == "post_check_run"), "{role}: a write tool came back: {grant:?}");
            }
        }
    }

    /// The artifact, not a copy of it: every platform tool the coding worker calls itself (`mcp.call("mcp__X", ...)` in
    /// `apps/agent-controller/src/worker.rs`) must be one the platform returns to the grant. A tool added to the worker's own
    /// calls without being added to [`CODING_WORKER_OWN_TOOLS`] is what broke the live run.
    #[test]
    fn every_platform_tool_the_coding_worker_calls_itself_is_in_its_own_tools_list() {
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/agent-controller/src/worker.rs"));
        let test_regions = common::test_regions::rust_test_regions(source);
        let production = source
            .lines()
            .enumerate()
            .filter(|(index, _)| !common::test_regions::in_regions(&test_regions, index + 1))
            .map(|(_, line)| line)
            .collect::<Vec<_>>()
            .join("\n");
        let mut called = std::collections::BTreeSet::new();
        for part in production.split(".call(").skip(1) {
            let part = part.trim_start();
            if let Some(name) = part.strip_prefix("\"mcp__").and_then(|rest| rest.split('"').next()) {
                called.insert(name.to_owned());
            }
        }
        assert!(called.len() >= 5, "the scan found too few of the worker's own calls ({called:?}): its call shape changed, update this test");
        // The worker publishes its work with these two; they are write tools and the profile must name them (see the doc of
        // `CODING_WORKER_OWN_TOOLS`), so the platform does not hand them back on its own.
        const PUBLISHING: &[&str] = &["propose_file_change", "open_merge_request"];
        let missing: Vec<&String> = called.iter().filter(|name| !super::CODING_WORKER_OWN_TOOLS.contains(&name.as_str()) && !PUBLISHING.contains(&name.as_str())).collect();
        assert!(missing.is_empty(), "the coding worker calls these itself, and a profile can remove them from its grant: {missing:?}");
        for tool in PUBLISHING {
            assert!(called.contains(*tool), "{tool} is no longer called by the worker: drop it from PUBLISHING");
        }
    }

    #[test]
    fn explore_worker_recovery_tools_survive_profile_and_process_narrowing() {
        let repo = RepoId::generate();
        let profile = ["semantic_search_files".to_string()];
        let process = ["semantic_search_files".to_string()];
        let grant = run_scope_for_chain(repo, &AgentScope::default(), &["explore".to_string()], Some(&profile), Some(&process)).tool_allowlist.unwrap();
        assert!(grant.iter().any(|tool| tool == "create_checkpoint"), "the worker must save recovery state: {grant:?}");
        assert!(grant.iter().any(|tool| tool == "get_explore_context"), "the worker must read recovery state: {grant:?}");
        assert!(!grant.iter().any(|tool| tool == "get_file_content"), "profile and process narrowing still applies to model tools: {grant:?}");
    }

    /// REQ-ACI-023: the grant is the union of the tools of all `model` stages, narrowed by the profile --
    /// whichever stage is running -- and a process naming no tool changes nothing.
    #[test]
    fn the_grant_of_a_chain_is_the_union_of_its_stages_tools_narrowed_by_the_profile() {
        let repo = RepoId::generate();
        let process = serde_json::json!({"id": "p", "version": 1, "stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "look", "kind": "model", "skills": ["a"], "tools": ["mcp__get_file_content"]},
            {"name": "edit", "kind": "model", "skills": ["b"], "tools": ["mcp__find_code_references", "mcp__get_file_content", "mcp__not_a_platform_tool"]},
        ]});
        let union = process_tool_union(&process).unwrap();
        assert_eq!(union, ["get_file_content", "find_code_references", "not_a_platform_tool"]);
        let profile = ["get_file_content".to_string(), "find_code_references".to_string(), "propose_file_change".to_string()];
        let scope = run_scope_for_chain(repo, &AgentScope::default(), &["explore".to_string()], Some(&profile), Some(&union));
        let mut granted = scope.tool_allowlist.unwrap();
        granted.sort();
        // The explore worker's own bookkeeping tools come back whatever the profile names; the rest is what the profile and the
        // stages share, and no tool a stage names that the platform lacks.
        let mut expected: Vec<String> = ["find_code_references", "get_file_content"].into_iter().chain(super::EXPLORE_WORKER_OWN_TOOLS.iter().copied()).map(str::to_owned).collect();
        expected.sort();
        assert_eq!(granted, expected, "both stages' tools, narrowed by the profile and the platform's own scope, plus the explore worker's own tools");

        let without = serde_json::json!({"stages": [{"name": "edit", "kind": "model", "skills": ["edit"]}]});
        assert_eq!(process_tool_union(&without), None, "a process naming no tool narrows nothing");
        assert_eq!(
            run_scope_for_chain(repo, &AgentScope::default(), &[], None, None).tool_allowlist,
            run_scope_for_task(repo, &AgentScope::default(), &[], None).tool_allowlist,
        );
    }

    /// `*` (decided by the user 2026-10-02) in a profile's `allowed_tools` or a process stage's `tools` removes that
    /// one narrowing and nothing else: the grant equals the ordinary scope, never more, and a proposal or explore
    /// run keeps its own narrower scope.
    #[test]
    fn a_wildcard_removes_the_profiles_or_the_processs_narrowing_and_adds_nothing() {
        let repo = RepoId::generate();
        let everything = run_scope_for_chain(repo, &AgentScope::default(), &[], None, None).tool_allowlist.unwrap();
        let star = vec![" * ".to_string()];
        let narrowed = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&["get_file_content".to_string()]), None).tool_allowlist.unwrap();
        assert!(narrowed.len() < everything.len(), "the fixture's profile narrows");

        let by_profile = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&star), None).tool_allowlist.unwrap();
        assert_eq!(by_profile, everything, "`*` in the profile: the ordinary scope, no narrowing");
        let mixed = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&["get_file_content".to_string(), "*".to_string()]), None).tool_allowlist.unwrap();
        assert_eq!(mixed, everything, "`*` beside names is still every tool");

        // Nothing outside the ordinary scope is added: a caller given one tool keeps one tool.
        let asked = AgentScope { tool_allowlist: Some(vec!["get_file_content".to_string()]), ..AgentScope::default() };
        assert_eq!(run_scope_for_chain(repo, &asked, &[], Some(&star), None).tool_allowlist.unwrap(), vec!["get_file_content".to_string()]);
        assert!(!everything.iter().any(|t| t == "*"), "`*` is never a tool name in the grant");

        // A proposal and an explore run keep what their own scope holds.
        for tag in ["propose", "explore"] {
            let plain = run_scope_for_chain(repo, &AgentScope::default(), &[tag.to_string()], None, None).tool_allowlist.unwrap();
            let starred = run_scope_for_chain(repo, &AgentScope::default(), &[tag.to_string()], Some(&star), Some(&star)).tool_allowlist.unwrap();
            assert_eq!(starred, plain, "{tag}: `*` does not widen the task's own scope");
            if tag == "propose" {
                assert!(starred.len() < everything.len(), "a proposal run's scope is narrower than a coding run's");
            }
        }

        // The process: `*` in a stage names every tool for the chain, and the profile still narrows.
        let process = serde_json::json!({"stages": [
            {"name": "look", "kind": "model", "skills": ["a"], "tools": ["mcp__get_file_content"]},
            {"name": "edit", "kind": "model", "skills": ["b"], "tools": ["*"]},
        ]});
        let union = process_tool_union(&process).unwrap();
        assert_eq!(union, ["get_file_content", "*"]);
        assert_eq!(run_scope_for_chain(repo, &AgentScope::default(), &[], None, Some(&union)).tool_allowlist.unwrap(), everything, "a stage naming `*` leaves the chain's grant whole");
        let both = run_scope_for_chain(repo, &AgentScope::default(), &[], Some(&["get_file_content".to_string()]), Some(&union)).tool_allowlist.unwrap();
        assert_eq!(both, narrowed, "the process's `*` does not undo a profile that names tools");
    }

    #[test]
    fn an_empty_profile_intersection_grants_no_tools() {
        let scope = run_scope_for_task(
            RepoId::generate(),
            &AgentScope::default(),
            &["explore".to_string()],
            Some(&["not_a_platform_tool".to_string()]),
        );
        // Nothing the profile names is a platform tool, so nothing but the explore worker's own bookkeeping is granted.
        let mut granted = scope.tool_allowlist.unwrap();
        granted.sort();
        let mut own: Vec<String> = super::EXPLORE_WORKER_OWN_TOOLS.iter().map(|tool| (*tool).to_owned()).collect();
        own.sort();
        assert_eq!(granted, own);
    }

    #[test]
    fn a_run_profile_does_not_resurrect_a_repository_excluded_by_the_caller() {
        let repo = RepoId::generate();
        let excluded_repo = RepoId::generate();
        let scope = run_scope_for_task(
            repo,
            &AgentScope {
                repo_ids: Some(vec![excluded_repo]),
                ..AgentScope::default()
            },
            &["explore".to_string()],
            Some(&["get_file_content".to_string()]),
        );
        assert_eq!(scope.repo_ids, Some(Vec::new()));
        let mut granted = scope.tool_allowlist.unwrap();
        granted.sort();
        let mut expected: Vec<String> = ["get_file_content"].into_iter().chain(super::EXPLORE_WORKER_OWN_TOOLS.iter().copied()).map(str::to_owned).collect();
        expected.sort();
        assert_eq!(granted, expected, "the profile's tool plus the explore worker's own tools");
    }

    #[test]
    fn exposes_backend_build_info_on_the_mcp_surface() {
        let registered = AgentGateway::registered_tool_names();
        assert!(registered.iter().any(|tool| tool.name == "get_backend_build_info"));
    }
