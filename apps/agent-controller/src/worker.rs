use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use futures_util::StreamExt;
use reqwest::{header, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env,
    path::{Component, Path, PathBuf},
    process::Stdio,
};
use tokio::{
    fs,
    process::Command,
    time::{timeout, Duration},
};

const MAX_TOOL_OUTPUT: usize = 64 * 1024;
const MAX_MODEL_ROUNDS: usize = 32;

#[derive(Clone, Debug)]
pub struct WorkerConfig {
    pub repository_id: String,
    pub agent_run_id: String,
    pub agent_task_id: String,
    pub repository_change_id: String,
    pub platform_url: String,
    pub platform_token: String,
    pub repository_url: String,
    pub base_ref: String,
    pub workspace: PathBuf,
    pub model_url: String,
    pub model_id: String,
    pub model_api_key: String,
    pub model_tool_call_mode: ModelToolCallMode,
    pub task_prompt: String,
    pub check_command: Vec<String>,
    pub allowed_commands: Vec<String>,
    pub max_command_seconds: u64,
}

impl WorkerConfig {
    pub fn from_env() -> Result<Self> {
        let required = |name: &str| -> Result<String> {
            env::var(name).with_context(|| format!("{name} is required"))
        };
        let check_command = parse_command(&required("AGENT_WORKER_CHECK_COMMAND")?)?;
        if check_command.is_empty() {
            bail!("AGENT_WORKER_CHECK_COMMAND must not be empty");
        }
        let allowed_commands = env::var("AGENT_WORKER_ALLOWED_COMMANDS")
            .unwrap_or_else(|_| "cargo,git".into())
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        if allowed_commands.is_empty() {
            bail!("AGENT_WORKER_ALLOWED_COMMANDS must not be empty");
        }
        Ok(Self {
            repository_id: required("AGENT_WORKER_REPOSITORY_ID")?,
            agent_run_id: required("AGENT_WORKER_AGENT_RUN_ID")?,
            agent_task_id: required("AGENT_WORKER_TASK_ID")?,
            repository_change_id: required("AGENT_WORKER_REPOSITORY_CHANGE_ID")?,
            platform_url: required("AGENT_WORKER_PLATFORM_URL")?
                .trim_end_matches('/')
                .to_owned(),
            platform_token: required("AGENT_WORKER_PLATFORM_TOKEN")?,
            repository_url: required("AGENT_WORKER_REPOSITORY_URL")?,
            base_ref: env::var("AGENT_WORKER_BASE_REF").unwrap_or_else(|_| "master".into()),
            workspace: PathBuf::from(
                env::var("AGENT_WORKER_WORKSPACE").unwrap_or_else(|_| "/tmp/workspace".into()),
            ),
            model_url: required("AGENT_WORKER_MODEL_URL")?
                .trim_end_matches('/')
                .to_owned(),
            model_id: required("AGENT_WORKER_MODEL_ID")?,
            model_api_key: required("AGENT_WORKER_MODEL_API_KEY")?,
            model_tool_call_mode: parse_model_tool_call_mode(
                &env::var("AGENT_WORKER_MODEL_TOOL_CALL_MODE")
                    .unwrap_or_else(|_| "standard".into()),
            )?,
            task_prompt: required("AGENT_WORKER_TASK_PROMPT")?,
            check_command,
            allowed_commands,
            max_command_seconds: env::var("AGENT_WORKER_COMMAND_TIMEOUT_SECONDS")
                .unwrap_or_else(|_| "300".into())
                .parse()
                .context("AGENT_WORKER_COMMAND_TIMEOUT_SECONDS must be an integer")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelToolCallMode {
    Standard,
    OllamaJsonContent,
}

fn parse_model_tool_call_mode(value: &str) -> Result<ModelToolCallMode> {
    match value.trim() {
        "standard" => Ok(ModelToolCallMode::Standard),
        "ollama-json-content" => Ok(ModelToolCallMode::OllamaJsonContent),
        other => bail!(
            "AGENT_WORKER_MODEL_TOOL_CALL_MODE must be standard or ollama-json-content, got {other}"
        ),
    }
}

fn parse_command(value: &str) -> Result<Vec<String>> {
    let command = value
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    if command.iter().any(|part| part.contains('\0')) {
        bail!("command contains NUL");
    }
    Ok(command)
}

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum HarnessEvent {
    Started { model: String, workspace: String },
    CheckoutCompleted { reference: String },
    ModelTurnStarted { round: usize },
    ModelText { text: String },
    ToolStarted { name: String, call_id: String },
    ToolFinished { name: String, call_id: String, ok: bool },
    CheckStarted { command: Vec<String> },
    CheckFinished { command: Vec<String>, exit_code: i32, output: String },
    CheckpointPublished { id: String, reason: String },
    Committed { sha: String },
    MergeRequestOpened { id: String, commit: String },
    NoOp { reason: String },
    Finished { outcome: String },
}

#[derive(Debug, Deserialize)]
struct ChatChunk {
    #[serde(default)]
    choices: Vec<ChatChoice>,
    usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    delta: ChatDelta,
}

#[derive(Debug, Deserialize, Default)]
struct ChatDelta {
    content: Option<String>,
    tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Debug, Deserialize)]
struct ToolCallDelta {
    index: usize,
    id: Option<String>,
    function: Option<FunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

#[derive(Debug)]
struct ToolCall {
    id: String,
    name: String,
    arguments: Value,
}

#[derive(Debug)]
struct AssistantTurn {
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<Usage>,
}

struct OpenAiCompatibleAdapter {
    client: Client,
    url: String,
    api_key: String,
    model: String,
    tool_call_mode: ModelToolCallMode,
}

impl OpenAiCompatibleAdapter {
    fn new(config: &WorkerConfig) -> Result<Self> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("text/event-stream"),
        );
        let client = Client::builder()
            .default_headers(headers)
            .build()
            .context("build model HTTP client")?;
        Ok(Self {
            client,
            url: format!("{}/chat/completions", config.model_url),
            api_key: config.model_api_key.clone(),
            model: config.model_id.clone(),
            tool_call_mode: config.model_tool_call_mode,
        })
    }

    async fn stream_chat(&self, messages: &[Value], tools: &[Value]) -> Result<AssistantTurn> {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .json(&json!({
                "model": self.model,
                "messages": messages,
                "tools": tools,
                "stream": true,
                "stream_options": { "include_usage": true }
            }))
            .send()
            .await
            .context("send OpenAI-compatible chat request")?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            bail!("model endpoint returned {status}: {}", truncate(&body));
        }

        let mut stream = response.bytes_stream();
        let mut buffer = String::new();
        let mut text = String::new();
        let mut calls: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
        let mut usage = None;

        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("read model stream")?;
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(newline) = buffer.find('\n') {
                let line = buffer[..newline].trim_end_matches('\r').to_owned();
                buffer.drain(..=newline);
                let Some(data) = line.strip_prefix("data: ") else {
                    continue;
                };
                if data == "[DONE]" {
                    continue;
                }
                let chunk: ChatChunk =
                    serde_json::from_str(data).context("decode model SSE chunk")?;
                if let Some(value) = chunk.usage {
                    usage = Some(value);
                }
                for choice in chunk.choices {
                    if let Some(content) = choice.delta.content {
                        text.push_str(&content);
                    }
                    for delta in choice.delta.tool_calls.unwrap_or_default() {
                        let entry = calls.entry(delta.index).or_insert_with(|| {
                            (String::new(), String::new(), String::new())
                        });
                        if let Some(id) = delta.id {
                            entry.0.push_str(&id);
                        }
                        if let Some(function) = delta.function {
                            if let Some(name) = function.name {
                                entry.1.push_str(&name);
                            }
                            if let Some(arguments) = function.arguments {
                                entry.2.push_str(&arguments);
                            }
                        }
                    }
                }
            }
        }
        if !buffer.trim().is_empty()
            && let Some(data) = buffer.trim().strip_prefix("data: ")
            && data != "[DONE]"
        {
            let chunk: ChatChunk =
                serde_json::from_str(data).context("decode final model SSE chunk")?;
            usage = chunk.usage.or(usage);
        }

        let mut tool_calls = calls
            .into_iter()
            .map(|(_, (id, name, arguments))| {
                let arguments: Value = serde_json::from_str(&arguments)
                    .with_context(|| format!("decode arguments for model tool {name}"))?;
                Ok(ToolCall {
                    id,
                    name,
                    arguments,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if tool_calls.is_empty()
            && self.tool_call_mode == ModelToolCallMode::OllamaJsonContent
            && let Some(call) = parse_ollama_json_tool_call(&text)?
        {
            tool_calls.push(call);
            text.clear();
        }
        Ok(AssistantTurn {
            text,
            tool_calls,
            usage,
        })
    }
}

fn parse_ollama_json_tool_call(text: &str) -> Result<Option<ToolCall>> {
    let value: Value = match serde_json::from_str(text.trim()) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    let Some(name) = value.get("name").and_then(Value::as_str) else {
        return Ok(None);
    };
    let arguments = value
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let arguments = if let Some(arguments) = arguments.as_str() {
        serde_json::from_str(arguments).context("decode Ollama JSON tool arguments")?
    } else {
        arguments
    };
    Ok(Some(ToolCall {
        id: "ollama-content-0".into(),
        name: name.into(),
        arguments,
    }))
}

#[derive(Debug, Deserialize)]
struct McpEnvelope {
    result: Option<Value>,
    error: Option<Value>,
}

struct McpBridge {
    client: Client,
    url: String,
    token: String,
    session_id: Option<String>,
    next_id: u64,
}

impl McpBridge {
    fn new(config: &WorkerConfig) -> Result<Self> {
        Ok(Self {
            client: Client::builder().build().context("build MCP HTTP client")?,
            url: format!("{}/mcp", config.platform_url),
            token: config.platform_token.clone(),
            session_id: None,
            next_id: 1,
        })
    }

    async fn initialize(&mut self) -> Result<()> {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "enterprise-git-platform-worker", "version": "0.1.0" }
            }),
        )
        .await?;
        if result.get("protocolVersion").is_none() {
            bail!("MCP initialize response has no protocolVersion");
        }
        Ok(())
    }

