#[cfg(test)]
mod planner_tests {
    use serde_json::json;
    use crate::verification_identity::{
        build_identity_hash, execution_config_hash, workload_identity_hash, VerificationIntentRepository,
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
        let plan = planner.plan(&repo_id, "a".repeat(40).as_str(), &build, &checks).await.unwrap();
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
        let workload = workload_identity_hash("a".repeat(40).as_str(), &["x-t1".to_string()], &config_hash);
        repository
            .open_intent(
                &repo_id,
                &workload,
                "a".repeat(40).as_str(),
                &["x-t1".to_string()],
                &json!({"image": "rust-validation"}),
                &build,
            )
            .await
            .unwrap();
        repository
            .reserve_identities(&workload, &config_hash, &["x-t1".to_string()], 600)
            .await
            .unwrap();
        repository
            .mark_executed(&workload, &config_hash, &["x-t1".to_string()])
            .await
            .unwrap();

        // A new plan for the same candidate reuses x-t1.
        let planner2 = VerificationPlanner::new(repository.pool.clone());
        let checks = vec![check("x-t1", "rust-validation"), check("x-t2", "rust-validation")];
        let plan = planner2.plan(&repo_id, "a".repeat(40).as_str(), &build, &checks).await.unwrap();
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
            "a".repeat(40).as_str(),
            &["p-t1".to_string(), "p-t2".to_string(), "p-t3".to_string()],
            &config_hash,
        );
        let workload_b = workload_identity_hash(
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
        let plan = planner.plan(&repo_id, "a".repeat(40).as_str(), &build, &checks).await.unwrap();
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
        let workload = workload_identity_hash("a".repeat(40).as_str(), &["s-t1".to_string()], &config_hash);
        repository
            .open_intent(
                &repo_id,
                &workload,
                "a".repeat(40).as_str(),
                &["s-t1".to_string()],
                &json!({"image": "rust-validation"}),
                &build,
            )
            .await
            .unwrap();
        repository
            .reserve_identities(&workload, &config_hash, &["s-t1".to_string()], 600)
            .await
            .unwrap();

        // New planner with the same pool (simulated controller restart).
        let planner2 = VerificationPlanner::new(repository.pool.clone());
        let checks = vec![check("s-t1", "rust-validation")];
        let plan = planner2
            .plan(&repo_id, "a".repeat(40).as_str(), &build, &checks)
            .await
            .unwrap();
        // s-t1's reservation belongs to the same workload hash, so the
        // restarted planner renews its own lease (reserved), not
        // held_by_another — and nothing is scheduled twice.
        assert_eq!(plan.workloads[0].reserved, vec!["s-t1".to_string()]);
        assert!(plan.workloads[0].held_by_another.is_empty());
    }
}
