    use super::reserve_task_action_budget;
    use sqlx::PgPool;
    use uuid::Uuid;

    async fn task(pool: &PgPool) -> Uuid {
        let repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("budget-{repo_id}"))
            .bind(format!("/tmp/{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject) VALUES ($1, $2, 'budget test', 'test')")
            .bind(task_id)
            .bind(repo_id)
            .execute(pool)
            .await
            .unwrap();
        let run_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness) VALUES ($1, $2, $3, 'test', 'agent', 'test')",
        )
        .bind(run_id)
        .bind(repo_id)
        .bind(task_id)
        .execute(pool)
        .await
        .unwrap();
        for _ in 0..2 {
            sqlx::query(
                "INSERT INTO agent_run_policy_evaluation (id, agent_run_id, action, verdict, policy_version, risk_class, facts, decision, reason) \
                 VALUES ($1, $2, 'propose_file_change', 'allow', 'test', 'LOW', '{}'::jsonb, '{}'::jsonb, 'historical')",
            )
            .bind(Uuid::new_v4())
            .bind(run_id)
            .execute(pool)
            .await
            .unwrap();
        }
        task_id
    }

    #[tokio::test]
    async fn override_changes_apply_to_the_next_reservation_without_resetting_consumption() {
        let pool = test_support::ephemeral_db_pool().await;
        let task_id = task(&pool).await;

        let mut tx = pool.begin().await.unwrap();
        assert_eq!(reserve_task_action_budget(&mut tx, task_id, 1).await.unwrap(), (0, 1, false));
        tx.commit().await.unwrap();

        let mut tx = pool.begin().await.unwrap();
        assert_eq!(reserve_task_action_budget(&mut tx, task_id, 1).await.unwrap(), (1, 1, true));
        tx.commit().await.unwrap();

        // A repository override raised after exhaustion takes effect on this
        // next evaluation. The consumed count remains one; it is not reset.
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(reserve_task_action_budget(&mut tx, task_id, 3).await.unwrap(), (1, 3, false));
        tx.commit().await.unwrap();

        // Zero removes only the budget refusal. It remains an unlimited
        // accounting mode, and switching back to finite still sees history.
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(reserve_task_action_budget(&mut tx, task_id, 0).await.unwrap(), (2, 0, false));
        tx.commit().await.unwrap();

        let mut tx = pool.begin().await.unwrap();
        assert_eq!(reserve_task_action_budget(&mut tx, task_id, 2).await.unwrap(), (3, 2, true));
        tx.commit().await.unwrap();

        let (consumed, limit): (i64, i64) = sqlx::query_as("SELECT consumed_actions, action_limit FROM agent_task_budget WHERE task_id = $1")
            .bind(task_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((consumed, limit), (3, 2));

        let historical_evaluations: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_policy_evaluation WHERE agent_run_id IN (SELECT id FROM agent_run WHERE agent_task_id = $1)")
            .bind(task_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(historical_evaluations, 2, "changing the effective budget must not rewrite prior policy decisions");
    }
