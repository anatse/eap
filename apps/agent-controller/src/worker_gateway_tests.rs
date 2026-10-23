/// A live MCP list reaches the worker's real managed model POST after its allowlist is applied.
#[tokio::test]
async fn managed_model_post_includes_only_pinned_external_tools_from_mcp() -> anyhow::Result<()> {
    use tokio::io::AsyncReadExt;

    let workspace = unique_workspace("worker-external-mcp");
    fs::create_dir_all(&workspace)?;
    let (model, _, captured) = mock_model_recording(vec!["answer".into()]).await;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let platform = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let len = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let end = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap_or(request.len());
            let body: Value = request
                .get(end + 4..)
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or(Value::Null);
            let method = body["method"].as_str().unwrap_or_default();
            let response_body = if method == "notifications/initialized" {
                String::new()
            } else {
                let result = match method {
                    "initialize" => {
                        json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}})
                    }
                    "tools/list" => json!({"tools":[
                        {"name":"external__notes__read_note","description":"read a note","inputSchema":{"type":"object","properties":{"note":{"type":"string"}}}},
                        {"name":"submit_review","description":"not allowed in managed mode","inputSchema":{"type":"object"}}
                    ]}),
                    _ => json!({}),
                };
                json!({"jsonrpc":"2.0","id":body["id"],"result":result}).to_string()
            };
            let session = if method == "notifications/initialized" {
                String::new()
            } else {
                "Mcp-Session-Id: external-test\r\n".to_owned()
            };
            let status = if method == "notifications/initialized" {
                "202 Accepted"
            } else {
                "200 OK"
            };
            let response = format!(
                "HTTP/1.1 {status}\r\n{session}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response_body}",
                response_body.len()
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        }
    });

    let mut worker = worker_talking_to(workspace.clone(), &model);
    worker.config.platform_url = platform;
    worker.config.platform_token = "RUN-GRANT".into();
    worker.config.gateway_mode = super::GatewayMode::Enforce;
    worker.mcp = super::McpBridge::new(&worker.config)?;
    worker.model = OpenAiCompatibleAdapter::new(&worker.config)?;
    worker.mcp.initialize().await?;
    let tools = super::permitted_worker_mcp_tools(worker.mcp.tools().await?);
    worker
        .managed_model_turn(
            "coding-edit",
            &[json!({"role":"user","content":"inspect notes"})],
            &tools,
            None,
        )
        .await?;
    let sent = captured.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let names = sent[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(
        names.contains(&"mcp__external__notes__read_note"),
        "actual model POST must include the pinned external tool: {names:?}"
    );
    assert!(
        !names.contains(&"mcp__submit_review"),
        "worker keeps the external tool allowlist: {names:?}"
    );
    drop(sent);
    fs::remove_dir_all(workspace)?;
    Ok(())
}