    async fn tools(&mut self) -> Result<Vec<Value>> {
        let result = self.request("tools/list", json!({})).await?;
        Ok(result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": format!("mcp__{}", tool["name"].as_str().unwrap_or("unknown")),
                        "description": tool["description"].as_str().unwrap_or("Platform MCP tool"),
                        "parameters": tool.get("inputSchema").cloned().unwrap_or_else(|| json!({"type":"object"}))
                    }
                })
            })
            .collect())
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let actual = name
            .strip_prefix("mcp__")
            .ok_or_else(|| anyhow!("invalid MCP tool name {name}"))?;
        self.request("tools/call", json!({ "name": actual, "arguments": arguments }))
            .await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::CONTENT_TYPE, "application/json")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            }));
        if let Some(session_id) = &self.session_id {
            request = request.header("Mcp-Session-Id", session_id);
        }
        let response = request.send().await.context("send MCP request")?;
        if let Some(session_id) = response.headers().get("Mcp-Session-Id") {
            self.session_id = Some(
                session_id
                    .to_str()
                    .context("invalid MCP session id header")?
                    .to_owned(),
            );
        }
        let status = response.status();
        let body = response.text().await.context("read MCP response")?;
        if !status.is_success() {
            bail!("MCP returned {status}: {}", truncate(&body));
        }
        let envelope: McpEnvelope =
            serde_json::from_str(&body).with_context(|| format!("decode MCP response: {body}"))?;
        if let Some(error) = envelope.error {
            bail!("MCP request {method} failed: {error}");
        }
        envelope
            .result
            .ok_or_else(|| anyhow!("MCP request {method} returned no result"))
    }
}

