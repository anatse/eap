use pslc_reference::{
    advance_step, publish_regulation, resume_instance, set_environment_access, start_instance,
    NewRegulation, ResumeOutcome, StartInstance, WorkflowError, WorkflowStep,
};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

fn regulation(key: &str, environment: &str, owner: &str, criteria: serde_json::Value, limits: serde_json::Value) -> NewRegulation {
    NewRegulation {
        regulation_key: key.to_owned(),
        service: "lkk".to_owned(),
        owner: owner.to_owned(),
        environment: environment.to_owned(),
        context_snapshot: "snapshot-v1".to_owned(),
        success_criteria: criteria,
        limits,
        steps: vec![
            WorkflowStep { name: "triage".to_owned(), depends_on: vec![] },
            WorkflowStep { name: "validate".to_owned(), depends_on: vec!["triage".to_owned()] },
            WorkflowStep { name: "apply".to_owned(), depends_on: vec!["validate".to_owned()] },
        ],
    }
}

async fn init_pool() -> sqlx::PgPool {
    let url = test_support::ephemeral_db_url().await;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&url)
        .await
        .expect("real PostgreSQL is required");
    let _ = pslc_reference::router(pool.clone()).await.unwrap();
    pool
}

async fn resume_keeps_pinned_conditions_and_rechecks_access_and_freshness(pool: sqlx::PgPool) {
    let environment = format!("env-{}", Uuid::new_v4());
    set_environment_access(&pool, &environment, true, 3600).await.unwrap();
    let key = format!("lkk-{}", Uuid::new_v4());
    let criteria_v1 = json!({"probe": "/accounts/demo", "version": "a"});
    let limits_v1 = json!({"attempts": 3, "budget_seconds": 60});
    let v1 = publish_regulation(&pool, regulation(&key, &environment, "owner-a", criteria_v1.clone(), limits_v1.clone())).await.unwrap();
    assert_eq!(v1.version, 1);

    let request_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let started = start_instance(
        &pool,
        StartInstance {
            request_id,
            regulation_key: key.clone(),
            execution_project_id: project_id,
            context_ttl_seconds: 3600,
        },
    )
    .await
    .unwrap();
    assert_eq!(started.instance.regulation_version, 1);
    assert_eq!(started.instance.current_step, "triage");
    assert_eq!(started.instance.state, "running");
    let (attempt_request, attempt_project, attempt_step, attempt_status): (Uuid, Uuid, String, String) =
        sqlx::query_as("SELECT request_id, execution_project_id, step, status FROM pslc_workflow_attempt WHERE id = $1")
            .bind(started.attempt_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((attempt_request, attempt_project), (request_id, project_id));
    assert_eq!((attempt_step.as_str(), attempt_status.as_str()), ("triage", "active"));

    let advanced = advance_step(&pool, started.instance.id, "triage", "validate").await.unwrap();
    assert_eq!(advanced.current_step, "validate");
    assert_eq!(advanced.revision, 2);
    assert!(matches!(
        advance_step(&pool, started.instance.id, "triage", "apply").await,
        Err(WorkflowError::StaleStep)
    ));

    let v2 = publish_regulation(
        &pool,
        regulation(
            &key,
            &environment,
            "owner-b",
            json!({"probe": "/accounts/demo", "version": "b"}),
            json!({"attempts": 9, "budget_seconds": 900}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(v2.version, 2);

    let resumed = match resume_instance(&pool, started.instance.id).await.unwrap() {
        ResumeOutcome::Resumed { instance, attempt_id } => (instance, attempt_id),
        ResumeOutcome::Blocked { reason, .. } => panic!("resume must continue after controller stop, got {reason}"),
    };
    let (instance, attempt_id) = resumed;
    assert_eq!(instance.regulation_version_id, v1.id, "pinned regulation version must not move to v2");
    assert_eq!(instance.regulation_version, 1);
    assert_eq!(instance.owner, "owner-a");
    assert_eq!(instance.success_criteria, criteria_v1, "restart must not update acceptance criteria");
    assert_eq!(instance.limits, limits_v1, "restart must not update pinned limits");
    assert_eq!(instance.context_snapshot, "snapshot-v1");
    assert_eq!(instance.current_step, "validate");
    assert_eq!(instance.state, "running");
    let (resumed_status, resumed_step, resumed_request, resumed_project): (String, String, Uuid, Uuid) =
        sqlx::query_as("SELECT status, step, request_id, execution_project_id FROM pslc_workflow_attempt WHERE id = $1")
            .bind(attempt_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((resumed_status.as_str(), resumed_step.as_str()), ("resumed", "validate"));
    assert_eq!((resumed_request, resumed_project), (request_id, project_id));
    let attempts: i64 = sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_attempt WHERE instance_id = $1")
        .bind(instance.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 2);

    set_environment_access(&pool, &environment, false, 3600).await.unwrap();
    let blocked = resume_instance(&pool, instance.id).await.unwrap();
    let ResumeOutcome::Blocked { reason, instance: blocked_instance } = blocked else {
        panic!("revoked access must block resume");
    };
    assert_eq!(reason, "access_denied");
    assert_eq!(blocked_instance.state, "blocked");
    assert_eq!(blocked_instance.blocked_reason.as_deref(), Some("access_denied"));
    assert_eq!(blocked_instance.success_criteria, criteria_v1);
    let attempts_after_block: i64 = sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_attempt WHERE instance_id = $1")
        .bind(instance.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts_after_block, 2, "blocked resume must not create an attempt");

    set_environment_access(&pool, &environment, true, 3600).await.unwrap();
    let resumed_again = match resume_instance(&pool, instance.id).await.unwrap() {
        ResumeOutcome::Resumed { instance, .. } => instance,
        ResumeOutcome::Blocked { reason, .. } => panic!("restored access must resume, got {reason}"),
    };
    assert_eq!(resumed_again.state, "running");
    assert_eq!(resumed_again.blocked_reason, None);
    assert_eq!(resumed_again.current_step, "validate");

    sqlx::query("UPDATE pslc_workflow_instance SET context_expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(instance.id)
        .execute(&pool)
        .await
        .unwrap();
    let expired = resume_instance(&pool, instance.id).await.unwrap();
    let ResumeOutcome::Blocked { reason, instance: expired_instance } = expired else {
        panic!("expired context must block resume");
    };
    assert_eq!(reason, "context_expired");
    assert_eq!(expired_instance.blocked_reason.as_deref(), Some("context_expired"));
    let attempts_after_expiry: i64 = sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_attempt WHERE instance_id = $1")
        .bind(instance.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts_after_expiry, 3, "expired context must not create an attempt");
}

async fn start_blocks_unknown_owner_cycle_expired_context_and_denied_access(pool: sqlx::PgPool) {
    let environment = format!("env-{}", Uuid::new_v4());
    let key = format!("lkk-{}", Uuid::new_v4());
    set_environment_access(&pool, &environment, true, 3600).await.unwrap();

    publish_regulation(&pool, regulation(&key, &environment, "", json!({}), json!({}))).await.unwrap();
    let request = Uuid::new_v4();
    assert!(matches!(
        start_instance(&pool, StartInstance { request_id: request, regulation_key: key.clone(), execution_project_id: Uuid::new_v4(), context_ttl_seconds: 3600 }).await,
        Err(WorkflowError::Blocked("unknown_owner"))
    ));

    let cycle = NewRegulation {
        regulation_key: format!("cycle-{}", Uuid::new_v4()),
        service: "lkk".to_owned(),
        owner: "owner".to_owned(),
        environment: environment.clone(),
        context_snapshot: "snap".to_owned(),
        success_criteria: json!({}),
        limits: json!({}),
        steps: vec![
            WorkflowStep { name: "a".to_owned(), depends_on: vec!["b".to_owned()] },
            WorkflowStep { name: "b".to_owned(), depends_on: vec!["a".to_owned()] },
        ],
    };
    let cycle_key = cycle.regulation_key.clone();
    publish_regulation(&pool, cycle).await.unwrap();
    assert!(matches!(
        start_instance(&pool, StartInstance { request_id: request, regulation_key: cycle_key, execution_project_id: Uuid::new_v4(), context_ttl_seconds: 3600 }).await,
        Err(WorkflowError::Blocked("dependency_cycle"))
    ));

    let valid_key = format!("lkk-{}", Uuid::new_v4());
    publish_regulation(&pool, regulation(&valid_key, &environment, "owner", json!({}), json!({}))).await.unwrap();
    assert!(matches!(
        start_instance(&pool, StartInstance { request_id: request, regulation_key: valid_key.clone(), execution_project_id: Uuid::new_v4(), context_ttl_seconds: 0 }).await,
        Err(WorkflowError::Blocked("context_expired"))
    ));

    let denied_env = format!("env-{}", Uuid::new_v4());
    let denied_key = format!("lkk-{}", Uuid::new_v4());
    publish_regulation(&pool, regulation(&denied_key, &denied_env, "owner", json!({}), json!({}))).await.unwrap();
    assert!(matches!(
        start_instance(&pool, StartInstance { request_id: request, regulation_key: denied_key, execution_project_id: Uuid::new_v4(), context_ttl_seconds: 3600 }).await,
        Err(WorkflowError::Blocked("access_denied"))
    ));

    let instances: i64 = sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_instance WHERE request_id = $1")
        .bind(request)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(instances, 0, "blocked starts must not dispatch an instance");
}

async fn step_transition_is_atomic_from_the_expected_step(pool: sqlx::PgPool) {
    let environment = format!("env-{}", Uuid::new_v4());
    set_environment_access(&pool, &environment, true, 3600).await.unwrap();
    let key = format!("lkk-{}", Uuid::new_v4());
    publish_regulation(&pool, regulation(&key, &environment, "owner", json!({}), json!({}))).await.unwrap();
    let started = start_instance(
        &pool,
        StartInstance {
            request_id: Uuid::new_v4(),
            regulation_key: key,
            execution_project_id: Uuid::new_v4(),
            context_ttl_seconds: 3600,
        },
    )
    .await
    .unwrap();
    let id = started.instance.id;
    let (left, right) = tokio::join!(
        advance_step(&pool, id, "triage", "validate"),
        advance_step(&pool, id, "triage", "apply"),
    );
    let winners = [left.is_ok(), right.is_ok()].iter().filter(|ok| **ok).count();
    assert_eq!(winners, 1, "only one transition from the same expected step may win");
    let sibling = if left.is_ok() { right } else { left };
    assert!(matches!(sibling, Err(WorkflowError::StaleStep)));
    let instance = pslc_reference::get_instance(&pool, id).await.unwrap();
    assert!(instance.current_step == "validate" || instance.current_step == "apply");
    assert_eq!(instance.revision, 2);
}

#[tokio::test]
async fn pinned_regulation_resumes_from_last_step_and_blocks_invalid_starts() {
    let pool = init_pool().await;
    resume_keeps_pinned_conditions_and_rechecks_access_and_freshness(pool.clone()).await;
    start_blocks_unknown_owner_cycle_expired_context_and_denied_access(pool.clone()).await;
    step_transition_is_atomic_from_the_expected_step(pool).await;
}
