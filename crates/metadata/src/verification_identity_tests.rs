#[cfg(test)]
mod identity_hash_tests {
    use super::super::*;
    use serde_json::json;

    /// Scenario identity is deliberately absent from the workload key: two
    /// scenarios bound to the same checks share one workload identity
    /// (REQ-UVE-004's own rule; the owner's «включить scenario в физический
    /// ключ» trap).
    #[test]
    fn scenario_is_not_part_of_the_workload_key() {
        let a = workload_identity_hash("r", "a".repeat(40).as_str(), &["t1".into(), "t2".into()], "cfg");
        let b = workload_identity_hash("r", "a".repeat(40).as_str(), &["t2".into(), "t1".into()], "cfg");
        assert_eq!(a, b, "identity order and scenario must not change the workload");
    }

    /// Execution compatibility is its own hash: different service fixtures
    /// or runner image split the workload even with the same build inputs.
    #[test]
    fn incompatible_execution_configurations_do_not_merge() {
        let a = workload_identity_hash("r", "a".repeat(40).as_str(), &["t1".to_string()], &execution_config_hash(&json!({"image": "rust-validation"})));
        let b = workload_identity_hash("r", "a".repeat(40).as_str(), &["t1".to_string()], &execution_config_hash(&json!({"image": "e2e-validation"})));
        assert_ne!(a, b);
    }

    /// Build compatibility is computed from build inputs only: the
    /// execution configuration never enters the build hash (and the build
    /// inputs never enter the execution hash). Isolation params that change
    /// the produced binaries ARE build inputs (REQ-UVE-003).
    #[test]
    fn build_identity_is_independent_of_execution_config() {
        let build = build_identity_hash("repo", "a".repeat(40).as_str(), "rustc 1", "x86_64", &["f1".to_string()], &json!({"locked": true}), &json!({"sandbox": "isolated"}));
        let identical = build_identity_hash("repo", "a".repeat(40).as_str(), "rustc 1", "x86_64", &["f1".to_string()], &json!({"locked": true}), &json!({"sandbox": "isolated"}));
        assert_eq!(build, identical, "the same build inputs hash identically");
        // The execution configuration is a separate input space entirely.
        assert_eq!(
            execution_config_hash(&json!({"image": "rust-validation"})),
            execution_config_hash(&json!({"image": "rust-validation"}))
        );
        assert_ne!(
            build_identity_hash("repo", "a".repeat(40).as_str(), "rustc 1", "x86_64", &["f1".to_string()], &json!({"locked": true}), &json!({"sandbox": "isolated"})),
            build_identity_hash("repo", "b".repeat(40).as_str(), "rustc 1", "x86_64", &["f1".to_string()], &json!({"locked": true}), &json!({"sandbox": "isolated"})),
            "a different candidate SHA is a different build"
        );
    }