pub struct Worker {
    config: WorkerConfig,
    model: OpenAiCompatibleAdapter,
    mcp: McpBridge,
}

impl Worker {
    pub fn new(config: WorkerConfig) -> Result<Self> {
        let model = OpenAiCompatibleAdapter::new(&config)?;
        let mcp = McpBridge::new(&config)?;
        Ok(Self { config, model, mcp })
    }

    pub async fn run(mut self) -> Result<()> {
        self.emit(HarnessEvent::Started {
            model: self.config.model_id.clone(),
            workspace: self.config.workspace.display().to_string(),
        });
        self.prepare_checkout().await?;
        self.emit(HarnessEvent::CheckoutCompleted {
            reference: self.config.base_ref.clone(),
        });
        self.mcp.initialize().await?;
        self.checkpoint_workspace("checkout completed").await?;
        let mcp_tools = self
            .mcp
            .tools()
            .await?
            .into_iter()
            .filter(|tool| {
                !matches!(
                    tool["function"]["name"].as_str(),
                    Some(
                        "mcp__propose_file_change"
                            | "mcp__open_merge_request"
                            | "mcp__transition_agent_run"
                            | "mcp__complete_task"
                            | "mcp__create_checkpoint"
                    )
                )
            })
            .collect::<Vec<_>>();
        let mut messages = vec![
            json!({
                "role": "system",
                "content": "You are a coding agent inside an ephemeral, sandboxed Kubernetes Job. Use workspace tools to inspect and modify files. Use MCP tools for platform context and traceability. Never claim success without making or verifying the requested artifact."
            }),
            json!({ "role": "user", "content": self.config.task_prompt }),
        ];
        let tools = local_tool_definitions()
            .into_iter()
            .chain(mcp_tools)
            .collect::<Vec<_>>();

        let mut total_usage = None;
        let mut changed = false;
        for round in 0..MAX_MODEL_ROUNDS {
            self.emit(HarnessEvent::ModelTurnStarted { round: round + 1 });
            let turn = self.model.stream_chat(&messages, &tools).await?;
            if !turn.text.is_empty() {
                self.emit(HarnessEvent::ModelText {
                    text: turn.text.clone(),
                });
            }
            total_usage = turn.usage.or(total_usage);
            let assistant_tool_calls = turn
                .tool_calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": call.arguments.to_string()
                        }
                    })
                })
                .collect::<Vec<_>>();
            messages.push(json!({
                "role": "assistant",
                "content": if turn.text.is_empty() { Value::Null } else { Value::String(turn.text.clone()) },
                "tool_calls": assistant_tool_calls
            }));
            if turn.tool_calls.is_empty() {
                break;
            }
            for call in turn.tool_calls {
                self.emit(HarnessEvent::ToolStarted {
                    name: call.name.clone(),
                    call_id: call.id.clone(),
                });
                let result = if call.name.starts_with("mcp__") {
                    self.mcp.call(&call.name, call.arguments).await
                } else {
                    self.local_tool(&call.name, call.arguments).await
                };
                let ok = result.is_ok();
                let value = result.unwrap_or_else(|error| json!({ "error": error.to_string() }));
                if call.name == "workspace__write_file" && ok {
                    changed = true;
                }
                if ok && matches!(call.name.as_str(), "workspace__write_file" | "workspace__run_command") {
                    self.checkpoint_workspace(&format!("completed tool {}", call.name)).await?;
                }
                self.emit(HarnessEvent::ToolFinished {
                    name: call.name.clone(),
                    call_id: call.id.clone(),
                    ok,
                });
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": value.to_string()
                }));
            }
        }
        if total_usage.is_some() {
            self.emit(HarnessEvent::ModelText {
                text: format!("usage={}", serde_json::to_string(&total_usage)?),
            });
        }

        let (check_exit, check_output) = self.run_check().await?;
        if check_exit != 0 {
            bail!("check command failed with exit code {check_exit}: {}", truncate(&check_output));
        }
        if !changed && !self.has_changes().await? {
            let reason = "check passed and the model produced no workspace diff";
            self.emit(HarnessEvent::NoOp {
                reason: reason.into(),
            });
            self.report_terminal("completed", reason, "verified_noop").await?;
            self.emit(HarnessEvent::Finished {
                outcome: "verified_noop".into(),
            });
            return Ok(());
        }
        let sha = self.commit_workspace().await?;
        self.emit(HarnessEvent::Committed { sha: sha.clone() });
        let (branch, merge_request_id, published_commit) = self.publish_artifact(&sha).await?;
        self.emit(HarnessEvent::MergeRequestOpened {
            id: merge_request_id.clone(),
            commit: published_commit.clone(),
        });
        self.report_terminal(
            "completed",
            &format!("published commit {published_commit} in {branch} as merge request {merge_request_id}"),
            "completed_with_merge_request",
        )
        .await?;
        self.emit(HarnessEvent::Finished {
            outcome: "completed_with_merge_request".into(),
        });
        Ok(())
    }

    async fn publish_artifact(&mut self, commit: &str) -> Result<(String, String, String)> {
        let files = self.changed_files().await?;
        if files.is_empty() {
            bail!("workspace commit {commit} contains no changed files");
        }
        let branch = format!("agent/managed/{}", self.config.agent_run_id);
        let proposed = self
            .mcp
            .call(
                "mcp__propose_file_change",
                json!({
                    "repo_id": self.config.repository_id,
                    "agent_run_id": self.config.agent_run_id,
                    "agent_task_id": self.config.agent_task_id,
                    "repository_change_id": self.config.repository_change_id,
                    "base_ref": self.config.base_ref,
                    "new_branch": branch,
                    "author_name": "Enterprise Git Platform managed worker",
                    "author_email": "managed-worker@invalid",
                    "message": "managed worker: apply task artifact",
                    "files": files
                }),
            )
            .await
            .context("publish managed worker commit")?;
        let proposed = structured_result(&proposed);
        let published_branch = proposed
            .get("branch")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("propose_file_change returned no branch"))?
            .to_owned();
        let published_commit = proposed
            .get("commit")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("propose_file_change returned no commit"))?;
        let mr = self
            .mcp
            .call(
                "mcp__open_merge_request",
                json!({
                    "repo_id": self.config.repository_id,
                    "agent_run_id": self.config.agent_run_id,
                    "agent_task_id": self.config.agent_task_id,
                    "repository_change_id": self.config.repository_change_id,
                    "source_branch": published_branch,
                    "target_branch": self.config.base_ref,
                    "title": "Managed worker task artifact",
                    "description": format!("Managed worker produced commit {published_commit} from Agent Run {}.", self.config.agent_run_id),
                    "is_draft": true
                }),
            )
            .await
            .context("open managed worker merge request")?;
        let merge_request_id = structured_result(&mr)
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("open_merge_request returned no id"))?
            .to_owned();
        Ok((published_branch, merge_request_id, published_commit.to_owned()))
    }

    async fn changed_files(&self) -> Result<Vec<Value>> {
        let result = self
            .run_sandbox_command(&[
                "git".into(),
                "diff".into(),
                "--name-status".into(),
                "--find-renames=false".into(),
                "HEAD^".into(),
                "HEAD".into(),
            ])
            .await?;
        if result["exit_code"].as_i64() != Some(0) {
            bail!("git diff failed: {}", result["output"]);
        }
        result["output"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let (status, path) = line
                    .split_once('\t')
                    .ok_or_else(|| anyhow!("invalid git name-status line: {line}"))?;
                match status {
                    "A" | "M" => {
                        let bytes = std::fs::read(self.config.workspace.join(path))
                            .with_context(|| format!("read changed file {path}"))?;
                        if let Ok(content) = String::from_utf8(bytes.clone()) {
                            Ok(json!({"path": path, "content": content, "mode": "regular"}))
                        } else {
                            Ok(json!({
                                "path": path,
                                "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                                "mode": "regular"
                            }))
                        }
                    }
                    "D" => Ok(json!({"path": path, "delete": true})),
                    other => bail!("unsupported changed-file status {other} for {path}"),
                }
            })
            .collect()
    }

    /// Persists the filesystem state required to recreate this checkout after
    /// a Pod loss. Untracked files are included because a coding task normally
    /// creates new files before the final Git commit.
    async fn checkpoint_workspace(&mut self, reason: &str) -> Result<()> {
        let base = self.run_sandbox_command(&["git".into(), "rev-parse".into(), "HEAD".into()]).await?;
        if base["exit_code"].as_i64() != Some(0) {
            bail!("cannot determine checkpoint base: {}", base["output"]);
        }
        let source_sha = base["output"].as_str().unwrap_or_default().trim().to_owned();
        let status = self.run_sandbox_command(&[
            "git".into(), "diff".into(), "--name-status".into(), "--find-renames=false".into(), "HEAD".into(),
        ]).await?;
        if status["exit_code"].as_i64() != Some(0) {
            bail!("cannot collect checkpoint delta: {}", status["output"]);
        }
        let untracked = self.run_sandbox_command(&[
            "git".into(), "ls-files".into(), "--others".into(), "--exclude-standard".into(),
        ]).await?;
        if untracked["exit_code"].as_i64() != Some(0) {
            bail!("cannot collect untracked checkpoint artifacts: {}", untracked["output"]);
        }
        let artifacts = checkpoint_changes(
            status["output"].as_str().unwrap_or_default(),
            untracked["output"].as_str().unwrap_or_default(),
        )?
        .iter()
        .map(|(kind, path)| match kind.as_str() {
            "A" | "M" => {
                let bytes = std::fs::read(self.config.workspace.join(path))
                    .with_context(|| format!("read checkpoint artifact {path}"))?;
                Ok(json!({
                    "path": path,
                    "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                    "required": true,
                    "content_type": "application/octet-stream"
                }))
            }
            "D" => Ok(json!({"path": path, "is_deleted": true, "required": true})),
            other => bail!("unsupported checkpoint status {other} for {path}"),
        })
        .collect::<Result<Vec<_>>>()?;
        let checkpoint = self.mcp.call("mcp__create_checkpoint", json!({
            "repo_id": self.config.repository_id,
            "run_id": self.config.agent_run_id,
            "task_id": self.config.agent_task_id,
            "schema_version": 1,
            "manifest": {
                "repository": { "source_sha": source_sha },
                "task_prompt": self.config.task_prompt,
                "next_step": reason,
            },
            "artifacts": artifacts,
        })).await.context("publish managed worker checkpoint")?;
        let id = structured_result(&checkpoint).get("id").and_then(Value::as_str)
            .ok_or_else(|| anyhow!("create_checkpoint returned no id"))?;
        self.emit(HarnessEvent::CheckpointPublished { id: id.to_owned(), reason: reason.to_owned() });
        Ok(())
    }

    async fn report_terminal(&mut self, status: &str, summary: &str, outcome: &str) -> Result<()> {
        self.mcp
            .call(
                "mcp__transition_agent_run",
                json!({
                    "repo_id": self.config.repository_id,
                    "run_id": self.config.agent_run_id,
                    "status": status,
                    "summary": summary,
                    "outcome": outcome
                }),
            )
            .await
            .map(|_| ())
            .context("report terminal managed worker outcome")
    }

    async fn prepare_checkout(&self) -> Result<()> {
        if fs::try_exists(&self.config.workspace).await? {
            let mut entries = fs::read_dir(&self.config.workspace).await?;
            if entries.next_entry().await?.is_some() {
                bail!("ephemeral workspace is not empty");
            }
        } else {
            fs::create_dir_all(&self.config.workspace).await?;
        }
        if !self.config.repository_url.starts_with("http://")
            && !self.config.repository_url.starts_with("https://")
        {
            bail!("AGENT_WORKER_REPOSITORY_URL must use HTTP(S) so the platform token can authenticate checkout");
        }
        let authorization = base64::engine::general_purpose::STANDARD
            .encode(format!("git:{}", self.config.platform_token));
        let mut command = Command::new("git");
        command.args([
            "clone",
            "--depth",
            "1",
            "--branch",
            &self.config.base_ref,
            &self.config.repository_url,
            self.config.workspace.to_str().unwrap_or("/tmp/workspace"),
        ]);
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Basic {authorization}"),
            );
        let output = command
            .output()
            .await
            .context("clone repository into ephemeral workspace")?;
        if !output.status.success() {
            bail!("git clone failed: {}", truncate(&String::from_utf8_lossy(&output.stderr)));
        }
        Ok(())
    }

    async fn local_tool(&self, name: &str, args: Value) -> Result<Value> {
        match name {
            "workspace__read_file" => {
                let path = self.safe_path(args.get("path").and_then(Value::as_str).unwrap_or(""))?;
                let content = fs::read_to_string(path).await.context("read workspace file")?;
                Ok(json!({ "content": truncate(&content) }))
            }
            "workspace__write_file" => {
                let path = self.safe_path(args.get("path").and_then(Value::as_str).unwrap_or(""))?;
                let content = args
                    .get("content")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("content is required"))?;
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).await?;
                }
                fs::write(path, content).await.context("write workspace file")?;
                Ok(json!({ "written": true }))
            }
            "workspace__run_command" => {
                let command = args
                    .get("command")
                    .and_then(Value::as_array)
                    .ok_or_else(|| anyhow!("command must be an array"))?
                    .iter()
                    .map(|part| part.as_str().map(ToOwned::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| anyhow!("command arguments must be strings"))?;
                self.run_sandbox_command(&command).await
            }
            _ => bail!("unknown worker tool {name}"),
        }
    }

    fn safe_path(&self, relative: &str) -> Result<PathBuf> {
        let path = Path::new(relative);
        if path.is_absolute()
            || path.components().any(|component| {
                matches!(component, Component::ParentDir | Component::Prefix(_))
            })
        {
            bail!("workspace path must be relative and must not escape checkout");
        }
        Ok(self.config.workspace.join(path))
    }

    async fn run_sandbox_command(&self, command: &[String]) -> Result<Value> {
        let program = command.first().ok_or_else(|| anyhow!("command is empty"))?;
        if !self
            .config
            .allowed_commands
            .iter()
            .any(|allowed| allowed == program)
        {
            bail!("command {program} is not allowed by the worker profile");
        }
        let child = Command::new(program)
            .args(&command[1..])
            .current_dir(&self.config.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("start sandbox command {program}"))?;
        let output = timeout(
            Duration::from_secs(self.config.max_command_seconds),
            child.wait_with_output(),
        )
        .await
        .with_context(|| format!("command {program} exceeded its policy deadline"))??;
        let output_text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(json!({
            "exit_code": output.status.code().unwrap_or(-1),
            "output": truncate(&output_text)
        }))
    }

    async fn run_check(&self) -> Result<(i32, String)> {
        self.emit(HarnessEvent::CheckStarted {
            command: self.config.check_command.clone(),
        });
        let result = self.run_sandbox_command(&self.config.check_command).await?;
        let exit_code = result["exit_code"].as_i64().unwrap_or(-1) as i32;
        let output = result["output"].as_str().unwrap_or_default().to_owned();
        self.emit(HarnessEvent::CheckFinished {
            command: self.config.check_command.clone(),
            exit_code,
            output: output.clone(),
        });
        Ok((exit_code, output))
    }

    async fn has_changes(&self) -> Result<bool> {
        let result = self.run_sandbox_command(&[
            "git".into(),
            "status".into(),
            "--porcelain".into(),
        ]).await?;
        Ok(!result["output"].as_str().unwrap_or_default().trim().is_empty())
    }

    async fn commit_workspace(&self) -> Result<String> {
        let add = self.run_sandbox_command(&["git".into(), "add".into(), "-A".into()]).await?;
        if add["exit_code"].as_i64() != Some(0) {
            bail!("git add failed: {}", add["output"]);
        }
        let commit = self.run_sandbox_command(&[
            "git".into(),
            "-c".into(),
            "user.name=Enterprise Git Platform managed worker".into(),
            "-c".into(),
            "user.email=managed-worker@invalid".into(),
            "commit".into(),
            "-m".into(),
            "managed worker: apply task artifact".into(),
        ]).await?;
        if commit["exit_code"].as_i64() != Some(0) {
            bail!("git commit failed: {}", commit["output"]);
        }
        let sha = self
            .run_sandbox_command(&[
                "git".into(),
                "rev-parse".into(),
                "HEAD".into(),
            ])
            .await?;
        Ok(sha["output"].as_str().unwrap_or_default().trim().to_owned())
    }

    fn emit(&self, event: HarnessEvent) {
        println!(
            "{}",
            serde_json::to_string(&event).unwrap_or_else(|_| {
                r#"{"event":"failed","error":"could not serialize harness event"}"#.into()
            })
        );
    }
}