/// The coding worker offers its scoped review tools on the real model POST,
/// then sends the model's reply and addressed calls through the MCP gateway.
#[tokio::test]
async fn coding_follow_up_model_calls_reply_and_address_one_merge_request() -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const REPO_ID: &str = "b55623ed-10b1-414b-8985-3f8da06df039";
    const MR_ID: &str = "807e11ae-5057-4d8c-9922-de02da61f277";
    const ISSUE_ID: &str = "74747474-7474-4747-8474-747474747474";
    const REPLY_ID: &str = "85858585-8585-4858-8585-858585858585";

    let workspace = unique_workspace("worker-review-follow-up");
    fs::create_dir_all(&workspace)?;
    let model_reply = json!({"tool_calls":[
        {"index":0,"id":"reply-call","type":"function","function":{"name":"mcp__post_comment","arguments":json!({"repo_id":REPO_ID,"mr_id":MR_ID,"parent_id":ISSUE_ID,"body":"Fixed in this change."}).to_string()}},
        {"index":1,"id":"address-call","type":"function","function":{"name":"mcp__transition_review_task","arguments":json!({"repo_id":REPO_ID,"comment_id":ISSUE_ID,"state":"addressed","reason":"The requested correction is in this merge request."}).to_string()}}
    ]}).to_string();
    let (model, _, captured_model) = mock_model_recording(vec![model_reply, "Follow-up complete".into()]).await;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let platform = format!("http://{}", listener.local_addr()?);
    let gateway_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let recorded_gateway_calls = gateway_calls.clone();
    tokio::spawn(async move {
        // initialize, initialized notification, tools/list, and two model-selected tools.
        for _ in 0..5 {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 { break; }
                request.extend_from_slice(&chunk[..read]);
                if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = head.lines().find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(0);
                    if request.len() >= end + 4 + length { break; }
                }
            }
            let end = request.windows(4).position(|window| window == b"\r\n\r\n").unwrap_or(request.len());
            let body: Value = request.get(end + 4..).and_then(|bytes| serde_json::from_slice(bytes).ok()).unwrap_or(Value::Null);
            let method = body["method"].as_str().unwrap_or_default();
            let mut status = "200 OK";
            let response_body = if method == "notifications/initialized" {
                status = "202 Accepted";
                String::new()
            } else {
                let result = match method {
                    "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
                    "tools/list" => json!({"tools":[
                        {"name":"post_comment","description":"Reply to a comment thread","inputSchema":{"type":"object"}},
                        {"name":"transition_review_task","description":"Address a review issue","inputSchema":{"type":"object"}},
                        {"name":"submit_review","description":"Human approval or changes requested","inputSchema":{"type":"object"}}
                    ]}),
                    "tools/call" => {
                        let name = body["params"]["name"].as_str().unwrap_or_default();
                        let arguments = body["params"]["arguments"].clone();
                        let mr_id = match name {
                            "post_comment" => {
                                assert_eq!(arguments["mr_id"], MR_ID);
                                assert_eq!(arguments["parent_id"], ISSUE_ID);
                                MR_ID
                            }
                            "transition_review_task" => {
                                assert_eq!(arguments["comment_id"], ISSUE_ID);
                                assert_eq!(arguments["state"], "addressed");
                                MR_ID // ISSUE_ID is the issue thread seeded on this current MR.
                            }
                            other => panic!("unexpected gateway tool call {other}"),
                        };
                        let output = if name == "post_comment" {
                            json!({"id":REPLY_ID,"parent_id":ISSUE_ID,"root_id":ISSUE_ID,"mr_id":mr_id})
                        } else {
                            json!({"id":ISSUE_ID,"review_state":"addressed","mr_id":mr_id})
                        };
                        recorded_gateway_calls.lock().unwrap().push(json!({"name":name,"arguments":arguments,"mr_id":mr_id,"result":output}));
                        json!({"content":[{"type":"text","text":"ok"}],"structuredContent":output})
                    }
                    other => panic!("unexpected MCP request {other}"),
                };
                json!({"jsonrpc":"2.0","id":body["id"],"result":result}).to_string()
            };
            let session = if method == "notifications/initialized" { String::new() } else { "Mcp-Session-Id: review-follow-up\r\n".to_owned() };
            let response = format!("HTTP/1.1 {status}\r\n{session}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response_body}", response_body.len());
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });

    let mut worker = worker_talking_to(workspace.clone(), &model);
    worker.config.platform_url = platform;
    worker.config.platform_token = "RUN-GRANT".into();
    worker.config.gateway_mode = super::GatewayMode::Enforce;
    worker.mcp = super::McpBridge::new(&worker.config)?;
    worker.model = OpenAiCompatibleAdapter::new(&worker.config)?;
    worker.mcp.initialize().await?;
    let offered = super::permitted_worker_mcp_tools(worker.mcp.tools().await?);
    let mut host = super::CodingStages::new(
        &mut worker,
        vec![json!({"role":"user","content":"Reply to the issue and mark it addressed."})],
        offered,
    );
    host.current_stage = Some("coding-edit".into());
    host.stage_tools = vec!["mcp__post_comment".into(), "mcp__transition_review_task".into()];
    let (_, final_text) = host.tool_loop().await?;
    assert_eq!(final_text, "Follow-up complete");
    drop(host);

    let sent = captured_model.lock().unwrap();
    assert_eq!(sent.len(), 2, "both coding model POSTs were captured");
    let offered_names = sent[0]["tools"].as_array().unwrap().iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap()).collect::<Vec<_>>();
    assert!(offered_names.contains(&"mcp__post_comment"), "post_comment missing from model POST: {offered_names:?}");
    assert!(offered_names.contains(&"mcp__transition_review_task"), "transition tool missing from model POST: {offered_names:?}");
    assert!(!offered_names.contains(&"mcp__submit_review"), "the managed worker cannot cast a human review vote");
    drop(sent);
    let gateway_calls = gateway_calls.lock().unwrap();
    assert_eq!(gateway_calls.len(), 2, "both model calls reached the gateway mock");
    assert_eq!(gateway_calls[0]["name"], "post_comment");
    assert_eq!(gateway_calls[0]["arguments"]["parent_id"], ISSUE_ID, "reply stays in the issue thread");
    assert_eq!(gateway_calls[0]["result"]["id"], REPLY_ID, "gateway created the reply");
    assert_eq!(gateway_calls[1]["name"], "transition_review_task");
    assert_eq!(gateway_calls[1]["arguments"]["state"], "addressed");
    assert_eq!(gateway_calls[1]["result"]["review_state"], "addressed", "gateway transitioned the issue");
    assert!(gateway_calls.iter().all(|call| call["mr_id"] == MR_ID), "both gateway calls stay on the current MR: {gateway_calls:?}");
    fs::remove_dir_all(workspace)?;
    Ok(())
}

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

