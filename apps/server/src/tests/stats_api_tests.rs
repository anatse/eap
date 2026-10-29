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
