use super::*;

struct ReuseCase<'a> {
    spec_text: &'a str,
    tasks_yaml: &'a str,
    suite_commands: serde_json::Value,
    results: Vec<(&'a str, &'a str)>,
    requirement_id: &'a str,
    verification_context: &'a str,
}

struct ReuseFixture {
    app: axum::Router,
    agent: String,
    session: String,
    pool: sqlx::PgPool,
    state: AppState,
    _repo_root: tempfile::TempDir,
    repo_id: RepoId,
    sha: String,
    candidate: common::Oid,
    mr_id: Uuid,
    suite_execution_id: Uuid,
    scenario_key: String,
    request: serde_json::Value,
    jobs: Arc<std::sync::Mutex<Vec<(String, Vec<Vec<String>>)>>>,
}

async fn acceptance_reuse_fixture(case: ReuseCase<'_>) -> ReuseFixture {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;

    // The validation Job, without a cluster: record every dispatch so the
    // assertion can see whether the acceptance request reserved a physical
    // execution at all.
    let jobs: Arc<std::sync::Mutex<Vec<(String, Vec<Vec<String>>)>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = jobs.clone();
    state.validation_job_runner = Some(Arc::new(move |sha: String, _image: String, commands: Vec<agentgw::ValidationCommand>| {
        let commands: Vec<Vec<String>> = commands.into_iter().map(|command| command.command).collect();
        seen.lock().unwrap().push((sha, commands.clone()));
        Box::pin(async move {
            Ok(agentgw::ValidateProposedChangeOutput {
                succeeded: true,
                outcome: "completed".into(),
                logs: "running 1 test\ntest acc::tests::the_one ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n".into(),
                sandbox_profile: "isolated".into(),
                implementation_sha: None,
                check_context: None,
                evidence_url: None,
                task_id: None,
                reused_identities: Vec::new(),
                source_execution_ids: Vec::new(),
            })
        })
    }));

    let pool = state.db_pool.clone();
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    // An org-less repository: the write-shaped tool resolves to
    // AllowedUnscoped, the same standing a real agent PAT holds here.
    state.metadata.create_repository(repo_id, common::RepoPath::new(format!("acc-reuse-{}", Uuid::new_v4().simple())).unwrap(), None, "/tmp/unused").await.unwrap();

    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        &[
            git::FileOp::Write { path: "openspec/changes/acc-change/specs/acc-cap/spec.md".to_owned(), mode: git::FileMode::Regular, content: case.spec_text.as_bytes().to_vec() },
            git::FileOp::Write { path: ".platform/tasks.yaml".to_owned(), mode: git::FileMode::Regular, content: case.tasks_yaml.as_bytes().to_vec() },
        ],
    ).await.unwrap();
    let base = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), &[],
        git::Signature { name: "author".to_owned(), email: "author@example.invalid".to_owned() },
        "the base",
    ).await.unwrap();
    let sha = state.git_backend.create_commit(
        repo_id, tree, &[base.clone()],
        git::Signature { name: "author".to_owned(), email: "author@example.invalid".to_owned() },
        "the candidate",
    ).await.unwrap().to_string();

    // The trusted general suite: one succeeded `agent/validate` execution on
    // the same exact SHA whose structured manifest reports the declared test
    // identities — the same facts the Merge Gate already trusts (task 1.2
    // ingestion, migration 0272).
    let suite_execution_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO validation_execution (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, status, stage, runner) \
         VALUES ($1, $2, $3, $4, $5, encode(sha256('suite'::bytea), 'hex'), 'suite-fixture', 'succeeded', 'terminal', 'local')",
    )
    .bind(suite_execution_id)
    .bind(repo_id.as_uuid())
    .bind("suite-subject")
    .bind(&sha)
    // The suite execution record declares the very task the scenario binds to.
    .bind(serde_json::json!({"check_context": "agent/validate", "commands": case.suite_commands}))
    .execute(&pool)
    .await
    .unwrap();
    let identities: Vec<&str> = case.results.iter().map(|(identity, _)| *identity).collect();
    let passed = case.results.iter().filter(|(_, status)| *status == "passed").count() as u64;
    let failed = case.results.iter().filter(|(_, status)| *status == "failed").count() as u64;
    let ignored = case.results.iter().filter(|(_, status)| *status == "ignored").count() as u64;
    let results: Vec<serde_json::Value> = case.results.iter().map(|(identity, status)| {
        serde_json::json!({ "identity": identity, "status": status, "attempt": 1, "package": "acc", "target": "lib", "duration_ms": 1 })
    }).collect();
    let manifest = serde_json::json!({
        "schema_version": verification_results::SCHEMA_VERSION,
        "execution_id": suite_execution_id.to_string(),
        "candidate_sha": sha,
        "toolchain": "test",
        "target": "test",
        "features": [],
        "test_filters": identities,
        "package": "acc",
        "producer": "validation_runner",
        "attempt": 1,
        "results": results,
        "expected_identities": identities,
        "invocations": [],
        "counts": { "passed": passed, "failed": failed, "ignored": ignored, "executed": case.results.len() as u64 },
        "complete": true,
        "zero_executed": false,
        "evidence_ok": true,
        "issues": []
    });
    let manifest_sha256 = verification_results::manifest_digest(&manifest);
    sqlx::query(
        "INSERT INTO verification_manifest (execution_id, candidate_sha, manifest, manifest_sha256, completeness, authenticity, provenance, independence_residual) \
         VALUES ($1, $2, $3, $4, true, false, true, '')",
    )
    .bind(suite_execution_id)
    .bind(&sha)
    .bind(&manifest)
    .bind(&manifest_sha256)
    .execute(&pool)
    .await
    .unwrap();
    for (identity, status) in &case.results {
        sqlx::query(
            "INSERT INTO verification_result (execution_id, identity, attempt, package, target, status, manifest_sha256) \
             VALUES ($1, $2, 1, 'acc', 'lib', $3, $4)",
        )
        .bind(suite_execution_id)
        .bind(identity)
        .bind(status)
        .bind(&manifest_sha256)
        .execute(&pool)
        .await
        .unwrap();
    }

    // The Agent Run behind the acceptance request, with its persisted risk
    // policy decision (the fail-closed baseline).
    let subject = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status) VALUES ($1, $2, $3, 'agent', 'opencode', 'created')",
    )
    .bind(run_id)
    .bind(repo_id.as_uuid())
    .bind(&subject)
    .execute(&pool)
    .await
    .unwrap();
    let facts = serde_json::json!({
        "repository_count": 1,
        "file_count": 0,
        "sensitive_path_count": 0,
        "changes_security": false,
        "changes_infrastructure": false,
        "changes_public_api": false,
        "changes_shared_dependency": false,
        "protected_branch": false,
        "required_check_count": 0,
        "contains_deletion": false,
        "contains_binary": false,
        "changes_permission_mode": false
    });
    let decision = serde_json::json!({
        "policy_version": "test",
        "risk_class": "MEDIUM",
        "allow": true,
        "human_gate_required": false,
        "reasons": [],
        "allowed_tools": [],
        "allowed_path_globs": [],
        "sandbox_profile": "isolated",
        "budget_profile": "default",
        "required_checks": []
    });
    sqlx::query(
        "INSERT INTO agent_run_policy_decision (id, agent_run_id, policy_version, risk_class, facts, decision) VALUES ($1, $2, 3, 'MEDIUM', $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(run_id)
    .bind(&facts)
    .bind(&decision)
    .execute(&pool)
    .await
    .unwrap();

    let capability = spec::parse("acc-cap", case.spec_text).unwrap();
    let requirement = capability.requirements.iter().find(|r| r.id.as_str() == case.requirement_id).unwrap();
    let scenario = &requirement.scenarios[0];
    let scenario_key = spec::scenario_key(case.requirement_id, &requirement.text, &scenario.name, &scenario.text);

    let agent = format!("Bearer {}", auth::pat::create_agent_scoped(
        &pool, &subject, "acceptance agent", None,
        auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run_id), mcp_connections: None },
    ).await.unwrap().token);
    // The Merge Gate reads the candidate through a merge request: `main` stays on the base,
    // the open MR and its provenance pin change `acc-change` to the candidate head.
    let candidate = common::Oid::new(sha.clone()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/main", common::Oid::new("0".repeat(40)).unwrap(), base.clone()).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/acc", common::Oid::new("0".repeat(40)).unwrap(), candidate.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/acc", "acceptance reuse", "", "cag-agent", false, None).await.unwrap();
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("acc-reuse-system-{}", system_id.as_uuid()))
        .bind(format!("acc_reuse_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(&sha).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'acc-change', $4)")
        .bind(Uuid::new_v4()).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&sha).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, (SELECT id FROM spec_change WHERE slug = 'acc-change' AND system_id = $2), $3, 'IN_PROGRESS')")
        .bind(repository_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'acceptance reuse fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id).execute(&pool).await.unwrap();

    let app = build_app(state.clone());
    let session = mcp_initialize(&app).await;
    let request = serde_json::json!({
        "repo_id": repo_id.as_uuid(),
        "agent_run_id": run_id,
        "ref": sha,
        "image": "test-image",
        "spec_path": "openspec/changes/acc-change/specs/acc-cap/spec.md",
        "capability_id": "acc-cap",
        "requirement_id": case.requirement_id,
        "scenario_key": scenario_key,
        "verification_context": case.verification_context,
    });
    ReuseFixture {
        app, agent, session, pool, state, _repo_root: repo_root, repo_id, sha, candidate, mr_id,
        suite_execution_id, scenario_key, request, jobs,
    }
}

