/// Actual managed HTTP calls retain one identity across model, admit and report, on gateway and direct paths.
#[tokio::test]
async fn gateway_worker_http_preserves_admission_identity_and_credentials() -> anyhow::Result<()> {
    for through_gateway in [true, false] {
        let workspace = unique_workspace("gateway-identity");
        fs::create_dir_all(&workspace)?;
        let (model, _, captured) = mock_model_recording(vec!["first".into(), "second".into()]).await;
        let (platform, platform_calls) = mock_consultation_counter(0).await;
        let model_url = if through_gateway { format!("{model}/v1/deployments/deployment-id") } else { format!("{model}/provider/v1") };
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.platform_url = platform;
        worker.config.platform_token = "RUN-GRANT".into();
        worker.config.model_api_key = if through_gateway { "RUN-GRANT" } else { "PROVIDER-KEY" }.into();
        worker.mcp = super::McpBridge::new(&worker.config)?;
        worker.model = OpenAiCompatibleAdapter::new(&worker.config)?;
        for origin in ["explore", "coding-edit"] {
            worker.managed_model_turn(origin, &[json!({"role":"user","content":"hello"})], &[], None).await?;
        }
        let sent = captured.lock().unwrap().clone();
        let calls = platform_calls.lock().unwrap().clone();
        let admitted = calls.iter().filter(|(path, _, _)| path.ends_with("/model-requests/admit")).collect::<Vec<_>>();
        let reports = calls.iter().filter(|(_, _, body)| body["params"]["name"] == "record_agent_run_usage")
            .map(|(_, _, body)| &body["params"]["arguments"]).collect::<Vec<_>>();
        assert_eq!((sent.len(), admitted.len(), reports.len()), (2, 2, 2));
        for (index, origin) in ["explore", "coding-edit"].iter().enumerate() {
            assert_eq!(sent[index]["_path"], if through_gateway { "/v1/deployments/deployment-id/chat/completions" } else { "/provider/v1/chat/completions" });
            assert_eq!(sent[index]["_authorization"], if through_gateway { "Bearer RUN-GRANT" } else { "Bearer PROVIDER-KEY" });
            assert_eq!(admitted[index].1, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("git:RUN-GRANT")));
            let key = admitted[index].2["request_key"].as_str().unwrap();
            assert!(!key.is_empty());
            assert_eq!(sent[index]["_request_key"], key);
            assert_eq!(reports[index]["request_key"], key);
            assert_eq!(sent[index]["_request_origin"], *origin);
            assert_eq!(admitted[index].2["origin"], *origin);
            assert_eq!(reports[index]["origin"], *origin);
        }
        assert_ne!(sent[0]["_request_key"], sent[1]["_request_key"]);
        fs::remove_dir_all(workspace)?;
    }
    Ok(())
}
