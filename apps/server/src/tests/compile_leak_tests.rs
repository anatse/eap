use super::compile_context_tests::{adopted, mcp_as, Adopted};
use super::explore_search_tests::BagOfWordsEmbedder;
use super::knowledge_store_tests::seed_into;
use super::*;

    /// context-fabric 3.2 (REQ-CFB-004): the leak suite of the compile door. The change has two repositories; the caller may
    /// read the first and not the second, and the second holds a document of every one of the seven indexes, all of them
    /// nearer to the task's query than the first's. The caller asks for the pack of its task over both doors (the MCP tool
    /// and the REST route), with a budget that holds everything and with one that holds only the links, so that the
    /// list of what did not fit is full of hits too. Whatever the budget does, nothing of the second repository (its id,
    /// its name, the path, title or text of any of its documents) may be in the items, the left out, the unavailable or
    /// the texts returned.
    ///
    /// The documents of the unreadable repository all say `secret`: in a path, a title, a text, a name. The suite is not
    /// a check that one list is clean but that the word, and the repository's id, are nowhere in the answer; and it
    /// fails naming the kind of the entry that carries them, so that a condition of access removed from the query of one
    /// index is seen as that index.
    #[tokio::test]
    async fn nothing_of_a_repository_the_caller_cannot_read_reaches_the_pack_the_left_out_or_the_unavailable_in_any_index() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, org_id, spec_change_id, task_id, agent, human, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let embedder = BagOfWordsEmbedder { calls: std::sync::atomic::AtomicUsize::new(0) };

        let foreign_org = common::OrgId::generate();
        state.organizations.create_organization(foreign_org, None, "Foreign Org", common::OrgSlug::new(format!("foreign_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let foreign = create_repo_in_org(state, foreign_org, &format!("secret-vault-{}", Uuid::new_v4().simple())).await;
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(foreign.as_uuid()).execute(&state.db_pool).await.unwrap();
        // Alike in the query's words but for the extra words of the readable repository's documents: the foreign ones are the nearest.
        seed_into(state, &embedder, *org_id, repo_id, &[("mine", "alpha beta gamma")], "docs").await;
        seed_into(state, &embedder, foreign_org, foreign, &[("secret", "")], "secret-docs").await;

        let compile = |bearer: String, budget: u64| {
            let app = app.clone();
            async move {
                let args = serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": budget, "hits_per_kind": 5});
                mcp_as(&app, &bearer, "compile_context_pack", args).await["result"]["structuredContent"].clone()
            }
        };
        let linked_only = compile(agent.clone(), 20_000).await;
        let linked_tokens: u64 = linked_only["manifest"]["items"].as_array().unwrap_or_else(|| panic!("no manifest: {linked_only}")).iter().filter(|item| item["lane"] == "deterministic").map(|item| item["tokens"].as_u64().unwrap()).sum();
        let mut answers = vec![("mcp, everything fits", linked_only.clone()), ("mcp, only the links fit", compile(agent.clone(), linked_tokens).await)];
        for (label, budget) in [("rest, everything fits", 20_000), ("rest, only the links fit", linked_tokens)] {
            let uri = format!("/repos/{}/agent-tasks/{task_id}/compiled-context?budget_tokens={budget}&hits_per_kind=5", repo_id.as_uuid());
            let (status, body) = get_json_as(app, Some(human), &uri).await;
            assert_eq!(status, StatusCode::OK, "{label}: {body}");
            answers.push((label, body));
        }

        let foreign_id = foreign.as_uuid().to_string();
        let is_foreign = |entry: &serde_json::Value| {
            let shown = entry.to_string().to_lowercase();
            shown.contains(&foreign_id) || shown.contains("secret")
        };
        for (label, answer) in &answers {
            let manifest = &answer["manifest"];
            for list in ["items", "left_out", "unavailable"] {
                let leaked: Vec<String> = manifest[list].as_array().unwrap_or_else(|| panic!("{label}: no {list} in {manifest}")).iter().filter(|entry| is_foreign(entry)).map(|entry| format!("{} {}", entry["kind"].as_str().unwrap_or("(unavailable: see key)"), entry["key"])).collect();
                assert!(leaked.is_empty(), "{label}: the repository the caller cannot read is in `{list}`: {leaked:?}");
            }
            let leaked_texts: Vec<&String> = answer["contents"].as_object().unwrap().iter().filter(|(key, text)| is_foreign(&serde_json::json!([key, text]))).map(|(key, _)| key).collect();
            assert!(leaked_texts.is_empty(), "{label}: texts of the repository the caller cannot read were returned: {leaked_texts:?}");
            assert!(!is_foreign(&answer["manifest"]["scope"]) && !is_foreign(&answer["manifest"]["repository"]), "{label}: the scope names it: {manifest}");
            assert!(!is_foreign(answer), "{label}: somewhere in the answer: {answer}");
        }

        // The suite is not vacuous: the readable repository's own documents are there, of every index, and the short budget does leave hits out.
        let manifest = &answers[0].1["manifest"];
        let kinds_of = |list: &str| manifest[list].as_array().unwrap().iter().filter_map(|entry| entry["kind"].as_str().map(str::to_owned)).collect::<std::collections::BTreeSet<_>>();
        for kind in ["code", "merge_request", "specification", "architecture", "decision"] {
            assert!(kinds_of("items").contains(kind), "no {kind} of the readable repository to protect: {manifest}");
        }
        // A file and a commit hit carry no text of their own and the fixture holds neither in git: they are named, and they are the readable ones.
        for prefix in ["file", "commit"] {
            assert!(manifest["unavailable"].as_array().unwrap().iter().any(|entry| entry["key"].as_str().is_some_and(|key| key.starts_with(&format!("{prefix}:{}", repo_id.as_uuid())))), "no {prefix} hit of the readable repository to protect: {manifest}");
        }
        assert!(!answers[1].1["manifest"]["left_out"].as_array().unwrap().is_empty(), "a budget of the links alone leaves the hits out");
    }

    /// The path scope of a grant narrows what the compile door shows: a caller whose token reaches `docs/**` only gets no
    /// text of the file the task names outside it, in the items or in the texts returned, and the search lane gives no hit
    /// of a path outside it.
    #[tokio::test]
    async fn a_token_scoped_to_some_paths_gets_no_item_or_text_from_outside_them() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, org_id, subject, task_id, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let embedder = BagOfWordsEmbedder { calls: std::sync::atomic::AtomicUsize::new(0) };
        seed_into(state, &embedder, *org_id, repo_id, &[("mine", "alpha beta gamma")], "docs").await;
        seed_into(state, &embedder, *org_id, repo_id, &[("elsewhere", "")], "other").await;
        let scope = auth::pat::AgentScope { repo_ids: None, path_globs: Some(vec!["docs/**".to_owned()]), tool_allowlist: None, agent_run_id: None , mcp_connections: None};
        let scoped = format!("Bearer {}", auth::pat::create_agent_scoped(&state.db_pool, subject, "scoped agent", None, scope).await.unwrap().token);
        let args = serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000, "hits_per_kind": 5});
        let answer = mcp_as(app, &scoped, "compile_context_pack", args).await["result"]["structuredContent"].clone();
        let manifest = &answer["manifest"];
        let items = manifest["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}"));
        // The nearest documents are in the paths outside the scope, so a hit of the scope's own is there only if the lane kept it.
        assert!(items.iter().any(|item| item["source"]["locator"] == "docs/mine.rs#L1-L5"), "the hit inside the scope is the one that stays: {manifest}");
        for list in ["items", "left_out", "unavailable"] {
            let outside: Vec<String> = manifest[list].as_array().unwrap().iter().filter(|entry| entry["kind"] != "change_file" && entry["key"].as_str().is_some_and(|key| key.contains("other/"))).map(|entry| entry["key"].to_string()).collect();
            assert!(outside.is_empty(), "a path outside the token's scope is in `{list}`: {outside:?}");
        }
        // The file the task names outside the scope is not named either: the entry says that something is hidden, and no more.
        let unavailable = manifest["unavailable"].as_array().unwrap();
        assert!(!manifest.to_string().contains("crates/scope"), "the path of a file outside the token's scope is in the manifest: {manifest}");
        assert!(unavailable.iter().any(|gone| gone["reason"] == "path_scope" && gone["key"].as_str().is_some_and(|key| key.starts_with("scope_file:"))), "the hidden file leaves no trace at all: {unavailable:?}");
        assert!(!answer["contents"].to_string().contains("COMPILE-SCOPE-FILE") && !answer["contents"].to_string().contains("other/"), "text of a path outside the scope was returned: {}", answer["contents"]);
    }

    /// The pack of a run reads the same edit scope as the compile door and must not name what the door does not: a file the
    /// task names outside the path scope of the token is in `authoritative.edit_scope` as an entry that says only that
    /// something is hidden, with no path (REQ-CFB-004, decision of 2026-10-24).
    #[tokio::test]
    async fn the_pack_of_a_run_does_not_name_a_file_outside_the_path_scope_of_the_token() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, subject, task_id, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let scope = auth::pat::AgentScope { repo_ids: None, path_globs: Some(vec!["docs/**".to_owned()]), tool_allowlist: None, agent_run_id: None , mcp_connections: None};
        let scoped = format!("Bearer {}", auth::pat::create_agent_scoped(&state.db_pool, subject, "scoped run agent", None, scope).await.unwrap().token);
        let repository_change_id: Uuid = sqlx::query_scalar("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&state.db_pool).await.unwrap();
        let claimed = mcp_as(app, &scoped, "claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task_id})).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let created = mcp_as(app, &scoped, "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "leak-test", "repository_change_id": repository_change_id, "agent_task_id": task_id})).await;
        let run = created["result"]["structuredContent"].clone();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
        let pack = mcp_as(app, &grant, "create_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"]})).await;
        let manifest = pack["result"]["structuredContent"]["manifest"].clone();
        let edit_scope = manifest["authoritative"]["edit_scope"].as_array().unwrap_or_else(|| panic!("no edit_scope: {pack}"));
        assert!(edit_scope.iter().any(|file| file["found"] == false && file["reason"] == "path_scope"), "the hidden file leaves no trace at all: {edit_scope:?}");
        assert!(!serde_json::Value::Array(edit_scope.clone()).to_string().contains("crates/scope"), "the path of a file outside the token's scope is in the pack: {edit_scope:?}");
        assert!(!serde_json::Value::Array(edit_scope.clone()).to_string().contains("COMPILE-SCOPE-FILE"), "text of a file outside the token's scope is in the pack: {edit_scope:?}");
    }