/// EE-1 acceptance-reuse correction (task 1.1, REQ-UVE-004/006/007): the real
/// MCP `run_required_acceptance` entry point must consult the trusted
/// verification results of the general suite before reserving anything.
/// When the suite already executed every test identity the scenario declares
/// on the exact candidate SHA with a compatible configuration, the acceptance
/// evidence comes from the acceptance projection and **no physical Job is
/// created** — no dispatched runner, no second validation_execution record.
#[tokio::test]
async fn run_required_acceptance_with_full_suite_coverage_creates_no_job() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Один тест закрывает сценарий\n<!-- id: REQ-ACC-001 -->\n\nСценарий приёмки должен закрываться результатом общего suite без отдельного acceptance Job.\n\n#### Scenario: Приёмка из общего suite\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-one; command=cargo test --locked -p acc --lib acc::tests::the_one -->\n- **WHEN** общий suite успешно исполнил объявленный тест на exact candidate SHA\n- **THEN** acceptance evidence формируется из результата suite\n";
    let tasks_yaml = "tasks:\n  - id: acc-one\n    type: test\n    contexts: [ci/acc-one]\n    command: [\"cargo\", \"test\", \"--locked\", \"-p\", \"acc\", \"--lib\", \"acc::tests::the_one\"]\n";
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        suite_commands: serde_json::json!([{"id": "acc-one", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::the_one"]}]),
        results: vec![("acc::tests::the_one", "passed")],
        requirement_id: "REQ-ACC-001",
        verification_context: "ci/acc-one",
    }).await;

    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
    let structured = &out["result"]["structuredContent"];
    assert!(structured["succeeded"].as_bool().unwrap_or(false), "the acceptance request must succeed: {out}");
    assert_eq!(
        structured["source_execution_ids"], serde_json::json!([f.suite_execution_id.to_string()]),
        "the answer must name the trusted execution the evidence came from: {out}"
    );
    assert_eq!(structured["reused_identities"], serde_json::json!(["acc::tests::the_one"]), "{out}");

    // REQ-UVE-006: the full coverage came from the suite — no physical Job.
    let dispatched = f.jobs.lock().unwrap();
    assert!(dispatched.is_empty(), "a fully covered acceptance must not dispatch a Job: {dispatched:?}");
    drop(dispatched);
    let (executions,): (i64,) = sqlx::query_as("SELECT count(*) FROM validation_execution WHERE repo_id = $1 AND id <> $2")
        .bind(f.repo_id.as_uuid())
        .bind(f.suite_execution_id)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(executions, 0, "a fully covered acceptance must not create a second validation execution record");

    // The Check Run cites the source execution, and the planner's intent is a closed,
    // durable `executed` fact: a repeated request finds it and replays nothing.
    let check_context = format!("acceptance/{}/ci/acc-one", f.scenario_key);
    let check: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT status, conclusion, details_json FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = $3",
    )
    .bind(f.repo_id.as_uuid()).bind(&f.sha).bind(&check_context).fetch_one(&f.pool).await.unwrap();
    assert_eq!((check.0.as_str(), check.1.as_str()), ("completed", "success"));
    assert_eq!(check.2["execution_id"], serde_json::json!(f.suite_execution_id.to_string()), "{}", check.2);
    assert_eq!(check.2["reused"], serde_json::json!(true));
    assert_eq!(check.2["acceptance_projection"]["state"], serde_json::json!("satisfied"), "{}", check.2);
    let durable: (String, String) = sqlx::query_as(
        "SELECT i.state, r.state FROM verification_workload_intent i \
         JOIN verification_identity_reservation r ON r.workload_hash = i.workload_hash \
         WHERE i.repo_id = $1 AND i.candidate_sha = $2",
    )
    .bind(f.repo_id.as_uuid()).bind(&f.sha).fetch_one(&f.pool).await.unwrap();
    assert_eq!(durable, ("succeeded".to_owned(), "executed".to_owned()));

    let again = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request).await;
    assert!(again["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false), "a repeated request must succeed: {again}");
    assert_eq!(again["result"]["structuredContent"]["source_execution_ids"], serde_json::json!([f.suite_execution_id.to_string()]), "{again}");
    let dispatched = f.jobs.lock().unwrap();
    assert!(dispatched.is_empty(), "a repeated fully covered acceptance must not dispatch a Job: {dispatched:?}");
    drop(dispatched);

    // The authoritative Merge Gate accepts the formed evidence: no required-scenario blocker.
    let blockers = spec_traceability::required_scenario_blockers(
        &f.pool, f.state.git_backend.as_ref(), f.state.check_runs.as_ref(), f.mr_id, f.repo_id, &f.candidate, "main",
    ).await.unwrap();
    assert!(blockers.is_empty(), "the Merge Gate must accept reused acceptance evidence: {blockers:?}");
}

/// EE-1 acceptance-reuse correction (task 1.2, REQ-UVE-005): partial coverage
/// executes only the missing test of the scenario's task; the test already
/// passed by the general suite is not rerun.
#[tokio::test]
async fn run_required_acceptance_with_partial_suite_coverage_runs_only_missing_test() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Частичное покрытие\n<!-- id: REQ-ACC-002 -->\n\nСценарий приёмки с двумя проверками: одна уже покрыта общим suite, недостающая исполняется отдельно.\n\n#### Scenario: Частичное покрытие suite\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-two; command=cargo test --locked -p acc --lib acc::tests::first -->\n- **WHEN** общий suite успешно исполнил только часть объявленных проверок\n- **THEN** acceptance запускает только недостающую проверку\n";
    let tasks_yaml = "tasks:\n  - id: acc-two\n    type: test\n    contexts: [ci/acc-two]\n    command: [\"sh\", \"-lc\", \"cargo test --locked -p acc --lib acc::tests::first && cargo test --locked -p acc --lib acc::tests::second\"]\n";
    let reported = "acc::tests::second";
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        suite_commands: serde_json::json!([{"id": "acc-two", "command": ["sh", "-lc", "cargo test --locked -p acc --lib acc::tests::first && cargo test --locked -p acc --lib acc::tests::second"]}]),
        results: vec![("acc::tests::first", "passed")],
        requirement_id: "REQ-ACC-002",
        verification_context: "ci/acc-two",
    }).await;

    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request).await;
    assert!(out["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false), "the acceptance request must succeed: {out}");
    let dispatched = f.jobs.lock().unwrap();
    assert_eq!(dispatched.len(), 1, "a partially covered acceptance must run the missing test exactly once: {dispatched:?}");
    let commands = &dispatched[0].1;
    assert_eq!(commands.len(), 1, "only the task with the missing test is executed: {commands:?}");
    let rendered = commands[0].join(" ");
    assert!(rendered.contains(reported), "the missing test must be executed: {rendered}");
    assert!(!rendered.contains("acc::tests::first"), "the test already passed by the suite must not be rerun: {rendered}");
}