    /// Key order of a configuration object must not change the hash.
    #[test]
    fn the_hash_is_canonical_over_key_order() {
        let a = execution_config_hash(&json!({"image": "i", "features": ["a", "b"]}));
        let b = execution_config_hash(&json!({"features": ["a", "b"], "image": "i"}));
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod durable_intent_tests {
    use super::super::*;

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

    fn build_identity(repo_id: &str) -> BuildIdentity {
        BuildIdentity {
            repo_id: repo_id.to_string(),
            candidate_sha: "a".repeat(40),
            toolchain: "rustc 1".into(),
            target: "x86_64".into(),
            features: vec![],
            build_config: serde_json::json!({"locked": true}),
            isolation: serde_json::json!({"sandbox": "isolated"}),
            identity_hash: String::new(),
        }
    }

    /// The durable intent survives a fresh connection (controller restart):
    /// the second `open_intent` reuses the planned row instead of creating a
    /// second execution, and keeps its original fencing attempt.
    #[tokio::test]
    async fn a_repeated_request_reuses_the_durable_intent_and_survives_a_restart() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity(&repo_id);
        let hash = repository.ensure_build_identity(&build).await.unwrap();
        let config = serde_json::json!({"image": "rust-validation", "suite": "a_repeated_request_reuses_the_durable_intent_and_survives_a_restart"});
        let workload = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string(), "t2".to_string()], &execution_config_hash(&config));
        let first = repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t2".to_string(), "t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert_eq!(first.state, "planned");
        assert_eq!(first.attempt, 1);
        // A fresh repository (a restarted controller) sees the same durable row.
        let second = repo().await;
        let reopened = second.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string(), "t2".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert_eq!(reopened.workload_hash, first.workload_hash);
        assert_eq!(reopened.attempt, 1, "no new execution for an existing planned intent");
        assert_eq!(reopened.test_identities, vec!["t1".to_string(), "t2".to_string()]);
    }

    /// Atomic reservation of individual identities with partial overlap
    /// (REQ-UVE-004's own scenario): A=T1,T2,T3 and B=T2,T3,T4 — T2,T3 are
    /// held by A, B reserves only T4, and everything survives a new pool.
    #[tokio::test]
    async fn partially_overlapping_workloads_reserve_identities_atomically() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity(&repo_id);
        let hash = repository.ensure_build_identity(&build).await.unwrap();
        let config = serde_json::json!({"image": "rust-validation", "suite": "partially_overlapping_workloads_reserve_identities_atomically"});
        let config_hash = execution_config_hash(&config);
        let workload_a = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string(), "t2".to_string(), "t3".to_string()], &config_hash);
        let workload_b = workload_identity_hash(&repo_id, &build.candidate_sha, &["t2".to_string(), "t3".to_string(), "t4".to_string()], &config_hash);
        repository.open_intent(&repo_id, &workload_a, &build.candidate_sha, &["t1".to_string(), "t2".to_string(), "t3".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        repository.open_intent(&repo_id, &workload_b, &build.candidate_sha, &["t2".to_string(), "t3".to_string(), "t4".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();

        let a = repository.reserve_identities(&repo_id, &workload_a, &config_hash, &["t1".to_string(), "t2".to_string(), "t3".to_string()], 600).await.unwrap();
        assert_eq!(a.reserved, vec!["t1", "t2", "t3"]);
        assert!(a.held_elsewhere.is_empty() && a.awaiting_reconciliation.is_empty());

        let b = repository.reserve_identities(&repo_id, &workload_b, &config_hash, &["t2".to_string(), "t3".to_string(), "t4".to_string()], 600).await.unwrap();
        assert_eq!(b.reserved, vec!["t4"], "only the uncovered identity is reservable");
        assert_eq!(b.held_elsewhere, vec!["t2", "t3"]);
        assert!(b.awaiting_reconciliation.is_empty());
    }

    /// An expired foreign lease does not prove the old execution stopped
    /// (REQ-UVE-007): the identity is withheld for reconciliation, released
    /// only by an explicit reconcile, and then reservable.
    #[tokio::test]
    async fn an_expired_lease_needs_reconciliation_before_reuse() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity(&repo_id);
        let hash = repository.ensure_build_identity(&build).await.unwrap();
        let config = serde_json::json!({"image": "rust-validation", "suite": "an_expired_lease_needs_reconciliation_before_reuse"});
        let config_hash = execution_config_hash(&config);
        // A different test set is a different workload sharing this config.
        let workload_a = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string()], &config_hash);
        let workload_b = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string(), "t2".to_string()], &config_hash);
        repository.open_intent(&repo_id, &workload_a, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        repository.open_intent(&repo_id, &workload_b, &build.candidate_sha, &["t1".to_string(), "t2".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();

        let a = repository.reserve_identities(&repo_id, &workload_a, &config_hash, &["t1".to_string()], 1).await.unwrap();
        assert_eq!(a.reserved, vec!["t1"]);
        // Let A's lease expire; the stale holder may not renew through B's path.
        // The database container's clock can drift ahead of the host's, so
        // the expiry is pushed well into the past (leases are minutes-long).
        let expired_rows = sqlx::query("UPDATE verification_identity_reservation SET lease_expires_at = $1 WHERE config_hash = $2")
            .bind(chrono::Utc::now() - chrono::Duration::seconds(60))
            .bind(&config_hash)
            .execute(&repository.pool)
            .await
            .unwrap()
            .rows_affected();
        assert_eq!(expired_rows, 1, "the expiry update must have hit the reservation");
        let b = repository.reserve_identities(&repo_id, &workload_b, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert!(b.reserved.is_empty(), "an expired lease is never taken silently");
        assert_eq!(b.awaiting_reconciliation, vec!["t1"]);

        // Reconciliation of the foreign workload releases it; then B owns it.
        assert!(repository.release_reconciled(&repo_id, "t1", &config_hash, &workload_a).await.unwrap());
        let b = repository.reserve_identities(&repo_id, &workload_b, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(b.reserved, vec!["t1"]);
    }

    /// State transitions are fenced by the attempt counter: a stale holder
    /// (after a retry reopened the intent) cannot move the state.
    #[tokio::test]
    async fn state_transitions_are_fenced_by_the_attempt_counter() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity(&repo_id);
        let hash = repository.ensure_build_identity(&build).await.unwrap();
        let config = serde_json::json!({"image": "rust-validation", "suite": "state_transitions_are_fenced_by_the_attempt_counter"});
        let workload = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string()], &execution_config_hash(&config));
        let intent = repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert!(repository.transition(&workload, &["planned"], "queued", intent.attempt).await.unwrap());
        assert!(repository.transition(&workload, &["queued"], "running", intent.attempt).await.unwrap());
        // A policy-allowed retry reopens the failed intent with attempt+1.
        sqlx::query("UPDATE verification_workload_intent SET state = 'failed' WHERE workload_hash = $1").bind(&workload).execute(&repository.pool).await.unwrap();
        let reopened = repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        assert_eq!(reopened.attempt, intent.attempt + 1);
        assert!(!repository.transition(&workload, &["planned"], "queued", intent.attempt).await.unwrap(), "a stale fencing attempt is refused");
        assert!(repository.transition(&workload, &["planned"], "queued", reopened.attempt).await.unwrap());
        // A lost/unknown intent refuses blind reopening until reconciled.
        sqlx::query("UPDATE verification_workload_intent SET state = 'lost' WHERE workload_hash = $1").bind(&workload).execute(&repository.pool).await.unwrap();
        assert!(repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.is_err(), "lost is reconciliation-only, never a blind retry");
    }

    /// Executed identities become durable facts and are no longer
    /// lease-bound or re-reservable by another workload.
    #[tokio::test]
    async fn executed_identities_are_durable_and_not_re_reservable() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity(&repo_id);
        let hash = repository.ensure_build_identity(&build).await.unwrap();
        let config = serde_json::json!({"image": "rust-validation", "suite": "executed_identities_are_durable_and_not_re_reservable"});
        let config_hash = execution_config_hash(&config);
        let workload_a = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string()], &config_hash);
        let workload_b = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string(), "t2".to_string()], &config_hash);
        repository.open_intent(&repo_id, &workload_a, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        repository.open_intent(&repo_id, &workload_b, &build.candidate_sha, &["t1".to_string(), "t2".to_string()], &config, &hash, RetryPolicy { max_attempts: 9 }).await.unwrap();
        repository.reserve_identities(&repo_id, &workload_a, &config_hash, &["t1".to_string()], 600).await.unwrap();
        repository.mark_executed(&workload_a, &config_hash, &["t1".to_string()]).await.unwrap();
        let b = repository.reserve_identities(&repo_id, &workload_b, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(b.held_elsewhere, vec!["t1"], "an executed identity is a trusted result, never re-executed");
    }

    /// REQ-UVE-007: a `lost` intent is decided only by an explicit, fenced
    /// reconciliation, which also releases the workload's own expired
    /// identity reservations; REQ-UVE-010: the following retry runs only
    /// within the declared policy and the attempt counter advances.
    #[tokio::test]
    async fn a_lost_intent_is_reconciled_explicitly_and_retried_within_policy() {
        let repository = repo().await;
        let repo_id = make_repo(&repository.pool).await;
        let build = build_identity(&repo_id);
        let hash = repository.ensure_build_identity(&build).await.unwrap();
        let config = serde_json::json!({"image": "rust-validation", "suite": "a_lost_intent_is_reconciled_explicitly_and_retried_within_policy"});
        let config_hash = execution_config_hash(&config);
        let workload = workload_identity_hash(&repo_id, &build.candidate_sha, &["t1".to_string()], &config_hash);
        let intent = repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 2 }).await.unwrap();
        assert!(repository.transition(&workload, &["planned"], "running", intent.attempt).await.unwrap());
        repository.reserve_identities(&repo_id, &workload, &config_hash, &["t1".to_string()], 1).await.unwrap();
        // The answer was lost; push the lease into the past like the
        // reconciliation test above (container clock drift).
        sqlx::query("UPDATE verification_workload_intent SET state = 'lost' WHERE workload_hash = $1").bind(&workload).execute(&repository.pool).await.unwrap();
        sqlx::query("UPDATE verification_identity_reservation SET lease_expires_at = $1 WHERE workload_hash = $2")
            .bind(chrono::Utc::now() - chrono::Duration::seconds(60))
            .bind(&workload)
            .execute(&repository.pool)
            .await
            .unwrap();

        // A blind retry is refused (REQ-UVE-007).
        assert!(repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 2 }).await.is_err());
        // A stale fencing attempt does not decide the reconciliation.
        assert!(!repository.reconcile_intent(&workload, "failed", intent.attempt + 7).await.unwrap());
        // The fenced, explicit decision advances the intent and releases
        // the expired reservation.
        assert!(repository.reconcile_intent(&workload, "failed", intent.attempt).await.unwrap());
        let again = repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 2 }).await.unwrap();
        assert_eq!(again.attempt, 2, "the retry takes the next fencing attempt");
        let reservation = repository.reserve_identities(&repo_id, &workload, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(reservation.reserved, vec!["t1"], "the reconciled identity is reservable again");

        // REQ-UVE-010: once the policy's attempts are used up, no further
        // retry happens, however many times the planner is asked.
        sqlx::query("UPDATE verification_workload_intent SET state = 'failed' WHERE workload_hash = $1").bind(&workload).execute(&repository.pool).await.unwrap();
        assert!(repository.open_intent(&repo_id, &workload, &build.candidate_sha, &["t1".to_string()], &config, &hash, RetryPolicy { max_attempts: 2 }).await.is_err(), "retry policy exhausted");
    }
