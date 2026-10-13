Warning: truncated output (original token count: 88457)
Total output lines: 6168

use anyhow::{anyhow, bail, Context, Result};
use agent_controller_core::openai_stream::ChatCompletionDecoder;
use agent_controller_core::stages::StageFlow;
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

// Read-only explore mode lives in its own file so it never shares a diff
// with the coding path below.
#[path = "worker_explore.rs"]
mod explore;
#[path = "worker_history.rs"]
mod history;
#[path = "worker_journal.rs"]
mod journal;
#[path = "worker_skills.rs"]
mod skills;
#[path = "worker_propose.rs"]
mod propose;
#[path = "worker_context.rs"]
mod context;
#[path = "worker_advisor.rs"]
mod advisor;
#[path = "worker_repo_settings.rs"]
mod repo_settings;

const MAX_TOOL_OUTPUT: usize = 64 * 1024;
/// `workspace__search`: the longest text looked for, the lines kept per file, in all, and per line.
const SEARCH_PATTERN_MAX_CHARS: usize = 200;
const SEARCH_LINES_PER_FILE: usize = 4;
const SEARCH_MAX_MATCHES: usize = 40;
const SEARCH_LINE_MAX_CHARS: usize = 200;

/// How many characters of messages a model request carries when the deployment declares no history budget.
/// About 100k tokens: inside every context window the coding role is admitted to. Live stand 2026-10-01
/// (task 8.7): without a bound, 30-odd file reads made one request of ~265k tokens and the provider
/// refused it with 400, ending the attempt.
const DEFAULT_TOOL_HISTORY_CHARS: usize = 400_000;

/// The harness events that are milestones of an attempt and go to the platform (task 5.1): the platform keeps the
/// same list and refuses any other. Everything else (every turn, every tool call) stays in the Job's log.
const RELAYED_EVENTS: &[&str] = &[
    "started", "checkout_completed", "checkpoint_restored", "checkpoint_not_restored", "context_injected", "context_skipped",
    "context_unavailable", "stage_skipped", "skill_variant", "plan_accepted", "plan_invalid", "evidence_test_named", "evidence_red",
    "declared_check", "check_finished", "advisor_consulted", "advisor_refused", "tool_history_trimmed", "committed",
    "merge_request_opened", "no_op", "finished",
];

/// Longest string a relayed event carries: a milestone says what happened, it is not the output of a command.
const RELAYED_STRING_CHARS: usize = 600;

fn clip_strings(value: &mut Value, max_chars: usize) {
    match value {
        Value::String(text) if text.chars().count() > max_chars => {
            let mut clipped: String = text.chars().take(max_chars).collect();
            clipped.push('…');
            *text = clipped;
        }
        Value::Array(items) => items.iter_mut().for_each(|item| clip_strings(item, max_chars)),
        Value::Object(fields) => fields.values_mut().for_each(|item| clip_strings(item, max_chars)),
        _ => {}
    }
}

/// The newest messages that are never cut: the model's last rounds are what it is working on.
const KEPT_RECENT_MESSAGES: usize = 8;

fn message_chars(message: &Value) -> usize {
    let content = message["content"].as_str().map_or(0, |text| text.chars().count());
    let calls: usize = message["tool_calls"].as_array().into_iter().flatten().map(|call| call.to_string().chars().count()).sum();
    content + calls
}

/// Cuts the oldest tool results out of `messages` until they fit `budget` characters: each is replaced by a
/// short note, so every assistant tool call keeps its answer and the order is unchanged. Only tool results are
/// cut -- the context and the task, the model's own words and its calls stay -- and not the newest
/// [`KEPT_RECENT_MESSAGES`]. Returns how many results were cut and how many characters that freed.
fn fit_tool_history(messages: &mut [Value], budget: usize) -> (usize, usize) {
    let mut total: usize = messages.iter().map(message_chars).sum();
    let newest_kept = messages.len().saturating_sub(KEPT_RECENT_MESSAGES);
    let (mut cut, mut freed) = (0, 0);
    for message in messages.iter_mut().take(newest_kept) {
        if total <= budget {
            break;
        }
        if message["role"] != "tool" {
            continue;
        }
        let was = message_chars(message);
        let note = format!("[tool output removed to fit the model's context: {was} characters]");
        if was <= note.chars().count() {
            continue;
        }
        message["content"] = Value::String(note.clone());
        let saved = was - note.chars().count();
        total -= saved;
        freed += saved;
        cut += 1;
    }
    (cut, freed)
}
const MAX_MODEL_ROUNDS: usize = 32;

/// What one worker Job is for. `Coding` is the original behaviour, unchanged;
/// `Explore` is a read-only investigation that answers a question from
/// search results and reports where each fact came from -- it never checks
/// out, edits, commits or opens a merge request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerMode {
    Coding,
    Explore,
    /// Writes the proposal of an approved conversation (`agent-authored-proposal`).
    Propose,
}

impl WorkerMode {
    /// Explore and propose never check out, edit, commit or run a command.
    pub fn is_read_only(self) -> bool {
        matches!(self, WorkerMode::Explore | WorkerMode::Propose)
    }
}

fn parse_worker_mode(value: &str) -> Result<WorkerMode> {
    match value.trim() {
        "" | "coding" => Ok(WorkerMode::Coding),
        "explore" => Ok(WorkerMode::Explore),
        "propose" => Ok(WorkerMode::Propose),
        other => bail!("AGENT_WORKER_MODE must be coding, explore or propose, got {other}"),
    }
}

#[derive(Clone, Debug)]
pub struct WorkerConfig {
    pub mode: WorkerMode,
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
    /// How long a model request may stay silent before it is given up: the deployment's setting
    /// (`AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS`), 180 s when the controller names none.
    pub model_request_timeout: Duration,
    pub task_prompt: String,
    pub check_command: Vec<String>,
    /// agent-coding-iteration REQ-ACI-013: commands run in order before
    /// `check_command`, stopping at the first failure. `AGENT_WORKER_PROOF_STAGES`
    /// is one command per line; empty/unset means no staging (`check_command`
    /// alone, today's behaviour).
    pub proof_stages: Vec<Vec<String>>,
    /// ACI28 path A: how the task's evidence test named by the `write_test` stage is run, with
    /// `{package}` and `{name}` put in place (`AGENT_WORKER_EVIDENCE_TEST_COMMAND`).
    pub evidence_test_command: Vec<String>,
    /// ACI28 path B: the validation image the platform runs the task's declared checks in
    /// (`AGENT_WORKER_VALIDATION_IMAGE`); `None` when the deployment names none.
    pub validation_image: Option<String>,
    pub allowed_commands: Vec<String>,
    pub max_command_seconds: u64,
    pub tls_insecure: bool,
    /// The model deployment's skills profile (`AGENT_WORKER_SKILLS`); `None`
    /// means the deployment declares none.
    pub skills: Option<skills::SkillsProfile>,
    /// Exact stage skillset content resolved and pinned by the platform Start transaction.
    pub stage_skillsets: Vec<skills::StageSkillsetPin>,
    /// The deployment's history budget in characters
    /// (`AGENT_WORKER_HISTORY_MAX_CHARS`); `None` means it declares none.
    pub history_max_chars: Option<usize>,
    /// REQ-ACI-018: the process definition a coding run walks (`AGENT_WORKER_PROCESS`, JSON, put there by
    /// the controller from the profile's `process_ref`); `None` means the built-in default.
    pub process: Option<agent_controller_core::ProcessDefinition>,
    /// REQ-ACI-016: the advisor deployment (`AGENT_WORKER_ADVISOR_*`); `None` when the profile names none
    /// or allows no consultation. Its key is its own, never the executor's or the run's grant.
    pub advisor: Option<advisor::AdvisorConfig>,
}

impl WorkerConfig {
    pub fn from_env() -> Result<Self> {
        let required = |name: &str| -> Result<String> {
            env::var(name).with_context(|| format!("{name} is required"))
        };
        let mode = parse_worker_mode(&env::var("AGENT_WORKER_MODE").unwrap_or_default())?;
        // An explore run has no checkout and runs no commands, so the
        // coding-only settings are neither required nor read there.
        let (check_command, proof_stages, evidence_test_command, allowed_commands) = if mode.is_read_only() {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new())
        } else {
            // Not required: the repository may name its own (`.platform/agent.yaml`, read after the clone); a worker that
            // ends with none from either source stops before the model is asked.
            let check_command = parse_command(&env::var("AGENT_WORKER_CHECK_COMMAND").unwrap_or_default())?;
            let proof_stages = env::var("AGENT_WORKER_PROOF_STAGES")
                .unwrap_or_default()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(parse_command)
                .collect::<Result<Vec<_>>>()?;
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
            let evidence_test_command = parse_command(
                &env::var("AGENT_WORKER_EVIDENCE_TEST_COMMAND").unwrap_or_else(|_| DEFAULT_EVIDENCE_TEST_COMMAND.into()),
            )?;
            (check_command, proof_stages, evidence_test_command, allowed_commands)
        };
        let coding_only = |name: &str| -> Result<String> {
            if mode.is_read_only() {
                Ok(env::var(name).unwrap_or_default())
            } else {
                required(name)
            }
        };
        Ok(Self {
            mode,
            repository_id: required("AGENT_WORKER_REPOSITORY_ID")?,
            agent_run_id: required("AGENT_WORKER_AGENT_RUN_ID")?,
            agent_task_id: required("AGENT_WORKER_TASK_ID")?,
            repository_change_id: coding_only("AGENT_WORKER_REPOSITORY_CHANGE_ID")?,
            platform_url: required("AGENT_WORKER_PLATFORM_URL")?
                .trim_end_matches('/')
                .to_owned(),
            platform_token: required("AGENT_WORKER_PLATFORM_TOKEN")?,
            repository_url: coding_only("AGENT_WORKER_REPOSITORY_URL")?,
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
            model_request_timeout: request_timeout_from_env("AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS")?,
            task_prompt: required("AGENT_WORKER_TASK_PROMPT")?,
            check_command,
            proof_stages,
            evidence_test_command,
            validation_image: env::var("AGENT_WORKER_VALIDATION_IMAGE").ok().filter(|image| !image.trim().is_empty()),
            allowed_commands,
            max_command_seconds: env::var("AGENT_WORKER_COMMAND_TIMEOUT_SECONDS")
                .unwrap_or_else(|_| "300".into())
                .parse()
                .context("AGENT_WORKER_COMMAND_TIMEOUT_SECONDS must be an integer")?,
            tls_insecure: env::var("AGENT_WORKER_TLS_INSECURE").is_ok_and(|value| value == "true"),
            skills: skills::parse_skills_profile(&env::var("AGENT_WORKER_SKILLS").unwrap_or_default())?,
            stage_skillsets: skills::parse_stage_skillsets(&env::var("AGENT_WORKER_STAGE_SKILLSETS").unwrap_or_default())?,
            history_max_chars: history::parse_history_budget(&env::var("AGENT_WORKER_HISTORY_MAX_CHARS").unwrap_or_default())?,
            process: parse_process(&env::var("AGENT_WORKER_PROCESS").unwrap_or_default())?,
            advisor: advisor::advisor_from_env()?,
        })
    }
}

/// Reads `AGENT_WORKER_PROCESS`. An unset variable is the built-in default; a set one that does not read
/// as a process definition stops the worker at start, so a run never walks a process other than the
/// one the controller resolved for it.
fn parse_process(text: &str) -> Result<Option<agent_controller_core::ProcessDefinition>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let process: agent_controller_core::ProcessDefinition = serde_json::from_str(text).context("AGENT_WORKER_PROCESS is not a process definition")?;
    if process.stages.is_empty() {
        bail!("AGENT_WORKER_PROCESS names no stage");
    }
    Ok(Some(process))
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
    WaitingForHuman { summary: String },
    ModelTurnStarted { round: usize },
    ModelText { text: String },
    /// `detail`: what the call looks at (a path and lines, a searched text), so a log can be read afterwards.
    ToolStarted { name: String, call_id: String, #[serde(skip_serializing_if = "Option::is_none")] detail: Option<String> },
    ToolFinished { name: String, call_id: String, ok: bool, error: Option<String> },
    CheckStarted { command: Vec<String> },
    CheckFinished { command: Vec<String>, exit_code: i32, output: String },
    CheckpointPublished { id: String, reason: String },
    /// REQ-ACI-014: the attempt began from the best checkpoint of its chain, not from the base tree.
    /// `continuation`: the checkpoint was the parent's last one after a model provider's limit (REQ-ACI-027).
    CheckpointRestored { id: String, from_run_id: String, rank: usize, files: usize, continuation: bool },
    /// The best checkpoint of the chain was not applied, and why; the attempt began from the base tree.
    CheckpointNotRestored { id: String, reason: String },
    /// The checkpoint belongs to another process version or does not match the continuation schema.
    ProcessStateIgnored { reason: String },
    /// A model stage already completed in the paused attempt and is restored without another model request.
    StageResumed { stage: String },
    /// REQ-ACI-027: the process state was over 64 KiB and was cut to fit; `dropped` names what was cut.
    ProcessStateTrimmed { bytes: usize, dropped: Vec<String> },
    /// REQ-ACI-027: the process state was still over the limit after the cuts; the checkpoint goes without it.
    ProcessStateDropped { bytes: usize },
    Committed { sha: String },
    MergeRequestOpened { id: String, commit: String },
    NoOp { reason: String },
    StageSkipped { stage: String, reason: String },
    /// REQ-ACI-003: the skill variant a model stage took for the failure class of the previous attempt.
    SkillVariant { stage: String, variant: String, failure_class: Option<String> },
    /// The settings the repository names for its own checks (`.platform/agent.yaml`) were put over the controller's; `fields` names them.
    RepoSettingsApplied { path: String, fields: Vec<String> },
    /// REQ-ACI-016: the advisor answered; `used` of `limit` consultations of this attempt are spent.
    AdvisorConsulted { purpose: String, used: u32, limit: u32, advice_chars: usize },
    /// REQ-ACI-016: no consultation happened, and why (limit spent, advisor disabled, count unavailable, model failed).
    AdvisorRefused { purpose: String, reason: String },
    /// Older tool results were cut out of the stage's history to fit the model's context; the model sees a note in their place.
    ToolHistoryTrimmed { results: usize, chars: usize },
    PlanAccepted { places: usize },
    PlanInvalid { problems: Vec<String> },
    EvidenceTestNamed { package: String, name: String },
    EvidenceRed { command: Vec<String>, failed: u64 },
    DeclaredCheck { context: String, verdict: String },
    Finished { outcome: String },
    /// One explore tool call with its arguments and how many sources it
    /// actually returned -- the trace a reader needs to see that the answer
    /// was worked out, not templated.
    ExploreTool {
        round: usize,
        name: String,
        call_id: String,
        arguments: Value,
        ok: bool,
        error: Option<String>,
        sources: usize,
    },
    /// The final answer. `sources` come from tool results the worker itself
    /// saw, never from what the model claims to have read; `grounded` is
    /// false when no tool returned any source at all.
    ExploreAnswer {
        text: String,
        grounded: bool,
        sources: Vec<explore::ExploreSource>,
        tool_calls: usize,
        rounds: usize,
        /// Set only when the model answered without ever consulting a tool:
        /// what it said, kept for a human to see, while `text` carries a
        /// plain refusal so an invention is never presented as the answer.
        #[serde(skip_serializing_if = "Option::is_none")]
        unverified_model_text: Option<String>,
    },
    /// The reply named requirement keys no tool returned in this turn, so it was
    /// sent back once with what was really found instead of being shown.
    ExploreRepair { invented: Vec<String>, found: Vec<String>, text: String },
    /// One tool call of a propose run: what was asked and whether the platform answered.
    ProposeTool { round: usize, name: String, call_id: String, arguments: Value, ok: bool, error: Option<String> },
    /// What the platform decided about a submitted proposal: `created`, `repair` (one more
    /// submission is allowed) or `proposal_invalid` (the run is over), and why.
    ProposeSubmission { outcome: String, attempt: i64, problems: Vec<Value>, merge_request_id: Option<String> },
    /// The model asked the person for input instead of inventing scope.
    ProposeInputRequested { questions: Vec<String> },
    /// Publishing the result into the conversation failed. The run still
    /// completes: a manual run that answers no conversation question has
    /// nowhere to publish, and the answer is in the events regardless.
    ExplorePublishFailed { error: String },
    /// Tool skills went into the model's context: which tools, which did not
    /// fit the profile's budget, and how many characters they took.
    SkillsInjected { tools: Vec<String>, omitted: Vec<String>, chars: usize, notes_chars: usize },
    /// The deployment declares skills but the platform could not produce them;
    /// the run continues without.
    SkillsUnavailable { error: String },
    /// Earlier turns of the conversation went into the prompt: how many, which
    /// older ones did not fit the budget (their questions), and the size.
    HistoryInjected { turns: usize, dropped: Vec<String>, chars: usize },
    /// The deployment declares no history, so the question is answered alone.
    HistorySkipped { reason: String },
    /// The deployment declares history but the platform could not supply it;
    /// the run continues without.
    HistoryUnavailable { error: String },
    /// The quoted context of an adopted task went into the prompt: files of the approved
    /// change shown, files left out for size, dependencies, and the commit it was read at.
    ContextInjected { files: usize, scope_files: usize, left_out: Vec<String>, dependencies: usize, source_sha: Option<String>, chars: usize },
    /// The task has no approved change behind it, so it is run as written.
    ContextSkipped { reason: String },
    /// The platform could not supply the context; the run continues without it.
    ContextUnavailable { error: String },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

#[cfg(test)]
fn test_lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn accumulate_usage(total: &mut Option<Usage>, reported: Option<&Usage>) {
    let Some((input, output)) = reported.and_then(|usage| usage.prompt_tokens.zip(usage.completion_tokens)) else {
        return;
    };
    let sum = total.get_or_insert(Usage { prompt_tokens: Some(0), completion_tokens: Some(0), total_tokens: Some(0) });
    sum.prompt_tokens = sum.prompt_tokens.and_then(|value| value.checked_add(input));
    sum.completion_tokens = sum.completion_tokens.and_then(|value| value.checked_add(output));
    sum.total_tokens = sum.total_tokens.and_then(|value| value.checked_add(input.checked_add(output)?));
}

#[derive(Clone, Debug, Deserialize, Serialize)]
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
    request_key: String,
}

