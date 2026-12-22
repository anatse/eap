use super::*;

struct ReuseCase<'a> {
    spec_text: &'a str,
    tasks_yaml: &'a str,
    suite_commands: serde_json::Value,
    results: Vec<(&'a str, &'a str)>,
    requirement_id: &'a str,
    verification_context: &'a str,
    /// Task 1.3: when set, every dispatched Job waits until the gate opens —
    /// lets a test pin the interleaving of concurrent acceptance requests.
    gate: Option<tokio::sync::watch::Receiver<bool>>,
    /// Task 1.5 (collection correction): padding lines appended to the
    /// runner's collected log, to exercise logs larger than the bounded
    /// diagnostics.
    log_padding_lines: usize,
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

    // The validation Job, without a cluster: record every dispatch and emit a
    // log the platform ingestion honestly trusts (enumeration markers bound to
    // the declared invocations + matching per-test outcomes), so a physical
    // execution lands the same trusted facts a real runner would produce.
    let jobs: Arc<std::sync::Mutex<Vec<(String, Vec<Vec<String>>)>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = jobs.clone();
    let gate = case.gate.clone();
    let case_log_padding = case.log_padding_lines;
    state.validation_job_runner = Some(Arc::new(move |sha: String, _image: String, commands: Vec<agentgw::ValidationCommand>| {
        // Task ids for the enumeration markers, in dispatch order.
        let tasks: Vec<(String, Vec<String>)> = commands
            .iter()
            .map(|command| (command.id.clone(), command.command.clone()))
            .collect();
        let argvs: Vec<Vec<String>> = tasks.iter().map(|(_, argv)| argv.clone()).collect();
        seen.lock().unwrap().push((sha.clone(), argvs));
        let mut logs = String::new();
        let mut passed = 0u64;
        for (id, argv) in &tasks {
            logs += &format!("TASK_RESULT id={id} status=started\n");
            for (seq, invocation) in verification_results::enumeration_invocations(argv).into_iter().enumerate() {
                let filters = verification_results::declared_test_filters(&invocation);
                logs += &format!("VERIFICATION_LIST_BEGIN task={id} seq={seq}\n");
                for identity in &filters {
                    logs += &format!("{identity}: test\n");
                }
                logs += &format!("VERIFICATION_LIST_END task={id} seq={seq}\n");
                for identity in &filters {
                    logs += &format!("test {identity} ... ok\n");
                    passed += 1;
                }
            }
            logs += &format!("test result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n");
            logs += &format!("TASK_RESULT id={id} status=success exit_code=0 ts=1\n");
        }
        for line in 0..case_log_padding {
            logs += &format!("[padding-{line:06}] {}\n", "x".repeat(120));
        }
        let gate = gate.clone();
        Box::pin(async move {
            if let Some(mut gate) = gate {
                // Hold the execution `running` until the test opens the gate,
                // so concurrent requests meet a live durable owner.
                while !*gate.borrow_and_update() {
                    if gate.changed().await.is_err() {
                        break;
                    }
                }
            }
            Ok(agentgw::ValidateProposedChangeOutput {
                execution_id: None,
                succeeded: true,
                outcome: "completed".into(),
                logs,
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
    // Per-invocation collection completeness (EE-1 collection correction): an
    // invocation is complete when every identity its own enumeration lists
    // was collected as passed.
    let invocations: Vec<serde_json::Value> = case.suite_commands.as_array().unwrap_or(&Vec::new()).iter().map(|command| {
        let argv: Vec<String> = command["command"].as_array().map(|a| a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
        let mut entries = Vec::new();
        for (seq, invocation) in verification_results::enumeration_invocations(&argv).into_iter().enumerate() {
            let filters = verification_results::declared_test_filters(&invocation);
            let complete = !filters.is_empty() && filters.iter().all(|filter| {
                case.results.iter().any(|(identity, status)| identity == filter && *status == "passed")
            });
            entries.push(serde_json::json!({
                "task_id": command["id"], "seq": seq, "command": invocation,
                "list_command": format!("{invocation} -- --list"),
                "expected_identities": filters, "complete": complete,
            }));
        }
        entries
    }).collect::<Vec<Vec<serde_json::Value>>>().into_iter().flatten().collect();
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
        "invocations": invocations,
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
             VALUES ($1, $2, 1, 'acc', 'lib', $3, $4) ON CONFLICT (execution_id, identity, attempt) DO NOTHING",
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
        gate: None,
        log_padding_lines: 0,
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
        gate: None,
        log_padding_lines: 0,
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

#[tokio::test]
async fn queued_acceptance_returns_a_durable_execution_id() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Частичное покрытие\n<!-- id: REQ-ACC-002 -->\n\nСценарий приёмки с двумя проверками: одна уже покрыта общим suite, недостающая исполняется отдельно.\n\n#### Scenario: Частичное покрытие suite\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-two; command=cargo test --locked -p acc --lib acc::tests::first -->\n- **WHEN** общий suite успешно исполнил только часть объявленных проверок\n- **THEN** acceptance запускает только недостающую проверку\n";
    let tasks_yaml = "tasks:\n  - id: acc-two\n    type: test\n    contexts: [ci/acc-two]\n    command: [\"sh\", \"-lc\", \"cargo test --locked -p acc --lib acc::tests::first && cargo test --locked -p acc --lib acc::tests::second\"]\n";
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        suite_commands: serde_json::json!([{"id": "acc-two", "command": ["sh", "-lc", "cargo test --locked -p acc --lib acc::tests::first && cargo test --locked -p acc --lib acc::tests::second"]}]),
        results: vec![("acc::tests::first", "passed")],
        requirement_id: "REQ-ACC-002",
        verification_context: "ci/acc-two",
        gate: None,
        log_padding_lines: 0,
    }).await;

    let occupied = Uuid::new_v4();
    let run = Uuid::parse_str(f.request["agent_run_id"].as_str().unwrap()).unwrap();
    sqlx::query(
        "INSERT INTO validation_execution
         (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, runner)
         SELECT $1, e.repo_id, r.subject, e.implementation_sha, e.manifest, e.manifest_sha256, $2, e.runner
         FROM validation_execution e CROSS JOIN agent_run r WHERE e.id = $3 AND r.id = $4",
    )
    .bind(occupied)
    .bind(occupied.to_string())
    .bind(f.suite_execution_id)
    .bind(run)
    .execute(&f.pool)
    .await
    .unwrap();
    let refused = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
    assert!(refused.to_string().contains("validation execution quota reached"), "{refused}");
    let states: Vec<String> = sqlx::query_scalar("SELECT state FROM verification_workload_intent WHERE repo_id = $1")
        .bind(f.repo_id.as_uuid())
        .fetch_all(&f.pool)
        .await
        .unwrap();
    assert!(!states.is_empty());
    assert!(states.iter().all(|state| state == "planned"), "{states:?}");
    sqlx::query("DELETE FROM validation_execution WHERE id = $1").bind(occupied).execute(&f.pool).await.unwrap();

    let mut request = f.request.clone();
    request["queue_only"] = serde_json::json!(true);
    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", request).await;
    let result = &out["result"]["structuredContent"];
    assert_eq!(result["outcome"], "queued", "{out}");
    assert_eq!(result["succeeded"], false, "{out}");
    let id = Uuid::parse_str(result["execution_id"].as_str().expect("pollable execution ID")).unwrap();
    let (status, manifest): (String, serde_json::Value) = sqlx::query_as(
        "SELECT status, manifest FROM validation_execution WHERE id = $1 AND repo_id = $2",
    )
    .bind(id)
    .bind(f.repo_id.as_uuid())
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(status, "queued");
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM verification_workload_intent WHERE repo_id = $1 AND state = 'queued'")
        .bind(f.repo_id.as_uuid())
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(queued > 0);
    assert!(manifest["acceptance"]["scenario_fingerprint"].is_string());
    assert!(!manifest["acceptance_workloads"].as_array().unwrap().is_empty());
    assert!(f.jobs.lock().unwrap().is_empty());
}

/// A second agent (own subject and run) on the fixture's repository, so a
/// test can drive genuinely concurrent acceptance requests from two
/// principals — the shape the 4.1 measurement actually saw.
async fn extra_agent(f: &ReuseFixture, name: &str) -> (String, String, serde_json::Value) {
    let subject = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status) VALUES ($1, $2, $3, 'agent', 'opencode', 'created')")
        .bind(run_id).bind(f.repo_id.as_uuid()).bind(&subject).execute(&f.pool).await.unwrap();
    let facts = serde_json::json!({
        "repository_count": 1, "file_count": 0, "sensitive_path_count": 0, "changes_security": false,
        "changes_infrastructure": false, "changes_public_api": false, "changes_shared_dependency": false,
        "protected_branch": false, "required_check_count": 0, "contains_deletion": false,
        "contains_binary": false, "changes_permission_mode": false
    });
    let decision = serde_json::json!({
        "policy_version": "test", "risk_class": "MEDIUM", "allow": true, "human_gate_required": false,
        "reasons": [], "allowed_tools": [], "allowed_path_globs": [], "sandbox_profile": "isolated",
        "budget_profile": "default", "required_checks": []
    });
    sqlx::query("INSERT INTO agent_run_policy_decision (id, agent_run_id, policy_version, risk_class, facts, decision) VALUES ($1, $2, 3, 'MEDIUM', $3, $4)")
        .bind(Uuid::new_v4()).bind(run_id).bind(&facts).bind(&decision).execute(&f.pool).await.unwrap();
    let agent = format!("Bearer {}", auth::pat::create_agent_scoped(
        &f.pool, &subject, name, None,
        auth::pat::AgentScope { repo_ids: Some(vec![f.repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run_id), mcp_connections: None },
    ).await.unwrap().token);
    let mut request = f.request.clone();
    request["agent_run_id"] = serde_json::json!(run_id);
    // A separate MCP session: two concurrent tools/calls sharing one session
    // would reuse the same JSON-RPC id and their responses would collide.
    let session = mcp_initialize(&f.app).await;
    (agent, session, request)
}

async fn wait_for_dispatch(jobs: &std::sync::Mutex<Vec<(String, Vec<Vec<String>>)>>, expected: usize) {
    for _ in 0..200 {
        {
            let dispatched = jobs.lock().unwrap();
            if dispatched.len() >= expected {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("expected {expected} dispatched Job(s), got none in time");
}

fn scenario_keys(spec_text: &str, requirement_id: &str) -> Vec<String> {
    let capability = spec::parse("acc-cap", spec_text).unwrap();
    let requirement = capability.requirements.iter().find(|r| r.id.as_str() == requirement_id).unwrap();
    requirement
        .scenarios
        .iter()
        .map(|scenario| spec::scenario_key(requirement_id, &requirement.text, &scenario.name, &scenario.text))
        .collect()
}

async fn check_run(f: &ReuseFixture, context: &str) -> (String, String, serde_json::Value) {
    sqlx::query_as(
        "SELECT status, conclusion, details_json FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = $3",
    )
    .bind(f.repo_id.as_uuid()).bind(&f.sha).bind(context).fetch_one(&f.pool).await.unwrap()
}

/// EE-1 correction task 1.3 (D-3, REQ-UVE-007): two concurrent acceptance
/// requests with identical test obligations — different scenario keys, two
/// principals — share ONE physical execution. The second request waits on the
/// durable owner instead of dispatching a second Job, and both check
/// contexts end up citing the same execution.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_acceptance_requests_with_identical_obligations_share_one_execution() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Одинаковые обязательства\n<!-- id: REQ-ACC-003 -->\n\nДва сценария с одинаковыми обязательствами дают одно физическое исполнение.\n\n#### Scenario: Первый запрос\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-one; command=cargo test --locked -p acc --lib acc::tests::dup_one -->\n- **WHEN** первый запрос объявляет приёмку\n- **THEN** обязательства исполняются один раз\n\n#### Scenario: Второй запрос\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-one; command=cargo test --locked -p acc --lib acc::tests::dup_one -->\n- **WHEN** второй запрос объявляет ту же приёмку\n- **THEN** он переиспользует исполнение первого\n";
    let tasks_yaml = "tasks:\n  - id: acc-one\n    type: test\n    contexts: [ci/acc-one]\n    command: [\"cargo\", \"test\", \"--locked\", \"-p\", \"acc\", \"--lib\", \"acc::tests::dup_one\"]\n";
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        // The suite covers a different test: the obligation is not pre-covered.
        suite_commands: serde_json::json!([{"id": "acc-other", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::other"]}]),
        results: vec![("acc::tests::other", "passed")],
        requirement_id: "REQ-ACC-003",
        verification_context: "ci/acc-one",
        gate: None,
        log_padding_lines: 0,
    }).await;
    let keys = scenario_keys(spec_text, "REQ-ACC-003");
    assert_eq!(keys.len(), 2);
    let (agent_b, session_b, request_b) = extra_agent(&f, "second acceptance agent").await;
    let mut request_a = f.request.clone();
    request_a["scenario_key"] = serde_json::json!(keys[0]);
    let mut request_b = request_b;
    request_b["scenario_key"] = serde_json::json!(keys[1]);

    let fa = async {
        let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", request_a).await;
        out
    };
    let fb = async {
        let out = mcp_call_tool(&f.app, &session_b, Some(&agent_b), "run_required_acceptance", request_b).await;
        out
    };
    let (out_a, out_b) = tokio::join!(fa, fb);
    for (name, out) in [("a", &out_a), ("b", &out_b)] {
        assert!(
            out["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false),
            "concurrent request {name} must succeed on the shared execution: {out}"
        );
    }

    // Exactly one physical execution record and at most one dispatch.
    let dispatched = f.jobs.lock().unwrap();
    assert!(dispatched.len() <= 1, "identical obligations must not dispatch two Jobs: {dispatched:?}");
    drop(dispatched);
    let (executions,): (i64,) = sqlx::query_as("SELECT count(*) FROM validation_execution WHERE repo_id = $1 AND id <> $2")
        .bind(f.repo_id.as_uuid()).bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(executions, 1, "concurrent identical acceptance requests must share one execution record");

    // Both check contexts cite the same execution with a success conclusion.
    let mut cited = Vec::new();
    for key in &keys {
        let context = format!("acceptance/{key}/ci/acc-one");
        let check = check_run(&f, &context).await;
        assert_eq!((check.0.as_str(), check.1.as_str()), ("completed", "success"), "context {context}: {}", check.2);
        cited.push(check.2["execution_id"].as_str().unwrap().to_owned());
    }
    assert_eq!(cited[0], cited[1], "both requests must cite the same shared execution: {cited:?}");
}

/// EE-1 correction task 1.3 (REQ-UVE-007): while the durable owner of a
/// workload is executing (intent `queued`, live lease), a concurrent
/// acceptance request with overlapping obligations withholds the held
/// identities, dispatches nothing of its own, and reuses the owner's landed
/// trusted results through durable ownership.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_acceptance_request_withholds_held_identities_and_reuses_the_owner() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Пересекающиеся обязательства\n<!-- id: REQ-ACC-004 -->\n\nПока владелец обязательств исполняется, пересекающийся запрос не диспетчеризует их повторно.\n\n#### Scenario: Владелец проверки\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-ov; command=cargo test --locked -p acc --lib acc::tests::ov_one acc::tests::ov_two -->\n- **WHEN** первый запрос исполняет проверки\n- **THEN** они остаются за ним\n\n#### Scenario: Пересекающийся запрос\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-ov; command=cargo test --locked -p acc --lib acc::tests::ov_one acc::tests::ov_two -->\n- **WHEN** второй запрос объявляет те же проверки\n- **THEN** он переиспользует исполнение владельца\n";
    let tasks_yaml = "tasks:\n  - id: acc-ov\n    type: test\n    contexts: [ci/acc-ov]\n    command: [\"cargo\", \"test\", \"--locked\", \"-p\", \"acc\", \"--lib\", \"acc::tests::ov_one\", \"acc::tests::ov_two\"]\n";
    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        suite_commands: serde_json::json!([{"id": "acc-other", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::other"]}]),
        results: vec![("acc::tests::other", "passed")],
        requirement_id: "REQ-ACC-004",
        verification_context: "ci/acc-ov",
        gate: Some(gate_rx),
        log_padding_lines: 0,
    }).await;
    let keys = scenario_keys(spec_text, "REQ-ACC-004");
    let (agent_b, session_b, mut request_b) = extra_agent(&f, "overlapping acceptance agent").await;
    let mut request_a = f.request.clone();
    request_a["scenario_key"] = serde_json::json!(keys[0]);
    request_b["scenario_key"] = serde_json::json!(keys[1]);

    // The owner starts first; the gate holds its Job `running`, so a live
    // durable owner exists while the overlapping request plans.
    let app = f.app.clone();
    let session = f.session.clone();
    let agent_a = f.agent.clone();
    let owner = tokio::spawn(async move {
        mcp_call_tool(&app, &session, Some(&agent_a), "run_required_acceptance", request_a).await
    });
    wait_for_dispatch(&f.jobs, 1).await;

    // Give the overlapping request time to reach its held/waiting state while
    // the owner is still running, then open the gate.
    let overlapping = tokio::spawn({
        let app = f.app.clone();
        let session_b = session_b.clone();
        async move { mcp_call_tool(&app, &session_b, Some(&agent_b), "run_required_acceptance", request_b).await }
    });
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    gate_tx.send(true).unwrap();
    let (owned, overlapping) = (owner.await.unwrap(), overlapping.await.unwrap());
    for (name, out) in [("owner", &owned), ("overlap", &overlapping)] {
        assert!(
            out["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false),
            "request {name} must succeed: {out}"
        );
    }

    // Exactly one physical execution: the owner's. The overlapping request
    // dispatched nothing and cites the owner's execution.
    let dispatched = f.jobs.lock().unwrap();
    assert_eq!(dispatched.len(), 1, "the held identities must not be re-dispatched: {dispatched:?}");
    drop(dispatched);
    let (executions,): (i64,) = sqlx::query_as("SELECT count(*) FROM validation_execution WHERE repo_id = $1 AND id <> $2")
        .bind(f.repo_id.as_uuid()).bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(executions, 1, "one durable owner means one execution record");
    let overlap_execution = overlapping["result"]["structuredContent"]["source_execution_ids"][0].as_str().unwrap().to_owned();
    let (exec_id,): (Uuid,) = sqlx::query_as("SELECT id FROM validation_execution WHERE repo_id = $1 AND id <> $2")
        .bind(f.repo_id.as_uuid()).bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(overlap_execution, exec_id.to_string(), "the overlapping request must cite the owner's execution: {overlapping}");
    let owner_context = format!("acceptance/{}/ci/acc-ov", keys[0]);
    let check = check_run(&f, &owner_context).await;
    assert_eq!((check.0.as_str(), check.1.as_str()), ("completed", "success"), "owner check run: {}", check.2);

    // Both identities are durable `executed` facts of the one workload.
    let (reserved,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM verification_identity_reservation WHERE workload_hash IN (SELECT workload_hash FROM verification_workload_intent WHERE repo_id = $1 AND candidate_sha = $2) AND state <> 'executed'",
    )
    .bind(f.repo_id.as_uuid()).bind(&f.sha).fetch_one(&f.pool).await.unwrap();
    assert_eq!(reserved, 0, "every obligation must be a durable executed fact");
}

/// EE-1 correction task 1.3 (REQ-UVE-007): an expired foreign lease never
/// allows re-dispatch by itself — without reconciliation the request fails
/// closed and dispatches nothing.
#[tokio::test]
async fn expired_foreign_lease_blocks_redispatch_until_reconciliation() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Истёкший lease\n<!-- id: REQ-ACC-005 -->\n\nИстечение чужого lease само по себе не разрешает повторную диспетчеризацию.\n\n#### Scenario: Владелец потерян\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-one; command=cargo test --locked -p acc --lib acc::tests::exp_one -->\n- **WHEN** чужой lease на обязательство истёк без reconciliation\n- **THEN** запрос не диспетчеризует исполнение\n";
    let tasks_yaml = "tasks:\n  - id: acc-one\n    type: test\n    contexts: [ci/acc-one]\n    command: [\"cargo\", \"test\", \"--locked\", \"-p\", \"acc\", \"--lib\", \"acc::tests::exp_one\"]\n";
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        suite_commands: serde_json::json!([{"id": "acc-other", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::other"]}]),
        results: vec![("acc::tests::other", "passed")],
        requirement_id: "REQ-ACC-005",
        verification_context: "ci/acc-one",
        gate: None,
        log_padding_lines: 0,
    }).await;

    // A foreign workload owns the obligation, its lease has expired, and no
    // reconciliation happened: the outcome of the old execution is unknown.
    let config_hash = metadata::verification_identity::execution_config_hash(
        &serde_json::json!({"command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::exp_one"]}),
    );
    // A real workload hash: the column carries a hash check constraint.
    let foreign_workload = metadata::verification_identity::workload_identity_hash(
        &f.repo_id.as_uuid().to_string(), &f.sha, &["acc::tests::exp_one".to_owned()], &config_hash,
    );
    sqlx::query(
        "INSERT INTO verification_workload_intent (workload_hash, repo_id, candidate_sha, test_identities, execution_config, execution_config_hash, build_identity_hash, state) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'lost')",
    )
    .bind(&foreign_workload).bind(f.repo_id.as_uuid()).bind(&f.sha)
    .bind(serde_json::json!(["acc::tests::exp_one"]))
    .bind(serde_json::json!({"command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::exp_one"]}))
    .bind(&config_hash)
    .bind("0".repeat(64))
    .execute(&f.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO verification_identity_reservation (repo_id, identity, config_hash, workload_hash, state, lease_expires_at) \
         VALUES ($3, 'acc::tests::exp_one', $1, $2, 'reserved', $4)",
    )
    .bind(&config_hash).bind(&foreign_workload)
    .bind(f.repo_id.as_uuid())
    .bind(chrono::Utc::now() - chrono::Duration::seconds(3600))
    .execute(&f.pool).await.unwrap();

    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
    assert!(
        out["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false) == false && out["error"] != serde_json::Value::Null,
        "an unreconciled expired lease must fail closed: {out}"
    );

    // Nothing was dispatched and no execution was created.
    let dispatched = f.jobs.lock().unwrap();
    assert!(dispatched.is_empty(), "an expired lease must not be re-dispatched: {dispatched:?}");
    drop(dispatched);
    let (executions,): (i64,) = sqlx::query_as("SELECT count(*) FROM validation_execution WHERE repo_id = $1 AND id <> $2")
        .bind(f.repo_id.as_uuid()).bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(executions, 0, "an expired lease must not create an execution record");

    // The reservation is still withheld: only reconciliation frees it.
    let (state,): (String,) = sqlx::query_as(
        "SELECT r.state FROM verification_identity_reservation r WHERE r.workload_hash = $1",
    )
    .bind(&foreign_workload).fetch_one(&f.pool).await.unwrap();
    assert_eq!(state, "reserved", "the expired reservation must stay withheld until reconciliation");
}

/// EE-1 correction task 1.4 (REQ-UVE-009): a suite result that is not a pass
/// for the declared identity — ignored, failed, incomplete, zero-test,
/// conflicting, on another SHA, behind an incompatible configuration or a
/// tampered manifest — never stands in as positive acceptance evidence: the
/// request falls back to the physical path (design D-4).
async fn reuse_fixture_with_suite_manifest(filter: &str, mut manifest_overrides: serde_json::Value, results: Vec<(&str, &str)>) -> ReuseFixture {
    // Reservation rows are keyed by (identity, config) without the repo, so
    // every case needs its own declared identity.
    let spec_text = format!("## ADDED Requirements\n\n### Requirement: Один тест закрывает сценарий\n<!-- id: REQ-ACC-006 -->\n\nТолько пройденный результат объявленной проверки даёт положительное evidence.\n\n#### Scenario: Только пройденный тест\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-one; command=cargo test --locked -p acc --lib {filter} -->\n- **WHEN** suite не выполнил объявленный тест успешно\n- **THEN** acceptance не создаёт положительное evidence\n");
    let tasks_yaml = format!("tasks:\n  - id: acc-one\n    type: test\n    contexts: [ci/acc-one]\n    command: [\"cargo\", \"test\", \"--locked\", \"-p\", \"acc\", \"--lib\", \"{filter}\"]\n");
    let mut f = acceptance_reuse_fixture(ReuseCase {
        spec_text: &spec_text,
        tasks_yaml: &tasks_yaml,
        suite_commands: serde_json::json!([{"id": "acc-one", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", filter]}]),
        results,
        requirement_id: "REQ-ACC-006",
        verification_context: "ci/acc-one",
        gate: None,
        log_padding_lines: 0,
    }).await;
    // Patch the suite execution's ingested manifest with the overrides.
    if manifest_overrides.is_object() {
        let mut manifest: serde_json::Value = sqlx::query_scalar("SELECT manifest FROM verification_manifest WHERE execution_id = $1")
            .bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
        if let Some(over) = manifest_overrides.as_object_mut() {
            if let Some(results_override) = over.remove("results") {
                manifest["results"] = results_override;
            }
            for (key, value) in over {
                manifest[key.as_str()] = value.clone();
            }
        }
        let manifest_sha256 = verification_results::manifest_digest(&manifest);
        sqlx::query("UPDATE verification_manifest SET manifest = $1, manifest_sha256 = $2 WHERE execution_id = $3")
            .bind(&manifest).bind(&manifest_sha256).bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
        // The verification_result rows are the durable attempt record; keep
        // them in sync with the overridden statuses (same trusted store).
        sqlx::query("DELETE FROM verification_result WHERE execution_id = $1").bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
        if let Some(rows) = manifest["results"].as_array() {
            for row in rows {
                sqlx::query("INSERT INTO verification_result (execution_id, identity, attempt, package, target, status, manifest_sha256) VALUES ($1, $2, $3, 'acc', 'lib', $4, $5) ON CONFLICT (execution_id, identity, attempt) DO NOTHING")
                    .bind(f.suite_execution_id)
                    .bind(row["identity"].as_str().unwrap_or(""))
                    .bind(row["attempt"].as_i64().unwrap_or(1))
                    .bind(row["status"].as_str().unwrap_or("passed"))
                    .bind(&manifest_sha256)
                    .execute(&f.pool).await.unwrap();
            }
        }
        let _ = &mut f;
    }
    f
}

/// Fail-closed matrix (REQ-UVE-009/010): each scenario must NOT reuse — the
/// request takes the physical path and the answer carries no reuse-backed
/// positive evidence.
#[tokio::test]
async fn non_passed_suite_results_never_back_acceptance_evidence() {
    struct Case {
        name: &'static str,
        filter: &'static str,
        overrides: serde_json::Value,
        completeness: Option<bool>,
        results: Vec<(&'static str, &'static str)>,
    }
    let cases = vec![
        // An ignored exact result may not be covered by a passing substring sibling.
        Case {
            name: "ignored exact identity",
            filter: "acc::tests::one_ignored",
            completeness: None,
            overrides: serde_json::json!({
                "results": [
                    {"identity": "acc::tests::one_ignored", "status": "ignored", "attempt": 1, "package": "acc", "target": "lib", "duration_ms": 1},
                    {"identity": "acc::tests::one_ignored_extra", "status": "passed", "attempt": 1, "package": "acc", "target": "lib", "duration_ms": 1}
                ],
                "expected_identities": ["acc::tests::one_ignored", "acc::tests::one_ignored_extra"],
                "counts": {"passed": 1, "failed": 0, "ignored": 1, "executed": 1}
            }),
            results: vec![("acc::tests::one_ignored", "ignored"), ("acc::tests::one_ignored_extra", "passed")],
        },
        Case {
            name: "failed identity",
            filter: "acc::tests::one_failed",
            completeness: None,
            overrides: serde_json::json!({
                "counts": {"passed": 0, "failed": 1, "ignored": 0, "executed": 1}
            }),
            results: vec![("acc::tests::one_failed", "failed")],
        },
        Case {
            name: "incomplete manifest",
            filter: "acc::tests::one_incomplete",
            overrides: serde_json::Value::Null,
            completeness: Some(false),
            results: vec![("acc::tests::one_incomplete", "passed")],
        },
        Case {
            name: "zero-test manifest",
            filter: "acc::tests::one_zero",
            completeness: None,
            overrides: serde_json::json!({
                "results": [],
                "expected_identities": [],
                "counts": {"passed": 0, "failed": 0, "ignored": 0, "executed": 0},
                "zero_executed": true
            }),
            results: vec![],
        },
        Case {
            name: "conflicting attempts",
            filter: "acc::tests::one_conflict",
            completeness: None,
            overrides: serde_json::json!({
                "results": [
                    {"identity": "acc::tests::one_conflict", "status": "passed", "attempt": 1, "package": "acc", "target": "lib", "duration_ms": 1},
                    {"identity": "acc::tests::one_conflict", "status": "failed", "attempt": 1, "package": "acc", "target": "lib", "duration_ms": 1}
                ],
                "counts": {"passed": 1, "failed": 1, "ignored": 0, "executed": 2}
            }),
            results: vec![("acc::tests::one_conflict", "passed"), ("acc::tests::one_conflict", "failed")],
        },
    ];
    for case in &cases {
        let f = reuse_fixture_with_suite_manifest(case.filter, case.overrides.clone(), case.results.clone()).await;
        if let Some(completeness) = case.completeness {
            if completeness {
                sqlx::query("UPDATE verification_manifest SET completeness = $1 WHERE execution_id = $2")
                    .bind(completeness).bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
            } else {
                // The declared invocation's own collection is marked
                // incomplete: in the workload-scoped model that is the
                // fail-closed signal (the whole-suite column is audit-only).
                sqlx::query("UPDATE verification_manifest SET manifest = jsonb_set(manifest, '{invocations}', $1::jsonb) WHERE execution_id = $2")
                    .bind(serde_json::json!([{
                        "task_id": "acc-one", "seq": 0,
                        "command": "cargo test --locked -p acc --lib acc::tests::one_incomplete",
                        "list_command": "cargo test --locked -p acc --lib acc::tests::one_incomplete -- --list",
                        "expected_identities": ["acc::tests::one_incomplete"],
                        "complete": false,
                    }]))
                    .bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
            }
        }
        let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
        let structured = &out["result"]["structuredContent"];
        let reused = structured["reused_identities"].as_array().map(|a| !a.is_empty()).unwrap_or(false)
            || structured["source_execution_ids"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
        assert!(
            !reused,
            "case {:?}: a non-passed suite result must not back positive acceptance evidence: {out}",
            case.name
        );
        let dispatched = f.jobs.lock().unwrap();
        let dispatched_len = dispatched.len();
        drop(dispatched);
        assert_eq!(dispatched_len, 1, "case {:?}: without trusted reuse the physical path must run: {out}", case.name);
    }
}

/// REQ-UVE-010 / design D-4: an execution record of another SHA, or one whose
/// declared configuration is incompatible with the scenario's, never stands
/// in; and the authoritative Merge Gate shares the same verdict (a fabricated
/// `reused` Check Run citing such an execution stays blocked).
#[tokio::test]
async fn foreign_sha_and_incompatible_configuration_never_reuse() {
    // Another SHA: rewrite the suite execution record to a different commit.
    let f = reuse_fixture_with_suite_manifest("acc::tests::one_foreign", serde_json::Value::Null, vec![("acc::tests::one_foreign", "passed")]).await;
    let other_sha = "a".repeat(40);
    sqlx::query("UPDATE verification_manifest SET candidate_sha = $1 WHERE execution_id = $2")
        .bind(&other_sha).bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
    sqlx::query("UPDATE verification_manifest SET manifest = jsonb_set(manifest, '{candidate_sha}', to_jsonb($1::text)) WHERE execution_id = $2")
        .bind(&other_sha).bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
    let structured = &out["result"]["structuredContent"];
    assert!(
        structured["source_execution_ids"].as_array().map(|a| a.is_empty()).unwrap_or(true),
        "another SHA's execution must not be reused: {out}"
    );

    // Incompatible configuration: the same identity, but the record's declared
    // command carries an extra target — not the scenario's declared invocation.
    let f = reuse_fixture_with_suite_manifest("acc::tests::one_incompat", serde_json::Value::Null, vec![("acc::tests::one_incompat", "passed")]).await;
    sqlx::query("UPDATE validation_execution SET manifest = jsonb_set(manifest, '{commands}', $1::jsonb) WHERE id = $2")
        .bind(serde_json::json!([{"id": "acc-one", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "--nocapture", "acc::tests::one_incompat"]}]))
        .bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request).await;
    let structured = &out["result"]["structuredContent"];
    assert!(
        structured["source_execution_ids"].as_array().map(|a| a.is_empty()).unwrap_or(true),
        "an incompatible configuration must not be reused: {out}"
    );
}

/// REQ-UVE-009 (single logic, design D-5): the authoritative Merge Gate and
/// the acceptance reuse decision share one predicate — when a suite manifest
/// stops supporting the reuse predicate, a previously accepted reused Check
/// Run turns into a gate blocker on the very same stored facts.
#[tokio::test]
async fn merge_gate_shares_the_reuse_verdict_with_acceptance() {
    let f = reuse_fixture_with_suite_manifest("acc::tests::one_gate", serde_json::Value::Null, vec![("acc::tests::one_gate", "passed")]).await;
    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
    assert!(
        out["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false),
        "a genuinely passed suite result must back the acceptance: {out}"
    );
    let blockers = spec_traceability::required_scenario_blockers(
        &f.pool, f.state.git_backend.as_ref(), f.state.check_runs.as_ref(), f.mr_id, f.repo_id, &f.candidate, "main",
    ).await.unwrap();
    assert!(blockers.is_empty(), "the gate must accept honest reused evidence: {blockers:?}");

    // The stored facts change: the manifest no longer supports test-based
    // evidence (incomplete collection). No historical record is rewritten —
    // but the gate's verdict must flip on the same predicate acceptance used.
    sqlx::query("UPDATE verification_manifest SET manifest = jsonb_set(manifest, '{invocations,0,complete}', 'false') WHERE execution_id = $1")
        .bind(f.suite_execution_id).execute(&f.pool).await.unwrap();
    let blockers = spec_traceability::required_scenario_blockers(
        &f.pool, f.state.git_backend.as_ref(), f.state.check_runs.as_ref(), f.mr_id, f.repo_id, &f.candidate, "main",
    ).await.unwrap();
    assert!(
        !blockers.is_empty(),
        "the gate must refuse reuse-backed evidence once the shared predicate refuses it: {blockers:?}"
    );
}

/// REQ-UVE-010: historical records are never rewritten — a second store for
/// the same execution with a different manifest is a reported conflict, and
/// the original binding stays untouched.
#[tokio::test]
async fn historical_verification_records_are_never_rewritten() {
    let f = reuse_fixture_with_suite_manifest("acc::tests::one_hist", serde_json::Value::Null, vec![("acc::tests::one_hist", "passed")]).await;
    let (original_sha256,): (String,) = sqlx::query_as("SELECT manifest_sha256 FROM verification_manifest WHERE execution_id = $1")
        .bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    let (original_results,): (i64,) = sqlx::query_as("SELECT count(*) FROM verification_result WHERE execution_id = $1")
        .bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();

    let repository = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    let row = metadata::VerificationManifestRow {
        execution_id: f.suite_execution_id,
        candidate_sha: f.sha.clone(),
        manifest: serde_json::json!({"results": [{"identity": "acc::tests::one_hist", "status": "failed", "attempt": 1}]}),
        manifest_sha256: "b".repeat(64),
        completeness: true,
        authenticity: false,
        provenance: true,
        independence_residual: String::new(),
    };
    let outcome = repository.store_verification_manifest(&row).await.unwrap();
    assert_eq!(outcome, metadata::VerificationStoreOutcome::Conflict, "a different manifest for a stored execution is a conflict");
    let (sha256,): (String,) = sqlx::query_as("SELECT manifest_sha256 FROM verification_manifest WHERE execution_id = $1")
        .bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(sha256, original_sha256, "the stored manifest binding must stay untouched");
    let (results,): (i64,) = sqlx::query_as("SELECT count(*) FROM verification_result WHERE execution_id = $1")
        .bind(f.suite_execution_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(results, original_results, "collected results are never overwritten");
}

/// EE-1 collection correction (task 1.5, REQ-UVE-001/002): the complete
/// collected log of an execution — even one that exceeds the bounded
/// diagnostics — is durably stored in BlobStore and bound to the execution
/// record with a verified digest and size. Diagnostics stay bounded and are
/// display-only; the stored log carries the runner's full output, first line
/// to last.
#[tokio::test]
async fn full_validation_log_is_durably_stored_and_bound() {
    let spec_text = "## ADDED Requirements\n\n### Requirement: Один тест закрывает сценарий\n<!-- id: REQ-ACC-007 -->\n\nПолный лог исполнения сохраняется долговечно и привязывается к записи.\n\n#### Scenario: Только пройденный тест\n<!-- acceptance: required -->\n<!-- verify: context=ci/acc-one; command=cargo test --locked -p acc --lib acc::tests::the_one -->\n- **WHEN** acceptance исполняет объявленный тест\n- **THEN** полный лог сохранён в BlobStore с проверкой дайджеста\n";
    let tasks_yaml = "tasks:\n  - id: acc-one\n    type: test\n    contexts: [ci/acc-one]\n    command: [\"cargo\", \"test\", \"--locked\", \"-p\", \"acc\", \"--lib\", \"acc::tests::the_one\"]\n";
    let f = acceptance_reuse_fixture(ReuseCase {
        spec_text,
        tasks_yaml,
        // No trusted suite coverage for this identity: the acceptance takes
        // the physical path, which produces a collected log to store.
        suite_commands: serde_json::json!([{"id": "acc-other", "command": ["cargo", "test", "--locked", "-p", "acc", "--lib", "acc::tests::other"]}]),
        results: vec![("acc::tests::other", "passed")],
        requirement_id: "REQ-ACC-007",
        verification_context: "ci/acc-one",
        gate: None,
        log_padding_lines: 900, // ~110 KiB of collected log: far over the 64 KiB diagnostics bound
    }).await;

    let out = mcp_call_tool(&f.app, &f.session, Some(&f.agent), "run_required_acceptance", f.request.clone()).await;
    assert!(
        out["result"]["structuredContent"]["succeeded"].as_bool().unwrap_or(false),
        "the acceptance must succeed: {out}"
    );
    let (exec_id,): (Uuid,) = sqlx::query_as(
        "SELECT id FROM validation_execution WHERE repo_id = $1 AND implementation_sha = $2 AND id <> $3",
    )
    .bind(f.repo_id.as_uuid()).bind(&f.sha).bind(f.suite_execution_id)
    .fetch_one(&f.pool).await.unwrap();

    let repository = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    let view = repository.view_in_repo(f.repo_id, exec_id).await.unwrap();
    let blob = view.log_blob.expect("the full collected log must be durably bound to the execution record");
    assert_eq!(
        blob.key,
        format!("validation-logs/{}/{exec_id}.log", f.repo_id.as_uuid()),
        "the log blob key is repo- and execution-scoped"
    );
    assert!(blob.size > 64 * 1024, "this case's collected log exceeds the diagnostics bound: {}", blob.size);
    assert_eq!(blob.sha256.len(), 64);

    // The stored bytes are the complete output: digest-verified, first and
    // last content lines present.
    let stored = storage::read_verified(f.state.blob_store.as_ref(), &blob.key, &blob.sha256, blob.size as u64, (blob.size as u64) + 1)
        .await
        .expect("the stored log must match its binding");
    let stored = String::from_utf8_lossy(&stored).to_string();
    assert!(stored.contains("VERIFICATION_LIST_BEGIN task=acc-one seq=0"), "the enumeration marker survived: {}..", &stored[..stored.len().min(200)]);
    assert!(stored.contains("[padding-000000]"), "the head of the padding survived");
    assert!(stored.contains("[padding-000899]"), "the tail of the padding survived");
    assert!(stored.contains("test acc::tests::the_one ... ok"), "the test outcome survived");

    // Separation of concerns: the row's diagnostics stay bounded.
    assert!(
        view.logs.len() <= 64 * 1024 + 4096,
        "diagnostics must stay bounded: {}",
        view.logs.len()
    );
}
