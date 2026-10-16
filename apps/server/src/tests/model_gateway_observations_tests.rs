use super::*;
use super::model_quota_workers_tests::{quota_fixture, seed_deployment, seed_run};

/// The real route queries the migrated PostgreSQL table; rows are fixtures, not a copy of its filtering/counting SQL.
#[tokio::test]
async fn gateway_observations_are_scoped_counted_and_bounded_with_catalog_permissions() {
    let root = tempfile::tempdir().unwrap();
    let foreign_root = tempfile::tempdir().unwrap();
    let quota = quota_fixture(root.path(), "127.0.0.1:0".parse().unwrap()).await;
    let foreign = quota_fixture(foreign_root.path(), "127.0.0.1:0".parse().unwrap()).await;
    let deployment = seed_deployment(&quota, &format!("shadow-{}", Uuid::new_v4().simple()), 1000).await;
    let foreign_deployment = seed_deployment(&foreign, &format!("shadow-{}", Uuid::new_v4().simple()), 1000).await;
    let (run, repo, _) = seed_run(&quota, deployment, "shadow", "shadow-observation-worker", None).await;
    let (second_run, _, _) = seed_run(&quota, deployment, "shadow", "shadow-observation-worker-2", None).await;
    let (foreign_run, foreign_repo, _) = seed_run(&foreign, foreign_deployment, "foreign-shadow", "foreign-observation-worker", None).await;
    bind_and_invalidate(&quota.state, quota.org_id, "shadow-observation-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    bind_and_invalidate(&quota.state, quota.org_id, "shadow-observation-reader", metadata::Role::Developer, metadata::Effect::Allow).await;
    bind_and_invalidate(&quota.state, foreign.org_id, "foreign-observation-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let pool = &quota.state.db_pool;
    let admin = authenticated_as(pool, "shadow-observation-admin").await;
    let developer = authenticated_as(pool, "shadow-observation-reader").await;
    let other_admin = authenticated_as(pool, "foreign-observation-admin").await;
    let insert = |deployment, run, status: &str, offset: i32| {
        let status = status.to_owned();
        async move {
            sqlx::query("INSERT INTO model_gateway_usage_observation (deployment_catalog_entity_id, agent_run_id, request_key, gateway_outcome, observed_input_tokens, observed_output_tokens, worker_input_tokens, worker_output_tokens, comparison, observed_at) VALUES ($1, $2, $3, 'success', 31, 5, $4, $5, $6, now() + make_interval(secs => $7::double precision))")
                .bind(deployment).bind(run).bind(Uuid::new_v4().to_string())
                .bind(if status == "worker_not_reported" { None } else { Some(30_i64) })
                .bind(if status == "worker_not_reported" { None } else { Some(7_i64) })
                .bind(status).bind(f64::from(offset)).execute(pool).await.unwrap();
        }
    };
    for (index, status) in ["match", "mismatch", "worker_not_reported", "not_comparable", "pending"].into_iter().enumerate() {
        for _ in 0..=index { insert(deployment, run, status, index as i32).await; }
    }
    insert(deployment, second_run, "match", 0).await;
    // Deliberately inconsistent ownership must not leak even if historical/corrupt observation rows exist.
    insert(deployment, foreign_run, "mismatch", 100).await;
    insert(foreign_deployment, run, "mismatch", 100).await;
    insert(foreign_deployment, foreign_run, "mismatch", 100).await;
    let app = build_app(quota.state.clone());
    let deployment_uri = format!("/model-catalog/{deployment}/gateway-observations");
    let run_uri = format!("/repos/{}/agent-runs/{run}/gateway-observations", repo.as_uuid());
    let expected = serde_json::json!({"match":1,"mismatch":2,"worker_not_reported":3,"not_comparable":4,"pending":5});
    let (status, report) = get_json_as(&app, Some(&admin), &run_uri).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["counts"], expected);
    let issues = report["recent_issues"].as_array().unwrap();
    assert_eq!(issues.len(), 5);
    assert_eq!(issues[0]["comparison"], "worker_not_reported");
    assert!(issues[0]["worker_input_tokens"].is_null());
    for issue in issues {
        assert_eq!(issue["deployment_catalog_entity_id"], deployment.to_string());
        assert_eq!(issue["agent_run_id"], run.to_string());
        assert_eq!((issue["observed_input_tokens"].as_i64(), issue["observed_output_tokens"].as_i64()), (Some(31), Some(5)));
        if issue["comparison"] == "mismatch" {
            assert_eq!((issue["worker_input_tokens"].as_i64(), issue["worker_output_tokens"].as_i64()), (Some(30), Some(7)));
        }
    }
    let (status, all) = get_json_as(&app, Some(&admin), &deployment_uri).await;
    assert_eq!(status, StatusCode::OK);
    let mut all_counts = expected.clone(); all_counts["match"] = serde_json::json!(2);
    assert_eq!(all["counts"], all_counts, "deployment includes both of its organization's runs only");
    assert_eq!(all["recent_issues"].as_array().unwrap().len(), 5);
    for uri in [&deployment_uri, &run_uri] {
        assert_eq!(get_json_as(&app, None, uri).await.0, StatusCode::UNAUTHORIZED);
        for denied in [&developer, &other_admin] {
            assert_eq!(get_json_as(&app, Some(denied), uri).await.0, StatusCode::FORBIDDEN);
        }
    }
    assert_eq!(get_json_as(&app, Some(&admin), &format!("/model-catalog/{foreign_deployment}/gateway-observations")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get_json_as(&app, Some(&admin), &format!("/repos/{}/agent-runs/{foreign_run}/gateway-observations", foreign_repo.as_uuid())).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get_json_as(&app, Some(&admin), &format!("/repos/{}/agent-runs/{foreign_run}/gateway-observations", repo.as_uuid())).await.0, StatusCode::NOT_FOUND);
    let empty = seed_deployment(&quota, &format!("empty-{}", Uuid::new_v4().simple()), 1000).await;
    let (_, empty) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{empty}/gateway-observations")).await;
    assert_eq!(empty, serde_json::json!({"counts":{"match":0,"mismatch":0,"worker_not_reported":0,"not_comparable":0,"pending":0},"recent_issues":[]}));
    for index in 0..25 { insert(deployment, run, "mismatch", 10 + index).await; }
    let (_, bounded) = get_json_as(&app, Some(&admin), &run_uri).await;
    assert_eq!(bounded["counts"]["mismatch"], 27, "counts are not limited by the recent page");
    assert_eq!(bounded["recent_issues"].as_array().unwrap().len(), 20);
    let times: Vec<_> = bounded["recent_issues"].as_array().unwrap().iter().map(|issue| issue["observed_at"].as_str().unwrap()).collect();
    assert!(times.windows(2).all(|pair| pair[0] >= pair[1]));
    assert_report_contract(&report);
}

/// Read the shipped OpenAPI artifact and compare its promised shape to a real route response.
fn assert_report_contract(report: &serde_json::Value) {
    let spec: serde_json::Value = serde_yaml::from_str(include_str!("../../openapi.yaml")).unwrap();
    for path in ["/model-catalog/{id}/gateway-observations", "/repos/{id}/agent-runs/{run_id}/gateway-observations"] {
        let operation = &spec["paths"][path]["get"];
        assert_eq!(operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"], "#/components/schemas/GatewayObservationReport");
        for code in ["401", "403", "404"] { assert!(operation["responses"][code].is_object()); }
        assert!(operation["security"].is_array());
    }
    let schemas = &spec["components"]["schemas"];
    for (name, actual) in [("GatewayObservationReport", report), ("GatewayObservationCounts", &report["counts"]), ("GatewayObservation", &report["recent_issues"][0])] {
        let schema = &schemas[name];
        let required = schema["required"].as_array().unwrap();
        assert_eq!(required.len(), actual.as_object().unwrap().len(), "{name}");
        for field in required {
            let field = field.as_str().unwrap();
            assert!(actual.get(field).is_some(), "{name}.{field}");
            assert!(schema["properties"].get(field).is_some(), "{name}.{field}");
            let property = &schema["properties"][field];
            let value = &actual[field];
            if value.is_null() {
                assert_eq!(property["nullable"], true, "{name}.{field}");
            } else if let Some(kind) = property["type"].as_str() {
                assert!(match kind {
                    "string" => value.is_string(), "integer" => value.is_i64(),
                    "array" => value.is_array(), "object" => value.is_object(), _ => false,
                }, "{name}.{field}: {value} must be {kind}");
            }
        }
    }
    assert_eq!(schemas["GatewayObservation"]["properties"]["comparison"]["enum"], serde_json::json!(["pending","match","mismatch","worker_not_reported","not_comparable"]));
}
