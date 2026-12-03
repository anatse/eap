use adapter_contracts::contract_suite::{Fixture, Harness, ModelSeen, ScriptedCall};

// 1.4 (REQ-ART-003): the shared contract suite on the real `PlatformLoopRuntime`. Nothing of the worker is replaced but its three neighbours:
// the repository is cloned over HTTP from a real `git http-backend`, the platform and the model are the mocks the worker's own tests use. The
// session runs the real `Worker::run`, `run_coding`, the stage executor and the tool loop; the process is `locate`, `edit`, `verify` and a
// script of N model calls is N-1 reads of a file and a closing answer, the loop the edit stage has always run.

/// Serves the bare repositories under `root` by `git http-backend`, as the platform's git endpoint would, and answers the URL of the server.
async fn serve_git_over_http(root: PathBuf) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let root = root.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 65536];
                let (head_end, length) = loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        assert!(!head.contains("transfer-encoding: chunked"), "the stand-in git server reads Content-Length bodies only");
                        let length = head.lines().find_map(|line| line.strip_prefix("content-length:")).and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(0);
                        break (end + 4, length);
                    }
                };
                while request.len() < head_end + length {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                }
                let head = String::from_utf8_lossy(&request[..head_end]).to_string();
                let mut first = head.lines().next().unwrap_or_default().split(' ');
                let (method, target) = (first.next().unwrap_or("GET").to_owned(), first.next().unwrap_or("/").to_owned());
                let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
                let header = |name: &str| head.lines().find_map(|line| line.to_lowercase().strip_prefix(&format!("{name}:")).map(|value| value.trim().to_owned()));
                let mut command = tokio::process::Command::new("git");
                command
                    .arg("http-backend")
                    .env("GIT_PROJECT_ROOT", &root)
                    .env("GIT_HTTP_EXPORT_ALL", "1")
                    .env("REQUEST_METHOD", &method)
                    .env("PATH_INFO", path)
                    .env("QUERY_STRING", query)
                    .env("CONTENT_LENGTH", length.to_string())
                    .env("REMOTE_USER", "git")
                    .env("REMOTE_ADDR", "127.0.0.1")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null());
                for (name, variable) in [("content-type", "CONTENT_TYPE"), ("content-encoding", "HTTP_CONTENT_ENCODING"), ("git-protocol", "GIT_PROTOCOL")] {
                    if let Some(value) = header(name) {
                        command.env(variable, value);
                    }
                }
                let mut child = command.spawn().expect("git http-backend starts");
                let mut stdin = child.stdin.take().unwrap();
                let body = request[head_end..head_end + length].to_vec();
                tokio::spawn(async move {
                    let _ = stdin.write_all(&body).await;
                });
                let output = child.wait_with_output().await.expect("git http-backend ends");
                let split = output.stdout.windows(4).position(|window| window == b"\r\n\r\n").map_or(0, |at| at + 4);
                let cgi_head = String::from_utf8_lossy(&output.stdout[..split]).to_string();
                let status = cgi_head.lines().find_map(|line| line.strip_prefix("Status:")).map_or("200 OK".to_owned(), |status| status.trim().to_owned());
                let mut response = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n", output.stdout.len() - split);
                for line in cgi_head.lines().filter(|line| !line.is_empty() && !line.starts_with("Status:")) {
                    response.push_str(line);
                    response.push_str("\r\n");
                }
                response.push_str("\r\n");
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.write_all(&output.stdout[split..]).await;
            });
        }
    });
    url
}

/// A bare repository `repo.git` on branch `master` holding one file, under a fresh directory; the directory is the root the server serves.
fn bare_repository_with_a_readme() -> PathBuf {
    let root = unique_workspace("contract-git");
    let source = root.join("source");
    fs::create_dir_all(&source).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@invalid")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    };
    git(&source, &["init", "-q", "-b", "master"]);
    fs::write(source.join("README.md"), "hello\n").unwrap();
    git(&source, &["add", "README.md"]);
    git(&source, &["commit", "-q", "-m", "init"]);
    git(&root, &["clone", "-q", "--bare", "source", "repo.git"]);
    root
}

