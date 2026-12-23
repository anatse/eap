use pslc_reference::{
    NewRegulation, ResumeOutcome, StartInstance, WorkflowStep, publish_regulation, resume_instance,
    set_environment_access, start_instance,
};
use serde_json::json;
use uuid::Uuid;

#[test]
fn acceptance_scenarios_resolve_to_the_repository_task() {
    let delta = spec::parse("operational-change-proposals", include_str!("../../../openspec/changes/ai-pslc-integration/specs/operational-change-proposals/spec.md")).unwrap();
    let tasks = spec::parse_tasks(include_str!(
        "../../../openspec/changes/ai-pslc-integration/tasks.md"
    ))
    .unwrap();
    let task = tasks
        .iter()
        .find(|task| task.number.as_deref() == Some("2.1"))
        .unwrap();
    let graph = include_bytes!("../../../.platform/tasks.yaml");
    let sha = "1".repeat(40);
    let scenario_bindings = spec::bind_scenario_tasks(&delta, graph, &sha).unwrap();
    assert_eq!(
        scenario_bindings
            .iter()
            .filter(|binding| binding.requirement_id == "REQ-PSLC-003"
                && binding.task_id.as_deref() == Some("pslc-2-1"))
            .count(),
        2
    );
    let evidence = spec::bind_task_evidence(&task.fields, &[delta], &[], Some(graph));
    assert!(evidence.unresolved.is_empty(), "{evidence:?}");
    assert_eq!(evidence.scenarios.len(), 2);
    assert!(
        evidence
            .scenarios
            .iter()
            .all(|scenario| scenario.repository_task_id == "pslc-2-1")
    );
}

#[tokio::test]
async fn concurrent_dispatches_cannot_both_take_the_last_attempt() {
    let pool = test_support::ephemeral_db_pool().await;
    let environment = format!("pslc-{}", Uuid::new_v4());
    let regulation_key = environment.clone();
    set_environment_access(&pool, &environment, true, 3600)
        .await
        .unwrap();
    publish_regulation(
        &pool,
        NewRegulation {
            regulation_key: regulation_key.clone(),
            service: "lkk".into(),
            owner: "owner".into(),
            environment,
            context_snapshot: "snapshot-v1".into(),
            success_criteria: json!({}),
            limits: json!({"attempts": 2}),
            steps: vec![WorkflowStep {
                name: "prepare".into(),
                depends_on: vec![],
            }],
        },
    )
    .await
    .unwrap();
    let request_id = Uuid::new_v4();
    let started = start_instance(
        &pool,
        StartInstance {
            request_id,
            regulation_key,
            execution_project_id: Uuid::new_v4(),
            context_ttl_seconds: 3600,
        },
    )
    .await
    .unwrap();
    let id = started.instance.id;
    let (first, second) = tokio::join!(resume_instance(&pool, id), resume_instance(&pool, id));
    let outcomes = [first.unwrap(), second.unwrap()];
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| matches!(outcome, ResumeOutcome::Resumed { .. }))
            .count(),
        1
    );
    assert!(outcomes.iter().any(|outcome| matches!(
        outcome,
        ResumeOutcome::Blocked {
            reason: "attempt_budget_exhausted",
            ..
        }
    )));
    let attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_attempt WHERE request_id = $1")
            .bind(request_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, 2);
}