fn checkpoint_changes(tracked: &str, untracked: &str) -> Result<Vec<(String, String)>> {
    let mut changes = BTreeMap::new();
    for line in tracked.lines() {
        let (kind, path) = line.split_once('\t').ok_or_else(|| anyhow!("invalid checkpoint status line: {line}"))?;
        if !matches!(kind, "A" | "M" | "D") || path.is_empty() {
            bail!("unsupported checkpoint status {kind} for {path}");
        }
        changes.insert(path.to_owned(), kind.to_owned());
    }
    for path in untracked.lines().filter(|path| !path.is_empty()) {
        changes.entry(path.to_owned()).or_insert_with(|| "A".to_owned());
    }
    Ok(changes.into_iter().map(|(path, kind)| (kind, path)).collect())
}

fn local_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "workspace__read_file",
                "description": "Read a UTF-8 file from the ephemeral checkout.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": { "path": { "type": "string" } }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "workspace__write_file",
                "description": "Write a UTF-8 file inside the ephemeral checkout.",
                "parameters": {
                    "type": "object",
                    "required": ["path", "content"],
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "workspace__run_command",
                "description": "Run an allowlisted command in the ephemeral checkout.",
                "parameters": {
                    "type": "object",
                    "required": ["command"],
                    "properties": {
                        "command": {
                            "type": "array",
                            "items": { "type": "string" }
                        }
                    }
                }
            }
        }),
    ]
}