/// How long a model request may stay silent (no bytes of the stream) before it is given up. A free provider
/// can hold a request for minutes and then close it empty; without a bound the worker waits, its platform
/// session expires, and the attempt's outcome is lost (live stand 2026-10-01, task 8.7). The bound is a setting
/// of the model deployment (`request_timeout_seconds`, carried to the worker by the controller); this is only
/// the value for a deployment that sets none.
const DEFAULT_MODEL_READ_TIMEOUT: Duration = Duration::from_secs(agent_controller_core::DEFAULT_MODEL_REQUEST_TIMEOUT_SECONDS);

/// A silence limit from the environment, in whole seconds; absent means the default, anything else than a positive integer stops the worker.
fn request_timeout_from_env(name: &str) -> Result<Duration> {
    parse_request_timeout(name, env::var(name).ok())
}

fn parse_request_timeout(name: &str, value: Option<String>) -> Result<Duration> {
    match value.map(|value| value.trim().to_owned()).filter(|value| !value.is_empty()) {
        None => Ok(DEFAULT_MODEL_READ_TIMEOUT),
        Some(value) => match value.parse::<u64>() {
            Ok(seconds) if seconds > 0 => Ok(Duration::from_secs(seconds)),
            _ => bail!("{name} must be a positive whole number of seconds, got {value}"),
        },
    }
}

#[derive(Clone)]
struct OpenAiCompatibleAdapter {
    client: Client,
    url: String,
    api_key: String,
    model: String,
    tool_call_mode: ModelToolCallMode,
}

/// Seconds until the provider's limit resets, as far as the answer says. `Retry-After` is seconds; `X-RateLimit-Reset`
/// is the moment of the reset (epoch milliseconds or seconds, as providers differ) or, with a small number, the seconds
/// left. When both are there the later one wins: a short `Retry-After` beside a daily reset must not send the attempt
/// back to a limit that is still shut.
fn seconds_until_reset(headers: &header::HeaderMap, now: std::time::SystemTime) -> Option<u64> {
    let number = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).and_then(|value| value.trim().parse::<f64>().ok()).filter(|value| value.is_finite() && *value > 0.0);
    let now_seconds = unix_seconds(now);
    let retry_after = number("retry-after").map(|seconds| seconds.ceil() as u64);
    let reset = number("x-ratelimit-reset").map(|value| reset_moment_seconds(value, now_seconds));
    match (retry_after, reset) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn unix_seconds(now: std::time::SystemTime) -> f64 {
    now.duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_secs_f64()).unwrap_or(0.0)
}

/// A reset given as a moment (epoch milliseconds or seconds) becomes the seconds left; a small number is already seconds left.
fn reset_moment_seconds(value: f64, now_seconds: f64) -> u64 {
    let at_seconds = if value > 1e11 { value / 1000.0 } else { value };
    if at_seconds > 1e9 { (at_seconds - now_seconds).max(1.0).ceil() as u64 } else { value.ceil() as u64 }
}

/// A wait longer than this is a format error, not a limit to sit out (REQ-ACI-026): a reset read wrong must not hold a
/// profile for weeks.
const MAX_RESET_WAIT_SECONDS: u64 = 7 * 24 * 3600;

/// The reset time the error body names in structured fields: OpenRouter's `error.metadata.headers.X-RateLimit-Reset` and
/// Google's `google.rpc.RetryInfo` in `error.details`, which the OpenAI-compatible path answers as the first element of an
/// array. Free text is not read: what is not a field is not a contract.
fn seconds_until_reset_in_body(body: &str, now: std::time::SystemTime) -> Option<u64> {
    let answer: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = answer.get("error").or_else(|| answer.get(0)?.get("error"))?;
    let now_seconds = unix_seconds(now);
    let openrouter = error
        .pointer("/metadata/headers/X-RateLimit-Reset")
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.trim().parse::<f64>().ok()))
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| reset_moment_seconds(value, now_seconds));
    let google = error
        .get("details")
        .and_then(|details| details.as_array())
        .into_iter()
        .flatten()
        .filter(|detail| detail.get("@type").and_then(|kind| kind.as_str()) == Some("type.googleapis.com/google.rpc.RetryInfo"))
        .filter_map(|detail| detail.get("retryDelay")?.as_str()?.strip_suffix('s')?.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| value.ceil() as u64)
        .max();
    [openrouter, google].into_iter().flatten().filter(|seconds| *seconds <= MAX_RESET_WAIT_SECONDS).max()
}

/// Where the wait came from, as the failure's `limit_source` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitSource {
    ProviderHeader,
    ProviderBody,
    Unknown,
}

impl LimitSource {
    fn name(self) -> &'static str {
        match self {
            Self::ProviderHeader => "provider_header",
            Self::ProviderBody => "provider_body",
            Self::Unknown => "unknown",
        }
    }
}

/// The wait the answer names, from the headers or the error body, the later one winning as in [`seconds_until_reset`].
/// The body is read only for the statuses that are the provider's state (`402`, `429`, `5xx`).
fn reset_wait(status: u16, headers: &header::HeaderMap, body: &str, now: std::time::SystemTime) -> (Option<u64>, LimitSource) {
    let from_headers = seconds_until_reset(headers, now).filter(|seconds| *seconds <= MAX_RESET_WAIT_SECONDS);
    let from_body = match status {
        402 | 429 | 500..=599 => seconds_until_reset_in_body(body, now),
        _ => None,
    };
    match (from_headers, from_body) {
        (Some(header), Some(body)) if body > header => (Some(body), LimitSource::ProviderBody),
        (Some(header), _) => (Some(header), LimitSource::ProviderHeader),
        (None, Some(body)) => (Some(body), LimitSource::ProviderBody),
        (None, None) => (None, LimitSource::Unknown),
    }
}

/// The model endpoint answered with an error status. A type, not a string, so that what the provider said can be told
/// apart from what the worker did: `400` is the worker's request, `402`/`429`/`5xx` are the provider's state.
#[derive(Debug)]
struct ModelHttpError {
    status: u16,
    body: String,
    /// Seconds until the provider's limit resets, when the answer said (headers or error body).
    retry_after: Option<u64>,
    limit_source: LimitSource,
}

/// Admission refused a model request because the deployment budget is exhausted.
/// The controller uses the retry time to keep the durable intent waiting.
#[derive(Debug)]
pub(super) struct DeploymentBudgetUnavailable {
    pub retry_at: Option<String>,
}

impl std::fmt::Display for DeploymentBudgetUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "deployment token budget is unavailable (token_budget)")
    }
}

impl std::error::Error for DeploymentBudgetUnavailable {}

impl std::fmt::Display for ModelHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "model endpoint returned {}: {}", self.status, self.body)
    }
}

impl std::error::Error for ModelHttpError {}

/// Marks a connection failure at the model boundary, without treating a failed platform call as a provider outage.
#[derive(Debug)]
struct ModelConnectionError(reqwest::Error);

impl std::fmt::Display for ModelConnectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "model request connection failed: {}", self.0)
    }
}

impl std::error::Error for ModelConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> { Some(&self.0) }
}

/// The attempt could not get an answer from its provider: no credits (`402`), a timeout or a rate limit (`408`,
/// `429`), a server error (`5xx`), or a request that went silent twice. Not `400` (the request was the worker's:
/// too long, malformed) and not `401`/`403` (the key or the deployment is misconfigured; waiting does not mend it).
fn provider_unavailable(error: &anyhow::Error) -> Option<AttemptFailure> {
    if error.chain().any(|cause| cause.is::<ModelConnectionError>()) {
        return Some(AttemptFailure::new(
            "provider_unavailable",
            "provider_unavailable: the model connection failed".to_owned(),
            json!({ "status": null, "message": "connection failed" }),
        ));
    }
    if let Some(budget) = error.chain().find_map(|cause| cause.downcast_ref::<DeploymentBudgetUnavailable>()) {
        let retry_after_seconds = budget.retry_at.as_deref()
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .map(|value| (value.timestamp() - chrono::Utc::now().timestamp()).max(1) as u64);
        return Some(AttemptFailure::new(
            "provider_unavailable",
            "provider_unavailable: deployment token budget is exhausted".to_owned(),
            json!({ "status": 429, "retry_after_seconds": retry_after_seconds, "retry_at": budget.retry_at, "limit_source": "deployment_budget" }),
        ));
    }
    if let Some(http) = error.chain().find_map(|cause| cause.downcast_ref::<ModelHttpError>())
        && matches!(http.status, 402 | 408 | 429 | 500..=599)
    {
        return Some(AttemptFailure::new(
            "provider_unavailable",
            format!("provider_unavailable: {http}"),
            json!({ "status": http.status, "retry_after_seconds": http.retry_after, "limit_source": http.limit_source.name(), "message": tail(&http.body, 500) }),
        ));
    }
    if is_model_timeout(error) {
        return Some(AttemptFailure::new("provider_unavailable", "provider_unavailable: the model request went silent".to_owned(), json!({ "status": null, "message": "timeout" })));
    }
    None
}

/// The run's error, with the provider's failure made the attempt's own class; an error that already is the attempt's
/// own failure (a plan that could not be verified, a check that failed) keeps its class.
fn with_provider_class(error: anyhow::Error, repository_limit: Option<u64>) -> anyhow::Error {
    match provider_unavailable(&error) {
        Some(mut failure) if attempt_failure_of(&error).is_none() => {
            // REQ-ACI-025: the repository's own limit travels with the failure; the platform takes the smaller of it and the profile's.
            if let Some(seconds) = repository_limit {
                failure.data["repository_wait_limit_seconds"] = json!(seconds);
            }
            anyhow::Error::new(failure)
        }
        _ => error,
    }
}

/// A request that went silent for its deployment's `request_timeout_seconds` anywhere in its error chain.
fn is_model_timeout(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.downcast_ref::<reqwest::Error>().is_some_and(reqwest::Error::is_timeout))
}

impl OpenAiCompatibleAdapter {
    fn new(config: &WorkerConfig) -> Result<Self> {
        Ok(Self {
            client: Self::build_client(config.tls_insecure, config.model_request_timeout)?,
            url: format!("{}/chat/completions", config.model_url),
            api_key: config.model_api_key.clone(),
            model: config.model_id.clone(),
            tool_call_mode: config.model_tool_call_mode,
        })
    }

    fn build_client(tls_insecure: bool, read_timeout: Duration) -> Result<Client> {
        let mut headers = header::HeaderMap::new();
        headers.insert(header::ACCEPT, header::HeaderValue::from_static("text/event-stream"));
        Client::builder()
            .default_headers(headers)
            .danger_accept_invalid_certs(tls_insecure)
            .read_timeout(read_timeout)
            .build()
            .context("build model HTTP client")
    }

    /// An adapter for a model other than the worker's own (the advisor): its own URL, id and key.
    fn with(model_url: String, model: String, api_key: String, tool_call_mode: ModelToolCallMode, tls_insecure: bool, read_timeout: Duration) -> Result<Self> {
        Ok(Self { client: Self::build_client(tls_insecure, read_timeout)?, url: format!("{}/chat/completions", model_url.trim_end_matches('/')), api_key, model, tool_call_mode })
    }

    #[cfg(test)]
    async fn stream_chat(&self, messages: &[Value], tools: &[Value], tool_choice: Option<Value>) -> Result<AssistantTurn> {
        self.stream_chat_with_output_cap(messages, tools, tool_choice, None).await
    }

    async fn stream_chat_with_output_cap(&self, messages: &[Value], tools: &[Value], tool_choice: Option<Value>, output_cap: Option<u64>) -> Result<AssistantTurn> {
        let mut request = json!({"model": self.model, "messages": messages, "tools": tools, "stream": true, "stream_options": { "include_usage": true }});
        if let Some(tool_choice) = tool_choice { request["tool_choice"] = tool_choice; }
        if let Some(output_cap) = output_cap { request["max_tokens"] = json!(output_cap); }
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .json(&request)
            .send()
            .await
            .map_err(|error| if error.is_connect() {
                anyhow::Error::new(ModelConnectionError(error))
            } else {
                anyhow::Error::new(error)
            })
            .context("send OpenAI-compatible chat request")?;
        let status = response.status();
        if !status.is_success() {
            let headers = response.headers().clone();
            let body = response.text().await.unwrap_or_default();
            let (retry_after, limit_source) = reset_wait(status.as_u16(), &headers, &body, std::time::SystemTime::now());
            return Err(anyhow::Error::new(ModelHttpError { status: status.as_u16(), body: truncate(&body), retry_after, limit_source }));
        }

        let mut stream = response.bytes_stream();
        let mut decoder = ChatCompletionDecoder::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("read model stream")?;
            decoder.push(&chunk).context("decode model SSE stream")?;
        }
        let decoded = decoder.finish().context("finish OpenAI-compatible response stream")?;
        let mut text = decoded.content;
        let usage = decoded.usage.and_then(|value| serde_json::from_value(value).ok());
        let mut tool_calls = decoded.tool_calls.into_iter().map(|call| {
            let arguments = match call.structured_arguments {
                Some(value) => value,
                None => serde_json::from_str(&call.arguments_text)
                    .with_context(|| format!("decode arguments for model tool {}", call.name))?,
            };
            Ok(ToolCall { id: call.id, name: call.name, arguments })
        }).collect::<Result<Vec<_>>>()?;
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
            request_key: String::new(),
        })
    }
}

fn parse_ollama_json_tool_call(text: &str) -> Result<Option<ToolCall>> {
    let mut payload = text.trim();
    if let Some(stripped) = payload
        .strip_prefix("<function_call>")
        .and_then(|value| value.strip_suffix("</function_call>"))
    {
        payload = stripped.trim();
    } else if let Some(stripped) = payload
        .strip_prefix("<tool_call>")
        .and_then(|value| value.strip_suffix("</tool_call>"))
    {
        payload = stripped.trim();
    } else if let Some(stripped) = payload.strip_prefix("```json") {
        payload = stripped.trim_start();
    } else if let Some(stripped) = payload.strip_prefix("```") {
        payload = stripped.trim_start();
    }
    if let Some(stripped) = payload.strip_suffix("```") {
        payload = stripped.trim_end();
    }
    let value: Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(_) => match embedded_json_tool_call(payload).or_else(|| completed_json_call(payload)) {
            Some(value) => value,
            None => return Ok(None),
        },
    };
    let Some(name) = value
        .get("name")
        .or_else(|| value.get("function"))
        .and_then(Value::as_str)
    else {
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

/// A call that is the whole answer, starts with `{` and is short only of closing brackets (a small
/// model forgets the last `}`): the same text with the missing closers added, when it then parses.
/// An answer that stops inside a string, or whose brackets do not pair, is not completed.
fn completed_json_call(payload: &str) -> Option<Value> {
    let text = payload.trim();
    if !text.starts_with('{') {
        return None;
    }
    let mut open: Vec<char> = Vec::new();
    let (mut in_string, mut escaped) = (false, false);
    for c in text.chars() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => open.push('}'),
            '[' => open.push(']'),
            '}' | ']' if open.pop() != Some(c) => return None,
            _ => {}
        }
    }
    if in_string || open.is_empty() {
        return None;
    }
    let completed: String = text.chars().chain(open.iter().rev().copied()).collect();
    serde_json::from_str(&completed).ok()
}

/// Small models wrap a call in prose or leave a stray character after it.  Take
/// the first JSON object in the text that looks like a call (a name/function
/// plus an `arguments` object) and ignore whatever surrounds it.
fn embedded_json_tool_call(text: &str) -> Option<Value> {
    text.match_indices('{').find_map(|(start, _)| {
        let value = serde_json::Deserializer::from_str(&text[start..])
            .into_iter::<Value>()
            .next()?
            .ok()?;
        let named = value
            .get("name")
            .or_else(|| value.get("function"))
            .is_some_and(Value::is_string);
        (named && value.get("arguments").is_some()).then_some(value)
    })
}

#[derive(Debug, Deserialize)]
struct McpEnvelope {
    result: Option<Value>,
    error: Option<Value>,
}

fn decode_mcp_envelope(body: &str) -> Result<McpEnvelope> {
    if let Ok(envelope) = serde_json::from_str(body) {
        return Ok(envelope);
    }

    // Streamable HTTP servers may return a JSON-RPC response inside an SSE
    // event. Ignore SSE metadata and empty data frames, and decode the JSON
    // payload rather than attempting to parse the transport framing as JSON.
    let mut event_data = Vec::new();
    let mut parse_error = None;
    for line in body.lines().chain(std::iter::once("")) {
        if let Some(data) = line.strip_prefix("data:") {
            let data = data.strip_prefix(' ').unwrap_or(data);
            if !data.is_empty() {
                event_data.push(data);
            }
        } else if line.is_empty() && !event_data.is_empty() {
            let payload = event_data.join("\n");
            match serde_json::from_str(&payload) {
                Ok(envelope) => return Ok(envelope),
                Err(error) => parse_error = Some(error),
            }
            event_data.clear();
        }
    }

    match parse_error {
        Some(error) => Err(error).context("decode JSON-RPC payload in MCP SSE response"),
        None => Err(anyhow!("MCP response contained no JSON-RPC data event")),
    }
}

fn normalize_tool_schema(schema: Value) -> Value {
    match schema {
        Value::Bool(true) => json!({}),
        Value::Bool(false) => json!({"not": {}}),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize_tool_schema).collect()),
        Value::Object(mut object) => {
            for key in ["properties", "patternProperties", "$defs", "definitions"] {
                if let Some(Value::Object(entries)) = object.get_mut(key) {
                    for schema in entries.values_mut() {
                        *schema = normalize_tool_schema(std::mem::take(schema));
                    }
                }
            }
            for key in [
                "items",
                "additionalProperties",
                "not",
                "if",
                "then",
                "else",
                "contains",
                "propertyNames",
                "unevaluatedProperties",
                "unevaluatedItems",
            ] {
                if let Some(schema) = object.get_mut(key) {
                    *schema = normalize_tool_schema(std::mem::take(schema));
                }
            }
            for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
                if let Some(Value::Array(schemas)) = object.get_mut(key) {
                    for schema in schemas {
                        *schema = normalize_tool_schema(std::mem::take(schema));
                    }
                }
            }
            Value::Object(object)
        }
        other => other,
    }
}

fn worker_mcp_tool_allowed(name: &str) -> bool {
    matches!(name, "mcp__get_working_agreement" | "mcp__transition_agent_run" | "mcp__request_clarification")
}

/// The platform answered 404 "Session not found": the session the worker holds expired.
fn is_session_gone(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    text.contains("MCP returned 404") && text.contains("Session not found")
}

