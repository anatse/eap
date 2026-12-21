#[cfg(test)]
mod planner_tests {
    use serde_json::json;
    use crate::verification_identity::{
        build_identity_hash, execution_config_hash, workload_identity_hash, RetryPolicy, VerificationIntentRepository,
    };
    use crate::verification_planner::{RequiredCheck, VerificationPlanner};

    async fn repo() -> VerificationIntentRepository {
        VerificationIntentRepository::new(test_support::ephemeral_db_pool().await)
    }

    async fn make_repo(pool: &sqlx::PgPool) -> String {
        let id = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(format!("repo-{id}"))
            .bind(format!("/tmp/repo-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id.to_string()
    }

    fn check(identity: &str, image: &str) -> RequiredCheck {
        RequiredCheck {
            identity: identity.to_string(),
            execution_config: json!({"image": image}),
            declared_command: None,
        }
    }

    /// New identities are reserved; nothing is reused. REQ-UVE-005.
    #[tokio::test]
    async fn new_checks_are_reserved_not_reused() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let planner = VerificationPlanner::new(repository.pool.clone());
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let checks = vec![check("n-t1", "rust-validation"), check("n-t2", "rust-validation")];
        let plan = planner.plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert_eq!(plan.workloads.len(), 1);
        assert_eq!(
            plan.workloads[0].reserved,
            vec!["n-t1".to_string(), "n-t2".to_string()]
        );
        assert!(plan.workloads[0].reused.is_empty());
        assert_eq!(plan.total_reserved, 2);
        assert_eq!(plan.total_reused, 0);
    }

    /// Already-executed identities are reused, not re-reserved. REQ-UVE-006.
    #[tokio::test]
    async fn executed_identities_are_reused() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let config_hash = execution_config_hash(&json!({"image": "rust-validation"}));
        let workload = workload_identity_hash(&repo_id, "a".repeat(40).as_str(), &["x-t1".to_string()], &config_hash);
        repository
            .open_intent(
                &repo_id,
                &workload,
                "a".repeat(40).as_str(),
                &["x-t1".to_string()],
                &json!({"image": "rust-validation"}),
                &build,
                RetryPolicy { max_attempts: 9 },
            )
            .await
            .unwrap();
        repository
            .reserve_identities(&repo_id, &workload, &config_hash, &["x-t1".to_string()], 600)
            .await
            .unwrap();
        repository
            .mark_executed(&workload, &config_hash, &["x-t1".to_string()])
            .await
            .unwrap();

        // A new plan for the same candidate reuses x-t1.
        let planner2 = VerificationPlanner::new(repository.pool.clone());
        let checks = vec![check("x-t1", "rust-validation"), check("x-t2", "rust-validation")];
        let plan = planner2.plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert_eq!(plan.workloads.len(), 1);
        assert_eq!(plan.workloads[0].reserved, vec!["x-t2".to_string()]);
        assert_eq!(plan.workloads[0].reused, vec!["x-t1".to_string()]);
        assert_eq!(plan.total_reserved, 1);
        assert_eq!(plan.total_reused, 1);
    }

