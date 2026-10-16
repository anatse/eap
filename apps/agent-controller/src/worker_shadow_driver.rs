/// Driven by the server integration test: a real worker call with real REST admission and MCP reporting.
#[tokio::test]
#[ignore = "requires the live sockets and scoped grant supplied by the server shadow proof"]
async fn shadow_gateway_worker_driver() {
    let setting = |name| std::env::var(name).unwrap();
    let workspace = unique_workspace("shadow-proof");
    fs::create_dir_all(&workspace).unwrap();
    let mut worker = worker_talking_to(workspace.clone(), &setting("SHADOW_PROOF_MODEL_URL"));
    worker.config.platform_url = setting("SHADOW_PROOF_PLATFORM_URL");
    worker.config.platform_token = setting("SHADOW_PROOF_TOKEN");
    worker.config.model_api_key = worker.config.platform_token.clone();
    worker.config.repository_id = setting("SHADOW_PROOF_REPO");
    worker.config.agent_run_id = setting("SHADOW_PROOF_RUN");
    worker.mcp = super::McpBridge::new(&worker.config).unwrap();
    worker.model = OpenAiCompatibleAdapter::new(&worker.config).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), worker.mcp.initialize()).await.unwrap().unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(30),
        worker.managed_model_turn("explore", &[json!({"role":"user","content":"one shadow request"})], &[], None)).await.unwrap();
    if setting("SHADOW_PROOF_STATUS") == "409" {
        let error = result.expect_err("enforce still double-admits until task 4.3");
        let http = error.chain().find_map(|cause| cause.downcast_ref::<super::ModelHttpError>()).unwrap();
        assert_eq!(http.status, 409);
        assert!(http.body.contains("request_key_already_admitted"));
    } else {
        let turn = result.unwrap();
        assert_eq!(turn.usage.as_ref().and_then(|usage| usage.prompt_tokens), Some(31));
        assert_eq!(turn.usage.as_ref().and_then(|usage| usage.completion_tokens), Some(5));
    }
    fs::remove_dir_all(workspace).unwrap();
}