/// The platform the worker of a run talks to: the MCP endpoint answers the handshake, the tool list and the calls a coding run makes before and
/// after its model calls; every tool call is recorded. Admission is not asked of it: the suite hands the session its own gate.
async fn mock_run_platform() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let tools = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = tools.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 65536];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|line| line.strip_prefix("content-length:")).and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let end = request.windows(4).position(|window| window == b"\r\n\r\n").map_or(request.len(), |at| at + 4);
                let path = String::from_utf8_lossy(&request[..end]).lines().next().unwrap_or_default().split(' ').nth(1).unwrap_or_default().to_owned();
                let body = serde_json::from_slice::<Value>(&request[end..]).unwrap_or(Value::Null);
                let (headers, reply) = if path == "/mcp" {
                    let method = body["method"].as_str().unwrap_or_default();
                    let result = match method {
                        "initialize" => json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
                        "tools/list" => json!({ "tools": [] }),
                        "tools/call" => {
                            let name = body["params"]["name"].as_str().unwrap_or_default().to_owned();
                            recorded.lock().unwrap().push(name.clone());
                            json!({ "structuredContent": if name.ends_with("get_best_checkpoint") { json!({ "checkpoint": null, "rank": 0 }) } else { json!({ "id": "checkpoint" }) } })
                        }
                        _ => json!({}),
                    };
                    if method == "notifications/initialized" {
                        (String::new(), String::new())
                    } else {
                        ("Mcp-Session-Id: contract-session\r\n".to_owned(), json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }).to_string())
                    }
                } else {
                    (String::new(), "{}".to_owned())
                };
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{headers}Connection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (url, tools)
}

struct BodiesSeen(std::sync::Arc<std::sync::Mutex<Vec<Value>>>);

impl ModelSeen for BodiesSeen {
    fn requests(&self) -> Vec<Value> {
        self.0.lock().unwrap().clone()
    }
}

struct PlatformLoopHarness;

#[adapter_contracts::async_trait]
impl Harness for PlatformLoopHarness {
    async fn fixture(&self, calls: Vec<ScriptedCall>) -> Fixture {
        use agent_controller_core::ProcessStageKind::{Model, Platform};
        let repo_id = adapter_contracts::RepoId::generate();
        let last = calls.len() - 1;
        let replies = calls
            .iter()
            .enumerate()
            .map(|(index, _)| {
                if index == last {
                    "done".to_owned()
                } else {
                    json!({ "tool_calls": [{ "index": 0, "id": format!("read_{index}"), "type": "function", "function": { "name": "workspace__read_file", "arguments": json!({ "path": "README.md" }).to_string() } }] }).to_string()
                }
            })
            .collect();
        let (model_url, _, bodies) = mock_model_recording_with_usage(replies, calls.iter().map(|call| call.usage).collect()).await;
        let git_url = serve_git_over_http(bare_repository_with_a_readme()).await;

        let mut config = worker_with_workspace(unique_workspace("contract-workspace")).config;
        config.repository_id = repo_id.to_string();
        config.agent_run_id = "run-1".into();
        config.platform_url = mock_run_platform().await.0;
        config.repository_url = format!("{git_url}/repo.git");
        config.model_url = model_url;
        config.check_command = vec!["sh".into(), "-c".into(), "exit 0".into()];
        config.allowed_commands = vec!["git".into(), "sh".into()];
        config.process = Some(process_of(vec![stage_of("locate", Platform, &[]), stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]));
        let start = adapter_contracts::SessionStart {
            contract_version: adapter_contracts::AGENT_RUNTIME_CONTRACT_VERSION,
            run_id: "run-1".into(),
            repo_id,
            prompt: "read the readme".into(),
            allowed_tools: Vec::new(),
            deadline_seconds: 60,
            resume_from: None,
        };
        Fixture { runtime: std::sync::Arc::new(super::runtime::PlatformLoopRuntime::new(config).unwrap()), start, model: std::sync::Arc::new(BodiesSeen(bodies)) }
    }
}

#[tokio::test]
async fn the_shared_contract_suite_passes_on_the_platform_loop_runtime() {
    adapter_contracts::contract_suite::run_all(&PlatformLoopHarness).await;
}
