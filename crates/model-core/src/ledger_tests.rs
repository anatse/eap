//! The tests of the ledger and of the circuit breaker, on a real database. Runs are made through `metadata`, which the tests (and only the
//! tests) depend on.

use crate::ledger::{BreakerGate, NewDeploymentDiagnosticUsageReservation, NewDeploymentTokenUsageAdmission, NewDeploymentTokenUsageEvent, PROBE_PERMIT_SECONDS};
use crate::{ModelLedger, PostgresModelLedger};
use common::{Error, RepoId};
use metadata::{AgentRunRepository, NewAgentRun, PostgresAgentRunRepository};
use sqlx::PgPool;
use uuid::Uuid;

    async fn make_repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("agent-run-{id}"))
            .bind(format!("/tmp/agent-run-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn deployment_usage_is_scoped_idempotent_and_preserves_unknown_usage() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(format!("dep-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let ledger = PostgresModelLedger::new(pool.clone());
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run_id = Uuid::new_v4();
        repository.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: "codex".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key-test".into()), model_secret_version: Some(1),
        }).await.unwrap();
        let request = |request_key: &str, subject: &str, input_tokens, output_tokens| NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id,
            subject: subject.into(), request_key: request_key.into(), origin: "propose".into(), input_tokens, output_tokens,
            provider_usage: None,
            request_outcome: "success".into(),
        };
        for key in ["req-1", "req-2"] {
            ledger.admit_deployment_usage_request(NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id, subject: "agent-a".into(),
                request_key: key.into(), origin: "propose".into(), estimated_input_tokens: 20, max_output_tokens: None,
            }, None, None).await.unwrap().expect("an unbudgeted model request is admitted");
        }
        let provider_usage = serde_json::json!({"original": {"prompt_tokens": 0, "prompt_tokens_details": {"cached_tokens": 0}}, "normalized": {"input_tokens": 0, "cache_read_input_tokens": 0}, "cost": null});
        let mut first_request = request("req-1", "agent-a", Some(0), Some(15));
        first_request.provider_usage = Some(provider_usage.clone());
        let (first, created) = ledger.record_deployment_usage(first_request).await.unwrap();
        assert!(!created, "the admission already created the durable event");
        assert!(!first.is_unknown, "known zero input is still a complete usage report");
        assert_eq!(first.provider_usage, Some(provider_usage.clone()), "the raw receipt survives the real ledger write");
        let mut retry = request("req-1", "agent-a", Some(0), Some(15));
        retry.provider_usage = Some(provider_usage);
        let (repeat, created) = ledger.record_deployment_usage(retry).await.unwrap();
        assert!(!created);
        assert_eq!(repeat.id, first.id);
        let conflict = ledger.record_deployment_usage(request("req-1", "agent-a", Some(1), Some(15))).await;
        assert!(matches!(conflict, Err(Error::Conflict(_))), "conflicting retries must not overwrite usage: {conflict:?}");
        let mut conflicting_receipt = request("req-1", "agent-a", Some(0), Some(15));
        conflicting_receipt.provider_usage = Some(serde_json::json!({"original": {"cached": 1}}));
        let conflict = ledger.record_deployment_usage(conflicting_receipt).await;
        assert!(matches!(conflict, Err(Error::Conflict(_))), "a retry cannot replace the first provider receipt: {conflict:?}");
        let partial = ledger.record_deployment_usage(request("req-2", "agent-a", Some(12), None)).await.unwrap().0;
        assert!(partial.is_unknown);
        assert_eq!(partial.input_tokens, Some(12));
        let foreign = ledger.record_deployment_usage(request("req-3", "agent-b", Some(1), Some(1))).await;
        assert!(matches!(foreign, Err(Error::Forbidden(_))));
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 2);
    }

    #[tokio::test]
    async fn a_model_receipt_without_a_durable_admission_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(format!("dep-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let ledger = PostgresModelLedger::new(pool.clone());
        let repository = PostgresAgentRunRepository::new(pool);
        let run_id = Uuid::new_v4();
        repository.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();

        let receipt = ledger.record_deployment_usage(NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id,
            subject: "agent-a".into(), request_key: "never-admitted".into(), origin: "propose".into(),
            input_tokens: Some(1), output_tokens: Some(1), request_outcome: "success".into(),
            provider_usage: None,
        }).await;
        assert!(matches!(receipt, Err(Error::Forbidden(_))), "a caller cannot mint model receipts without an admission: {receipt:?}");
    }

    /// plw 4.47 (REQ-PLW-017): a Run pins its advisor deployment next to its own; the advisor origins use that pin and
    /// the executor's origins use the other, in admission and in the receipt alike.
    #[tokio::test]
    async fn an_advisor_deployment_pinned_on_the_run_is_admitted_and_its_receipt_accepted() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let (executor, advisor) = (Uuid::new_v4(), Uuid::new_v4());
        for id in [executor, advisor] {
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                .bind(id).bind(org_id).bind(format!("dep-{}", id.simple())).execute(&pool).await.unwrap();
        }
        let ledger = PostgresModelLedger::new(pool.clone());
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run_id = Uuid::new_v4();
        repository.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
            deployment_catalog_entity_id: Some(executor), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        sqlx::query("UPDATE agent_run SET advisor_deployment_catalog_entity_id = $2, advisor_deployment_version = 2 WHERE id = $1")
            .bind(run_id).bind(advisor).execute(&pool).await.unwrap();

        let admission = |deployment: Uuid, key: &str, origin: &str| NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: "agent-a".into(),
            request_key: key.into(), origin: origin.into(), estimated_input_tokens: 5, max_output_tokens: None,
        };
        let refused = ledger.admit_deployment_usage_request(admission(advisor, "advisor-as-executor", "coding"), None, None).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "the advisor deployment is not the executor's: {refused:?}");
        let refused = ledger.admit_deployment_usage_request(admission(executor, "executor-as-advisor", "advisor-plan"), None, None).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "the executor deployment is not the advisor's: {refused:?}");

        ledger.admit_deployment_usage_request(admission(advisor, "advisor-1", "advisor-plan"), None, None).await.unwrap().expect("the pinned advisor request is admitted");
        // REQ-ACI-035: the advisor is consulted at write_test too. Its origin is `advisor-write_test`, so the
        // binding must treat every `advisor-*` stage the same way and record the advisor deployment version.
        let refused = ledger.admit_deployment_usage_request(admission(executor, "executor-write-test", "advisor-write_test"), None, None).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "the executor deployment is not the advisor's at write_test: {refused:?}");
        ledger.admit_deployment_usage_request(admission(advisor, "advisor-write-test", "advisor-write_test"), None, None).await.unwrap().expect("the write_test advisor request is admitted");
        let recorded_version: i32 = sqlx::query_scalar("SELECT deployment_version FROM deployment_token_usage_event WHERE agent_run_id = $1 AND request_key = 'advisor-write-test'")
            .bind(run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(recorded_version, 2, "a write_test advisor request records the advisor deployment version");
        let (receipt, created) = ledger.record_deployment_usage(NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: advisor, repo_id, agent_run_id: run_id, subject: "agent-a".into(),
            request_key: "advisor-1".into(), origin: "advisor-plan".into(), input_tokens: Some(3), output_tokens: Some(2),
            request_outcome: "transient_failure".into(),
            provider_usage: None,
        }).await.unwrap();
        assert!(!created, "the receipt finalizes the admitted request");
        assert_eq!(receipt.request_outcome, "transient_failure");
    }

    struct BreakerFixture {
        pool: PgPool,
        repository: PostgresAgentRunRepository,
        ledger: PostgresModelLedger,
        repo_id: RepoId,
        deployment: Uuid,
        run_id: Uuid,
    }

    impl BreakerFixture {
        /// A Run pinned to a deployment (version 1) whose body holds `breaker` when it is given.
        async fn new(breaker: Option<serde_json::Value>) -> Self {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let org_id = Uuid::new_v4();
            let org_slug = format!("org_{}", org_id.simple());
            sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
                .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
            sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
            let deployment = Uuid::new_v4();
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                .bind(deployment).bind(org_id).bind(format!("dep-{}", deployment.simple())).execute(&pool).await.unwrap();
            let fixture = Self { repository: PostgresAgentRunRepository::new(pool.clone()), ledger: PostgresModelLedger::new(pool.clone()), pool, repo_id, deployment, run_id: Uuid::new_v4() };
            fixture.set_version(1, breaker).await;
            fixture.create_run(fixture.run_id).await;
            fixture
        }

        async fn create_run(&self, id: Uuid) {
            self.repository.create(self.new_run(id)).await.unwrap();
        }

        fn new_run(&self, id: Uuid) -> NewAgentRun {
            NewAgentRun {
                id, repo_id: self.repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
                repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
                token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None,
                profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
                deployment_catalog_entity_id: Some(self.deployment), deployment_version: Some(1),
                model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
            }
        }

        /// Writes `version` of the deployment (the current one) with the given breaker setting.
        async fn set_version(&self, version: i32, breaker: Option<serde_json::Value>) {
            let mut body = serde_json::json!({"model_id": "m"});
            if let Some(breaker) = breaker { body["provider_circuit_breaker"] = breaker; }
            sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, $2, $3, 'test')")
                .bind(self.deployment).bind(version).bind(body).execute(&self.pool).await.unwrap();
            sqlx::query("UPDATE catalog_entity SET current_version = $2 WHERE id = $1").bind(self.deployment).bind(version).execute(&self.pool).await.unwrap();
        }

        async fn admit(&self, key: &str) {
            self.ledger.admit_deployment_usage_request(NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: self.deployment, repo_id: self.repo_id, agent_run_id: self.run_id, subject: "agent-a".into(),
                request_key: key.into(), origin: "coding".into(), estimated_input_tokens: 5, max_output_tokens: None,
            }, None, None).await.unwrap().expect("admitted");
        }

        async fn receipt(&self, key: &str, outcome: &str) -> bool {
            self.ledger.record_deployment_usage(NewDeploymentTokenUsageEvent {
                deployment_catalog_entity_id: self.deployment, repo_id: self.repo_id, agent_run_id: self.run_id, subject: "agent-a".into(),
                request_key: key.into(), origin: "coding".into(), input_tokens: Some(1), output_tokens: Some(1), request_outcome: outcome.into(),
                provider_usage: None,
            }).await.unwrap().1
        }

        /// Admits and reports one request.
        async fn request(&self, key: &str, outcome: &str) {
            self.admit(key).await;
            self.receipt(key, outcome).await;
        }

        /// `(state, consecutive_failures, generation)` of the breaker, when there is a row.
        async fn breaker(&self) -> Option<(String, i32, i64)> {
            sqlx::query_as("SELECT state, consecutive_failures, generation FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1")
                .bind(self.deployment).fetch_optional(&self.pool).await.unwrap()
        }

        /// Seconds until the pause of the deployment ends, and its source.
        async fn pause(&self) -> Option<(f64, String)> {
            sqlx::query_as("SELECT EXTRACT(EPOCH FROM (paused_until - now()))::float8, limit_source FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1")
                .bind(self.deployment).fetch_optional(&self.pool).await.unwrap()
        }
    }

    #[tokio::test]
    async fn pslc_admission_keeps_unknown_usage_and_reserves_the_request_budget() {
        let fixture = BreakerFixture::new(None).await;
        let id = Uuid::new_v4();
        let other_attempt = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let other_run = Uuid::new_v4();
        sqlx::query("UPDATE catalog_entity_version SET body = body || '{\"gateway_mode\":\"enforce\"}' WHERE entity_id = $1")
            .bind(fixture.deployment).execute(&fixture.pool).await.unwrap();
        sqlx::query(
            "WITH regulation AS (
                INSERT INTO pslc_regulation (id, regulation_key, version, service, owner, environment, context_snapshot, success_criteria, limits, steps)
                VALUES ($1, $1::uuid::text, 1, 'lkk', 'owner', $1::uuid::text, 'snapshot', '{}', '{\"model_tokens\":10}', '[]')
                RETURNING *
            ), instance AS (
                INSERT INTO pslc_workflow_instance (id, request_id, regulation_key, regulation_version_id, regulation_version, service, owner, environment, context_snapshot, context_expires_at, success_criteria, limits, steps, execution_project_id, current_step)
                SELECT id, id, regulation_key, id, version, service, owner, environment, context_snapshot, now() + interval '1 minute', success_criteria, limits, steps, $2, 'prepare'
                FROM regulation RETURNING *
            )
            INSERT INTO pslc_workflow_attempt (id, instance_id, request_id, execution_project_id, step)
            SELECT attempt.id, instance.id, request_id, execution_project_id, current_step
              FROM instance CROSS JOIN (VALUES ($1::uuid), ($3::uuid)) attempt(id)",
        )
        .bind(id).bind(fixture.repo_id.as_uuid()).bind(other_attempt)
        .execute(&fixture.pool).await.unwrap();
        sqlx::query("INSERT INTO pslc_environment_access (environment, allowed, valid_until) VALUES ($1, true, now() + interval '1 minute')")
            .bind(id.to_string()).execute(&fixture.pool).await.unwrap();
        let managed_run = |id| NewAgentRun { harness: "managed".into(), ..fixture.new_run(id) };
        fixture.repository.create_for_pslc_attempt(id, managed_run(run_id)).await.unwrap();
        fixture.repository.create_for_pslc_attempt(other_attempt, managed_run(other_run)).await.unwrap();
        assert!(matches!(
            fixture.repository.create_for_pslc_attempt(id, managed_run(Uuid::new_v4())).await,
            Err(Error::Conflict(_))
        ));
        let admit = |key: &str, run_id| fixture.ledger.admit_deployment_usage_request(NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: fixture.deployment, repo_id: fixture.repo_id, agent_run_id: run_id,
            subject: "agent-a".into(), request_key: key.into(), origin: "coding".into(),
            estimated_input_tokens: 3, max_output_tokens: Some(3),
        }, None, None);
        let (first, second) = tokio::join!(admit("pslc-first", run_id), admit("pslc-second", other_run));
        let first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(usize::from(first.is_some()) + usize::from(second.is_some()), 1);
        let admitted = first.or(second).unwrap().0;
        assert_eq!(admitted.reserved_tokens, 6);
        let (receipt, _) = fixture.ledger.record_deployment_usage(NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: fixture.deployment, repo_id: fixture.repo_id, agent_run_id: admitted.agent_run_id,
            subject: "agent-a".into(), request_key: admitted.request_key, origin: "coding".into(),
            input_tokens: Some(3), output_tokens: None, provider_usage: None, request_outcome: "success".into(),
        }).await.unwrap();
        assert!(receipt.is_unknown);
        assert!(admit("pslc-after-unknown", other_run).await.unwrap().is_none());
    }

    /// plw 4.48 (REQ-PLW-017): transient failures in a row open the breaker of the deployment at its threshold and pause the
    /// deployment for the cooldown; a success clears the series; a permanent failure, an unknown outcome and a repeated receipt count
    /// nothing; a deployment without the setting has no breaker state at all.
    #[tokio::test]
    async fn transient_failures_in_a_row_open_the_breaker_and_pause_the_deployment() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 3, "cooldown_seconds": 300}))).await;
        f.request("a", "transient_failure").await;
        f.request("b", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 2, 0)));
        f.request("ok", "success").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 0)), "a success clears the series");

        f.request("c", "transient_failure").await;
        f.request("perm", "permanent_failure").await;
        f.request("d", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 2, 0)), "a permanent failure neither raises nor clears the series");
        f.admit("e").await;
        assert!(!f.receipt("e", "transient_failure").await);
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "the third transient failure opens the breaker");
        let (left, source) = f.pause().await.expect("the open breaker pauses the deployment");
        assert!((290.0..=300.0).contains(&left) && source == "circuit_breaker", "paused for the cooldown: {left} s, {source}");

        f.receipt("e", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "a repeated receipt counts nothing");

        let off = BreakerFixture::new(None).await;
        for key in ["x", "y", "z", "w"] { off.request(key, "transient_failure").await; }
        assert_eq!((off.breaker().await, off.pause().await.map(|pause| pause.1)), (None, None), "no setting, no breaker");
    }

    /// plw 4.48: a receipt of a request admitted before the breaker opened, or while it is not closed, changes nothing; the threshold
    /// is read from the current version of the deployment while the receipt keeps the version pinned on the Run; an open breaker never
    /// shortens a longer pause that was already there.
    #[tokio::test]
    async fn a_late_receipt_cannot_move_a_breaker_that_has_moved_on() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 5, "cooldown_seconds": 60}))).await;
        f.admit("late-success").await;
        f.admit("late-failure").await;
        f.admit("late-after-close").await;
        f.set_version(2, Some(serde_json::json!({"failure_threshold": 2, "cooldown_seconds": 600}))).await;
        f.request("a", "transient_failure").await;
        f.request("b", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "the threshold of the current version (2), not the Run's pinned version (5)");
        let (left, _) = f.pause().await.unwrap();
        assert!((590.0..=600.0).contains(&left), "the cooldown of the current version: {left} s");

        f.receipt("late-success", "success").await;
        f.receipt("late-failure", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "late receipts of the older generation change nothing");
        // The breaker closes again at a newer generation (the probe of a later slice does this): the answer of a request admitted
        // under the old generation still counts for nothing, a request admitted under the new one does.
        sqlx::query("UPDATE model_deployment_breaker SET state = 'closed', generation = 2 WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        f.receipt("late-after-close", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 2)), "an answer admitted under generation 0 does not raise the series of generation 2");
        f.request("fresh", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 1, 2)), "a request admitted under the current generation counts");
        let pinned: Vec<(Option<i32>, i64)> = sqlx::query_as("SELECT deployment_version, breaker_generation FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY request_key")
            .bind(f.deployment).fetch_all(&f.pool).await.unwrap();
        assert_eq!(pinned, vec![(Some(1), 0), (Some(1), 0), (Some(1), 2), (Some(1), 0), (Some(1), 0), (Some(1), 0)], "every receipt keeps the version pinned on the Run and the generation it was admitted under");

        let longer = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 30}))).await;
        sqlx::query("INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source) VALUES ($1, now() + interval '1 hour', 'provider_header')")
            .bind(longer.deployment).execute(&longer.pool).await.unwrap();
        longer.request("a", "transient_failure").await;
        let (left, source) = longer.pause().await.unwrap();
        assert!(left > 3000.0 && source == "provider_header", "the provider's longer pause stays as it was: {left} s, {source}");
    }


    impl BreakerFixture {
        async fn gate(&self, key: &str) -> BreakerGate {
            self.ledger.breaker_gate(self.deployment, key, self.run_id).await.unwrap()
        }

        /// `(state, generation, probe_request_key)` of the breaker.
        async fn probe_state(&self) -> (String, i64, Option<String>) {
            sqlx::query_as("SELECT state, generation, probe_request_key FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1")
                .bind(self.deployment).fetch_one(&self.pool).await.unwrap()
        }

        /// Opens the breaker through the series, then lets its cooldown run out.
        async fn open_and_cool_down(&self) {
            self.request("opening", "transient_failure").await;
            assert_eq!(self.breaker().await.map(|breaker| breaker.0), Some("open".to_owned()));
            sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(self.deployment).execute(&self.pool).await.unwrap();
        }
    }

    fn seconds_until(moment: chrono::DateTime<chrono::Utc>) -> i64 {
        (moment - chrono::Utc::now()).num_seconds()
    }

    /// plw 4.48 (REQ-PLW-017): the breaker refuses only while it is open, until the end of the cooldown, and only while the current
    /// version of the deployment has the setting; after the cooldown exactly one request holds the probe permit.
    #[tokio::test]
    async fn an_open_breaker_refuses_until_its_cooldown_ends_and_then_lets_exactly_one_probe_through() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 120}))).await;
        assert_eq!(f.gate("before").await, BreakerGate::Closed, "a closed breaker refuses nothing");
        f.request("a", "transient_failure").await;
        let BreakerGate::Refused { retry_at } = f.gate("during").await else { panic!("the open breaker refuses") };
        assert!((110..=120).contains(&seconds_until(retry_at)), "until the end of the cooldown: {} s", seconds_until(retry_at));

        f.set_version(2, None).await;
        assert_eq!(f.gate("no-setting").await, BreakerGate::Closed, "a version without the setting has no breaker");
        f.set_version(3, Some(serde_json::json!({"failure_threshold": 4, "cooldown_seconds": 10}))).await;
        assert!(matches!(f.gate("shared").await, BreakerGate::Refused { .. }), "the breaker is shared by every version");

        sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        assert_eq!(f.gate("probe").await, BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }, "the first request after the cooldown is the probe");
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, Some("probe".into())));
        let BreakerGate::Refused { retry_at } = f.gate("second").await else { panic!("a second request is refused while the probe is out") };
        assert!(seconds_until(retry_at) > 280, "until the permit ends: {} s", seconds_until(retry_at));
        assert_eq!(f.gate("probe").await, BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }, "the same request asking again keeps its permit");
        let (left, source) = f.pause().await.expect("the deployment waits while the probe is out");
        assert!(left > 280.0 && source == "circuit_breaker", "new Runs wait for the probe: {left} s, {source}");
    }

    /// plw 4.48: the answer of the probe decides: success closes the breaker (a new generation) and ends its pause, a temporary failure
    /// opens it again for a whole cooldown; the answer of any other request, or of an older generation, decides nothing.
    #[tokio::test]
    async fn the_probe_answer_closes_or_reopens_the_breaker_and_nothing_else_does() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 120}))).await;
        f.admit("bystander").await;
        f.open_and_cool_down().await;
        assert!(matches!(f.gate("probe-1").await, BreakerGate::Probe { .. }));
        f.admit("probe-1").await;
        f.admit("straggler").await;
        f.admit("same-generation").await;
        f.receipt("bystander", "success").await;
        f.receipt("same-generation", "success").await;
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, Some("probe-1".into())), "a request that is not the probe decides nothing, even one admitted under the same generation");

        f.receipt("probe-1", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 2)), "a temporary failure of the probe opens the breaker again");
        let (left, _) = f.pause().await.unwrap();
        assert!((110.0..=120.0).contains(&left), "for a whole cooldown: {left} s");
        assert!(matches!(f.gate("after-reopen").await, BreakerGate::Refused { .. }));

        sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        assert!(matches!(f.gate("probe-2").await, BreakerGate::Probe { .. }));
        f.admit("probe-2").await;
        f.receipt("straggler", "success").await;
        assert_eq!(f.probe_state().await.0, "half_open", "the answer of a request of an older generation decides nothing");
        f.receipt("probe-2", "success").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 3)), "a success of the probe closes the breaker in a new generation");
        assert_eq!(f.gate("after-close").await, BreakerGate::Closed);
        let ended = f.pause().await.map_or(0.0, |pause| pause.0);
        assert!(ended <= 0.5, "the pause the breaker held ends with it: {ended} s");
        f.receipt("probe-2", "success").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 3)), "a repeated receipt of the probe changes nothing");
    }

    /// plw 4.48: a probe whose answer never comes is fenced by the expiry of its permit: the next request gets a new permit at once, and
    /// the late answer of the lost probe cannot close the breaker. A probe that cannot say anything about the provider (a permanent
    /// failure) and a probe the budget refused give their permit back.
    #[tokio::test]
    async fn a_lost_probe_is_fenced_by_its_permit_and_an_answerless_probe_gives_the_permit_back() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 120}))).await;
        f.open_and_cool_down().await;
        assert!(matches!(f.gate("lost").await, BreakerGate::Probe { .. }));
        f.admit("lost").await;
        assert!(matches!(f.gate("other").await, BreakerGate::Refused { .. }), "while the permit lives nobody else is asked");
        sqlx::query("UPDATE model_deployment_breaker SET probe_expires_at = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        assert_eq!(f.gate("fresh").await, BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }, "after the expiry the next request is the probe, without a new cooldown");
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, Some("fresh".into())));
        f.receipt("lost", "success").await;
        assert_eq!(f.probe_state().await.0, "half_open", "the late answer of the lost probe cannot close the breaker");

        f.admit("fresh").await;
        f.receipt("fresh", "permanent_failure").await;
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, None), "a permanent failure says nothing about the provider: the permit goes back");
        assert!(matches!(f.gate("third").await, BreakerGate::Probe { .. }));

        f.ledger.release_breaker_probe(f.deployment, "third").await.unwrap();
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, None), "a probe the budget refused gives the permit back");
        let left = f.pause().await.map_or(0.0, |pause| pause.0);
        assert!(left <= 0.5, "and the dispatcher is let go: {left} s");
        f.ledger.release_breaker_probe(f.deployment, "not-the-holder").await.unwrap();
        assert!(matches!(f.gate("fourth").await, BreakerGate::Probe { .. }), "a request that does not hold the permit cannot give it back");
    }

    #[tokio::test]
    async fn concurrent_diagnostic_admission_shares_capacity_and_unknown_blocks_until_reconciled() {
        use std::sync::Arc;

        let pool = test_support::ephemeral_db_pool().await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(format!("dep-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let ledger = Arc::new(PostgresModelLedger::new(pool));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let reserve = |key: String, ledger: Arc<PostgresModelLedger>, barrier: Arc<tokio::sync::Barrier>| async move {
            barrier.wait().await;
            ledger.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
                deployment_catalog_entity_id: deployment_id, operation_id: Uuid::new_v4(), request_key: key,
                origin: "model_verification".into(), reserved_tokens: 60,
            }, Some(100), Some(60)).await.unwrap()
        };
        let (first, second) = tokio::join!(reserve("diag-a".into(), ledger.clone(), barrier.clone()), reserve("diag-b".into(), ledger.clone(), barrier));
        assert_ne!(first, second, "two concurrent reserves of 60 cannot both fit a 100-token quota");
        let accepted_key = if first { "diag-a" } else { "diag-b" };
        ledger.record_diagnostic_usage(deployment_id, accepted_key, Some(0), Some(0)).await.unwrap();
        let unknown_key = "diag-unknown";
        assert!(ledger.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment_id, operation_id: Uuid::new_v4(), request_key: unknown_key.into(),
            origin: "model_verification".into(), reserved_tokens: 80,
        }, Some(100), Some(60)).await.unwrap());
        ledger.record_diagnostic_usage(deployment_id, unknown_key, None, None).await.unwrap();
        assert!(!ledger.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment_id, operation_id: Uuid::new_v4(), request_key: "diag-blocked".into(),
            origin: "model_verification".into(), reserved_tokens: 1,
        }, Some(100), Some(60)).await.unwrap());
        ledger.record_diagnostic_usage(deployment_id, unknown_key, Some(0), Some(0)).await.unwrap();
        let late = ledger.record_diagnostic_usage(deployment_id, unknown_key, Some(0), Some(0)).await.unwrap();
        assert_eq!(late.request_state, "known");
        assert!(matches!(ledger.record_diagnostic_usage(deployment_id, unknown_key, Some(1), Some(0)).await, Err(common::Error::Conflict(_))), "a conflicting late report cannot rewrite the durable usage event");
    }

    /// A receipt is taken only from the owner of the run the request was admitted for: another subject is refused, and the refusal changes
    /// nothing -- the owner's own receipt still finalizes the request afterwards.
    #[tokio::test]
    async fn a_receipt_from_another_subject_for_an_admitted_request_is_refused_and_changes_nothing() {
        let f = BreakerFixture::new(None).await;
        f.admit("owned:1").await;
        let stranger = f.ledger.record_deployment_usage(NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: f.deployment, repo_id: f.repo_id, agent_run_id: f.run_id, subject: "agent-b".into(),
            request_key: "owned:1".into(), origin: "coding".into(), input_tokens: Some(1), output_tokens: Some(1), request_outcome: "success".into(),
            provider_usage: None,
        }).await;
        assert!(matches!(stranger, Err(Error::Forbidden(_))), "another subject cannot report for the run: {stranger:?}");
        let state: String = sqlx::query_scalar("SELECT request_state FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'owned:1'")
            .bind(f.deployment).fetch_one(&f.pool).await.unwrap();
        assert_eq!(state, "reserved", "the refused receipt did not finalize the request");
        assert!(!f.receipt("owned:1", "success").await, "the owner's receipt finalizes the admitted request");
    }