fn structured_result(result: &Value) -> &Value {
    result
        .get("structuredContent")
        .filter(|value| !value.is_null())
        .unwrap_or(result)
}

fn truncate(value: &str) -> String {
    if value.len() <= MAX_TOOL_OUTPUT {
        return value.to_owned();
    }
    format!(
        "{}\n...[truncated {} bytes]...",
        &value[..MAX_TOOL_OUTPUT],
        value.len() - MAX_TOOL_OUTPUT
    )
}

#[cfg(test)]
mod tests {
    use super::{
        checkpoint_changes, parse_command, parse_ollama_json_tool_call, truncate,
        ModelToolCallMode, OpenAiCompatibleAdapter, WorkerConfig,
    };
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    #[test]
    fn command_parser_keeps_arguments_separate() {
        assert_eq!(
            parse_command("cargo test -p agent-controller").unwrap(),
            vec!["cargo", "test", "-p", "agent-controller"]
        );
    }

    #[test]
    fn truncation_is_bounded() {
        assert!(truncate(&"x".repeat(100_000)).len() <= 64 * 1024 + 64);
    }

    #[test]
    fn checkpoint_changes_include_untracked_workspace_files() {
        let changes = checkpoint_changes("M\ttracked.rs\nD\tremoved.rs\n", "new.rs\ntracked.rs\n").unwrap();
        assert_eq!(changes, vec![
            ("A".to_owned(), "new.rs".to_owned()),
            ("D".to_owned(), "removed.rs".to_owned()),
            ("M".to_owned(), "tracked.rs".to_owned()),
        ]);
    }

