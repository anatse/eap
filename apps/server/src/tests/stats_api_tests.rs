use super::*;

/// What a test needs of the statistics route: an application, a pool, and the organization tree
/// `root > child`, a sibling root, with one repository in each plus one the caller is denied and one with no organization.
struct StatsFixture {
    app: axum::Router,
    state: AppState,
    pool: sqlx::PgPool,
    subject: String,
    root: common::OrgId,
    sibling: common::OrgId,
    in_root: RepoId,
    in_child: RepoId,
    denied: RepoId,
    in_sibling: RepoId,
    without_org: RepoId,
    _repo_root: tempfile::TempDir,
}

async fn stats_fixture() -> StatsFixture {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let suffix = Uuid::new_v4().simple().to_string();
    let subject = format!("stats-reader-{suffix}");

    let org = |parent: Option<common::OrgId>, name: &str| {
        let state = state.clone();
        let slug = format!("{name}_{suffix}");
        let name = name.to_owned();
        async move {
            let id = common::OrgId::generate();
            state.organizations.create_organization(id, parent, &name, common::OrgSlug::new(slug).unwrap()).await.unwrap();
            id
        }
    };
    let root = org(None, "statsroot").await;
    let child = org(Some(root), "statschild").await;
    let sibling = org(None, "statssibling").await;
    bind_and_invalidate(&state, root, &subject, metadata::Role::Reader, metadata::Effect::Allow).await;

    let in_root = create_repo_in_org(&state, root, &format!("in-root-{suffix}")).await;
    let in_child = create_repo_in_org(&state, child, &format!("in-child-{suffix}")).await;
    let denied = create_repo_in_org(&state, root, &format!("denied-{suffix}")).await;
    let in_sibling = create_repo_in_org(&state, sibling, &format!("in-sibling-{suffix}")).await;
    bind_repo_and_invalidate(&state, root, denied, &subject, metadata::Role::Reader, metadata::Effect::Deny).await;
    let without_org = RepoId::generate();
    state.git_backend.create_repo(without_org).await.unwrap();
    state.metadata.create_repository(without_org, common::RepoPath::new(format!("no-org-{suffix}")).unwrap(), None, "/tmp/unused").await.unwrap();

    let app = build_app(state.clone());
    StatsFixture { app, state, pool, subject, root, sibling, in_root, in_child, denied, in_sibling, without_org, _repo_root: repo_root }
}

