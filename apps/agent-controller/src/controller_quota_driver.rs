/// Runs production retry reconciliation against the server test's real HTTP API. Only Kubernetes is scripted;
/// its API receives the real Job and Secret templates. Two controller clients race for the same due retry.
#[tokio::test]
#[ignore = "driven by the server's gateway quota integration test"]
async fn gateway_quota_controller_driver() -> anyhow::Result<()> {
    let platform = std::env::var("QUOTA_PROOF_PLATFORM")?;
    let token = std::env::var("QUOTA_PROOF_TOKEN")?;
    let catalog = agent_controller_core::DispatchCatalog::from_json(
        &std::fs::read(std::env::var("QUOTA_PROOF_CATALOG")?)?,
    )?;
    let (kubernetes, cluster) = fake_cluster_with_job_retention(false, true).await;
    let first = PlatformTaskClient::new(&platform, &token)?;
    let second = PlatformTaskClient::new(&platform, &token)?;
    let metrics = ControllerMetrics::default();
    let (a, b) = tokio::join!(
        reconcile_managed_retries(&first, &kubernetes, &catalog, &platform, &metrics),
        reconcile_managed_retries(&second, &kubernetes, &catalog, &platform, &metrics),
    );
    a?;
    b?;
    // Sweep again: redelivery after the race must find the same operation, not submit a second Job.
    reconcile_managed_retries(&first, &kubernetes, &catalog, &platform, &metrics).await?;
    let expected: usize = std::env::var("QUOTA_PROOF_JOBS")?.parse()?;
    let requests = created(&cluster, "/jobs");
    let names: std::collections::HashSet<_> = requests.iter().map(|job| job["metadata"]["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), expected, "one deterministic Job identity, including raced submissions");
    let jobs: Vec<_> = cluster.jobs.lock().unwrap().values().cloned().collect();
    assert_eq!(jobs.len(), expected, "live Jobs");
    let result = serde_json::json!({"jobs": jobs, "secrets": *cluster.secrets.lock().unwrap()});
    // This temporary file contains run grants; the parent owns its temporary directory and never logs it.
    std::fs::write(std::env::var("QUOTA_PROOF_OUTPUT")?, serde_json::to_vec(&result)?)?;
    Ok(())
}