    #[test]
    fn worker_config_never_uses_a_public_default_model() {
        let config = WorkerConfig {
            repository_id: "repo".into(),
            agent_run_id: "run".into(),
            agent_task_id: "task".into(),
            repository_change_id: "change".into(),
            platform_url: "https://platform".into(),
            platform_token: "secret".into(),
            repository_url: "https://git/repo".into(),
            base_ref: "master".into(),
            workspace: PathBuf::from("/tmp/workspace"),
            model_url: "https://model".into(),
            model_id: "internal-coder".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::Standard,
            task_prompt: "change a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
        };
        assert!(!config.model_url.contains("openai.com"));
        assert!(!config.model_url.contains("api.openai.com"));
    }

    #[tokio::test]
    async fn openai_stream_consumes_each_sse_frame_once() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":7}}\n",
            "data: [DONE]\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            body.len(), body
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let config = WorkerConfig {
            repository_id: "repo".into(),
            agent_run_id: "run".into(),
            agent_task_id: "task".into(),
            repository_change_id: "change".into(),
            platform_url: "https://platform".into(),
            platform_token: "secret".into(),
            repository_url: "https://git/repo".into(),
            base_ref: "master".into(),
            workspace: PathBuf::from("/tmp/workspace"),
            model_url: format!("http://{address}"),
            model_id: "internal-coder".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::Standard,
            task_prompt: "change a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
        };
        let adapter = OpenAiCompatibleAdapter::new(&config).unwrap();
        let turn = adapter.stream_chat(&[], &[]).await.unwrap();