fn mcp_application_error(result: &Value) -> Option<String> {
    if result.get("isError").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    Some(
        result
            .get("content")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| result.to_string()),
    )
}

fn bind_wait_transition_identity(arguments: &mut Value, repo_id: &str, run_id: &str) {
    let Value::Object(arguments) = arguments else {
        return;
    };
    // The worker owns these identifiers and must not delegate their spelling
    // to a model. This is both more reliable for small local models and a
    // boundary against a model attempting to transition another execution.
    arguments.insert("repo_id".into(), Value::String(repo_id.to_owned()));
    arguments.insert("run_id".into(), Value::String(run_id.to_owned()));
}

fn bind_working_agreement_identity(arguments: &mut Value, repo_id: &str, base_ref: &str) {
    let Value::Object(arguments) = arguments else {
        return;
    };
    // A task description can mention an OpenSpec slug such as
    // `mvp-ai-programming-path`, but that is not a repository id or a git ref.
    // Both values belong to the runtime and must not be model-controlled.
    arguments.insert("repo_id".into(), Value::String(repo_id.to_owned()));
    arguments.insert("ref".into(), Value::String(base_ref.to_owned()));
}

fn bind_clarification_checkpoint(arguments: &mut Value, checkpoint_id: &str) {
    let Value::Object(arguments) = arguments else {
        return;
    };
    arguments.insert("checkpoint_id".into(), Value::String(checkpoint_id.to_owned()));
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
            client: Client::builder()
                .danger_accept_invalid_certs(config.tls_insecure)
                .build()
                .context("build MCP HTTP client")?,
            url: format!("{}/mcp", config.platform_url),
            token: config.platform_token.clone(),
            session_id: None,
            next_id: 1,
        })
    }

    async fn initialize(&mut self) -> Result<()> {
        // The handshake itself is never renewed: a failure of it is the failure.
        let result = self.request_once(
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
        self.notify_initialized().await?;
        Ok(())
    }

    /// Streamable HTTP servers may discard a freshly-created session unless
    /// the client completes the MCP initialization handshake. In particular,
    /// a later tools/call must not be the first request carrying that session
    /// identifier.
    async fn notify_initialized(&self) -> Result<()> {
        let Some(session_id) = &self.session_id else {
            bail!("MCP initialize response did not include a session id");
        };
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::CONTENT_TYPE, "application/json")
            .header("Mcp-Session-Id", session_id)
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .send()
            .await
            .context("send MCP initialized notification")?;
        let status = response.status();
        let body = response.text().await.context("read MCP initialized response")?;
        if !status.is_success() {
            bail!("MCP initialized notification returned {status}: {}", truncate(&body));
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
                        "parameters": normalize_tool_schema(
                            tool.get("inputSchema")
                                .cloned()
                                .unwrap_or_else(|| json!({"type":"object"}))
                        )
                    }
                })
            })
            .collect())
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let actual = name
            .strip_prefix("mcp__")
            .ok_or_else(|| anyhow!("invalid MCP tool name {name}"))?;
        let result = self
            .request("tools/call", json!({ "name": actual, "arguments": arguments }))
            .await?;
        // MCP tool failures are represented inside a successful JSON-RPC
        // envelope. Treating `isError: true` as a tool success made the
        // worker publish a false waiting_for_human event even though the
        // platform had rejected the lifecycle transition.
        if let Some(details) = mcp_application_error(&result) {
            bail!("MCP tool {actual} returned an application error: {details}");
        }
        Ok(result)
    }

    /// One MCP request. A session the platform no longer knows (it expires while the worker waits for a
    /// slow model, and the report of the attempt's outcome would then be lost) is replaced once by a fresh
    /// handshake and the request repeated; any other failure is returned as it came.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        match self.request_once(method, params.clone()).await {
            Err(error) if method != "initialize" && self.session_id.is_some() && is_session_gone(&error) => {
                eprintln!("{}", json!({ "event": "mcp_session_renewed", "method": method }));
                self.session_id = None;
                self.initialize().await.context("renew the expired MCP session")?;
                self.request_once(method, params).await
            }
            other => other,
        }
    }

    async fn request_once(&mut self, method: &str, params: Value) -> Result<Value> {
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
        let envelope = decode_mcp_envelope(&body)
            .with_context(|| format!("decode MCP response: {}", truncate(&body)))?;
        if let Some(error) = envelope.error {
            bail!("MCP request {method} failed: {error}");
        }
        envelope
            .result
            .ok_or_else(|| anyhow!("MCP request {method} returned no result"))
    }
}

/// A failure of the attempt's own work (the plan could not be verified, the check failed), as opposed
/// to one of its environment (no checkout, no provider). Only this kind is reported to the platform as
/// `failed`, which is the outcome the retry chain continues from (REQ-ACI-001, REQ-ACI-005): a Job
/// that merely exits with an error is recorded by the controller as `job_failed`, and that stops the chain.
#[derive(Debug)]
struct AttemptFailure {
    /// One of the platform's failure classes (REQ-ACI-011), decided from evidence.
    class: &'static str,
    text: String,
    /// Evidence the next attempt may quote; small by construction.
    data: Value,
}

impl AttemptFailure {
    fn new(class: &'static str, text: String, data: Value) -> Self {
        Self { class, text, data }
    }
}

impl std::fmt::Display for AttemptFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for AttemptFailure {}

/// How the attempt this one continues failed, read from the Context Pack.
#[derive(Clone, Debug, Eq, PartialEq)]
struct PreviousFailure {
    class: String,
    run_id: String,
}

/// REQ-ACI-017: a verified plan too long for one attempt is a signal of the task, not of the model,
/// and ends the chain here. Two `plan_invalid` in a row are the model's signal and are counted by the
/// platform within one profile when it reserves the next attempt (task 4.6): the worker cannot see
/// whether escalation is still available.
fn returns_to_design(class: &str) -> bool {
    class == "task_too_large"
}

/// The outcome that stops the chain: the controller continues only from `failed` (and `verified_noop`),
/// so any other outcome on a failed run leaves the task honestly unfinished (REQ-ACI-005).
const NEEDS_DECOMPOSITION: &str = "needs_decomposition";

/// The request to split the task, worded for the person who reads the run: what happened and the trace.
fn decomposition_request(failure: &AttemptFailure, run_id: &str, previous: Option<&PreviousFailure>) -> String {
    let trace = match previous {
        Some(previous) => format!("эта попытка {run_id}, предыдущая {}", previous.run_id),
        None => format!("эта попытка {run_id}"),
    };
    let why = "план, каждое место которого прошло проверку, назвал больше мест правки, чем допускает одна попытка";
    format!("Задача слишком крупна или неточно описана для одной попытки: {why}. Цепочка остановлена, оставшиеся попытки не расходуются. Разбейте задачу на части, каждую из которых можно проверить отдельно. Трасса: {trace}. Причина: {}", failure.text)
}

/// ACI28: the outcome that stops the chain when a person must answer -- declared evidence that proves
/// nothing (`evidence_invalid`) or a task whose proof is not a test (`unclear_task`); the platform
/// blocks the task for clarification.
const NEEDS_CLARIFICATION: &str = "needs_clarification";

/// The terminal report the worker owes the platform for `error`, if it is the attempt's own failure.
fn terminal_failure_report(error: &anyhow::Error, run_id: &str, previous: Option<&PreviousFailure>) -> Option<(&'static str, String, &'static str)> {
    let failure = error.downcast_ref::<AttemptFailure>()?;
    if returns_to_design(failure.class) {
        return Some(("failed", truncate(&decomposition_request(failure, run_id, previous)), NEEDS_DECOMPOSITION));
    }
    if failure.class == "evidence_invalid" {
        let request = format!("Объявленная проверка задачи ничего не доказывает на базовом коммите, цепочка остановлена. Поправьте сценарий или задачу репозитория, на которую он ссылается. Попытка {run_id}. Причина: {}", failure.text);
        return Some(("failed", truncate(&request), NEEDS_CLARIFICATION));
    }
    if failure.class == "unclear_task" {
        let request = format!("Не удалось выразить доказательство задачи автоматическим тестом, цепочка остановлена и попытки не расходуются. Уточните, что считается выполнением задачи, или назовите проверку. Попытка {run_id}. Причина: {}", failure.text);
        return Some(("failed", truncate(&request), NEEDS_CLARIFICATION));
    }
    Some(("failed", truncate(&failure.text), "failed"))
}

/// The arguments of the worker's terminal `transition_agent_run`; the typed failure travels in the
/// same call as the `failed` status, so a run is never `failed` without its class (REQ-ACI-011).
fn terminal_arguments(repository_id: &str, run_id: &str, status: &str, summary: &str, outcome: &str, failure: Option<(&str, Value)>) -> Value {
    let mut arguments = json!({
        "repo_id": repository_id,
        "run_id": run_id,
        "status": status,
        "summary": summary,
        "outcome": outcome
    });
    if let Some((class, data)) = failure {
        arguments["failure"] = json!({ "class": class, "data": data });
    }
    arguments
}

/// What a failed attempt gives the next one: the class and its evidence, or nothing for a failure
/// of the environment.
fn attempt_failure_of(error: &anyhow::Error) -> Option<&AttemptFailure> {
    error.downcast_ref::<AttemptFailure>()
}

/// What the edit stage saw of its own tool calls; the classification of a failed check reads it.
#[derive(Debug, Default)]
struct EditSignals {
    /// Calls of an edit tool the tool itself refused (an anchor that is not in the file, a bad path).
    refused_edit_calls: usize,
    last_refusal: Option<String>,
    /// The model was still calling tools when the round budget ran out.
    rounds_exhausted: bool,
}

const MAX_FAILURE_EVIDENCE: usize = 4000;