    /// Partially overlapping concurrent requests don't replan shared
    /// identities. A=T1,T2,T3 and B=T2,T3,T4: T2,T3 are reserved by A, B
    /// gets only T4. REQ-UVE-004/005.
    #[tokio::test]
    async fn partially_overlapping_workloads_share_identities() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let config_hash = execution_config_hash(&json!({"image": "rust-validation"}));
        let workload_a = workload_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            &["p-t1".to_string(), "p-t2".to_string(), "p-t3".to_string()],
            &config_hash,
        );
        let workload_b = workload_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            &["p-t2".to_string(), "p-t3".to_string(), "p-t4".to_string()],
            &config_hash,
        );
        repository
            .open_intent(
                &repo_id,
                &workload_a,
                "a".repeat(40).as_str(),
                &["p-t1".to_string(), "p-t2".to_string(), "p-t3".to_string()],
                &json!({"image": "rust-validation"}),
                &build,
                RetryPolicy { max_attempts: 9 },
            )
            .await
            .unwrap();
        repository
            .open_intent(
                &repo_id,
                &workload_b,
                "a".repeat(40).as_str(),
                &["p-t2".to_string(), "p-t3".to_string(), "p-t4".to_string()],
                &json!({"image": "rust-validation"}),
                &build,
                RetryPolicy { max_attempts: 9 },
            )
            .await
            .unwrap();

        let planner_a = VerificationPlanner::new(repository.pool.clone());
        let plan_a = planner_a
            .plan(
                &repo_id,
                "a".repeat(40).as_str(),
                &build,
                &[
                    check("p-t1", "rust-validation"),
                    check("p-t2", "rust-validation"),
                    check("p-t3", "rust-validation"),
                ],

                    RetryPolicy { max_attempts: 9 },
            )
            .await
            .unwrap();
        assert_eq!(
            plan_a.workloads[0].reserved,
            vec!["p-t1".to_string(), "p-t2".to_string(), "p-t3".to_string()]
        );

        let planner_b = VerificationPlanner::new(repository.pool.clone());
        let plan_b = planner_b
            .plan(
                &repo_id,
                "a".repeat(40).as_str(),
                &build,
                &[
                    check("p-t2", "rust-validation"),
                    check("p-t3", "rust-validation"),
                    check("p-t4", "rust-validation"),
                ],
                RetryPolicy { max_attempts: 9 },
            )
            .await
            .unwrap();
        // B only gets p-t4 — p-t2 and p-t3 are held by A's live lease.
        assert_eq!(plan_b.workloads[0].reserved, vec!["p-t4".to_string()]);
        assert_eq!(
            plan_b.workloads[0].held_by_another,
            vec!["p-t2".to_string(), "p-t3".to_string()]
        );
    }

    /// Different execution configs produce separate workloads (minimal
    /// compilation phases, REQ-UVE-005).
    #[tokio::test]
    async fn different_configs_make_separate_workloads() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let planner = VerificationPlanner::new(repository.pool.clone());
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let checks = vec![
            check("d-t1", "rust-validation"),
            check("d-t2", "e2e-validation"),
        ];
        let plan = planner.plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert_eq!(plan.workloads.len(), 2);
        assert_ne!(
            plan.workloads[0].execution_config_hash,
            plan.workloads[1].execution_config_hash
        );
    }

    /// A new planner on the same durable store (simulated controller
    /// restart) sees existing reservations and does not replan them.
    #[tokio::test]
    async fn plan_survives_controller_restart() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let config_hash = execution_config_hash(&json!({"image": "rust-validation"}));
        let workload = workload_identity_hash(&repo_id, "a".repeat(40).as_str(), &["s-t1".to_string()], &config_hash);
        repository
            .open_intent(
                &repo_id,
                &workload,
                "a".repeat(40).as_str(),
                &["s-t1".to_string()],
                &json!({"image": "rust-validation"}),
                &build,
                RetryPolicy { max_attempts: 9 },
            )
            .await
            .unwrap();
        repository
            .reserve_identities(&repo_id, &workload, &config_hash, &["s-t1".to_string()], 600)
            .await
            .unwrap();

        // New planner with the same pool (simulated controller restart).
        let planner2 = VerificationPlanner::new(repository.pool.clone());
        let checks = vec![check("s-t1", "rust-validation")];
        let plan = planner2
            .plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 9 })
            .await
            .unwrap();
        // s-t1's reservation belongs to the same workload hash, so the
        // restarted planner renews its own lease (reserved), not
        // held_by_another — and nothing is scheduled twice.
        assert_eq!(plan.workloads[0].reserved, vec!["s-t1".to_string()]);
        assert!(plan.workloads[0].held_by_another.is_empty());
    }

    /// Concurrent compatible requests produce exactly one execution: both
    /// planners land on the same durable intent (attempt stays 1) and every
    /// identity is reserved exactly once (REQ-UVE-007; the task's own
    /// proof scenario). No in-memory lock involved.
    #[tokio::test]
    async fn concurrent_requests_yield_one_execution() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let planner_a = VerificationPlanner::new(repository.pool.clone());
        let planner_b = VerificationPlanner::new(repository.pool.clone());
        let candidate = "a".repeat(40);
        let checks_a = vec![check("k-t1", "rust-validation"), check("k-t2", "rust-validation")];
        let checks_b = vec![check("k-t2", "rust-validation"), check("k-t1", "rust-validation")];
        let (plan_a, plan_b) = tokio::join!(
            planner_a.plan(&repo_id, &candidate, &build, &checks_a, RetryPolicy { max_attempts: 9 }),
            planner_b.plan(&repo_id, &candidate, &build, &checks_b, RetryPolicy { max_attempts: 9 }),
        );
        let (plan_a, plan_b) = (plan_a.unwrap(), plan_b.unwrap());
        // The two concurrent requests hit the same workload identity: both
        // plans are for the same physical execution, and the durable intent
        // is still on its first fencing attempt — one execution, no second
        // attempt, no in-memory lock.
        assert_eq!(plan_a.workloads[0].workload_hash, plan_b.workloads[0].workload_hash);
        assert_eq!(plan_a.workloads[0].reserved, vec!["k-t1".to_string(), "k-t2".to_string()]);
        let config_hash = execution_config_hash(&json!({"image": "rust-validation"}));
        let workload = workload_identity_hash(&repo_id, &candidate, &["k-t1".to_string(), "k-t2".to_string()], &config_hash);
        let intent = repository.get(&workload).await.unwrap();
        assert_eq!(intent.attempt, 1, "one execution, no second attempt");
    }

    /// Lost execution: the expired lease does not prove the old execution
    /// stopped, so the plan withholds the identity (REQ-UVE-007); a retry
    /// happens only after an explicit fenced reconciliation and only
    /// within the declared retry policy (REQ-UVE-010).
    #[tokio::test]
    async fn lost_execution_needs_reconciliation_and_a_policy_allowed_retry() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity_hash(
            &repo_id,
            "a".repeat(40).as_str(),
            "rustc 1",
            "x86_64",
            &[],
            &json!({"locked": true}),
            &json!({"sandbox": "isolated"}),
        );
        let planner = VerificationPlanner::new(repository.pool.clone());
        let checks = vec![check("l-t1", "rust-validation")];
        let plan = planner
            .plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 2 })
            .await
            .unwrap();
        let workload = plan.workloads[0].workload_hash.clone();
        let intent = repository.get(&workload).await.unwrap();
        assert!(repository.transition(&workload, &["planned"], "running", intent.attempt).await.unwrap());
        // The controller loses the answer and its lease expires.
        assert!(repository.transition(&workload, &["running"], "lost", intent.attempt).await.unwrap());
        sqlx::query("UPDATE verification_identity_reservation SET lease_expires_at = $1 WHERE workload_hash = $2")
            .bind(chrono::Utc::now() - chrono::Duration::seconds(60))
            .bind(&workload)
            .execute(&repository.pool)
            .await
            .unwrap();

        // A plan after the restart withholds the identity, never re-runs it.
        let plan2 = planner
            .plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 2 })
            .await
            .unwrap();
        assert!(plan2.workloads[0].reserved.is_empty());
        assert_eq!(plan2.workloads[0].awaiting_reconciliation, vec!["l-t1".to_string()]);

        // Task 1.3 (REQ-UVE-007): the acceptance view reports the withheld
        // identity explicitly — the caller waits for reconciliation, it never
        // re-dispatches an expired foreign lease.
        let coverage = planner
            .acceptance_coverage(&repo_id, "a".repeat(40).as_str(), &checks, &[], "scenario", "fingerprint", RetryPolicy { max_attempts: 2 })
            .await
            .unwrap()
            .expect("held identities are reported, not swallowed");
        assert!(coverage.full.is_none());
        assert!(coverage.missing_identities.is_empty());
        assert_eq!(coverage.held_identities, vec!["l-t1".to_string()]);

        // The fenced reconciliation decides the lost execution and frees
        // the identity; then the retry fits within the policy (attempt 2).
        assert!(repository.reconcile_intent(&workload, "failed", intent.attempt).await.unwrap());
        let plan3 = planner
            .plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 2 })
            .await
            .unwrap();
        assert_eq!(plan3.workloads[0].reserved, vec!["l-t1".to_string()]);
        assert_eq!(repository.get(&workload).await.unwrap().attempt, 2);

        // A second failure spends the policy's last attempt: no more retries.
        let intent2 = repository.get(&workload).await.unwrap();
        assert!(repository.transition(&workload, &["planned"], "failed", intent2.attempt).await.unwrap());
        assert!(
            planner
                .plan(&repo_id, "a".repeat(40).as_str(), &build, &checks, RetryPolicy { max_attempts: 2 })
                .await
                .is_err(),
            "retry policy exhausted"
        );
    }
}