/// REQ-MGW-008: the real worker against a stand-in model and platform. Shadow keeps admit and report as before; enforce sends the
/// request alone -- no admit, no usage report, no output cap of its own -- under the same identity the gateway needs, and the run's
/// totals still follow what the stream reported.
#[tokio::test]
async fn an_enforce_worker_sends_the_request_and_neither_admits_nor_reports() -> anyhow::Result<()> {
    for (mode, expected_calls) in [(GatewayMode::Shadow, 2), (GatewayMode::Enforce, 0), (GatewayMode::Direct, 2)] {
        let workspace = unique_workspace("gateway-enforce");
        fs::create_dir_all(&workspace)?;
        let (model, _, captured) = mock_model_recording_with_usage(vec!["first".into(), "second".into()], vec![Some((10, 5)), Some((20, 7))]).await;
        let (platform, platform_calls) = mock_consultation_counter(0).await;
        let mut worker = worker_talking_to(workspace.clone(), &format!("{model}/v1/deployments/deployment-id"));
        worker.config.platform_url = platform;
        worker.config.platform_token = "RUN-GRANT".into();
        worker.config.model_api_key = "RUN-GRANT".into();
        worker.config.gateway_mode = mode;
        worker.mcp = super::McpBridge::new(&worker.config)?;
        worker.model = OpenAiCompatibleAdapter::new(&worker.config)?;
        for origin in ["explore", "coding-edit"] {
            worker.managed_model_turn(origin, &[json!({"role":"user","content":"hello"})], &[], None).await?;
        }
        let sent = captured.lock().unwrap().clone();
        let calls = platform_calls.lock().unwrap().clone();
        let admitted = calls.iter().filter(|(path, _, _)| path.ends_with("/model-requests/admit")).count();
        let reported = calls.iter().filter(|(_, _, body)| body["params"]["name"] == "record_agent_run_usage").count();
        assert_eq!((sent.len(), admitted, reported), (2, expected_calls, expected_calls), "{mode:?}");
        for (index, origin) in ["explore", "coding-edit"].iter().enumerate() {
            assert!(sent[index]["_request_key"].as_str().is_some_and(|key| !key.is_empty()), "{mode:?}: the gateway needs the request key");
            assert_eq!(sent[index]["_request_origin"], *origin);
        }
        if mode == GatewayMode::Enforce {
            assert!(sent.iter().all(|body| body.get("max_tokens").is_none()), "the output cap is the gateway's to set");
        }
        assert_eq!((worker.known_usage_count, worker.terminal_usage), (2, Some((30, 12))), "{mode:?}: the run's totals follow the stream");
        fs::remove_dir_all(workspace)?;
    }
    Ok(())
}