/// The last `limit` bytes of `text`, cut at a character boundary: the end of a build log holds the error.
fn tail(text: &str, limit: usize) -> &str {
    let mut start = text.len().saturating_sub(limit);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

use agent_controller_core::evidence::{check_output_is_compile_error, evidence_verdict, EvidenceVerdict};

/// REQ-ACI-011: the class of an attempt whose check failed, from what the attempt did. Nothing edited
/// says why (refused calls, an exhausted budget, or simply no call); something edited is judged by
/// the log of the check.
fn classify_failed_check(edited: bool, signals: &EditSignals, exit_code: i32, output: &str) -> (&'static str, Value) {
    if !edited {
        if signals.refused_edit_calls > 0 {
            return ("invalid_call", json!({ "refused_calls": signals.refused_edit_calls, "last_refusal": signals.last_refusal }));
        }
        if signals.rounds_exhausted {
            return ("stuck", json!({ "rounds": MAX_MODEL_ROUNDS }));
        }
        return ("no_edit", json!({}));
    }
    let class = if check_output_is_compile_error(output) { "compile_error" } else { "test_failed" };
    (class, json!({ "exit_code": exit_code, "output_tail": tail(output, MAX_FAILURE_EVIDENCE) }))
}

/// How the task's evidence test is run when the deployment names no other runner (ACI28 path A).
pub const DEFAULT_EVIDENCE_TEST_COMMAND: &str = "cargo test -p {package} {name}";

/// The task's evidence test as the `write_test` stage named it (ACI28 path A, REQ-ACI-015).
#[derive(Clone, Debug, Eq, PartialEq)]
struct EvidenceTest {
    package: String,
    name: String,
}

/// One declared check of the task as the platform ran it on the attempt's base (ACI28 path B).
#[derive(Clone, Debug, Eq, PartialEq)]
struct DeclaredCheck {
    context: String,
    /// The repository task and its dependencies, in order; after the edit they run in the sandbox.
    commands: Vec<Vec<String>>,
    verdict: String,
    logs_tail: String,
}

/// Reads the platform's `prove_task_evidence` answer: the checks, or why they cannot run.
fn parse_declared_checks(result: &Value) -> std::result::Result<Vec<DeclaredCheck>, String> {
    if let Some(invalid) = result.get("invalid").and_then(Value::as_str) {
        return Err(invalid.to_owned());
    }
    let commands_of = |check: &Value| -> Option<Vec<Vec<String>>> {
        check["commands"].as_array()?.iter().map(|command| command.as_array()?.iter().map(|part| part.as_str().map(ToOwned::to_owned)).collect()).collect()
    };
    result["checks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|check| {
            Ok(DeclaredCheck {
                context: check["check_context"].as_str().unwrap_or_default().to_owned(),
                commands: commands_of(check).filter(|commands| !commands.is_empty()).ok_or_else(|| format!("declared check {} names no command", check["check_context"]))?,
                verdict: check["verdict"].as_str().unwrap_or_default().to_owned(),
                logs_tail: check["logs_tail"].as_str().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

/// What the `write_test` stage's last reply says about the evidence test.
#[derive(Debug, Eq, PartialEq)]
enum EvidenceNaming {
    Named(EvidenceTest),
    /// `{"test": null, "reason": ...}`: the model says the task's evidence is not an automated test.
    NotATest(String),
    /// Anything else: no JSON, no `test`, an empty reason, a name that is not a plain identifier.
    Missing,
}

/// A package or test name the platform puts into a command line: a plain identifier or path
/// filter, never an option (a leading `-` would be read by the runner as a flag).
fn plain_test_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-' | '.'))
}

/// Reads the `write_test` stage's reply. Only an explicit `"test": null` with a non-empty reason is
/// "not a test"; an empty or unreadable reply names nothing, so a model cannot slip into a
/// clarification request by saying nothing.
fn parse_evidence_naming(text: &str) -> EvidenceNaming {
    let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else { return EvidenceNaming::Missing };
    let Some(reply) = text.get(start..=end).and_then(|json| serde_json::from_str::<Value>(json).ok()) else {
        return EvidenceNaming::Missing;
    };
    match reply.get("test") {
        Some(Value::Null) => match reply["reason"].as_str().map(str::trim) {
            Some(reason) if !reason.is_empty() => EvidenceNaming::NotATest(reason.chars().take(500).collect()),
            _ => EvidenceNaming::Missing,
        },
        Some(test) => match (test["package"].as_str(), test["name"].as_str()) {
            (Some(package), Some(name)) if plain_test_identifier(package) && plain_test_identifier(name) => {
                EvidenceNaming::Named(EvidenceTest { package: package.to_owned(), name: name.to_owned() })
            }
            _ => EvidenceNaming::Missing,
        },
        None => EvidenceNaming::Missing,
    }
}

/// The deployment's evidence command with the named test put in place.
fn evidence_command(template: &[String], test: &EvidenceTest) -> Vec<String> {
    template.iter().map(|part| part.replace("{package}", &test.package).replace("{name}", &test.name)).collect()
}

pub struct Worker {
    config: WorkerConfig,
    model: OpenAiCompatibleAdapter,
    mcp: McpBridge,
    /// The area the platform found for this task (REQ-ACI-009), filled when the context is fetched;
    /// the plan stage checks a plan against it (REQ-ACI-010).
    scope_paths: Vec<String>,
    /// How the previous attempt of this task failed, filled with the context (REQ-ACI-011).
    previous_failure: Option<PreviousFailure>,
    /// REQ-ACI-014: the highest rung of verification this attempt's workspace has passed -- inherited from
    /// the checkpoint it began from, raised by each check -- and the number of rungs. Stored in every
    /// checkpoint, so the platform can tell which state of a chain went furthest.
    check_rank: std::sync::atomic::AtomicUsize,
    check_tiers: std::sync::atomic::AtomicUsize,
    /// REQ-ACI-016/027: consultations of the advisor the platform counted for this attempt, carried in the process state.
    advisor_consultations_used: u32,
    /// REQ-ACI-025: the repository's `max_model_limit_wait_hours` in seconds, carried with a provider failure.
    repo_wait_limit_seconds: Option<u64>,
    /// REQ-ACI-027: the process state of the parent's checkpoint, when this attempt continues after a model limit.
    resume_state: Option<Value>,
    checkpoint_continuation: bool,
    terminal_usage: Option<(u64, u64)>,
    known_usage_count: u64,
    /// Where the milestones of this attempt go to be sent to the platform (task 5.1); `None` until the relay starts.
    events_tx: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    events_relay: Option<tokio::task::JoinHandle<()>>,
    /// The detailed journal of this run (REQ-ARJ-002): off unless the platform says the run was created with it on.
    journal: journal::Journal,
    /// Tests read the harness events back instead of scraping stdout.
    #[cfg(test)]
    sink: Option<std::sync::Arc<std::sync::Mutex<Vec<Value>>>>,
}

impl Worker {
    /// The process this run walks: the one the controller gave it, the built-in default otherwise.
    fn process(&self) -> agent_controller_core::ProcessDefinition {
        self.config.process.clone().unwrap_or_else(agent_controller_core::ProcessDefinition::built_in_default)
    }

    pub fn new(config: WorkerConfig) -> Result<Self> {
        let model = OpenAiCompatibleAdapter::new(&config)?;
        let mcp = McpBridge::new(&config)?;
        Ok(Self {
            config,
            model,
            mcp,
            scope_paths: Vec::new(),
            previous_failure: None,
            check_rank: std::sync::atomic::AtomicUsize::new(0),
            check_tiers: std::sync::atomic::AtomicUsize::new(0),
            advisor_consultations_used: 0,
            repo_wait_limit_seconds: None,
            resume_state: None,
            checkpoint_continuation: false,
            terminal_usage: Some((0, 0)),
            known_usage_count: 0,
            events_tx: None,
            events_relay: None,
            journal: journal::Journal::off(),
            #[cfg(test)]
            sink: None,
        })
    }

    pub async fn run(mut self) -> Result<()> {
        // Asked once: the run's journal setting is the snapshot taken when it was created (REQ-ARJ-001), not the organization's now.
        self.journal = journal::Journal::start(&self.config.platform_url, &self.config.repository_id, &self.config.agent_run_id, &self.config.platform_token, self.config.tls_insecure).await;
        let result = self.run_mode().await;
        // Whatever the run ended with, the journal says what it could not record; a gap never changes the run's result (REQ-ARJ-006).
        self.journal.finish().await;
        result
    }

    async fn run_mode(&mut self) -> Result<()> {
        if self.config.mode == WorkerMode::Explore {
            return self.run_explore().await;
        }
        if self.config.mode == WorkerMode::Propose {
            return self.run_propose().await;
        }
        self.start_event_relay();
        // A provider that could not answer is a class of its own: reported as a failed attempt, so the chain goes on.
        let repository_limit = self.repo_wait_limit_seconds;
        let result = self.run_coding().await.map_err(|error| with_provider_class(error, repository_limit));
        if let Some((status, summary, outcome)) = result.as_ref().err().and_then(|error| terminal_failure_report(error, &self.config.agent_run_id, self.previous_failure.as_ref())) {
            // Best effort: the platform may be unreachable, and the original error is what the
            // Job's log must show either way.
            let failure = result.as_ref().err().and_then(attempt_failure_of).map(|failure| (failure.class, failure.data.clone()));
            if let Err(report_error) = self.report_terminal_with(status, &summary, outcome, failure).await {
                eprintln!("{}", json!({ "event": "terminal_report_failed", "error": format!("{report_error:#}") }));
            }
        }
        result
    }

    async fn run_coding(&mut self) -> Result<()> {
        self.emit(HarnessEvent::Started {
            model: self.config.model_id.clone(),
            workspace: self.config.workspace.display().to_string(),
        });
        self.prepare_checkout().await?;
        self.emit(HarnessEvent::CheckoutCompleted {
            reference: self.config.base_ref.clone(),
        });
        // The repository's own settings, from the commit just cloned: before the model edits anything and before a
        // checkpoint of an earlier attempt is put back, so neither can change them.
        self.apply_repo_settings().await?;
        self.mcp.initialize().await?;
        self.restore_best_checkpoint().await?;
        self.checkpoint_workspace("checkout completed").await?;
        let mcp_tools = self
            .mcp
            .tools()
            .await?
            .into_iter()
            .filter(|tool| {
                tool["function"]["name"]
                    .as_str()
                    .is_some_and(worker_mcp_tool_allowed)
            })
            .collect::<Vec<_>>();
        let tools = local_tool_definitions()
            .into_iter()
            .chain(mcp_tools)
            .collect::<Vec<_>>();

        // The process the controller resolved from the profile's `process_ref` (REQ-ACI-018), the
        // built-in default when it sent none; the executor walks it, the host below gives stages effect.
        let process = self.process();
        let checkpoint_continuation = self.checkpoint_continuation;
        let resume_state = self.resume_state.take();
        let mut host = CodingStages::new(self, Vec::new(), tools);
        host.process_identity = json!({ "id": process.id, "version": process.version });
        host.checkpoint_continuation = checkpoint_continuation;
        if let Some(state) = resume_state {
            host.resume_from(&state);
        }
        let trace = agent_controller_core::stages::run_stages(&process, &mut host).await.map_err(|error| match error {
            agent_controller_core::stages::StageRunError::Host(error) => error,
            agent_controller_core::stages::StageRunError::UnknownPrimitive(name) => anyhow!("process stage {name:?} names no registered platform primitive"),
        })?;
        let (changed, verified) = (host.changed, host.verified);
        if trace.finished_early {
            return Ok(());
        }
        if !verified {
            bail!("the process has no verify stage; refusing to publish unverified work");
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
            .run_sandbox_command(&git_name_status_args(&["HEAD^", "HEAD"]))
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
    async fn checkpoint_workspace(&mut self, reason: &str) -> Result<String> {
        self.checkpoint_workspace_with(reason, None).await
    }

    /// [`checkpoint_workspace`] with the attempt's process state (REQ-ACI-027) when there is one to carry.
    async fn checkpoint_workspace_with(&mut self, reason: &str, process_state: Option<Value>) -> Result<String> {
        let base = self.run_sandbox_command(&["git".into(), "rev-parse".into(), "HEAD".into()]).await?;
        if base["exit_code"].as_i64() != Some(0) {
            bail!("cannot determine checkpoint base: {}", base["output"]);
        }
        let source_sha = base["output"].as_str().unwrap_or_default().trim().to_owned();
        let status = self
            .run_sandbox_command(&git_name_status_args(&["HEAD"]))
            .await?;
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
        let mut manifest = json!({
            "repository": { "source_sha": source_sha },
            "task_prompt": self.config.task_prompt,
            "next_step": reason,
            "verification": {
                "rank": self.check_rank.load(std::sync::atomic::Ordering::SeqCst),
                "tiers": self.check_tiers.load(std::sync::atomic::Ordering::SeqCst),
            },
        });
        if let Some(process_state) = process_state {
            manifest["process_state"] = process_state;
        }
        let checkpoint = self.mcp.call("mcp__create_checkpoint", json!({
            "repo_id": self.config.repository_id,
            "run_id": self.config.agent_run_id,
            "task_id": self.config.agent_task_id,
            "schema_version": 1,
            "manifest": manifest,
            "artifacts": artifacts,
        })).await.context("publish managed worker checkpoint")?;
        let id = structured_result(&checkpoint).get("id").and_then(Value::as_str)
            .ok_or_else(|| anyhow!("create_checkpoint returned no id"))?;
        self.emit(HarnessEvent::CheckpointPublished { id: id.to_owned(), reason: reason.to_owned() });
        Ok(id.to_owned())
    }

    /// REQ-ACI-014: begins this attempt from the checkpoint of its chain that passed the highest rung of
    /// verification, which the platform picks from the earlier attempts, instead of the base tree. An attempt
    /// that went lower than the best is thereby left behind. Nothing is applied when there is no such
    /// checkpoint or when it was taken on another base commit.
    async fn restore_best_checkpoint(&mut self) -> Result<()> {
        let reply = self.mcp.call("mcp__get_best_checkpoint", json!({
            "repo_id": self.config.repository_id,
            "run_id": self.config.agent_run_id,
        })).await.context("ask the platform for the chain's best checkpoint")?;
        let reply = structured_result(&reply);
        let Some(checkpoint) = reply.get("checkpoint").filter(|checkpoint| !checkpoint.is_null()) else { return Ok(()) };
        let id = checkpoint["id"].as_str().unwrap_or_default().to_owned();
        let continuation = reply["continuation"].as_bool() == Some(true);
        let head = self.run_sandbox_command(&["git".into(), "rev-parse".into(), "HEAD".into()]).await?;
        let head = head["output"].as_str().unwrap_or_default().trim().to_owned();
        if checkpoint["manifest"]["repository"]["source_sha"].as_str() != Some(head.as_str()) {
            self.emit(HarnessEvent::CheckpointNotRestored { id, reason: "it was taken on another base commit".into() });
            return Ok(());
        }
        let mut files = 0;
        for artifact in checkpoint["artifacts"].as_array().into_iter().flatten() {
            let path = artifact["path"].as_str().context("a checkpoint artifact has no path")?;
            let relative = std::path::Path::new(path);
            if relative.is_absolute() || relative.components().any(|part| !matches!(part, std::path::Component::Normal(_))) || relative.starts_with(".git") {
                bail!("the checkpoint names a path outside the workspace: {path}");
            }
            let target = self.config.workspace.join(relative);
            if artifact["is_deleted"].as_bool() == Some(true) {
                if fs::try_exists(&target).await? {
                    fs::remove_file(&target).await?;
                }
            } else {
                let encoded = artifact["content_base64"].as_str().with_context(|| format!("checkpoint artifact {path} has no content"))?;
                let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).with_context(|| format!("checkpoint artifact {path} is not base64"))?;
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).await?;
                }
                fs::write(&target, bytes).await?;
            }
            files += 1;
        }
        let rank = reply["rank"].as_u64().unwrap_or(0) as usize;
        self.check_rank.fetch_max(rank, std::sync::atomic::Ordering::SeqCst);
        let from_run_id = checkpoint["run_id"].as_str().unwrap_or_default().to_owned();
        if continuation {
            self.checkpoint_continuation = true;
            self.resume_state = Some(checkpoint["manifest"]["process_state"].clone()).filter(|state| !state.is_null());
        }
        self.emit(HarnessEvent::CheckpointRestored { id, from_run_id, rank, files, continuation });
        Ok(())
    }

    async fn report_terminal(&mut self, status: &str, summary: &str, outcome: &str) -> Result<()> {
        self.report_terminal_with(status, summary, outcome, None).await
    }

    /// The terminal transition, with the typed failure of the attempt when there is one (REQ-ACI-011).
    async fn report_terminal_with(&mut self, status: &str, summary: &str, outcome: &str, failure: Option<(&str, Value)>) -> Result<()> {
        // The run ends with this call and its grant goes with it: what the attempt did is sent first.
        self.flush_events().await;
        let mut arguments = terminal_arguments(&self.config.repository_id, &self.config.agent_run_id, status, summary, outcome, failure);
        self.add_terminal_usage(&mut arguments);
        self.mcp
            .call("mcp__transition_agent_run", arguments)
            .await
            .map(|_| ())
            .context("report terminal managed worker outcome")
    }

    async fn record_model_response(&mut self, origin: &str, request_key: &str, deployment_catalog_entity_id: Option<&str>, usage: Option<&Usage>) -> Result<()> {
        let known = usage
            .and_then(|usage| usage.prompt_tokens.zip(usage.completion_tokens))
            .and_then(|(input, output)| Some((i64::try_from(input).ok()?, i64::try_from(output).ok()?)));
        let mut arguments = json!({
            "repo_id": self.config.repository_id,
            "run_id": self.config.agent_run_id,
            "request_key": request_key,
            "origin": origin,
        });
        if let Some(deployment_id) = deployment_catalog_entity_id {
            arguments.as_object_mut().context("usage report arguments are not an object")?
                .insert("deployment_catalog_entity_id".into(), json!(deployment_id));
        }
        if let Some((input, output)) = known {
            let fields = arguments.as_object_mut().context("usage report arguments are not an object")?;
            fields.insert("input_tokens".into(), json!(input));
            fields.insert("output_tokens".into(), json!(output));
        }
        let mut last_error = None;
        for _ in 0..2 {
            match self.mcp.call("mcp__record_agent_run_usage", arguments.clone()).await {
                Ok(_) => {
                    if let Some((input, output)) = known {
                        self.known_usage_count = self.known_usage_count.saturating_add(1);
                        self.terminal_usage = self.terminal_usage.and_then(|(sum_input, sum_output)| {
                            sum_input.checked_add(input as u64).zip(sum_output.checked_add(output as u64))
                        });
                    }
                    return Ok(());
                }
                Err(error) => last_error = Some(error),
            }
            tokio::task::yield_now().await;
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(anyhow!("usage report was not acknowledged")),
        }
        .context("persist model response usage before the next request")
    }

    async fn managed_model_turn(&mut self, origin: &str, messages: &[Value], tools: &[Value], tool_choice: Option<Value>) -> Result<AssistantTurn> {
        let model = self.model.clone();
        self.managed_model_turn_for(&model, origin, None, messages, tools, tool_choice).await
    }

    async fn managed_model_turn_for(&mut self, model: &OpenAiCompatibleAdapter, origin: &str, deployment_catalog_entity_id: Option<&str>, messages: &[Value], tools: &[Value], tool_choice: Option<Value>) -> Result<AssistantTurn> {
        let request_key = format!("{}:{}", self.config.agent_run_id, uuid::Uuid::new_v4());
        let estimated_input_tokens = serde_json::to_vec(&(messages, tools))
            .context("serialize managed model request for admission")?
            .len()
            .saturating_add(3) / 4;
        let estimated_input_tokens = i64::try_from(estimated_input_tokens)
            .context("managed model input estimate exceeds the admission API range")?;
        let url = format!("{}/repos/{}/agent-runs/{}/model-requests/admit", self.config.platform_url, self.config.repository_id, self.config.agent_run_id);
        let mut admission_request = json!({ "request_key": request_key, "origin": origin, "estimated_input_tokens": estimated_input_tokens });
        if let Some(deployment_id) = deployment_catalog_entity_id {
            admission_request.as_object_mut().context("model admission arguments are not an object")?
                .insert("deployment_catalog_entity_id".into(), json!(deployment_id));
        }
        let response = self.mcp.client.post(url)
            .basic_auth("git", Some(&self.config.platform_token))
            .json(&admission_request)
            .send().await.context("admit managed model request before outbound HTTP")?;
        let status = response.status();
        let body = response.text().await.context("read managed model admission")?;
        if !status.is_success() {
            if let Ok(value) = serde_json::from_str::<Value>(&body)
                && value.get("code").and_then(Value::as_str) == Some("token_budget")
            {
                return Err(anyhow::Error::new(DeploymentBudgetUnavailable {
                    retry_at: value.get("retry_at").and_then(Value::as_str).map(str::to_owned),
                }));
            }
            bail!("managed model admission returned {status}: {}", truncate(&body));
        }
        let admission: Value = serde_json::from_str(&body).context("decode managed model admission")?;
        if admission.get("send_to_model").and_then(Value::as_bool) != Some(true) {
            bail!("managed model request was already admitted; refusing a duplicate paid call");
        }
        let output_cap = admission.get("max_output_tokens").and_then(Value::as_u64);
        // The journal gets what is sent: `messages` and `tools` here are the final ones, after the caller cut the history to fit, so a
        // reader sees what the model saw and not the prompt as it was before it was trimmed (REQ-ARJ-002).
        let journal_round = if origin.starts_with("advisor") { self.journal.current_round() } else { self.journal.begin_round() };
        if self.journal.enabled() {
            self.journal.record("model_request", Some(journal_round), json!({
                "origin": origin, "request_key": request_key, "deployment_catalog_entity_id": deployment_catalog_entity_id,
                "model": model.model, "messages": messages, "tools": tools, "tool_choice": tool_choice, "max_output_tokens": output_cap,
            }));
        }
        let started = std::time::Instant::now();
        let result = model.stream_chat_with_output_cap(messages, tools, tool_choice, output_cap).await;
        if self.journal.enabled() {
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let body = match &result {
                Ok(turn) => json!({ "origin": origin, "request_key": request_key, "text": turn.text, "tool_calls": turn.tool_calls, "usage": turn.usage, "duration_ms": duration_ms }),
                Err(error) => {
                    let http_status = error.chain().find_map(|cause| cause.downcast_ref::<ModelHttpError>()).map(|http| http.status);
                    json!({ "origin": origin, "request_key": request_key, "error": format!("{error:#}"), "http_status": http_status, "duration_ms": duration_ms })
                }
            };
            self.journal.record("model_response", Some(journal_round), body);
        }
        match result {
            Ok(mut turn) => {
                self.record_model_response(origin, &request_key, deployment_catalog_entity_id, turn.usage.as_ref()).await?;
                turn.request_key = request_key;
                Ok(turn)
            }
            Err(error) => {
                self.record_model_response(origin, &request_key, deployment_catalog_entity_id, None).await
                    .context("persist unknown model usage after an incomplete response")?;
                Err(error)
            }
        }
    }

    /// One tool call of the model, with what it asked, what came back (or why it failed) and how long it took (REQ-ARJ-002). The round is the
    /// model request that asked for it.
    fn journal_tool_call(&self, name: &str, call_id: &str, arguments: &Value, outcome: std::result::Result<&Value, &str>, started: std::time::Instant) {
        if !self.journal.enabled() {
            return;
        }
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut body = json!({ "name": name, "call_id": call_id, "arguments": arguments, "ok": outcome.is_ok(), "duration_ms": duration_ms });
        match outcome {
            Ok(result) => body["result"] = result.clone(),
            Err(error) => body["error"] = json!(error),
        }
        self.journal.record("tool_call", Some(self.journal.current_round()), body);
    }

    fn add_terminal_usage(&self, arguments: &mut Value) {
        if self.known_usage_count == 0 {
            return;
        }
        if let Some((input, output)) = self.terminal_usage
            && let (Ok(input), Ok(output)) = (i64::try_from(input), i64::try_from(output))
            && let Some(fields) = arguments.as_object_mut()
        {
            fields.insert("input_tokens".into(), json!(input));
            fields.insert("output_tokens".into(), json!(output));
            fields.insert("usage_source".into(), json!("model-endpoint"));
        }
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
        // Kubernetes mounts an emptyDir owned by root while the worker runs
        // unprivileged. Git therefore rejects the checkout as dubious unless
        // this exact ephemeral workspace is explicitly trusted.
        let safe_directory = Command::new("git")
            .args(["config", "--global", "--add", "safe.directory"])
            .arg(&self.config.workspace)
            .output()
            .await
            .context("trust the isolated worker workspace for Git")?;
        if !safe_directory.status.success() {
            bail!(
                "could not trust worker workspace for Git: {}",
                truncate(&String::from_utf8_lossy(&safe_directory.stderr))
            );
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
        if self.config.tls_insecure {
            command.env("GIT_SSL_NO_VERIFY", "true");
        }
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
                read_window(&content, args.get("start_line").and_then(Value::as_u64), args.get("end_line").and_then(Value::as_u64))
            }
            "workspace__search" => self.search_workspace(args.get("pattern").and_then(Value::as_str).unwrap_or(""), args.get("path").and_then(Value::as_str)).await,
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
            // agent-coding-iteration REQ-ACI-012: a precise edit to one exact,
            // unique occurrence, the same unambiguity contract
            // `propose_file_change`'s own diff mode already gives a caller --
            // a weak model does not have to reproduce a large file whole to
            // change a few lines of it.
            "workspace__edit_file" => {
                let path = self.safe_path(args.get("path").and_then(Value::as_str).unwrap_or(""))?;
                let old_string = args
                    .get("old_string")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("old_string is required"))?;
                let new_string = args
                    .get("new_string")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("new_string is required"))?;
                if old_string.is_empty() {
                    bail!("old_string must not be empty");
                …38457 tokens truncated…
        fs::write(workspace.join("src/lib.rs"), "pub fn changed() -> bool { true }\n").unwrap();
        let (platform, calls) = mock_platform_budget_refusal(json!({ "checkpoint": null, "rank": 0 })).await;
        let mut worker = worker_talking_to(workspace.clone(), "http://127.0.0.1:1");
        worker.config.platform_url = platform;
        worker.config.allowed_commands.push("git".into());
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        host.process_identity = json!({ "id": "t", "version": 1 });
        host.completed_stages = vec!["plan".into()];
        host.accepted_plan = Some(json!([{ "file": "src/lib.rs", "symbol": "changed", "change": "keep the edit" }]));

        let error = host.tool_loop().await.expect_err("admission refuses the next coding request");
        let failure = super::provider_unavailable(&error).unwrap_or_else(|| panic!("budget refusal is resumable: {error:#}"));
        let checkpoint = test_lock(&calls).iter().rev().find(|call| call["name"] == "create_checkpoint").cloned()
            .expect("budget refusal publishes a coding checkpoint");
        let state = &checkpoint["arguments"]["manifest"]["process_state"];
        assert_eq!(state["completed_stages"], json!(["plan"]));
        assert_eq!(state["stage_outputs"]["plan"]["accepted_plan"][0]["symbol"], "changed");
        let artifact = checkpoint["arguments"]["artifacts"].as_array().unwrap().iter().find(|item| item["path"] == "src/lib.rs").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(artifact["content_base64"].as_str().unwrap()).unwrap();
        assert_eq!(bytes, b"pub fn changed() -> bool { true }\n");
        assert_eq!(failure.data["limit_source"], "deployment_budget");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn coding_continuation_restores_workspace_and_skips_completed_stages_but_still_verifies() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../evidence/fixtures")
            .join(format!("coding-continuation-{unique}"));
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/lib.rs"), "pub fn changed() -> bool { false }\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
        let head = StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap();
        let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let process_state = json!({
            "schema": 1,
            "process": { "id": "t", "version": 1 },
            "completed_stages": ["write_test", "prove_red", "plan"],
            "stage_outputs": {
                "write_test": { "evidence": null, "test_written": false },
                "prove_red": { "red_seen": true },
                "plan": { "accepted_plan": [{ "file": "src/lib.rs", "symbol": "changed", "change": "keep the prior edit" }] }
            },
            "declared_checks": [{ "context": "ci", "verdict": "red", "commands": [["sh", "-c", "echo 'test result: ok. 1 passed'"]] }],
            "found_paths": [], "advisor_consultations_used": 2, "stage_rounds_used": { "edit": 4 }
        });
        let restored = b"pub fn changed() -> bool { true }\n";
        let best = json!({
            "checkpoint": {
                "id": "paused-checkpoint", "run_id": "parent-run",
                "manifest": { "repository": { "source_sha": head }, "process_state": process_state },
                "artifacts": [{ "path": "src/lib.rs", "content_base64": base64::engine::general_purpose::STANDARD.encode(restored), "is_deleted": false }]
            },
            "rank": 0, "continuation": true
        });
        let (platform, _) = mock_platform_answering_best_with_budget(json!({}), best, false).await;
        let (model, hits, requests) = mock_model_recording(vec!["edit stage resumed".into()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &model);
        worker.config.platform_url = platform;
        worker.config.allowed_commands.push("git".into());
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());

        worker.restore_best_checkpoint().await.unwrap();
        assert!(worker.checkpoint_continuation);
        assert_eq!(fs::read(workspace.join("src/lib.rs")).unwrap(), restored);
        let process = process_of(vec![
            stage_of("locate", Platform, &[]),
            stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]),
            stage_of("plan", Model, &["plan"]), stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[]),
        ]);
        let resume_state = worker.resume_state.take().unwrap();
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        host.process_identity = json!({ "id": "t", "version": 1 });
        host.checkpoint_continuation = true;
        host.resume_from(&resume_state);

        let trace = run_stages(&process, &mut host).await.unwrap();

        assert_eq!(trace.ran, ["locate", "write_test", "prove_red", "plan", "edit", "verify"]);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "the completed plan is not requested again");
        assert!(requests.lock().unwrap()[0]["messages"].to_string().contains("keep the prior edit"), "the accepted plan is reconstructed for edit");
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|event| event["event"] == "stage_resumed" && event["stage"] == "plan"), "{seen:?}");
        assert!(seen.iter().any(|event| event["event"] == "stage_resumed" && event["stage"] == "prove_red"), "{seen:?}");
        assert!(seen.iter().any(|event| event["event"] == "model_turn_started" && event["round"] == 5), "the edit stage's round allowance continues from the checkpoint: {seen:?}");
        assert!(host.verified, "verification always runs on the restored workspace");
        assert_eq!(host.worker.advisor_consultations_used, 2);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-027: a process state over 64 KiB is cut -- found paths first, then the checks -- and the cut is an event;
    /// one still over the limit after both is not published at all, and that is an event too.
    #[tokio::test]
    async fn a_process_state_over_the_limit_is_cut_and_each_cut_is_an_event() {
        let mut worker = evidence_worker(PathBuf::from("unused-process-state-test"), "http://127.0.0.1:1");
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        let size = |state: &Value| serde_json::to_vec(state).unwrap().len();

        host.found_paths = (0..3000).map(|n| format!("crates/some/long/path/file_number_{n:05}.rs")).collect();
        let trimmed = host.checkpoint_state().expect("cut to fit");
        assert!(trimmed["found_paths"].as_array().unwrap().is_empty());
        assert!(size(&trimmed) <= super::MAX_PROCESS_STATE_BYTES);
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "process_state_trimmed" && e["dropped"] == json!(["found_paths"])));

        host.declared = Some(vec![super::DeclaredCheck { context: "ci".into(), commands: vec![vec!["x".repeat(4000)]; 30], verdict: "green".into(), logs_tail: String::new() }]);
        let cut_checks = host.checkpoint_state().expect("cut to fit");
        assert!(cut_checks["declared_checks"].as_array().unwrap().is_empty(), "the checks go when the paths did not make it fit");
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "process_state_trimmed" && e["dropped"] == json!(["found_paths", "declared_checks"])));

        host.declared = None;
        host.found_paths.clear();
        host.completed_stages = vec!["plan".into()];
        host.accepted_plan = Some(json!((0..2000).map(|n| json!({ "file": "src/lib.rs", "symbol": format!("symbol_{n}"), "change": "y".repeat(60) })).collect::<Vec<_>>()));
        assert!(host.checkpoint_state().is_none(), "a state still over the limit after the cuts is not published");
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "process_state_dropped" && e["bytes"].as_u64().unwrap() > super::MAX_PROCESS_STATE_BYTES as u64));
    }

    /// REQ-ACI-027 (task 3.3): the platform's answer on a continuation carries the parent's process state; the worker keeps
    /// it for the stages, and an ordinary restore keeps nothing of the kind.
    #[tokio::test]
    async fn a_continuation_keeps_the_process_state_of_the_parents_checkpoint_and_a_restore_does_not() {
        let workspace = cargo_fixture("resume-state", FIXTURE_LIB);
        let head = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap().stdout).unwrap().trim().to_owned();
        let state = json!({ "schema": 1, "process": { "id": "t", "version": 1 }, "completed_stages": ["write_test"], "stage_outputs": {}, "declared_checks": [], "found_paths": [], "advisor_consultations_used": 0 });
        for (continuation, expected) in [(true, Some(state.clone())), (false, None)] {
            let answer = json!({ "checkpoint": {
                "id": "parent", "run_id": "parent-run", "manifest": { "repository": { "source_sha": head }, "verification": { "rank": 0, "tiers": 3 }, "process_state": state },
                "artifacts": [] }, "rank": 0, "continuation": continuation });
            let (platform, _) = mock_platform_answering_best(json!({}), answer).await;
            let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
            worker.config.platform_url = platform;
            worker.config.allowed_commands = vec!["git".into()];
            worker.mcp = super::McpBridge::new(&worker.config).unwrap();

            worker.restore_best_checkpoint().await.unwrap();

            assert_eq!(worker.resume_state, expected, "continuation {continuation}");
        }
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-027 (task 3.3): a continuation after a limit on `edit` does not run `write_test`, `prove_red` or `plan` again,
    /// starts `edit` with the test name and the accepted plan in its first message, and still runs `verify`. The model is
    /// asked once, for the edit.
    #[tokio::test]
    async fn a_continuation_skips_the_finished_model_stages_and_still_verifies() {
        use agent_controller_core::ProcessStageKind::{Model, Platform};
        use agent_controller_core::stages::run_stages;
        let workspace = cargo_fixture("continuation", &FIXTURE_LIB.replace("    // evidence tests go here", EVIDENCE_TEST).replace("41", "42"));
        let (platform, _) = mock_platform_answering(json!({})).await;
        let (url, hits, requests) = mock_model_recording(vec!["the edit is already in the tree".to_owned()]).await;
        let mut worker = evidence_worker(workspace.clone(), &url);
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let process = process_of(vec![
            stage_of("locate", Platform, &[]),
            stage_of("write_test", Model, &["write_test"]),
            stage_of("prove_red", Platform, &[]),
            stage_of("plan", Model, &["plan"]),
            stage_of("edit", Model, &["edit"]),
            stage_of("verify", Platform, &[]),
        ]);
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        host.process_identity = json!({ "id": "t", "version": 1 });
        host.resume_from(&json!({
            "schema": 1, "process": { "id": "t", "version": 1 }, "completed_stages": ["write_test", "prove_red", "plan"],
            "stage_outputs": {
                "write_test": { "evidence": { "package": "fixture", "name": "answer_is_forty_two" }, "test_written": true },
                "prove_red": { "red_seen": true },
                "plan": { "accepted_plan": [{ "file": "src/lib.rs", "symbol": "answer", "change": "return 42" }] }
            },
            "declared_checks": [], "found_paths": [], "advisor_consultations_used": 0
        }));

        let trace = run_stages(&process, &mut host).await.unwrap();

        assert_eq!(trace.ran, ["locate", "write_test", "prove_red", "plan", "edit", "verify"]);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "the model is asked for the edit only");
        let first = requests.lock().unwrap()[0]["messages"].to_string();
        assert!(first.contains("answer_is_forty_two") && first.contains("return 42"), "{first}");
        assert!(host.verified, "verify ran and passed");
        let seen = events.lock().unwrap().clone();
        let resumed: Vec<&str> = seen.iter().filter(|e| e["event"] == "stage_resumed").filter_map(|e| e["stage"].as_str()).collect();
        assert_eq!(resumed, ["write_test", "prove_red", "plan"], "{seen:?}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-027 (task 3.3): a state of another process or schema is not applied, and says why; `prove_red` is not
    /// skipped unless its red was seen.
    #[test]
    fn a_state_of_another_process_is_not_applied_and_prove_red_is_skipped_only_after_its_red() {
        let mut worker = evidence_worker(PathBuf::from("unused-resume-test"), "http://127.0.0.1:1");
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        host.process_identity = json!({ "id": "t", "version": 1 });
        host.resume_from(&json!({ "schema": 1, "process": { "id": "other", "version": 1 }, "completed_stages": ["write_test"], "stage_outputs": {} }));
        assert!(host.resumed_stages.is_empty() && !host.skips("write_test"));
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "process_state_ignored"));

        host.resume_from(&json!({ "schema": 1, "process": { "id": "t", "version": 1 }, "completed_stages": ["prove_red"], "stage_outputs": { "prove_red": { "red_seen": false } } }));
        assert!(!host.skips("prove_red"), "no red was seen, so the stage runs");
        host.red_seen = true;
        assert!(host.skips("prove_red"));
        assert!(!host.skips("verify") && !host.skips("locate"), "verify and locate always run");
    }

    /// REQ-ACI-014: a check's rung is how many of its tiers passed, the highest ever reached is kept, and
    /// every checkpoint carries it -- the verification checkpoint included, which is the state a failed
    /// check judged.
    #[tokio::test]
    async fn a_checkpoint_carries_the_highest_rung_the_workspace_has_passed() {
        let workspace = cargo_fixture("rank", FIXTURE_LIB);
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let ok = || vec!["sh".to_owned(), "-c".to_owned(), "exit 0".to_owned()];
        let bad = || vec!["sh".to_owned(), "-c".to_owned(), "exit 1".to_owned()];
        // build passes, tests fail: rung 1 of 3 tiers (build, tests, full check).
        let mut worker = worker_with_check_stages(workspace.clone(), vec![ok(), bad()], ok());
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker.config.allowed_commands = vec!["sh".into(), "git".into()];
        assert_eq!(worker.run_check(&[]).await.unwrap().0, 1);
        assert_eq!(worker.check_rank.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A later attempt that breaks the build does not lower what the workspace reached.
        worker.config.proof_stages = vec![bad(), ok()];
        assert_eq!(worker.run_check(&[]).await.unwrap().0, 1);
        assert_eq!(worker.check_rank.load(std::sync::atomic::Ordering::SeqCst), 1, "a worse check never lowers the rung");
        worker.config.proof_stages = vec![ok(), ok()];
        assert_eq!(worker.run_check(&[]).await.unwrap().0, 0);
        assert_eq!(worker.check_rank.load(std::sync::atomic::Ordering::SeqCst), 3);

        worker.checkpoint_workspace("verification").await.unwrap();
        let calls = calls.lock().unwrap().clone();
        let created = calls.iter().find(|call| call["name"] == "create_checkpoint" || call["name"] == "mcp__create_checkpoint").unwrap_or_else(|| panic!("{calls:?}"));
        assert_eq!(created["arguments"]["manifest"]["verification"], json!({ "rank": 3, "tiers": 3 }));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-014: an attempt begins from the checkpoint the platform names as the best of its chain --
    /// files written, files deleted, the rung inherited -- and not from it when it was taken on another
    /// base commit or names a path outside the workspace.
    #[tokio::test]
    async fn an_attempt_begins_from_the_best_checkpoint_of_its_chain() {
        let workspace = cargo_fixture("restore", FIXTURE_LIB);
        let head = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap().stdout).unwrap().trim().to_owned();
        use base64::Engine;
        let encoded = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        let checkpoint = |source_sha: &str, path: &str| json!({ "checkpoint": {
            "id": "best", "run_id": "attempt-1", "manifest": { "repository": { "source_sha": source_sha }, "verification": { "rank": 2, "tiers": 3 } },
            "artifacts": [
                { "path": "src/lib.rs", "is_deleted": false, "content_base64": encoded("pub fn answer() -> u32 {\n    42\n}\n") },
                { "path": path, "is_deleted": false, "content_base64": encoded("new file") },
                { "path": ".gitignore", "is_deleted": true, "content_base64": null },
            ] }, "rank": 2 });
        let restore = |answer: serde_json::Value| {
            let workspace = workspace.clone();
            async move {
                let (platform, _) = mock_platform_answering_best(json!({}), answer).await;
                let mut worker = worker_with_check_stages(workspace, Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
                worker.config.platform_url = platform;
                worker.config.allowed_commands = vec!["git".into()];
                worker.mcp = super::McpBridge::new(&worker.config).unwrap();
                let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                worker.sink = Some(events.clone());
                let outcome = worker.restore_best_checkpoint().await;
                let rank = worker.check_rank.load(std::sync::atomic::Ordering::SeqCst);
                let seen = events.lock().unwrap().clone();
                (outcome, rank, seen)
            }
        };

        // Taken on another base: not applied, said so.
        let (outcome, rank, seen) = restore(checkpoint(&"0".repeat(40), "notes/new.txt")).await;
        outcome.unwrap();
        assert_eq!(rank, 0);
        assert!(seen.iter().any(|e| e["event"] == "checkpoint_not_restored"), "{seen:?}");
        assert!(fs::read_to_string(workspace.join("src/lib.rs")).unwrap().contains("41"), "the base tree is untouched");

        // A path that leaves the workspace is refused outright.
        let (outcome, _, _) = restore(checkpoint(&head, "../escape.txt")).await;
        assert!(outcome.is_err() && !workspace.parent().unwrap().join("escape.txt").exists());

        // The checkpoint of the best attempt is applied and its rung inherited.
        let (outcome, rank, seen) = restore(checkpoint(&head, "notes/new.txt")).await;
        outcome.unwrap();
        assert_eq!(rank, 2);
        assert!(fs::read_to_string(workspace.join("src/lib.rs")).unwrap().contains("42"));
        assert_eq!(fs::read_to_string(workspace.join("notes/new.txt")).unwrap(), "new file");
        assert!(!workspace.join(".gitignore").exists(), "a deleted file stays deleted");
        assert!(seen.iter().any(|e| e["event"] == "checkpoint_restored" && e["from_run_id"] == "attempt-1" && e["rank"] == 2), "{seen:?}");

        // No checkpoint beating the base: nothing applied.
        let (outcome, rank, _) = restore(json!({ "checkpoint": null, "rank": 0 })).await;
        outcome.unwrap();
        assert_eq!(rank, 0);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-018: the worker walks the process the controller resolved, not a copy of its own. A
    /// document that adds a stage the release never heard of runs it (visibly skipped here: no skill of
    /// its own), and one that cannot be read stops the worker at start.
    #[tokio::test]
    async fn the_worker_walks_the_process_it_is_given() {
        use super::parse_process;
        use agent_controller_core::{stages::run_stages, ProcessDefinition, ProcessStage, ProcessStageKind::{Model, Platform}};
        assert_eq!(parse_process("").unwrap(), None, "no variable, the built-in default");
        assert!(parse_process("not json").is_err());
        assert!(parse_process(r#"{"id":"empty","version":1,"stages":[]}"#).is_err(), "a process with no stage is refused");
        let given = ProcessDefinition { id: "weak-model-cycle".into(), version: 2, stages: vec![
            ProcessStage { name: "second-look".into(), kind: Model, skills: vec!["review".into()], tools: Vec::new(), variants: Default::default(), notes: Default::default() },
            ProcessStage { name: "verify".into(), kind: Platform, skills: Vec::new(), tools: Vec::new(), variants: Default::default(), notes: Default::default() },
        ] };
        let text = serde_json::to_string(&given).unwrap();
        let parsed = parse_process(&text).unwrap().expect("a given process is used");
        assert_eq!(parsed, given);

        let workspace = unique_workspace("given-process");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        worker.config.process = Some(parsed);
        let process = worker.process();
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        let trace = run_stages(&process, &mut host).await.unwrap();
        assert_eq!(trace.ran, ["second-look", "verify"], "the stages of the given document, in its order, not the built-in seven");
        assert_ne!(process, ProcessDefinition::built_in_default());
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A `model` stage none of whose skill variants the worker can run yet is skipped
    /// visibly and never reaches the model (the test worker's model URL is unreachable,
    /// so a call would fail the run).
    #[tokio::test]
    async fn a_model_stage_without_a_runnable_skill_is_skipped_visibly() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::Model};
        let workspace = unique_workspace("stage-skip");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        let trace = run_stages(&process_of(vec![stage_of("second-look", Model, &["review"])]), &mut host).await.unwrap();
        assert_eq!(trace.ran, ["second-look"]);
        assert!(!host.changed && host.messages.is_empty());
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|event| event["event"] == "stage_skipped" && event["stage"] == "second-look"), "{seen:?}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// libtest's own summary lines decide red and green; a filter that matches nothing is neither.
    #[test]
    fn the_evidence_verdict_counts_only_tests_that_ran() {
        use agent_controller_core::evidence::{evidence_verdict, libtest_tally, EvidenceVerdict, TestTally};
        let nothing_matched = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s\n";
        assert_eq!(libtest_tally(nothing_matched), Some(TestTally { passed: 0, failed: 0 }));
        assert_eq!(evidence_verdict(0, nothing_matched), EvidenceVerdict::NoTests);
        let two_binaries = "test result: ok. 1 passed; 0 failed; 0 ignored\n...\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out\n";
        assert_eq!(evidence_verdict(0, two_binaries), EvidenceVerdict::Green(TestTally { passed: 1, failed: 0 }));
        let failing = "test tests::x ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out\n";
        assert_eq!(evidence_verdict(101, failing), EvidenceVerdict::Red(TestTally { passed: 0, failed: 1 }));
        assert_eq!(evidence_verdict(101, "error[E0425]: cannot find function `ghost`\nerror: could not compile `fixture`"), EvidenceVerdict::CompileError);
        assert_eq!(evidence_verdict(1, "segmentation fault"), EvidenceVerdict::Unproven);
        assert_eq!(evidence_verdict(0, "all good, trust me"), EvidenceVerdict::Unproven);
    }

    /// Only a plain name and an explicit, reasoned `test: null` are read; everything else names nothing.
    #[test]
    fn the_write_test_reply_names_a_test_only_explicitly() {
        use super::{parse_evidence_naming, EvidenceNaming, EvidenceTest};
        assert_eq!(
            parse_evidence_naming("Done.\n{\"test\": {\"package\": \"metadata\", \"name\": \"tests::answer_carries_run_model\"}}"),
            EvidenceNaming::Named(EvidenceTest { package: "metadata".into(), name: "tests::answer_carries_run_model".into() })
        );
        assert_eq!(parse_evidence_naming(r#"{"test": null, "reason": "the task is a page layout"}"#), EvidenceNaming::NotATest("the task is a page layout".into()));
        for nothing in ["", "I wrote the test.", r#"{"test": null}"#, r#"{"test": null, "reason": "  "}"#, r#"{"test": {"package": "x"}}"#,
            r#"{"test": {"package": "x", "name": "--exact"}}"#, r#"{"test": {"package": "x", "name": "a b"}}"#, r#"{"tests": []}"#] {
            assert_eq!(parse_evidence_naming(nothing), EvidenceNaming::Missing, "{nothing:?}");
        }
    }

    const FIXTURE_LIB: &str = "pub fn answer() -> u32 {\n    41\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn answer_is_positive() {\n        assert!(answer() > 0);\n    }\n    // evidence tests go here\n}\n";
    const EVIDENCE_TEST: &str = "    #[test]\n    fn answer_is_forty_two() {\n        assert_eq!(answer(), 42);\n    }";

    /// A real Cargo package: the evidence verdict is taken from real `cargo test` output, including
    /// the exit code 0 of a filter that matches no test.
    fn cargo_fixture(label: &str, lib: &str) -> PathBuf {
        let workspace = unique_workspace(label);
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("Cargo.toml"), "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n").unwrap();
        // Each fixture builds into its own target: one shared by parallel tests mixes their builds.
        fs::write(workspace.join(".gitignore"), "/target\n").unwrap();
        fs::write(workspace.join("src/lib.rs"), lib).unwrap();
        // The attempt checkpoints its workspace after every edit, as on a real checkout.
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
        workspace
    }

    /// A platform that accepts every MCP call: the attempt checkpoints after each edit.
    async fn mock_platform() -> String {
        mock_platform_answering(json!({ "id": "checkpoint" })).await.0
    }

    /// A platform whose `prove_task_evidence` answers `declared`; every call is recorded.
    async fn mock_platform_answering(declared: serde_json::Value) -> (String, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        mock_platform_answering_best(declared, json!({ "checkpoint": null, "rank": 0 })).await
    }

    /// [`mock_platform_answering`] whose `get_best_checkpoint` answers `best`.
    async fn mock_platform_answering_best(declared: serde_json::Value, best: serde_json::Value) -> (String, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        mock_platform_answering_best_with_budget(declared, best, false).await
    }

    async fn mock_platform_budget_refusal(best: serde_json::Value) -> (String, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        mock_platform_answering_best_with_budget(json!({}), best, true).await
    }

    async fn mock_platform_answering_best_with_budget(declared: serde_json::Value, best: serde_json::Value, refuse_budget: bool) -> (String, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        use tokio::io::AsyncReadExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut chunk = [0u8; 65536];
                let body = loop {
                    let Ok(read) = socket.read(&mut chunk).await else { break Vec::new() };
                    if read == 0 { break Vec::new() }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length { break request[end + 4..].to_vec() }
                    }
                };
                let path = String::from_utf8_lossy(&request).lines().next().unwrap_or_default().split(' ').nth(1).unwrap_or_default().to_owned();
                if path.ends_with("/model-requests/admit") {
                    let (status, reply) = if refuse_budget {
                        ("429 Too Many Requests", json!({ "code": "token_budget", "retry_at": "2030-01-01T00:00:00Z" }).to_string())
                    } else {
                        let admission = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or(Value::Null);
                        ("200 OK", json!({ "request_id": "request", "request_key": admission.get("request_key"), "send_to_model": true, "request_state": "reserved", "reserved_tokens": 100, "max_output_tokens": 64 }).to_string())
                    };
                    let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", reply.len(), reply);
                    let _ = socket.write_all(response.as_bytes()).await;
                    continue;
                }
                let request = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
                let content = match request["params"]["name"].as_str() {
                    Some("prove_task_evidence") => declared.clone(),
                    Some("get_best_checkpoint") => best.clone(),
                    _ => json!({ "id": "checkpoint" }),
                };
                recorded.lock().unwrap().push(request["params"].clone());
                let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "structuredContent": content } }).to_string();
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", reply.len(), reply);
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, calls)
    }

    async fn evidence_worker_with_platform(workspace: PathBuf, model_url: &str) -> Worker {
        let mut worker = evidence_worker(workspace, model_url);
        worker.config.platform_url = mock_platform().await;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker
    }

    fn evidence_worker(workspace: PathBuf, model_url: &str) -> Worker {
        let mut worker = worker_with_check_stages(workspace, Vec::new(), vec!["cargo".into(), "test".into(), "-q".into()]);
        worker.config.allowed_commands = vec!["cargo".into(), "git".into()];
        worker.config.evidence_test_command = super::parse_command(super::DEFAULT_EVIDENCE_TEST_COMMAND).unwrap();
        worker.config.model_url = model_url.to_owned();
        worker.model = OpenAiCompatibleAdapter::new(&worker.config).unwrap();
        worker
    }

    fn edit_call(id: &str, old: &str, new: &str) -> String {
        json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": {
            "name": "workspace__edit_file",
            "arguments": json!({ "path": "src/lib.rs", "old_string": old, "new_string": new }).to_string() } }] }).to_string()
    }

    /// REQ-ACI-015: `prove_red` lets the attempt go on only when the named test ran and failed. A
    /// test that already passes, and a name no test matches (real cargo exits 0), are `test_not_red`.
    #[tokio::test]
    async fn prove_red_accepts_only_a_test_that_ran_and_failed() {
        use super::EvidenceTest;
        use agent_controller_core::{stages::run_stages, ProcessStageKind::Platform};
        let workspace = cargo_fixture("prove-red", &FIXTURE_LIB.replace("    // evidence tests go here", EVIDENCE_TEST));
        let prove_red = process_of(vec![stage_of("prove_red", Platform, &[])]);
        for (name, expected) in [("answer_is_forty_two", None), ("answer_is_positive", Some("green")), ("no_such_test", Some("no_tests"))] {
            let mut worker = evidence_worker(workspace.clone(), "http://127.0.0.1:9");
            let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
            host.evidence = Some(EvidenceTest { package: "fixture".into(), name: name.into() });
            let outcome = run_stages(&prove_red, &mut host).await;
            match expected {
                None => {
                    outcome.unwrap();
                    assert!(host.red_seen, "{name}");
                }
                Some(verdict) => {
                    let agent_controller_core::stages::StageRunError::Host(error) = outcome.unwrap_err() else { panic!("{name}: a host error was expected") };
                    let failure = attempt_failure_of(&error).expect("the attempt's own failure");
                    assert_eq!((failure.class, failure.data["verdict"].as_str()), ("test_not_red", Some(verdict)), "{name}: {}", failure.data);
                    assert!(!host.red_seen, "{name}");
                }
            }
        }
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The trap of task 3.5: a green check after a diff is not a success. The attempt writes the
    /// evidence test, sees it red, and then "fixes" the task with a comment: the test is still red.
    #[tokio::test]
    async fn a_comment_instead_of_the_change_is_not_a_success() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("comment-not-fix", FIXTURE_LIB);
        let (url, _) = mock_model(vec![
            edit_call("t1", "    // evidence tests go here", EVIDENCE_TEST),
            r#"{"test": {"package": "fixture", "name": "answer_is_forty_two"}}"#.to_owned(),
            edit_call("e1", "pub fn answer() -> u32 {", "// The answer is 42.\npub fn answer() -> u32 {"),
            "Done.".to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]), stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        assert!(host.red_seen && !host.verified);
        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!(failure.class, "test_failed", "{}", failure.data);
        assert_eq!(failure.data["evidence_test"]["verdict"], "red", "{}", failure.data);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// Red before, green after, and the full check green: the one way an attempt is verified.
    #[tokio::test]
    async fn a_test_red_before_and_green_after_the_edit_verifies_the_attempt() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("red-then-green", FIXTURE_LIB);
        let (url, hits) = mock_model(vec![
            edit_call("t1", "    // evidence tests go here", EVIDENCE_TEST),
            r#"{"test": {"package": "fixture", "name": "answer_is_forty_two"}}"#.to_owned(),
            edit_call("e1", "    41\n", "    42\n"),
            "Done.".to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]), stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert!(host.red_seen && host.verified && host.changed);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 4);
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e["event"] == "evidence_test_named" && e["name"] == "answer_is_forty_two"), "{seen:?}");
        assert!(seen.iter().any(|e| e["event"] == "evidence_red" && e["failed"] == 1), "{seen:?}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// Without `prove_red` in the process, the same real fix with a green check is refused: success
    /// is red before and green after, never a diff plus a green check (REQ-ACI-015).
    #[tokio::test]
    async fn a_diff_with_a_green_check_but_no_red_is_not_verified() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("no-red", FIXTURE_LIB);
        let (url, _) = mock_model(vec![edit_call("e1", "    41\n", "    42\n"), "Done.".to_owned()]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        assert!(host.changed && !host.verified);
        assert_eq!(attempt_failure_of(&error).map(|failure| failure.class), Some("test_not_red"));
        fs::remove_dir_all(workspace).unwrap();
    }

    fn declared(verdict: &str) -> serde_json::Value {
        json!({ "sha": "b".repeat(40), "checks": [{ "check_context": "acceptance/k/ci/demo/answer", "verdict": verdict, "tests_run": 1,
            "commands": [["cargo", "test", "-p", "fixture", "answer_is_forty_two"]], "logs_tail": "test result: ..." }] })
    }

    fn full_process() -> agent_controller_core::ProcessDefinition {
        use agent_controller_core::ProcessStageKind::{Model, Platform};
        process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]), stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])])
    }

    /// ACI28 path B: a task that declares its check never writes its own test. The check the
    /// platform saw red on the base is what the sandbox runs after the edit.
    #[tokio::test]
    async fn a_declared_check_red_on_the_base_is_the_test_the_edit_must_turn_green() {
        use agent_controller_core::stages::run_stages;
        let workspace = cargo_fixture("declared-red", &FIXTURE_LIB.replace("    // evidence tests go here", EVIDENCE_TEST));
        let (url, hits) = mock_model(vec![edit_call("e1", "    41\n", "    42\n"), "Done.".to_owned()]).await;
        let mut worker = evidence_worker(workspace.clone(), &url);
        let (platform, calls) = mock_platform_answering(declared("red")).await;
        worker.config.platform_url = platform;
        worker.config.validation_image = Some("validation:latest".into());
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());

        run_stages(&full_process(), &mut host).await.unwrap();

        assert!(host.red_seen && host.verified && host.evidence.is_none() && !host.test_written);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2, "the model is asked only by the edit stage");
        let asked: Vec<serde_json::Value> = calls.lock().unwrap().iter().filter(|call| call["name"] == "prove_task_evidence").cloned().collect();
        assert_eq!(asked.len(), 1, "the platform runs the declared checks once per attempt: {asked:?}");
        assert_eq!((asked[0]["arguments"]["ref"].as_str(), asked[0]["arguments"]["image"].as_str()), (Some("master"), Some("validation:latest")));
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e["event"] == "stage_skipped" && e["stage"] == "write_test"), "{seen:?}");
        assert!(seen.iter().any(|e| e["event"] == "check_finished" && e["command"] == json!(["cargo", "test", "-p", "fixture", "answer_is_forty_two"]) && e["exit_code"] == 0), "{seen:?}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-022: every declared check green on the base is a legitimate no-op, reported to the
    /// platform before a single model call.
    #[tokio::test]
    async fn declared_checks_green_on_the_base_end_the_attempt_as_a_no_op_without_the_model() {
        use agent_controller_core::stages::run_stages;
        let workspace = cargo_fixture("declared-green", FIXTURE_LIB);
        let (url, hits) = mock_model(vec!["the model must not be asked".to_owned()]).await;
        let mut worker = evidence_worker(workspace.clone(), &url);
        let (platform, calls) = mock_platform_answering(declared("green")).await;
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());

        let trace = run_stages(&full_process(), &mut host).await.unwrap();

        assert!(trace.finished_early && !host.verified);
        assert_eq!(trace.ran, ["write_test", "prove_red"]);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        let reported: Vec<serde_json::Value> = calls.lock().unwrap().iter().filter(|call| call["name"] == "transition_agent_run").cloned().collect();
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert_eq!((reported[0]["arguments"]["status"].as_str(), reported[0]["arguments"]["outcome"].as_str()), (Some("completed"), Some("verified_noop")));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// ACI28: a declared check that proves nothing on the base, or one the base cannot run, stops
    /// the chain for clarification -- the attempt never falls back to a test of its own.
    #[tokio::test]
    async fn a_declared_check_that_proves_nothing_is_evidence_invalid_and_asks_for_clarification() {
        use agent_controller_core::stages::run_stages;
        for answer in [declared("no_tests"), declared("compile_error"), json!({ "sha": "b".repeat(40), "checks": [], "invalid": "scenario \"Answer\" declares check ci/demo/answer, which resolves to no single repository task (MissingTask)" })] {
            let workspace = cargo_fixture("declared-invalid", FIXTURE_LIB);
            let (url, hits) = mock_model(vec!["the model must not be asked".to_owned()]).await;
            let mut worker = evidence_worker(workspace.clone(), &url);
            worker.config.platform_url = mock_platform_answering(answer.clone()).await.0;
            worker.mcp = super::McpBridge::new(&worker.config).unwrap();
            let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());

            let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&full_process(), &mut host).await.unwrap_err() else { panic!("a host error was expected") };

            assert_eq!(attempt_failure_of(&error).map(|failure| failure.class), Some("evidence_invalid"), "{answer}");
            assert_eq!(terminal_failure_report(&error, "run", None).map(|(status, _, outcome)| (status, outcome)), Some(("failed", "needs_clarification")), "{answer}");
            assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "{answer}");
            fs::remove_dir_all(workspace).unwrap();
        }
    }

    /// The `write_test` stage's answer decides its class: a reasoned `test: null` is `unclear_task`,
    /// a reply that names nothing is `test_not_red` -- never a quiet step into the edit stage.
    #[tokio::test]
    async fn a_write_test_stage_that_names_no_test_ends_the_attempt() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        for (reply, class) in [(r#"{"test": null, "reason": "the proof is a page a person looks at"}"#, "unclear_task"), ("I think it works.", "test_not_red")] {
            let workspace = cargo_fixture("names-nothing", FIXTURE_LIB);
            let (url, hits) = mock_model(vec![reply.to_owned(), "the edit stage must not ask for this".to_owned()]).await;
            let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
            let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
            let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]), stage_of("edit", Model, &["edit"])]);

            let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

            assert_eq!(attempt_failure_of(&error).map(|failure| failure.class), Some(class), "{reply}");
            let outcome = terminal_failure_report(&error, "run", None).map(|(_, _, outcome)| outcome);
            assert_eq!(outcome, Some(if class == "unclear_task" { "needs_clarification" } else { "failed" }), "{reply}: only a reasoned `test: null` asks a person; an empty answer is a plain failure");
            assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "{reply}: the edit stage must not run");
            fs::remove_dir_all(workspace).unwrap();
        }
    }

    /// Reads one HTTP request (head and body) from a mock's socket.
    async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
        use tokio::io::AsyncReadExt;
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(read) = socket.read(&mut chunk).await {
            if read == 0 { break }
            request.extend_from_slice(&chunk[..read]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&request[..end]).to_string();
                let length = head.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                if request.len() >= end + 4 + length { return (head, request[end + 4..].to_vec()) }
            }
        }
        (String::new(), Vec::new())
    }

    /// Task 5.1: the milestones of an attempt reach the platform under the run's own grant; the noise of a run
    /// (every turn, every tool call) does not; long strings are clipped; and an unreachable platform costs the
    /// page its stages and nothing else.
    #[tokio::test]
    async fn the_milestones_of_an_attempt_are_sent_to_the_platform_and_nothing_else() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String, serde_json::Value)>::new()));
        let kept = received.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (head, body) = read_request(&mut socket).await;
                let path = head.lines().next().unwrap_or_default().split(' ').nth(1).unwrap_or_default().to_owned();
                let token = head.lines().find_map(|l| l.to_lowercase().starts_with("authorization:").then(|| l["authorization:".len()..].trim().to_owned())).unwrap_or_default();
                kept.lock().unwrap().push((path, token, serde_json::from_slice(&body).unwrap_or_default()));
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: 15\r\n\r\n{\"recorded\":true}").await;
            }
        });
        let workspace = unique_workspace("relay");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_workspace(workspace.clone());
        worker.config.platform_url = url;
        worker.config.platform_token = "RUN-GRANT".into();
        worker.start_event_relay();

        worker.emit(super::HarnessEvent::ModelTurnStarted { round: 1 });
        worker.emit(super::HarnessEvent::ToolStarted { name: "workspace__read_file".into(), call_id: "c1".into(), detail: None });
        worker.emit(super::HarnessEvent::PlanAccepted { places: 3 });
        worker.emit(super::HarnessEvent::CheckFinished { command: vec!["cargo".into(), "test".into()], exit_code: 101, output: "e".repeat(5_000) });
        worker.emit(super::HarnessEvent::AdvisorRefused { purpose: "plan".into(), reason: "the limit is spent".into() });
        worker.flush_events().await;
        worker.emit(super::HarnessEvent::NoOp { reason: "after the flush".into() });

        let got = received.lock().unwrap().clone();
        let names: Vec<&str> = got.iter().map(|(_, _, body)| body["event"].as_str().unwrap()).collect();
        assert_eq!(names, ["plan_accepted", "check_finished", "advisor_refused"], "milestones only, in order, none after the flush: {got:?}");
        use base64::Engine as _;
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("git:RUN-GRANT"));
        assert!(got.iter().all(|(path, token, _)| path == "/repos/repo/agent-runs/run/events" && *token == basic), "{got:?}");
        assert_eq!(got[0].2["data"], json!({ "places": 3 }), "the event name is not repeated inside the data");
        assert!(got[1].2["data"]["output"].as_str().unwrap().chars().count() <= 601, "long output is clipped");
        assert_eq!(got[1].2["data"]["exit_code"], 101);

        // An unreachable platform: nothing fails, nothing hangs.
        let mut lost = worker_with_workspace(workspace.clone());
        lost.config.platform_url = "http://127.0.0.1:1".into();
        lost.start_event_relay();
        lost.emit(super::HarnessEvent::PlanAccepted { places: 1 });
        let started = std::time::Instant::now();
        lost.flush_events().await;
        assert!(started.elapsed() < std::time::Duration::from_secs(14), "flush is bounded");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A mock model endpoint that answers every request with `status` (and `extra` headers) and a short body.
    async fn mock_model_status(status: &'static str, extra: &'static str) -> String {
        mock_model_answer(status, extra, r#"{"error":{"message":"nope"}}"#.to_owned()).await
    }

    async fn mock_model_answer(status: &'static str, extra: &'static str, body: String) -> String {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = read_request(&mut socket).await;
                let _ = socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Connection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        url
    }

    /// A daily limit says when it resets in `X-RateLimit-Reset`, not in `Retry-After`: the attempt reports the wait
    /// until that moment, whichever unit the provider uses, and the later of the two answers wins.
    #[test]
    fn the_wait_is_read_from_retry_after_and_from_the_reset_time_of_the_limit() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_000_000);
        let headers = |pairs: &[(&str, &str)]| { let mut map = reqwest::header::HeaderMap::new(); for (name, value) in pairs { map.insert(reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(), reqwest::header::HeaderValue::from_str(value).unwrap()); } map };
        assert_eq!(super::seconds_until_reset(&headers(&[]), now), None, "an answer that says nothing says nothing");
        assert_eq!(super::seconds_until_reset(&headers(&[("retry-after", "120")]), now), Some(120));
        assert_eq!(super::seconds_until_reset(&headers(&[("x-ratelimit-reset", "1790086400000")]), now), Some(86_400), "epoch milliseconds");
        assert_eq!(super::seconds_until_reset(&headers(&[("x-ratelimit-reset", "1790003600")]), now), Some(3_600), "epoch seconds");
        assert_eq!(super::seconds_until_reset(&headers(&[("x-ratelimit-reset", "45")]), now), Some(45), "seconds left");
        assert_eq!(super::seconds_until_reset(&headers(&[("retry-after", "30"), ("x-ratelimit-reset", "1790086400000")]), now), Some(86_400), "the later answer wins");
        assert_eq!(super::seconds_until_reset(&headers(&[("x-ratelimit-reset", "1789999000000")]), now), Some(1), "a reset moment already past is not a wait for ever");
        assert_eq!(super::seconds_until_reset(&headers(&[("retry-after", "soon")]), now), None, "what cannot be read is not guessed");
    }

    /// The `body` of a sample answer kept in `tests/fixtures`, as the worker reads it off the wire.
    fn sample_body(fixture: &str) -> String {
        serde_json::from_str::<serde_json::Value>(fixture).unwrap()["body"].to_string()
    }

    /// Ninety seconds before the OpenRouter sample's reset (`1790985600000`, 2026-10-03 00:00 UTC).
    fn ninety_seconds_before_the_sample_reset() -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_985_510)
    }

    /// REQ-ACI-026: a provider that puts the reset in the error body. The samples are the files in `tests/fixtures`,
    /// read at compile time: OpenRouter's is a copy of the stand's answer, Google's is the documented format and is
    /// marked as not taken live in the file itself.
    #[test]
    fn the_reset_time_in_the_error_body_is_read_from_the_provider_fields() {
        use super::LimitSource::{ProviderBody, Unknown};
        let headers = reqwest::header::HeaderMap::new();
        let now = ninety_seconds_before_the_sample_reset();
        let openrouter = sample_body(include_str!("../tests/fixtures/provider-limit-openrouter.json"));
        assert_eq!(super::reset_wait(429, &headers, &openrouter, now), (Some(90), ProviderBody), "OpenRouter names the reset in the body");
        let google = sample_body(include_str!("../tests/fixtures/provider-limit-google.json"));
        assert_eq!(super::reset_wait(429, &headers, &google, now), (Some(37), ProviderBody), "Google's RetryInfo, first element of the array");
        let object_form = r#"{"error":{"details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1.5s"}]}}"#;
        assert_eq!(super::reset_wait(429, &headers, object_form, now), (Some(2), ProviderBody), "a fractional delay rounds up, the object form answers too");
        assert_eq!(super::reset_wait(429, &headers, r#"{"error":{"message":"try again in 7.66s"}}"#, now), (None, Unknown), "free text is not read");
        assert_eq!(super::reset_wait(400, &headers, &openrouter, now), (None, Unknown), "a 400 is the worker's request, its body is not read for a reset");
        let far = r#"{"error":{"metadata":{"headers":{"X-RateLimit-Reset":"1791600000000000"}}}}"#;
        assert_eq!(super::reset_wait(429, &headers, far, now), (None, Unknown), "a reset more than seven days away is a format error");
    }

    /// REQ-ACI-026: of the header and the body, the later reset wins and says where it came from.
    #[test]
    fn the_later_of_the_header_and_the_body_wins_and_names_its_source() {
        use super::LimitSource::{ProviderBody, ProviderHeader};
        let now = ninety_seconds_before_the_sample_reset();
        let body = sample_body(include_str!("../tests/fixtures/provider-limit-openrouter.json"));
        let with_retry_after = |seconds: &str| {
            let mut map = reqwest::header::HeaderMap::new();
            map.insert(reqwest::header::RETRY_AFTER, reqwest::header::HeaderValue::from_str(seconds).unwrap());
            map
        };
        assert_eq!(super::reset_wait(429, &with_retry_after("120"), &body, now), (Some(120), ProviderHeader), "a longer Retry-After than the body's reset");
        assert_eq!(super::reset_wait(429, &with_retry_after("30"), &body, now), (Some(90), ProviderBody), "the body's reset is the later one");
    }

    /// REQ-ACI-026 on the wire: the stand's answer from a provider that gives no header. The attempt's failure carries the
    /// reset from the body and `limit_source` `provider_body`. The sample's reset is in the past for the clock of this run,
    /// so the wait it names is the floor of one second; only the source and the presence of a wait are asserted here.
    #[tokio::test]
    async fn a_limit_named_in_the_body_is_the_attempt_failure_with_its_source() {
        let fixture = include_str!("../tests/fixtures/provider-limit-openrouter.json");
        let url = mock_model_answer("429 Too Many Requests", "", sample_body(fixture)).await;
        let adapter = OpenAiCompatibleAdapter {
            client: OpenAiCompatibleAdapter::build_client(false, std::time::Duration::from_secs(5)).unwrap(),
            url: format!("{url}/chat/completions"), api_key: "k".into(), model: "m".into(), tool_call_mode: ModelToolCallMode::Standard,
        };
        let error = adapter.stream_chat(&[json!({"role": "user", "content": "q"})], &[], None).await.unwrap_err();

        let failure = super::provider_unavailable(&error).expect("a 429 is the provider's limit");

        assert_eq!(failure.class, "provider_unavailable");
        assert_eq!(failure.data["limit_source"], "provider_body");
        assert!(failure.data["retry_after_seconds"].as_u64().is_some(), "the reset named in the body is the wait");
    }

    #[test]
    fn deployment_budget_refusal_is_a_resumable_provider_failure() {
        let error = anyhow::Error::new(super::DeploymentBudgetUnavailable {
            retry_at: Some("2030-01-01T00:00:00Z".into()),
        });

        let failure = super::provider_unavailable(&error).expect("budget refusal pauses a coding attempt");

        assert_eq!(failure.class, "provider_unavailable");
        assert_eq!(failure.data["limit_source"], "deployment_budget");
        assert_eq!(failure.data["retry_at"], "2030-01-01T00:00:00Z");
        assert!(failure.data["retry_after_seconds"].as_i64().is_some_and(|seconds| seconds > 0));
    }

    /// Live stand 2026-10-01 (task 8.7): a provider that cannot answer (no credits, a daily limit, a server error)
    /// is the class `provider_unavailable`, reported as a failed attempt so the chain goes on; an error that is the
    /// worker's own request (400, a context that is too long) or the configuration's (401, 403) is not.
    #[tokio::test]
    async fn a_provider_that_cannot_answer_is_its_own_class_and_the_workers_own_errors_are_not() {
        for (status, extra, class, retry_after) in [
            ("402 Payment Required", "", Some("provider_unavailable"), None),
            ("429 Too Many Requests", "Retry-After: 120\r\n", Some("provider_unavailable"), Some(120)),
            ("503 Service Unavailable", "", Some("provider_unavailable"), None),
            ("400 Bad Request", "", None, None),
            ("401 Unauthorized", "", None, None),
            ("403 Forbidden", "", None, None),
        ] {
            let url = mock_model_status(status, extra).await;
            let adapter = OpenAiCompatibleAdapter {
                client: OpenAiCompatibleAdapter::build_client(false, std::time::Duration::from_secs(5)).unwrap(),
                url: format!("{url}/chat/completions"), api_key: "k".into(), model: "m".into(), tool_call_mode: ModelToolCallMode::Standard,
            };
            let error = adapter.stream_chat(&[json!({"role": "user", "content": "q"})], &[], None).await.unwrap_err();

            let failure = super::provider_unavailable(&error);

            assert_eq!(failure.as_ref().map(|f| f.class), class, "{status}: {error:#}");
            if let Some(failure) = failure {
                assert_eq!(failure.data["status"], status[..3].parse::<u16>().unwrap(), "{status}");
                assert_eq!(failure.data["retry_after_seconds"].as_u64(), retry_after, "{status}");
                // The report the worker owes is a failed attempt, the outcome the chain continues from.
                let reported = terminal_failure_report(&anyhow::Error::new(failure), "run", None).unwrap();
                assert_eq!((reported.0, reported.2), ("failed", "failed"), "{status}");
            }
        }
        // What the run returns: a provider error becomes the attempt's failure (through the context the run adds), a
        // class the attempt already has is kept, and the worker's own 400 stays a plain error.
        let rate_limited = anyhow::Error::new(super::ModelHttpError { status: 429, body: "limit".into(), retry_after: None, limit_source: super::LimitSource::Unknown }).context("run the model stage");
        assert_eq!(attempt_failure_of(&super::with_provider_class(rate_limited, None)).map(|f| f.class), Some("provider_unavailable"));
        let own = anyhow::Error::new(AttemptFailure::new("plan_invalid", "plan_invalid: x".into(), json!({})));
        assert_eq!(attempt_failure_of(&super::with_provider_class(own, None)).map(|f| f.class), Some("plan_invalid"));
        let too_long = anyhow::Error::new(super::ModelHttpError { status: 400, body: "too long".into(), retry_after: None, limit_source: super::LimitSource::Unknown });
        assert!(attempt_failure_of(&super::with_provider_class(too_long, None)).is_none());
        // REQ-ACI-025: the repository's limit travels with the provider's failure, for the platform to take the smaller.
        let limited = anyhow::Error::new(super::ModelHttpError { status: 429, body: "limit".into(), retry_after: Some(60), limit_source: super::LimitSource::ProviderHeader });
        let wrapped = super::with_provider_class(limited, Some(36_000));
        let failure = attempt_failure_of(&wrapped).expect("a provider's limit is the attempt's failure");
        assert_eq!(failure.data["repository_wait_limit_seconds"], 36_000);
        // A request that went silent twice is the provider's too.
        let silent = anyhow::Error::new(reqwest::Client::new().get("http://127.0.0.1:1").timeout(std::time::Duration::from_millis(1)).send().await.unwrap_err());
        assert!(super::provider_unavailable(&silent).is_none(), "a refused connection is not a timeout");
    }

    /// A repository names how its own code is checked: the worker reads `.platform/agent.yaml` from the checkout and what
    /// the file names replaces the controller's default; what it does not name stays; a file that names a setting
    /// the worker does not know is refused; and a worker left with no check command stops before the model is asked.
    #[tokio::test]
    async fn a_repository_names_its_own_check_and_its_settings_replace_the_controllers() {
        use super::repo_settings::{RepoAgentSettings, SETTINGS_PATH};
        let named = |text: &str| RepoAgentSettings::parse(text);
        assert_eq!(named("").unwrap(), RepoAgentSettings::default(), "an empty file names nothing");
        assert_eq!(named("# only a comment\n").unwrap(), RepoAgentSettings::default());
        assert!(named("chek_command: pytest\n").unwrap_err().to_string().contains("not a valid settings file"), "a misspelt setting is refused, not ignored");
        assert!(named("allowed_commands: ['', ' ']\n").is_err(), "allowed_commands that names no command is refused");

        let workspace = unique_workspace("repo-settings");
        fs::create_dir_all(workspace.join(".platform")).unwrap();
        let mut worker = worker_with_workspace(workspace.clone());
        worker.config.check_command = vec!["cargo".into(), "test".into()];
        worker.config.allowed_commands = vec!["cargo".into(), "git".into()];
        worker.config.evidence_test_command = vec!["cargo".into(), "test".into(), "-p".into(), "{package}".into()];
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());

        // No file: the controller's values stand.
        assert!(worker.apply_repo_settings().await.unwrap().is_empty());
        assert_eq!(worker.config.check_command, ["cargo", "test"]);

        // A file naming some settings: those replace, the rest stay.
        fs::write(workspace.join(SETTINGS_PATH), "check_command: pytest -q\nallowed_commands: [pytest, git]\nproof_stages:\n  - ruff check .\nvalidation_image: registry/py:3.12\n").unwrap();
        let applied = worker.apply_repo_settings().await.unwrap();
        assert_eq!(applied, ["check_command", "proof_stages", "allowed_commands", "validation_image"]);
        assert_eq!(worker.config.check_command, ["pytest", "-q"]);
        assert_eq!(worker.config.proof_stages, vec![vec!["ruff".to_owned(), "check".into(), ".".into()]]);
        assert_eq!(worker.config.allowed_commands, ["pytest", "git"]);
        assert_eq!(worker.config.validation_image.as_deref(), Some("registry/py:3.12"));
        assert_eq!(worker.config.evidence_test_command, ["cargo", "test", "-p", "{package}"], "a setting the file does not name stays as the controller gave it");
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "repo_settings_applied" && e["fields"].as_array().is_some_and(|f| f.len() == 4)), "{:?}", events.lock().unwrap());

        // A broken file stops the worker with the file's name in the message.
        fs::write(workspace.join(SETTINGS_PATH), "check_command: [unclosed\n").unwrap();
        assert!(worker.apply_repo_settings().await.unwrap_err().to_string().contains(SETTINGS_PATH));

        // No check command from either source: stops, and says where one can be named.
        fs::remove_file(workspace.join(SETTINGS_PATH)).unwrap();
        worker.config.check_command = Vec::new();
        let error = worker.apply_repo_settings().await.unwrap_err().to_string();
        assert!(error.contains("no check command") && error.contains(SETTINGS_PATH) && error.contains("APP_WORKER_CHECK_COMMAND"), "{error}");
        // ...and the repository can be the one that names it.
        fs::write(workspace.join(SETTINGS_PATH), "check_command: go test ./...\nevidence_test_command: go test -run {name} {package}\n").unwrap();
        worker.apply_repo_settings().await.unwrap();
        assert_eq!(worker.config.check_command, ["go", "test", "./..."]);
        assert_eq!(worker.config.evidence_test_command, ["go", "test", "-run", "{name}", "{package}"], "the evidence test command is the repository's too");
        fs::remove_dir_all(workspace).unwrap();
    }

    fn read_call(id: &str) -> String {
        json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": {
            "name": "workspace__read_file", "arguments": json!({ "path": "big.txt" }).to_string() } }] }).to_string()
    }

    /// The history cut keeps what the model works on and pairs every call with an answer: the first prompt and
    /// the newest messages stay whole, only old tool results shrink to a note, and the order is unchanged.
    #[test]
    fn old_tool_results_are_cut_to_a_note_and_the_prompt_and_recent_rounds_stay() {
        let mut messages = vec![json!({"role": "user", "content": "PROMPT".repeat(100)})];
        for n in 0..30 {
            messages.push(json!({"role": "assistant", "content": null, "tool_calls": [{"id": format!("c{n}"), "type": "function", "function": {"name": "workspace__read_file", "arguments": "{}"}}]}));
            messages.push(json!({"role": "tool", "tool_call_id": format!("c{n}"), "content": "x".repeat(20_000)}));
        }
        let before = messages.clone();

        let (cut, freed) = super::fit_tool_history(&mut messages, 100_000);

        let total: usize = messages.iter().map(super::message_chars).sum();
        assert!(total <= 100_000, "{total}");
        assert!(cut > 0 && freed > 0);
        assert_eq!(messages.len(), before.len(), "nothing is dropped, only shrunk");
        assert_eq!(messages[0], before[0], "the prompt stays whole");
        let newest = messages.len() - 8; // the number the doc promises, not the constant under test
        assert_eq!(messages[newest..], before[newest..], "the newest rounds stay whole");
        for (now, was) in messages.iter().zip(&before) {
            assert_eq!((&now["role"], &now["tool_call_id"]), (&was["role"], &was["tool_call_id"]), "order and pairing are kept");
        }
        assert!(messages[2]["content"].as_str().unwrap().starts_with("[tool output removed"), "the oldest result is the first cut");
        // A budget nothing can meet: everything cuttable is cut, and still the newest rounds stay whole.
        let mut squeezed = before.clone();
        super::fit_tool_history(&mut squeezed, 1_000);
        let newest = squeezed.len() - 8;
        assert_eq!(squeezed[newest..], before[newest..], "the newest rounds stay whole even when the budget cannot be met");
        assert!(squeezed[1..newest].iter().filter(|m| m["role"] == "tool").all(|m| m["content"].as_str().unwrap().starts_with("[tool output removed")));
        // Under budget: untouched.
        let mut small = before[..3].to_vec();
        assert_eq!(super::fit_tool_history(&mut small, 1_000_000), (0, 0));
        assert_eq!(small, before[..3]);
    }

    /// Through the real tool loop: a model that keeps reading a big file never sends a request larger than the
    /// budget, and says so as an event, instead of growing until the provider refuses it.
    #[tokio::test]
    async fn the_tool_loop_keeps_every_request_within_the_history_budget() {
        let workspace = unique_workspace("history-budget");
        fs::create_dir_all(&workspace).unwrap();
        // A file of 300 lines of 100 characters: a read shows its first 24 KiB, as a real long file does.
        fs::write(workspace.join("big.txt"), format!("{}\n", "y".repeat(99)).repeat(300)).unwrap();
        let mut replies: Vec<String> = (0..14).map(|n| read_call(&format!("r{n}"))).collect();
        replies.push("done".to_owned());
        let (url, _hits, requests) = mock_model_recording(replies).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.config.history_max_chars = Some(120_000);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role": "user", "content": "task"})], Vec::new());

        let (_, text) = host.tool_loop().await.unwrap();

        assert_eq!(text, "done");
        let sizes: Vec<usize> = requests.lock().unwrap().iter().map(|r| r["messages"].to_string().chars().count()).collect();
        assert_eq!(sizes.len(), 15);
        assert!(sizes.iter().all(|size| *size <= 120_000 + 4_000), "every request stays within the budget (plus JSON framing): {sizes:?}");
        assert!(sizes.iter().any(|size| *size > 60_000), "the history did grow before it was cut: {sizes:?}");
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "tool_history_trimmed"), "{:?}", events.lock().unwrap());
        fs::remove_dir_all(workspace).unwrap();
    }

    /// Live stand 2026-10-01 (task 8.7): the worker's MCP session expired while a slow model answered, and the
    /// report of the attempt's outcome died with `Session not found`. A call that meets that answer starts a new
    /// session (a full handshake) and is repeated once.
    #[tokio::test]
    async fn an_expired_mcp_session_is_renewed_and_the_call_repeated() {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = log.clone();
        tokio::spawn(async move {
            let mut sessions = 0u32;
            while let Ok((mut socket, _)) = listener.accept().await {
                let (head, body) = read_request(&mut socket).await;
                let session = head.lines().find_map(|l| l.to_lowercase().starts_with("mcp-session-id:").then(|| l["mcp-session-id:".len()..].trim().to_owned())).unwrap_or_default();
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let method = request["method"].as_str().unwrap_or_default().to_owned();
                seen.lock().unwrap().push(format!("{method} {session}"));
                let (status, extra, reply) = match method.as_str() {
                    "initialize" => { sessions += 1; ("200 OK", format!("Mcp-Session-Id: s{sessions}\r\n"), json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "protocolVersion": "2025-06-18" } }).to_string()) }
                    "notifications/initialized" => ("202 Accepted", String::new(), String::new()),
                    // The first session is the one that has expired.
                    _ if session == "s1" => ("404 Not Found", String::new(), "Not Found: Session not found".to_owned()),
                    _ => ("200 OK", String::new(), json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "structuredContent": { "ok": true } } }).to_string()),
                };
                let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Connection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let workspace = unique_workspace("mcp-renew");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_workspace(workspace.clone());
        worker.config.platform_url = url;
        let mut bridge = super::McpBridge::new(&worker.config).unwrap();
        bridge.initialize().await.unwrap();

        let result = bridge.call("mcp__get_thing", json!({})).await.expect("the call must survive the expired session");

        assert_eq!(result["structuredContent"]["ok"], true);
        assert_eq!(log.lock().unwrap().clone(), ["initialize ", "notifications/initialized s1", "tools/call s1", "initialize ", "notifications/initialized s2", "tools/call s2"]);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A provider that sends nothing for a while and then answers: with the worker's configured silence limit shorter than the
    /// wait the request is given up as a timeout, with a longer one the answer is read. The limit is the one in the worker's
    /// configuration (the deployment's setting), for the executor's adapter and for the advisor's.
    #[tokio::test]
    async fn the_silence_limit_of_a_model_request_is_the_configured_one() -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = read_request(&mut socket).await;
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"slow answer\"}}]}\n\ndata: [DONE]\n\n";
                    let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let ask = |adapter: OpenAiCompatibleAdapter| async move { adapter.stream_chat_with_output_cap(&[json!({"role": "user", "content": "q"})], &[], None, None).await };
        let mut worker = worker_with_check_stages(unique_workspace("silence-limit"), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        worker.config.model_url = url.clone();

        worker.config.model_request_timeout = std::time::Duration::from_millis(400);
        let short = ask(OpenAiCompatibleAdapter::new(&worker.config)?).await.expect_err("a 400 ms limit gives up a 1.5 s silence");
        assert!(super::is_model_timeout(&short), "{short:?}");
        worker.config.model_request_timeout = std::time::Duration::from_secs(10);
        let long = ask(OpenAiCompatibleAdapter::new(&worker.config)?).await.expect("a 10 s limit waits for the answer");
        assert_eq!(long.text, "slow answer");

        // The advisor's adapter takes its own limit, not the executor's.
        let advisor_short = ask(OpenAiCompatibleAdapter::with(url.clone(), "m".into(), "k".into(), ModelToolCallMode::Standard, false, std::time::Duration::from_millis(400))?).await.expect_err("the advisor's short limit gives up");
        assert!(super::is_model_timeout(&advisor_short));
        let advisor_long = ask(OpenAiCompatibleAdapter::with(url, "m".into(), "k".into(), ModelToolCallMode::Standard, false, std::time::Duration::from_secs(10))?).await.expect("the advisor's long limit waits");
        assert_eq!(advisor_long.text, "slow answer");
        Ok(())
    }

    /// The limit arrives as whole seconds in the Job's environment: absent is the default, anything else than a positive integer stops the worker at start.
    #[test]
    fn the_silence_limit_from_the_environment_is_a_positive_whole_number_of_seconds_or_the_default() {
        let parse = |value: Option<&str>| super::parse_request_timeout("AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS", value.map(str::to_owned));
        assert_eq!(parse(None).unwrap(), std::time::Duration::from_secs(180));
        assert_eq!(parse(Some("  ")).unwrap(), std::time::Duration::from_secs(180));
        assert_eq!(parse(Some("900")).unwrap(), std::time::Duration::from_secs(900));
        for bad in ["0", "-1", "1.5", "ten", "900s"] {
            assert!(parse(Some(bad)).is_err(), "{bad} must stop the worker");
        }
    }

    /// A managed model request that goes silent is not retried: the endpoint may have received and billed
    /// it, so retrying without another durable admission could create a second paid call.
    #[tokio::test]
    async fn a_silent_model_request_is_not_repeated_without_a_new_admission() -> anyhow::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = read_request(&mut socket).await;
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                held.push(socket);
            }
        });
        let adapter = OpenAiCompatibleAdapter {
            client: OpenAiCompatibleAdapter::build_client(false, std::time::Duration::from_millis(300))?,
            url: format!("{url}/chat/completions"), api_key: "k".into(), model: "m".into(), tool_call_mode: ModelToolCallMode::Standard,
        };
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), adapter.stream_chat_with_output_cap(&[json!({"role": "user", "content": "q"})], &[], None, None)).await;
        let outcome = match outcome {
            Ok(result) => result,
            Err(_) => return Err(anyhow!("a silent provider exceeded the bounded read timeout")),
        };
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "a timeout cannot create a second paid call without another admission");
        let error = match outcome {
            Ok(_) => return Err(anyhow!("a silent provider unexpectedly returned a response")),
            Err(error) => error,
        };
        assert!(super::is_model_timeout(&error));
        assert_eq!(super::provider_unavailable(&error).map(|failure| failure.class), Some("provider_unavailable"));
        Ok(())
    }

    /// Live stand 2026-10-01 (task 8.7): the catalog refuses an underscore in a slug, so a process document
    /// names the skill `write-test`. A stage so written must run the `write_test` stage, not be skipped as
    /// "no runnable skill variant" -- otherwise no catalog process could ever write the evidence test.
    #[tokio::test]
    async fn a_catalog_spelled_write_test_skill_runs_the_write_test_stage() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("catalog-spelling", FIXTURE_LIB);
        let (url, hits) = mock_model(vec![r#"{"test": null, "reason": "the proof is a page a person looks at"}"#.to_owned()]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write-test"]), stage_of("prove_red", Platform, &[]), stage_of("edit", Model, &["edit"])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        assert_eq!(attempt_failure_of(&error).map(|failure| failure.class), Some("unclear_task"), "the stage ran and read the model's answer");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(events.lock().unwrap().iter().all(|e| e["event"] != "stage_skipped"), "{:?}", events.lock().unwrap());
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-012: same unambiguity contract as `propose_file_change`'s own
    /// diff mode -- a weak model changes a few lines without reproducing the
    /// rest of a large file.
    #[tokio::test]
    async fn edit_file_replaces_a_unique_occurrence() {
        let workspace = unique_workspace("unique");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("target.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let worker = worker_with_workspace(workspace.clone());

        let result = worker
            .local_tool(
                "workspace__edit_file",
                serde_json::json!({
                    "path": "target.rs",
                    "old_string": "fn b() {}",
                    "new_string": "fn b() { changed(); }"
                }),
            )
            .await
            .unwrap();

        assert_eq!(result, serde_json::json!({ "written": true }));
        assert_eq!(
            fs::read_to_string(workspace.join("target.rs")).unwrap(),
            "fn a() {}\nfn b() { changed(); }\n"
        );
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn edit_file_refuses_an_ambiguous_occurrence_without_changing_the_file() {
        let workspace = unique_workspace("ambiguous");
        fs::create_dir_all(&workspace).unwrap();
        let original = "let x = 1;\nlet x = 1;\n";
        fs::write(workspace.join("target.rs"), original).unwrap();
        let worker = worker_with_workspace(workspace.clone());

        let error = worker
            .local_tool(
                "workspace__edit_file",
                serde_json::json!({
                    "path": "target.rs",
                    "old_string": "let x = 1;",
                    "new_string": "let x = 2;"
                }),
            )
            .await
            .unwrap_err();

        assert!(error.to_string().contains("2 occurrence"), "{error}");
        assert_eq!(fs::read_to_string(workspace.join("target.rs")).unwrap(), original);
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn edit_file_refuses_a_missing_occurrence_without_changing_the_file() {
        let workspace = unique_workspace("missing");
        fs::create_dir_all(&workspace).unwrap();
        let original = "fn a() {}\n";
        fs::write(workspace.join("target.rs"), original).unwrap();
        let worker = worker_with_workspace(workspace.clone());

        let error = worker
            .local_tool(
                "workspace__edit_file",
                serde_json::json!({
                    "path": "target.rs",
                    "old_string": "fn missing() {}",
                    "new_string": "fn present() {}"
                }),
            )
            .await
            .unwrap_err();

        assert!(error.to_string().contains("0 occurrence"), "{error}");
        assert_eq!(fs::read_to_string(workspace.join("target.rs")).unwrap(), original);
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn openai_stream_consumes_each_sse_frame_once() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":7}}\n\n",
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
            mode: WorkerMode::Coding,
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
            model_tool_call_mode: ModelToolCallMode::Standard, model_request_timeout: std::time::Duration::from_secs(180),
            task_prompt: "change a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, process: None, advisor: None,
        };
        let adapter = OpenAiCompatibleAdapter::new(&config).unwrap();
        let turn = adapter.stream_chat(&[], &[], None).await.unwrap();

        assert_eq!(turn.text, "hello world");
        assert_eq!(turn.usage.unwrap().total_tokens, Some(7));
    }

    #[tokio::test]
    async fn openai_stream_accepts_object_valued_tool_arguments() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"submit_proposal\",\"arguments\":{\"slug\":\"sample\",\"title\":\"Sample\"}}}]}}]}\n\n",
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
            mode: WorkerMode::Propose,
            repository_id: "repo".into(), agent_run_id: "run".into(), agent_task_id: "task".into(), repository_change_id: "change".into(),
            platform_url: "https://platform".into(), platform_token: "secret".into(), repository_url: "https://git/repo".into(), base_ref: "master".into(), workspace: PathBuf::from("/tmp/workspace"),
            model_url: format!("http://{address}"), model_id: "compatible-model".into(), model_api_key: "secret".into(), model_tool_call_mode: ModelToolCallMode::Standard, model_request_timeout: std::time::Duration::from_secs(180),
            task_prompt: "write proposal".into(), check_command: Vec::new(), proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None, allowed_commands: Vec::new(), max_command_seconds: 30, tls_insecure: false, skills: None, stage_skillsets: Vec::new(), history_max_chars: None, process: None, advisor: None,
        };
        let turn = OpenAiCompatibleAdapter::new(&config).unwrap().stream_chat(&[], &[], None).await.unwrap();
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].name, "submit_proposal");
        assert_eq!(turn.tool_calls[0].arguments["slug"], "sample");
    }

    #[tokio::test]
    async fn openai_stream_normalizes_ollama_content_tool_call() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"name\\\":\\\"workspace__read_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"README.md\\\"}}\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":14}}\n\n",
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
            mode: WorkerMode::Coding,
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
            model_request_timeout: std::time::Duration::from_secs(180), model_tool_call_mode: ModelToolCallMode::OllamaJsonContent,
            task_prompt: "read a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, process: None, advisor: None,
        };
        let adapter = OpenAiCompatibleAdapter::new(&config).unwrap();
        let turn = adapter.stream_chat(&[], &[], None).await.unwrap();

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

    #[test]
    fn ollama_content_mode_accepts_qwen_function_json_in_markdown_fence() {
        let call = parse_ollama_json_tool_call(
            "```json\n{\"function\":\"mcp__transition_agent_run\",\"arguments\":{\"status\":\"waiting_human\"}}\n```",
        )
        .unwrap()
        .unwrap();
        assert_eq!(call.name, "mcp__transition_agent_run");
        assert_eq!(call.arguments["status"], "waiting_human");
    }

    #[test]
    fn ollama_content_mode_takes_a_fenced_call_out_of_prose_and_ignores_a_stray_brace() {
        let call = parse_ollama_json_tool_call(
            "I will look it up first.\n```json\n{\"name\":\"semantic_search_files\",\"arguments\":{\"query\":\"x\"}}}\n```\nThen I answer.",
        )
        .unwrap()
        .unwrap();
        assert_eq!(call.name, "semantic_search_files");
        assert_eq!(call.arguments["query"], "x");
    }

    /// Live stand 2026-09-25 (7B): the call was written with its last closing brace missing, so it read
    /// as prose and the run ended without a proposal. A call that is the whole answer and is short only
    /// of closing brackets is that call.
    #[test]
    fn ollama_content_mode_completes_a_call_that_is_only_short_of_its_closing_brackets() {
        let call = parse_ollama_json_tool_call(
            "{\"name\": \"mcp__request_proposal_input\", \"arguments\": {\"questions\":[\"Укажите, какой элемент {страницы} отображает модель?\"]}",
        )
        .unwrap()
        .expect("one missing brace is not prose");
        assert_eq!(call.name, "mcp__request_proposal_input");
        assert_eq!(call.arguments["questions"][0], "Укажите, какой элемент {страницы} отображает модель?");
        let two = parse_ollama_json_tool_call("```json\n{\"name\":\"x\",\"arguments\":{\"a\":[1,2]\n```").unwrap().expect("a fenced one as well");
        assert_eq!(two.arguments["a"][1], 2);
    }

    /// The completion is for a whole answer only: an answer that stops inside a string, brackets that
    /// do not pair, and a JSON object inside a sentence stay what they were.
    #[test]
    fn ollama_content_mode_does_not_complete_what_is_not_a_cut_off_call() {
        assert!(parse_ollama_json_tool_call("{\"name\":\"x\",\"arguments\":{\"a\":\"unfinished").unwrap().is_none());
        assert!(parse_ollama_json_tool_call("{\"name\":\"x\",\"arguments\":{\"a\":[1}}").unwrap().is_none());
        assert!(parse_ollama_json_tool_call("Then call {\"name\":\"x\",\"arguments\":{\"a\":1} to see").unwrap().is_none());
    }

    #[test]
    fn ollama_content_mode_does_not_mistake_prose_or_a_non_call_object_for_a_call() {
        assert!(parse_ollama_json_tool_call("The answer is {\"a\": 1}.").unwrap().is_none());
        assert!(parse_ollama_json_tool_call("Use {\"name\":\"x\"} as the label").unwrap().is_none());
        assert!(parse_ollama_json_tool_call("no json at all").unwrap().is_none());
    }

    #[test]
    fn ollama_content_mode_takes_the_call_the_stand_coder_wrote_after_a_sentence_of_prose() {
        let call = parse_ollama_json_tool_call(
            "Sure, I'll search Google for the `ConversationRepository` trait. Here's the information I found:\n\n```json\n{\n  \"name\": \"mcp__semantic_search_architecture\",\n  \"arguments\": {\n    \"limit\": 5,\n    \"query\": \"ConversationRepository\"\n  }\n}\n```",
        )
        .unwrap()
        .unwrap();
        assert_eq!(call.name, "mcp__semantic_search_architecture");
        assert_eq!(call.arguments["query"], "ConversationRepository");
    }

    #[test]
    fn ollama_content_mode_accepts_qwen_function_call_envelope() {
        let call = parse_ollama_json_tool_call(
            "<function_call>\n{\"function\":\"mcp__transition_agent_run\",\"arguments\":{\"status\":\"waiting_human\"}}\n</function_call>",
        )
        .unwrap()
        .unwrap();
        assert_eq!(call.name, "mcp__transition_agent_run");
        assert_eq!(call.arguments["status"], "waiting_human");
    }
}