/// EE-1 reservation-scope correction: reservations are scoped to their
    /// repository — two repositories declaring the same identity under the
    /// same configuration never hold each other's plans.
    #[tokio::test]
    async fn reservations_of_different_repositories_do_not_hold_each_other() {
        let repository = repo().await;
        let repo_a = make_repo(&repository.pool).await;
        let repo_b = make_repo(&repository.pool).await;
        let build_a = build_identity(&repo_a);
        let build_b = build_identity(&repo_b);
        let config = serde_json::json!({"image": "rust-validation", "suite": "repo_scope"});
        let config_hash = execution_config_hash(&config);
        let workload_a = workload_identity_hash(&repo_a, &build_a.candidate_sha, &["t1".to_string()], &config_hash);
        let workload_b = workload_identity_hash(&repo_b, &build_b.candidate_sha, &["t1".to_string()], &config_hash);
        repository.open_intent(&repo_a, &workload_a, &build_a.candidate_sha, &["t1".to_string()], &config, &repository.ensure_build_identity(&build_a).await.unwrap(), RetryPolicy { max_attempts: 9 }).await.unwrap();
        repository.open_intent(&repo_b, &workload_b, &build_b.candidate_sha, &["t1".to_string()], &config, &repository.ensure_build_identity(&build_b).await.unwrap(), RetryPolicy { max_attempts: 9 }).await.unwrap();

        let a = repository.reserve_identities(&repo_a, &workload_a, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(a.reserved, vec!["t1".to_string()]);
        let b = repository.reserve_identities(&repo_b, &workload_b, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(b.reserved, vec!["t1".to_string()], "the other repository's live lease must not hold this repository");
        assert!(b.held_elsewhere.is_empty() && b.awaiting_reconciliation.is_empty());
    }

    #[tokio::test]
    async fn reservations_of_different_candidates_do_not_hold_each_other() {
        let repository = repo().await;
        let repo_a = make_repo(&repository.pool).await;
        let repo_b = repo_a.clone();
        let build_a = build_identity(&repo_a);
        let mut build_b = build_identity(&repo_b);
        build_b.candidate_sha = "b".repeat(40);
        let config = serde_json::json!({"image": "rust-validation", "suite": "repo_scope"});
        let config_hash = execution_config_hash(&config);
        let workload_a = workload_identity_hash(&repo_a, &build_a.candidate_sha, &["t1".to_string()], &config_hash);
        let workload_b = workload_identity_hash(&repo_b, &build_b.candidate_sha, &["t1".to_string()], &config_hash);
        repository.open_intent(&repo_a, &workload_a, &build_a.candidate_sha, &["t1".to_string()], &config, &repository.ensure_build_identity(&build_a).await.unwrap(), RetryPolicy { max_attempts: 9 }).await.unwrap();
        repository.open_intent(&repo_b, &workload_b, &build_b.candidate_sha, &["t1".to_string()], &config, &repository.ensure_build_identity(&build_b).await.unwrap(), RetryPolicy { max_attempts: 9 }).await.unwrap();

        let a = repository.reserve_identities(&repo_a, &workload_a, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(a.reserved, vec!["t1".to_string()]);
        let b = repository.reserve_identities(&repo_b, &workload_b, &config_hash, &["t1".to_string()], 600).await.unwrap();
        assert_eq!(b.reserved, vec!["t1".to_string()], "the other candidate's live lease must not hold this candidate");
        assert!(b.held_elsewhere.is_empty() && b.awaiting_reconciliation.is_empty());
    }

}
