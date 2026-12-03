    use sqlx::PgPool;
    use uuid::Uuid;

    /// Builds the minimal real FK chain a `agent_workspace_repository` row
    /// needs to exist at all: a System, its SPEC repository (so
    /// `spec_change.repo_id` resolves), one implementation repository, a
    /// `spec_change`, a `repository_change` scoping that implementation
    /// repository into it, and a workspace. Returns
    /// `(workspace_id, impl_repo_id, repository_change_id)` — everything a
    /// test needs to insert its own `agent_workspace_repository` row.
    async fn fixture(pool: &PgPool) -> (Uuid, Uuid, Uuid) {
        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id)
            .bind(format!("system-{system_id}"))
            .bind(system_id.simple().to_string())
            .execute(pool)
            .await
            .unwrap();

        let spec_repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(spec_repo_id)
            .bind(format!("spec-{spec_repo_id}"))
            .bind(format!("/tmp/{spec_repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')")
            .bind(spec_repo_id)
            .bind(system_id)
            .execute(pool)
            .await
            .unwrap();

        let impl_repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(impl_repo_id)
            .bind(format!("impl-{impl_repo_id}"))
            .bind(format!("/tmp/{impl_repo_id}"))
            .execute(pool)
            .await
            .unwrap();

        let spec_change_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'demo-change', 'deadbeef')",
        )
        .bind(spec_change_id)
        .bind(system_id)
        .bind(spec_repo_id)
        .execute(pool)
        .await
        .unwrap();

        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'READY')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(impl_repo_id)
            .execute(pool)
            .await
            .unwrap();

        let workspace_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by)              VALUES ($1, $2, $3, 'demo-workspace', 'agent/workspace', 'READY', 'test')",
        )
        .bind(workspace_id)
        .bind(system_id)
        .bind(spec_change_id)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, status)              VALUES ($1, $2, $3, 'agent/workspace/demo-change/demo-workspace', 'CREATED')",
        )
        .bind(workspace_id)
        .bind(repository_change_id)
        .bind(impl_repo_id)
        .execute(pool)
        .await
        .unwrap();

        (workspace_id, impl_repo_id, repository_change_id)
    }

    async fn insert_merge_request(pool: &PgPool, repo_id: Uuid) -> Uuid {
        let mr_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject)              VALUES ($1, $2, 'main', $2, 'agent/workspace/demo-change/demo-workspace', 'Demo', '', 'test')",
        )
        .bind(mr_id)
        .bind(repo_id)
        .execute(pool)
        .await
        .unwrap();
        mr_id
    }

    /// The DoD of task 1.1's own row: a merge request is reachable both
    /// from the workspace-repository row directly, and — via the join
    /// `design.md` decision Р2 specifies instead of a stored column — from
    /// its `repository_change`.
    #[tokio::test]
    async fn a_merge_request_is_reachable_from_its_workspace_repository_and_its_repository_change() {
        let pool = test_support::ephemeral_db_pool().await;
        let (workspace_id, impl_repo_id, repository_change_id) = fixture(&pool).await;
        let mr_id = insert_merge_request(&pool, impl_repo_id).await;

        sqlx::query("UPDATE agent_workspace_repository SET merge_request_id = $3, mr_status = 'OPENED' WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(impl_repo_id)
            .bind(mr_id)
            .execute(&pool)
            .await
            .unwrap();

        let direct: Uuid = sqlx::query_scalar("SELECT merge_request_id FROM agent_workspace_repository WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(impl_repo_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(direct, mr_id);

        // Р2: never a column on repository_change -- always this join.
        let via_repository_change: Uuid = sqlx::query_scalar(
            "SELECT merge_request_id FROM agent_workspace_repository WHERE repository_change_id = $1",
        )
        .bind(repository_change_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(via_repository_change, mr_id);
    }

    /// Design.md Р3: a `FAILED` merge-request attempt must always carry an
    /// explanation. Real Postgres error, not a Rust-level check — this is
    /// the constraint that keeps `mr_error` from silently going missing.
    #[tokio::test]
    async fn a_failed_mr_status_without_an_error_is_rejected_by_the_real_constraint() {
        let pool = test_support::ephemeral_db_pool().await;
        let (workspace_id, impl_repo_id, _) = fixture(&pool).await;

        let result = sqlx::query("UPDATE agent_workspace_repository SET mr_status = 'FAILED', mr_error = NULL WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(impl_repo_id)
            .execute(&pool)
            .await;
        let err = result.expect_err("a FAILED row with no mr_error must violate the real CHECK constraint");
        assert!(err.to_string().contains("agent_workspace_repository_mr_error_matches_status"), "unexpected error: {err}");
    }

    /// The mirror case: a non-`FAILED` status is not allowed to carry an
    /// error either, so a stale `mr_error` can never survive a retry that
    /// succeeds.
    #[tokio::test]
    async fn an_error_on_a_non_failed_status_is_rejected_by_the_real_constraint() {
        let pool = test_support::ephemeral_db_pool().await;
        let (workspace_id, impl_repo_id, _) = fixture(&pool).await;

        let result = sqlx::query("UPDATE agent_workspace_repository SET mr_status = 'OPENED', mr_error = 'stale failure' WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(impl_repo_id)
            .execute(&pool)
            .await;
        let err = result.expect_err("an OPENED row carrying an mr_error must violate the real CHECK constraint");
        assert!(err.to_string().contains("agent_workspace_repository_mr_error_matches_status"), "unexpected error: {err}");
    }

    /// Proves the CHECK constraint can actually reject something — the
    /// same "break it and watch it fail" discipline as the Rust-level
    /// tests elsewhere in this codebase, done here at the SQL level since
    /// the artifact under test is the constraint itself. A row that
    /// legitimately reports failure with its error still succeeds.
    #[tokio::test]
    async fn a_failed_mr_status_with_an_error_is_accepted() {
        let pool = test_support::ephemeral_db_pool().await;
        let (workspace_id, impl_repo_id, _) = fixture(&pool).await;

        sqlx::query("UPDATE agent_workspace_repository SET mr_status = 'FAILED', mr_error = 'branch protection rejected the push' WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(impl_repo_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// Design.md Р2's `ON DELETE SET NULL`: deleting the merge request
    /// clears the link rather than deleting the workspace-repository row it
    /// lives on or blocking the delete outright — the workspace's own
    /// branch-creation record must survive its merge request being removed.
    #[tokio::test]
    async fn deleting_the_merge_request_nulls_the_link_without_touching_the_branch_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let (workspace_id, impl_repo_id, _) = fixture(&pool).await;
        let mr_id = insert_merge_request(&pool, impl_repo_id).await;
        sqlx::query("UPDATE agent_workspace_repository SET merge_request_id = $3, mr_status = 'OPENED' WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(impl_repo_id)
            .bind(mr_id)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query("DELETE FROM merge_request WHERE id = $1").bind(mr_id).execute(&pool).await.unwrap();

        let (merge_request_id, branch_status): (Option<Uuid>, String) = sqlx::query_as(
            "SELECT merge_request_id, status FROM agent_workspace_repository WHERE workspace_id = $1 AND repo_id = $2",
        )
        .bind(workspace_id)
        .bind(impl_repo_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(merge_request_id, None, "the FK's own ON DELETE SET NULL must have cleared the link");
        assert_eq!(branch_status, "CREATED", "deleting the merge request must not touch the unrelated branch-creation record");
    }
