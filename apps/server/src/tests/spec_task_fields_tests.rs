use super::*;

    /// REQ-SVW-001 (spec-reading-view 2.2): REST and MCP give the same fields for the same
    /// `tasks.md` line. The lines are the repository's own `ai-product-lifecycle-workbench`
    /// checklist, read through the real `spec::parse_tasks` and stored as `spec_change_task` rows
    /// (no retyped line), so the fields come from the real convention, trap line included.
    #[tokio::test]
    async fn rest_and_mcp_give_the_same_task_fields_for_the_same_line() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Fields Org", common::OrgSlug::new(format!("fields_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("fields-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();

        let real = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openspec/changes/ai-product-lifecycle-workbench/tasks.md")).unwrap();
        let lines: Vec<spec::ChangeTask> = spec::parse_tasks(&real).unwrap().into_iter().take(8).collect();
        assert!(lines.iter().any(|t| t.text.contains("visits синхронно")), "the real trap line must be among the stored tasks");
        // The checklist is already pushed (the adopt tool's contract): the store is pinned
        // to a real commit whose `tasks.md` parses to exactly the rows below.
        let checklist = lines.iter().map(|t| format!("- [{}] {} {}", if t.done { "x" } else { " " }, t.number.clone().unwrap_or_default(), t.text)).collect::<Vec<_>>().join("\n") + "\n";
        let pinned_sha = {
            let tree = state.git_backend.write_tree_with_files(
                repo_id,
                common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
                &[git::FileOp::Write {
                    path: "openspec/changes/fields-change/tasks.md".to_owned(),
                    mode: git::FileMode::Regular,
                    content: checklist.into_bytes(),
                }],
            ).await.unwrap();
            state.git_backend.create_commit(
                repo_id, tree, &[],
                git::Signature { name: "fields-agent".to_owned(), email: "fields@example.invalid".to_owned() },
                "the pushed checklist",
            ).await.unwrap().to_string()
        };

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("fields-system-{system_id}")).bind(format!("fields_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&pinned_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'fields-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&pinned_sha).execute(&pool).await.unwrap();
        for (position, task) in lines.iter().enumerate() {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, $3, $4, $5, $6, $7)")
                .bind(Uuid::new_v4()).bind(spec_change_id).bind(&task.section).bind(&task.number).bind(&task.text).bind(task.done).bind(position as i32).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        let subject = format!("fields-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "fields agent", None).await.unwrap().token);
        // REST authenticates a person's PAT (Basic); the same read rights as the agent's.
        let person = format!("fields-person-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &person, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &person, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let rest_auth = authenticated_as(&pool, &person).await;
        let app = build_app(state);
        let session = mcp_initialize(&app).await;
        let mcp = |tool: &'static str, args: serde_json::Value| {
            let (app, session, agent) = (app.clone(), session.clone(), agent.clone());
            async move { mcp_call_tool(&app, &session, Some(&agent), tool, args).await["result"]["structuredContent"].clone() }
        };

        let adopted = mcp("adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "fields-change", "repo_id": repo_id.as_uuid()})).await;
        assert!(adopted.is_object(), "adoption failed: {adopted}");

        // The checklist as REST and as MCP: the same objects, field for field.
        let (status, rest_change) = get_json_as(&app, Some(&rest_auth), &format!("/systems/{system_id}/spec/changes/fields-change")).await;
        assert_eq!(status, StatusCode::OK, "{rest_change}");
        let mcp_change = mcp("get_spec_change", serde_json::json!({"system_id": system_id, "slug": "fields-change"})).await;
        let (rest_tasks, mcp_tasks) = (rest_change["tasks"].as_array().unwrap(), mcp_change["tasks"].as_array().unwrap());
        assert_eq!(rest_tasks.len(), lines.len());
        for (rest_task, over_mcp) in rest_tasks.iter().zip(mcp_tasks) {
            for key in ["section", "number", "text", "done", "description", "model", "model_note", "requirements", "depends_on", "evidence", "proof", "trap"] {
                assert_eq!(rest_task.get(key), over_mcp.get(key), "task {}: `{key}` differs between REST and MCP\nREST: {rest_task}\nMCP:  {over_mcp}", rest_task["number"]);
            }
        }
        let trap = rest_tasks.iter().find(|t| t["text"].as_str().unwrap().contains("visits синхронно")).unwrap();
        assert_eq!(trap["depends_on"], serde_json::json!(["2.2"]), "{trap}");
        assert!(trap["description"].as_str().unwrap().contains("visits синхронно"));

        // The adopted queue as REST and as MCP: each task carries the fields of its own line.
        let (status, rest_tasks_view) = get_json_as(&app, Some(&rest_auth), &format!("/systems/{system_id}/spec/changes/fields-change/tasks")).await;
        assert_eq!(status, StatusCode::OK, "{rest_tasks_view}");
        let mcp_tasks_view = mcp("list_change_tasks", serde_json::json!({"system_id": system_id, "slug": "fields-change"})).await;
        let (rest_adopted, mcp_adopted) = (rest_tasks_view["repositories"][0]["tasks"].as_array().unwrap(), mcp_tasks_view["repositories"][0]["tasks"].as_array().unwrap());
        assert_eq!(rest_adopted.len(), lines.len(), "{rest_tasks_view}");
        assert_eq!(mcp_adopted.len(), lines.len(), "{mcp_tasks_view}");
        for rest in rest_adopted {
            let line_id = rest["spec_change_task_id"].as_str().unwrap();
            let over_mcp = mcp_adopted.iter().find(|t| t["spec_change_task_id"] == line_id).unwrap_or_else(|| panic!("MCP lacks the task of line {line_id}"));
            let checklist_line = rest_tasks.iter().find(|t| t["id"] == line_id).unwrap();
            assert!(rest["fields"].is_object() && over_mcp["fields"].is_object(), "an adopted task carries its line's fields: {rest} / {over_mcp}");
            assert_eq!(rest["number"], checklist_line["number"]);
            assert_eq!(rest["number"], over_mcp["number"]);
            for key in ["description", "model", "model_note", "requirements", "depends_on", "evidence", "proof", "trap"] {
                assert_eq!(rest["fields"].get(key), checklist_line.get(key), "REST adopted `{key}` differs from the checklist line");
                assert_eq!(over_mcp["fields"].get(key), checklist_line.get(key), "MCP adopted `{key}` differs from the checklist line");
            }
        }
    }