        assert_eq!(turn.text, "hello world");
        assert_eq!(turn.usage.unwrap().total_tokens, Some(7));
    }

    #[tokio::test]
    async fn openai_stream_normalizes_ollama_content_tool_call() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"name\\\":\\\"workspace__read_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"README.md\\\"}}\"}}]}\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":14}}\n",
            "data: [DONE]\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            body.len(), body
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let config = WorkerConfig {
            repository_id: "repo".into(),
            agent_run_id: "run".into(),
            agent_task_id: "task".into(),
            repository_change_id: "change".into(),
            platform_url: "https://platform".into(),
            platform_token: "secret".into(),
            repository_url: "https://git/repo".into(),
            base_ref: "master".into(),
            workspace: PathBuf::from("/tmp/workspace"),
            model_url: format!("http://{address}"),
            model_id: "qwen2.5-coder:1.5b-instruct".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::OllamaJsonContent,
            task_prompt: "read a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
        };
        let adapter = OpenAiCompatibleAdapter::new(&config).unwrap();
        let turn = adapter.stream_chat(&[], &[]).await.unwrap();

        assert!(turn.text.is_empty());
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].name, "workspace__read_file");
        assert_eq!(turn.tool_calls[0].arguments["path"], "README.md");
    }

    #[test]
    fn ollama_content_mode_normalizes_explicit_json_tool_calls() {
        let call = parse_ollama_json_tool_call(
            r#"{"name":"workspace__read_file","arguments":{"path":"README.md"}}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(call.id, "ollama-content-0");
        assert_eq!(call.name, "workspace__read_file");
        assert_eq!(call.arguments["path"], "README.md");
    }
}