impl StatsFixture {
    /// A done task someone claimed, completed now.
    async fn done_task(&self, repo: RepoId) {
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, status, author_subject, claimed_at, completed_at) VALUES ($1, $2, 't', 'done', 'u', now() - interval '1 hour', now())")
            .bind(Uuid::new_v4())
            .bind(repo.as_uuid())
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// A completed run of `agent` under an agent token, finished now.
    async fn agent_run(&self, repo: RepoId, agent: &str) {
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status, started_at, finished_at) VALUES ($1, $2, $3, 'agent', 'h', 'completed', now() - interval '10 minutes', now())")
            .bind(Uuid::new_v4())
            .bind(repo.as_uuid())
            .bind(agent)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// A done task someone claimed, completed now, linked to `repository_change` when given. Returns its id.
    async fn linked_done_task(&self, repo: RepoId, repository_change: Option<Uuid>) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, status, author_subject, claimed_at, completed_at, repository_change_id) VALUES ($1, $2, 't', 'done', 'u', now() - interval '1 hour', now(), $3)")
            .bind(id)
            .bind(repo.as_uuid())
            .bind(repository_change)
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    /// A spec change archived now with a `spec` repository change in `repo`. Returns (spec change id, repository change id).
    async fn archived_spec(&self, repo: RepoId) -> (Uuid, Uuid) {
        let (system_id, spec_change_id, repository_change_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id)
            .bind(format!("stats-system-{system_id}"))
            .bind(format!("stats_sys_{}", &system_id.simple().to_string()[..16]))
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(repo.as_uuid())
            .bind(system_id)
            .bind("a".repeat(40))
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha, archived_at) VALUES ($1, $2, $3, 'stats-change', $4, now())")
            .bind(spec_change_id)
            .bind(system_id)
            .bind(repo.as_uuid())
            .bind("a".repeat(40))
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(repo.as_uuid())
            .execute(&self.pool)
            .await
            .unwrap();
        (spec_change_id, repository_change_id)
    }

    async fn merged_mr(&self, repo: RepoId) {
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status, merged_at) VALUES ($1,$2,$2,'main',$3,'Delivered','alice','merged', now())")
            .bind(Uuid::new_v4())
            .bind(repo.as_uuid())
            .bind(format!("b-{}", Uuid::new_v4()))
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// A run of `task` in `status`; `finished` runs ended now, and a `completed` one also started ten minutes before.
    async fn task_run(&self, repo: RepoId, task: Uuid, status: &str, finished: bool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status, started_at, finished_at, agent_task_id) VALUES ($1, $2, 'r', 'agent', 'h', $3, now() - interval '10 minutes', CASE WHEN $4 THEN now() END, $5)")
            .bind(id)
            .bind(repo.as_uuid())
            .bind(status)
            .bind(finished)
            .bind(task)
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    async fn entities(&self, auth: Option<&str>, scope: &str, figure: &str) -> (StatusCode, serde_json::Value) {
        let from = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let to = (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        get_json_as(&self.app, auth, &format!("/stats/entities?{scope}&from={from}&to={to}&figure={figure}")).await
    }

    async fn stats(&self, auth: Option<&str>, scope: &str) -> (StatusCode, serde_json::Value) {
        let from = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let to = (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        get_json_as(&self.app, auth, &format!("/stats?{scope}&from={from}&to={to}")).await
    }
}

/// REQ-SDB-002 / SDB-D3, D8: a node's answer is the readable repositories of its subtree, and says how many it left out. A repository the caller
/// is denied, one in a sibling node and one with no organization are in none of the sums; the child node's repository is.
#[tokio::test]
async fn a_node_counts_the_readable_repositories_of_its_subtree_and_names_the_ones_it_left_out() {
    let f = stats_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;
    // Weights 1, 2, 4, 8, 16: a sum names exactly which repositories it holds.
    for (repo, tasks) in [(f.in_root, 1), (f.in_child, 2), (f.denied, 4), (f.in_sibling, 8), (f.without_org, 16)] {
        for _ in 0..tasks {
            f.done_task(repo).await;
        }
    }
    f.agent_run(f.in_root, &format!("{}-agent-a", f.subject)).await;
    f.agent_run(f.in_child, &format!("{}-agent-b", f.subject)).await;
    f.agent_run(f.denied, &format!("{}-agent-hidden", f.subject)).await;

    let (status, body) = f.stats(Some(&alice), &format!("org_id={}", f.root.as_uuid())).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counters"]["tasks_done"], 3, "the root's and the child's repository, not the denied one, the sibling's or the one with no organization: {body}");
    assert_eq!(body["repositories_counted"], 2, "{body}");
    assert_eq!(body["repositories_skipped"], 1, "the denied repository is named, not hidden: {body}");
    // The suite shares one database, so other tests' repositories with no organization are in this number too: this fixture's own is one of them.
    assert!(body["repositories_outside_tree"].as_u64().is_some_and(|n| n >= 1), "an organization-less repository the caller may read is named: {body}");
    assert_eq!(body["agents"], 2, "the hidden repository's agent is not counted: {body}");
    assert_eq!(body["breakdown"]["agents"].as_array().unwrap().len(), 2, "{body}");
    assert_eq!(body["scope"]["kind"], "organization");

    // Under strict org scoping a repository with no organization is readable by nobody, so none is left to name outside the tree.
    f.state.authorizer.set_strict_org_scoping(true);
    let (status, body) = f.stats(Some(&alice), &format!("org_id={}", f.root.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repositories_outside_tree"], 0, "{body}");
    assert_eq!(body["counters"]["tasks_done"], 3, "{body}");
}

/// REQ-SDB-002: the answer for one repository is that repository's alone, even when it has no organization (SDB-D8); a repository the caller
/// is denied is a 403, not an empty answer.
#[tokio::test]
async fn a_repository_answers_for_itself_and_a_denied_one_is_forbidden() {
    let f = stats_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;
    f.done_task(f.in_root).await;
    f.done_task(f.in_child).await;

    let (status, body) = f.stats(Some(&alice), &format!("repo_id={}", f.in_root.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counters"]["tasks_done"], 1, "{body}");
    assert_eq!(body["repositories_counted"], 1);
    assert_eq!(body["repositories_skipped"], 0);
    assert!(body["repositories_outside_tree"].is_null(), "a repository has no tree to be outside of: {body}");
    assert_eq!(body["scope"]["kind"], "repository");

    for denied in [f.denied, f.in_sibling] {
        let (status, body) = f.stats(Some(&alice), &format!("repo_id={}", denied.as_uuid())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
    // A repository with no organization is answered like any other the caller may read (SDB-D8), and refused when the authorizer refuses it.
    f.done_task(f.without_org).await;
    let (status, body) = f.stats(Some(&alice), &format!("repo_id={}", f.without_org.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counters"]["tasks_done"], 1, "{body}");
    f.state.authorizer.set_strict_org_scoping(true);
    let (status, body) = f.stats(Some(&alice), &format!("repo_id={}", f.without_org.as_uuid())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = f.stats(Some(&alice), &format!("org_id={}", f.sibling.as_uuid())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a node the caller may not read: {body}");
}

/// An archived repository is still counted (SDB-D11): the work in the period was real.
#[tokio::test]
async fn an_archived_repository_is_still_counted() {
    let f = stats_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;
    f.done_task(f.in_root).await;
    sqlx::query("UPDATE repository SET archived_at = now() WHERE id = $1").bind(f.in_root.as_uuid()).execute(&f.pool).await.unwrap();

    let (status, body) = f.stats(Some(&alice), &format!("org_id={}", f.root.as_uuid())).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counters"]["tasks_done"], 1, "{body}");
    assert_eq!(body["repositories_counted"], 2, "{body}");
}

/// A request with no credentials is a 401, and a scope that is not exactly one of node and repository, or a period that does not run
/// forward, is a 400 that names the mistake.
#[tokio::test]
async fn a_request_without_credentials_is_401_and_a_malformed_scope_or_period_is_400() {
    let f = stats_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;
    let (org, repo) = (f.root.as_uuid(), f.in_root.as_uuid());

    let (status, _) = f.stats(None, &format!("org_id={org}")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = f.stats(Some(&alice), "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "neither: {body}");
    let (status, body) = f.stats(Some(&alice), &format!("org_id={org}&repo_id={repo}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "both: {body}");
    let (status, body) = get_json_as(&f.app, Some(&alice), &format!("/stats?org_id={org}&from=2026-10-02T00:00:00Z&to=2026-10-01T00:00:00Z")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "backwards: {body}");
    let (status, body) = get_json_as(&f.app, Some(&alice), &format!("/stats?org_id={org}&from=2026-10-01T00:00:00Z&to=2026-10-01T00:00:00Z")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "empty: {body}");
    let (status, _) = get_json_as(&f.app, Some(&alice), &format!("/stats?org_id={org}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "no period");
}

/// REQ-SDB-008: every number of `GET /stats` opens into exactly the entities it is made of. For each figure the list has as many entries as
/// the number, and its ids are the ones seeded in the readable repositories: the denied repository's tasks, specs, MRs and runs are in neither.
#[tokio::test]
async fn every_number_opens_into_exactly_the_entities_it_counts() {
    let f = stats_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;

    let (spec, spec_rc) = f.archived_spec(f.in_root).await;
    let by_spec = f.linked_done_task(f.in_root, Some(spec_rc)).await;
    let plain_a = f.linked_done_task(f.in_root, None).await;
    let plain_b = f.linked_done_task(f.in_child, None).await;
    // A task under the `operations` change has a repository change that is not a spec one: it is outside the specs.
    let operations_rc = Uuid::new_v4();
    sqlx::query("INSERT INTO repository_change (id, repo_id, status, kind) VALUES ($1, $2, 'IN_PROGRESS', 'operations')")
        .bind(operations_rc)
        .bind(f.in_child.as_uuid())
        .execute(&f.pool)
        .await
        .unwrap();
    let operations_task = f.linked_done_task(f.in_child, Some(operations_rc)).await;
    f.merged_mr(f.in_root).await;
    f.merged_mr(f.in_child).await;
    // A completed run and a failed one end now; a running one has not ended, so it is a run of the task's cost and of no period.
    let completed = f.task_run(f.in_root, by_spec, "completed", true).await;
    let failed = f.task_run(f.in_root, plain_a, "failed", true).await;
    let running = f.task_run(f.in_child, plain_b, "running", false).await;
    // The denied repository holds the same kinds of facts, which no list may carry.
    let (hidden_spec, hidden_rc) = f.archived_spec(f.denied).await;
    let hidden_task = f.linked_done_task(f.denied, Some(hidden_rc)).await;
    f.merged_mr(f.denied).await;
    let hidden_run = f.task_run(f.denied, hidden_task, "completed", true).await;

    let scope = format!("org_id={}", f.root.as_uuid());
    let (status, stats) = f.stats(Some(&alice), &scope).await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    assert_eq!(stats["definitions_version"], metadata::stats::DEFINITIONS_VERSION, "{stats}");
    let model_runs: u64 = stats["breakdown"]["models"].as_array().unwrap().iter().map(|m| m["runs"].as_u64().unwrap()).sum();

    let ids = |body: &serde_json::Value| {
        let mut ids: Vec<String> = body["entities"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_owned()).collect();
        ids.sort();
        ids
    };
    let sorted = |ids: &[Uuid]| {
        let mut ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        ids.sort();
        ids
    };
    // (figure, the number it opens, the ids that must be in it)
    let cases = [
        ("tasks_done", stats["counters"]["tasks_done"].as_u64().unwrap(), vec![by_spec, plain_a, plain_b, operations_task]),
        ("tasks_done_by_spec", stats["counters"]["tasks_done_by_spec"].as_u64().unwrap(), vec![by_spec]),
        ("tasks_done_outside_spec", stats["counters"]["tasks_done_outside_spec"].as_u64().unwrap(), vec![plain_a, plain_b, operations_task]),
        ("specs_implemented", stats["counters"]["specs_implemented"].as_u64().unwrap(), vec![spec]),
        ("merge_requests_merged", stats["counters"]["merge_requests_merged"].as_u64().unwrap(), vec![]),
        ("runs", model_runs, vec![completed, failed]),
        ("run_duration_samples", stats["run_duration"]["samples"].as_u64().unwrap(), vec![completed]),
        ("cost_runs", stats["cost"]["runs"].as_u64().unwrap(), vec![completed, failed, running]),
    ];
    for (figure, number, expected) in cases {
        let (status, body) = f.entities(Some(&alice), &scope, figure).await;
        assert_eq!(status, StatusCode::OK, "{figure}: {body}");
        assert_eq!(body["definitions_version"], metadata::stats::DEFINITIONS_VERSION, "{figure}: {body}");
        assert_eq!(body["count"].as_u64().unwrap(), number, "{figure}: the count is the number of /stats: {body}");
        assert_eq!(body["entities"].as_array().unwrap().len() as u64, number, "{figure}: the list has as many entries as the number: {body}");
        if figure == "merge_requests_merged" {
            assert_eq!(number, 2, "the two readable repositories' MRs, not the denied one's: {body}");
            continue;
        }
        assert_eq!(ids(&body), sorted(&expected), "{figure}: {body}");
        for hidden in [hidden_spec, hidden_task, hidden_run] {
            assert!(!ids(&body).contains(&hidden.to_string()), "{figure}: an entity of the denied repository is listed: {body}");
        }
    }

    // One repository answers the same way for itself, and a repository the caller is denied is refused.
    let (status, body) = f.entities(Some(&alice), &format!("repo_id={}", f.in_root.as_uuid()), "tasks_done").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), sorted(&[by_spec, plain_a]), "{body}");
    let (status, body) = f.entities(Some(&alice), &format!("repo_id={}", f.denied.as_uuid()), "tasks_done").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

/// The entities route needs credentials, a scope that is exactly one of node and repository, a known figure and a period that runs forward.
#[tokio::test]
async fn the_entities_route_refuses_what_it_cannot_answer() {
    let f = stats_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;
    let (org, repo) = (f.root.as_uuid(), f.in_root.as_uuid());

    let (status, _) = f.entities(None, &format!("org_id={org}"), "tasks_done").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = f.entities(Some(&alice), "", "tasks_done").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "neither: {body}");
    let (status, body) = f.entities(Some(&alice), &format!("org_id={org}&repo_id={repo}"), "tasks_done").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "both: {body}");
    let (status, body) = f.entities(Some(&alice), &format!("org_id={org}"), "no_such_figure").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown figure: {body}");
    let (status, body) = get_json_as(&f.app, Some(&alice), &format!("/stats/entities?org_id={org}&from=2026-10-02T00:00:00Z&to=2026-10-01T00:00:00Z&figure=runs")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "backwards: {body}");
}

/// A parent node with four children and a caller who reads the parent: `a` and `b` have the sample to lead, `small` is the fastest but did
/// four tasks, and `closed` is a child the caller is denied. `a` also holds a repository the caller is denied, with many tasks.
struct CompareFixture {
    app: axum::Router,
    pool: sqlx::PgPool,
    subject: String,
    parent: common::OrgId,
    unrelated_root: common::OrgId,
    a: common::OrgId,
    b: common::OrgId,
    small: common::OrgId,
}

async fn compare_fixture() -> CompareFixture {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let suffix = Uuid::new_v4().simple().to_string();
    let subject = format!("compare-reader-{suffix}");

    let org = |parent: Option<common::OrgId>, name: &'static str| {
        let state = state.clone();
        let slug = format!("{name}_{suffix}");
        async move {
            let id = common::OrgId::generate();
            state.organizations.create_organization(id, parent, name, common::OrgSlug::new(slug).unwrap()).await.unwrap();
            id
        }
    };
    let parent = org(None, "cmpparent").await;
    let a = org(Some(parent), "cmp_a").await;
    let b = org(Some(parent), "cmp_b").await;
    let small = org(Some(parent), "cmp_small").await;
    let closed = org(Some(parent), "cmp_closed").await;
    let unrelated_root = org(None, "cmpunrelated").await;
    bind_and_invalidate(&state, parent, &subject, metadata::Role::Reader, metadata::Effect::Allow).await;
    bind_and_invalidate(&state, closed, &subject, metadata::Role::Reader, metadata::Effect::Deny).await;

    // (node, tasks, minutes from claim to completion)
    for (node, name, tasks, minutes) in [(a, "a", 5, 60), (b, "b", 6, 120), (small, "small", 4, 10), (closed, "closed", 9, 1)] {
        let repo = create_repo_in_org(&state, node, &format!("{name}-{suffix}")).await;
        for _ in 0..tasks {
            done_task_taking(&pool, repo, minutes).await;
        }
    }
    let hidden = create_repo_in_org(&state, a, &format!("a-hidden-{suffix}")).await;
    bind_repo_and_invalidate(&state, a, hidden, &subject, metadata::Role::Reader, metadata::Effect::Deny).await;
    for _ in 0..100 {
        done_task_taking(&pool, hidden, 1).await;
    }
    // A repository directly under the parent with a repository-scoped binding: that makes a synthetic node under the parent, which is not a child.
    let direct = create_repo_in_org(&state, parent, &format!("direct-{suffix}")).await;
    bind_repo_and_invalidate(&state, parent, direct, &subject, metadata::Role::Reader, metadata::Effect::Allow).await;

    let app = build_app(state);
    CompareFixture { app, pool, subject, parent, unrelated_root, a, b, small }
}

/// A done task someone claimed, completed now, that took `minutes`.
async fn done_task_taking(pool: &sqlx::PgPool, repo: RepoId, minutes: i32) {
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, status, author_subject, claimed_at, completed_at) VALUES ($1, $2, 't', 'done', 'u', now() - make_interval(mins => $3), now())")
        .bind(Uuid::new_v4())
        .bind(repo.as_uuid())
        .bind(minutes)
        .execute(pool)
        .await
        .unwrap();
}

fn compare_uri(scope: &str) -> String {
    let from = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let to = (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    format!("/stats/compare?{scope}&from={from}&to={to}")
}

/// REQ-SDB-007 / SDB-D6: the siblings side by side, a leader per metric among the ones with five done tasks, and a node under the threshold shown
/// with the reason. The fastest node did four tasks and leads nothing; the child the caller is denied is counted, not shown; the denied repository
/// inside `a` adds nothing to `a`.
#[tokio::test]
async fn siblings_are_compared_and_a_node_under_the_threshold_is_shown_but_does_not_lead() {
    let f = compare_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;

    let (status, body) = get_json_as(&f.app, Some(&alice), &compare_uri(&format!("org_id={}", f.parent.as_uuid()))).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sample_threshold"], 5);
    assert_eq!(body["definitions_version"], metadata::stats::DEFINITIONS_VERSION, "{body}");
    assert_eq!(body["nodes_skipped"], 1, "the closed child is counted, not shown: {body}");
    let nodes = body["nodes"].as_array().unwrap();
    let node = |id: common::OrgId| nodes.iter().find(|n| n["org_id"] == id.as_uuid().to_string()).unwrap_or_else(|| panic!("node {} missing: {body}", id.as_uuid()));
    assert_eq!(nodes.len(), 3, "{body}");
    assert_eq!(node(f.a)["counters"]["tasks_done"], 5, "the hidden repository's 100 tasks are not in a: {body}");
    assert_eq!(node(f.a)["repositories_skipped"], 1, "{body}");
    assert_eq!(node(f.b)["counters"]["tasks_done"], 6);
    assert_eq!(node(f.small)["counters"]["tasks_done"], 4);
    assert_eq!(node(f.a)["leadership"]["may_lead"], true);
    assert_eq!(node(f.small)["leadership"]["may_lead"], false);
    assert!(node(f.small)["leadership"]["reason"].as_str().is_some_and(|r| r.contains("threshold")), "the reason is named: {body}");

    let leaders = body["leaders"].as_array().unwrap();
    let leader_of = |metric: &str| leaders.iter().find(|l| l["metric"] == metric).unwrap_or_else(|| panic!("no entry for {metric}: {body}"))["leaders"].clone();
    assert_eq!(leader_of("tasks_done"), serde_json::json!([f.b.as_uuid().to_string()]), "{body}");
    assert_eq!(leader_of("cycle_time_median"), serde_json::json!([f.a.as_uuid().to_string()]), "a took 60 minutes; the faster small is under the threshold: {body}");
    assert_eq!(leader_of("run_duration_median"), serde_json::json!([]), "no node has a run: {body}");
}

/// 401 without credentials, 403 on a parent the caller may not read, 400 on a missing or backwards period.
#[tokio::test]
async fn comparing_needs_credentials_the_right_to_read_the_parent_and_a_forward_period() {
    let f = compare_fixture().await;
    let alice = authenticated_as(&f.pool, &f.subject).await;

    let (status, _) = get_json_as(&f.app, None, &compare_uri(&format!("org_id={}", f.parent.as_uuid()))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = get_json_as(&f.app, Some(&alice), &compare_uri(&format!("org_id={}", f.unrelated_root.as_uuid()))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = get_json_as(&f.app, Some(&alice), &format!("/stats/compare?org_id={}&from=2026-10-02T00:00:00Z&to=2026-10-01T00:00:00Z", f.parent.as_uuid())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "backwards: {body}");
    let (status, _) = get_json_as(&f.app, Some(&alice), &format!("/stats/compare?org_id={}", f.parent.as_uuid())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "no period");
}