/// REQ-MGW-004, REQ-MGW-008: the gateway refuses with the status and code of the server's admit; in enforce that refusal reaches the
/// attempt as the same typed error, and every other failure of the call stays what it was.
#[tokio::test]
async fn an_enforce_worker_turns_a_gateway_refusal_into_the_admission_refusals_it_knows() -> anyhow::Result<()> {
    let refused = |body: &'static str, status: &'static str| async move {
        let workspace = unique_workspace("gateway-refusal");
        fs::create_dir_all(&workspace).unwrap();
        let model = mock_model_answer(status, "", body.to_owned()).await;
        let (platform, platform_calls) = mock_consultation_counter(0).await;
        let mut worker = worker_talking_to(workspace.clone(), &format!("{model}/v1/deployments/deployment-id"));
        worker.config.platform_url = platform;
        worker.config.gateway_mode = GatewayMode::Enforce;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let error = worker.managed_model_turn("explore", &[json!({"role":"user","content":"hello"})], &[], None).await.unwrap_err();
        let platform_asked = platform_calls.lock().unwrap().len();
        fs::remove_dir_all(workspace).unwrap();
        (error, platform_asked)
    };
    let (error, asked) = refused(r#"{"code":"token_budget","retry_at":"2026-10-17T00:00:00Z"}"#, "429 Too Many Requests").await;
    let budget = error.downcast_ref::<super::DeploymentBudgetUnavailable>().expect("a budget refusal");
    assert_eq!((budget.retry_at.as_deref(), budget.limit_source), (Some("2026-10-17T00:00:00Z"), "deployment_budget"));
    assert_eq!(asked, 0, "a refused call in enforce reports nothing");
    let (error, _) = refused(r#"{"code":"token_request_exceeds_budget","message":"too big","needed_tokens":900,"token_limit":500}"#, "422 Unprocessable Entity").await;
    assert_eq!(error.downcast_ref::<super::RequestExceedsBudget>().map(|refusal| (refusal.needed_tokens, refusal.token_limit)), Some((Some(900), Some(500))));
    let (error, _) = refused(r#"{"code":"request_key_already_admitted"}"#, "409 Conflict").await;
    assert_eq!(error.downcast_ref::<super::ModelHttpError>().map(|http| http.status), Some(409), "any other refusal is the error of the call");
    Ok(())
}

#[test]
fn the_worker_reads_the_gateway_mode_the_controller_pins_and_refuses_an_unknown_one() {
    assert_eq!(super::parse_gateway_mode("").unwrap(), GatewayMode::Direct, "no setting is the direct path");
    assert_eq!(super::parse_gateway_mode("shadow").unwrap(), GatewayMode::Shadow);
    assert_eq!(super::parse_gateway_mode("enforce").unwrap(), GatewayMode::Enforce);
    for unknown in ["Enforce", "on", "direct"] {
        assert!(super::parse_gateway_mode(unknown).unwrap_err().to_string().contains("AGENT_WORKER_GATEWAY_MODE"), "{unknown}");
    }
}

/// REQ-MGW-001: a gateway that does not answer is a temporary refusal by the existing classification, and nothing is sent to the provider.
/// The worker of a routed run is given the gateway's address only, so there is no other address to fall back to.
#[tokio::test]
async fn an_unreachable_gateway_is_a_temporary_failure_and_the_provider_gets_nothing() -> anyhow::Result<()> {
    let (provider, provider_hits, _) = mock_model_recording(vec!["the provider must not be asked".into()]).await;
    let _ = provider;
    for mode in [GatewayMode::Enforce, GatewayMode::Shadow] {
        let gateway_port = {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            listener.local_addr()?.port()
            // dropped here: nothing listens on the port any more
        };
        let (platform, platform_calls) = mock_consultation_counter(0).await;
        let workspace = unique_workspace("gateway-down");
        fs::create_dir_all(&workspace)?;
        let mut worker = worker_talking_to(workspace.clone(), &format!("http://127.0.0.1:{gateway_port}/v1/deployments/deployment-id"));
        worker.config.platform_url = platform;
        worker.config.gateway_mode = mode;
        worker.mcp = super::McpBridge::new(&worker.config)?;
        let error = worker.managed_model_turn("explore", &[json!({"role":"user","content":"hello"})], &[], None).await.unwrap_err();
        let failure = super::provider_unavailable(&error).unwrap_or_else(|| panic!("{mode:?}: not a temporary failure: {error:#}"));
        assert_eq!(failure.class, "provider_unavailable", "{mode:?}");
        assert_eq!(provider_hits.load(std::sync::atomic::Ordering::SeqCst), 0, "{mode:?}: the provider was not asked");
        if mode == GatewayMode::Enforce {
            assert!(platform_calls.lock().unwrap().is_empty(), "in enforce the worker has nothing to tell the platform about a call that never left");
        }
        fs::remove_dir_all(workspace)?;
    }
    // A gateway that answers but cannot serve (provider unreachable, platform database down) is a 5xx: the same temporary class.
    for (status, code) in [("502 Bad Gateway", "provider_unreachable"), ("503 Service Unavailable", "platform_unavailable")] {
        let body: &'static str = Box::leak(format!(r#"{{"code":"{code}"}}"#).into_boxed_str());
        let gateway = mock_model_answer(status, "", body.to_owned()).await;
        let workspace = unique_workspace("gateway-5xx");
        fs::create_dir_all(&workspace)?;
        let mut worker = worker_talking_to(workspace.clone(), &format!("{gateway}/v1/deployments/deployment-id"));
        worker.config.gateway_mode = GatewayMode::Enforce;
        let error = worker.managed_model_turn("explore", &[json!({"role":"user","content":"hello"})], &[], None).await.unwrap_err();
        assert_eq!(super::provider_unavailable(&error).map(|failure| failure.class.to_owned()).as_deref(), Some("provider_unavailable"), "{code}");
        fs::remove_dir_all(workspace)?;
    }
    Ok(())
}
