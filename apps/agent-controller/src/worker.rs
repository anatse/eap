use adapter_contracts::{ModelCallAdmission, ModelCallDenial, ModelCallFailure, ModelCallGate, ModelCallOutcome, ModelCallRequest, RuntimeUsage, StopReason};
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
    process::{Command as GitCommand, Stdio},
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
#[path = "worker_review.rs"]
mod review;
#[path = "worker_context.rs"]
mod context;
#[path = "worker_evidence.rs"]
mod evidence_tests;
#[path = "worker_advisor.rs"]
mod advisor;
#[path = "worker_repo_settings.rs"]
mod repo_settings;
#[path = "worker_gate.rs"]
mod gate;
#[path = "worker_command.rs"]
mod command_wait;
// The worker binary runs `Worker::run` as it always did; the contract suite (task 1.4) and the controller are the first to start a session.
#[allow(dead_code)]
#[path = "worker_runtime.rs"]
mod runtime;

const MAX_TOOL_OUTPUT: usize = 64 * 1024;
/// `workspace__search`: the longest text looked for, the lines kept per file, in all, and per line.
const SEARCH_PATTERN_MAX_CHARS: usize = 200;
const SEARCH_LINES_PER_FILE: usize = 4;
const SEARCH_MAX_MATCHES: usize = 40;
const SEARCH_LINE_MAX_CHARS: usize = 200;

fn git_blob_sha(bytes: &[u8], workspace: &Path) -> Result<String> {
    use std::io::Write;
    let mut child = GitCommand::new("git")
        .args(["hash-object", "--stdin"])
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("start git hash-object for checkpoint source")?;
    child.stdin.take().context("git hash-object stdin is unavailable")?.write_all(bytes)
        .context("write checkpoint source to git hash-object")?;
    let output = child.wait_with_output().context("wait for git hash-object")?;
    if !output.status.success() {
        bail!("git hash-object failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(String::from_utf8(output.stdout).context("git returned a non-UTF-8 blob hash")?.trim().to_owned())
}

/// The harness events that are milestones of an attempt and go to the platform (task 5.1): the platform keeps the
/// same list and refuses any other. Everything else (every turn, every tool call) stays in the Job's log.
const RELAYED_EVENTS: &[&str] = &[
    "started", "checkout_completed", "checkpoint_restored", "checkpoint_not_restored", "context_injected", "context_skipped",
    "context_unavailable", "stage_skipped", "skill_variant", "plan_accepted", "plan_invalid", "evidence_test_named", "evidence_red",
    "declared_check", "check_started", "command_waiting", "check_finished", "advisor_consulted", "advisor_refused", "tool_history_trimmed", "committed",
    "merge_request_opened", "no_op", "finished",
];

/// Longest string a relayed event carries: a milestone says what happened, it is not the output of a command.
const RELAYED_STRING_CHARS: usize = 600;

/// Operator-tunable worker harness limits (`AGENT_WORKER_*`). The constants
/// above are the defaults; the controller forwards overrides into every Job.
#[derive(Clone, Debug)]
struct WorkerLimits {
    /// `AGENT_WORKER_MAX_TOOL_OUTPUT_BYTES` — bytes of one tool result kept in
    /// the model context before it is cut. Default 65536 (64 KiB).
    max_tool_output: usize,
    /// `AGENT_WORKER_MAX_FAILURE_EVIDENCE_BYTES` — bytes of a failed check's
    /// output quoted in the attempt failure. Default 4000.
    max_failure_evidence: usize,
    /// `AGENT_WORKER_MAX_PROCESS_STATE_BYTES` — bytes of the resumable process
    /// state stored in a checkpoint. Default 65536 (64 KiB).
    max_process_state_bytes: usize,
    /// `AGENT_WORKER_MAX_MODEL_ROUNDS_CAP` — hard ceiling on a run's model
    /// rounds, applied on top of the profile's own `max_model_rounds`.
    /// Default 128; it can tighten the profile bound, never raise it above the
    /// catalog schema's 128.
    max_model_rounds: usize,
    /// `AGENT_WORKER_MAX_RESET_WAIT_SECONDS` — longest provider reset wait the
    /// worker accepts before failing the attempt. Default 604800 (7 days).
    max_reset_wait_seconds: u64,
    /// `AGENT_WORKER_INPUT_KEPT_RECENT_ROUNDS` — recent conversation rounds the
    /// input bound always keeps. Default 4.
    input_bound_kept_recent_rounds: usize,
    /// `AGENT_WORKER_SEARCH_PATTERN_MAX_CHARS` — longest `search_code` pattern.
    /// Default 200.
    search_pattern_max_chars: usize,
    /// `AGENT_WORKER_SEARCH_LINES_PER_FILE` — matching lines shown per file in
    /// `search_code`. Default 4.
    search_lines_per_file: usize,
    /// `AGENT_WORKER_SEARCH_MAX_MATCHES` — total matches returned by
    /// `search_code`. Default 40.
    search_max_matches: usize,
    /// `AGENT_WORKER_SEARCH_LINE_MAX_CHARS` — characters of one matching line
    /// shown. Default 200.
    search_line_max_chars: usize,
    /// `AGENT_WORKER_RELAYED_STRING_CHARS` — longest string in a relayed
    /// harness event. Default 600.
    relayed_string_chars: usize,
    /// `AGENT_WORKER_READ_WHOLE_FILE_BYTES` — a whole file is returned up to
    /// this size; larger files are paginated. Default 24576 (24 KiB).
    read_whole_file_bytes: usize,
    /// `AGENT_WORKER_READ_RANGE_MAX_LINES` — lines returned by one ranged
    /// read. Default 400.
    read_range_max_lines: u64,
    /// `AGENT_WORKER_WRITE_TEST_ROUND_NOTICES` — comma-separated rounds left
    /// at which the write_test stage warns the model. Default `8,4,2`.
    write_test_round_notices: Vec<usize>,
}

impl Default for WorkerLimits {
    fn default() -> Self {
        Self {
            max_tool_output: MAX_TOOL_OUTPUT,
            max_failure_evidence: MAX_FAILURE_EVIDENCE,
            max_process_state_bytes: MAX_PROCESS_STATE_BYTES,
            max_model_rounds: MAX_MODEL_ROUNDS,
            max_reset_wait_seconds: MAX_RESET_WAIT_SECONDS,
            input_bound_kept_recent_rounds: INPUT_BOUND_KEPT_RECENT_ROUNDS,
            search_pattern_max_chars: SEARCH_PATTERN_MAX_CHARS,
            search_lines_per_file: SEARCH_LINES_PER_FILE,
            search_max_matches: SEARCH_MAX_MATCHES,
            search_line_max_chars: SEARCH_LINE_MAX_CHARS,
            relayed_string_chars: RELAYED_STRING_CHARS,
            read_whole_file_bytes: READ_WHOLE_FILE_BYTES,
            read_range_max_lines: READ_RANGE_MAX_LINES,
            write_test_round_notices: WRITE_TEST_ROUND_NOTICES.to_vec(),
        }
    }
}

impl WorkerLimits {
    fn from_env() -> Result<Self, String> {
        Self::from_lookup(&|name| std::env::var(name).ok())
    }

    fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let text = |name: &str| lookup(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
        let number = |name: &str, default: usize| -> Result<usize, String> {
            match text(name) {
                Some(value) => value.parse::<usize>().map_err(|_| format!("{name} must be a valid number")),
                None => Ok(default),
            }
        };
        let number_u64 = |name: &str, default: u64| -> Result<u64, String> {
            match text(name) {
                Some(value) => value.parse::<u64>().map_err(|_| format!("{name} must be a valid number")),
                None => Ok(default),
            }
        };
        let defaults = Self::default();
        let notices = match text("AGENT_WORKER_WRITE_TEST_ROUND_NOTICES") {
            Some(value) => {
                let parsed: Result<Vec<usize>, _> = value.split(',').map(|part| part.trim().parse::<usize>()).collect();
                let parsed = parsed.map_err(|_| "AGENT_WORKER_WRITE_TEST_ROUND_NOTICES must be comma-separated integers".to_owned())?;
                if parsed.is_empty() { return Err("AGENT_WORKER_WRITE_TEST_ROUND_NOTICES must not be empty".into()); }
                parsed
            }
            None => defaults.write_test_round_notices,
        };
        let limits = Self {
            max_tool_output: number("AGENT_WORKER_MAX_TOOL_OUTPUT_BYTES", defaults.max_tool_output)?,
            max_failure_evidence: number("AGENT_WORKER_MAX_FAILURE_EVIDENCE_BYTES", defaults.max_failure_evidence)?,
            max_process_state_bytes: number("AGENT_WORKER_MAX_PROCESS_STATE_BYTES", defaults.max_process_state_bytes)?,
            max_model_rounds: number("AGENT_WORKER_MAX_MODEL_ROUNDS_CAP", defaults.max_model_rounds)?,
            max_reset_wait_seconds: number_u64("AGENT_WORKER_MAX_RESET_WAIT_SECONDS", defaults.max_reset_wait_seconds)?,
            input_bound_kept_recent_rounds: number("AGENT_WORKER_INPUT_KEPT_RECENT_ROUNDS", defaults.input_bound_kept_recent_rounds)?,
            search_pattern_max_chars: number("AGENT_WORKER_SEARCH_PATTERN_MAX_CHARS", defaults.search_pattern_max_chars)?,
            search_lines_per_file: number("AGENT_WORKER_SEARCH_LINES_PER_FILE", defaults.search_lines_per_file)?,
            search_max_matches: number("AGENT_WORKER_SEARCH_MAX_MATCHES", defaults.search_max_matches)?,
            search_line_max_chars: number("AGENT_WORKER_SEARCH_LINE_MAX_CHARS", defaults.search_line_max_chars)?,
            relayed_string_chars: number("AGENT_WORKER_RELAYED_STRING_CHARS", defaults.relayed_string_chars)?,
            read_whole_file_bytes: number("AGENT_WORKER_READ_WHOLE_FILE_BYTES", defaults.read_whole_file_bytes)?,
            read_range_max_lines: number_u64("AGENT_WORKER_READ_RANGE_MAX_LINES", defaults.read_range_max_lines)?,
            write_test_round_notices: notices,
        };
        for (name, value) in [
            ("AGENT_WORKER_MAX_TOOL_OUTPUT_BYTES", limits.max_tool_output),
            ("AGENT_WORKER_MAX_FAILURE_EVIDENCE_BYTES", limits.max_failure_evidence),
            ("AGENT_WORKER_MAX_PROCESS_STATE_BYTES", limits.max_process_state_bytes),
            ("AGENT_WORKER_MAX_MODEL_ROUNDS_CAP", limits.max_model_rounds),
            ("AGENT_WORKER_MAX_RESET_WAIT_SECONDS", limits.max_reset_wait_seconds as usize),
            ("AGENT_WORKER_INPUT_KEPT_RECENT_ROUNDS", limits.input_bound_kept_recent_rounds),
            ("AGENT_WORKER_SEARCH_PATTERN_MAX_CHARS", limits.search_pattern_max_chars),
            ("AGENT_WORKER_SEARCH_LINES_PER_FILE", limits.search_lines_per_file),
            ("AGENT_WORKER_SEARCH_MAX_MATCHES", limits.search_max_matches),
            ("AGENT_WORKER_SEARCH_LINE_MAX_CHARS", limits.search_line_max_chars),
            ("AGENT_WORKER_RELAYED_STRING_CHARS", limits.relayed_string_chars),
            ("AGENT_WORKER_READ_WHOLE_FILE_BYTES", limits.read_whole_file_bytes),
            ("AGENT_WORKER_READ_RANGE_MAX_LINES", limits.read_range_max_lines as usize),
        ] {
            if value == 0 { return Err(format!("{name} must be greater than zero")); }
        }
        Ok(limits)
    }
}

static WORKER_LIMITS: std::sync::OnceLock<WorkerLimits> = std::sync::OnceLock::new();

fn limits() -> &'static WorkerLimits {
    WORKER_LIMITS.get_or_init(WorkerLimits::default)
}

fn init_limits() -> Result<(), String> {
    let limits = WorkerLimits::from_env()?;
    let _ = WORKER_LIMITS.set(limits);
    Ok(())
}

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

const MASKED_OBSERVATION_FORMAT_VERSION: u64 = 1;

/// The loops whose requests carry earlier tool results: the request to the model is masked for these (REQ-HTE-001).
fn masks_old_observations(origin: &str) -> bool {
    matches!(origin, "coding-edit" | "propose" | "explore")
}

fn is_maskable_read_only_tool(name: &str) -> bool {
    matches!(name,
        "workspace__read_file" | "workspace__list_files" | "workspace__search_code" |
        "workspace__search_files" | "mcp__get_file_content" | "mcp__search_code" |
        "mcp__get_repo_tree" | "mcp__search_commits" | "mcp__semantic_search_files" |
        "mcp__semantic_search_code" | "mcp__semantic_search_specifications" |
        "mcp__semantic_search_architecture" | "mcp__find_code_references" |
        "mcp__get_requirement" | "mcp__list_capabilities")
}

fn is_error_observation(value: &Value) -> bool {
    value["isError"].as_bool() == Some(true) || value.get("error").is_some()
}

/// The pointer that stands for a successful read of a file at an immutable source. It carries what an exact re-read
/// needs -- the path, the lines that were issued and the `source_sha` -- or there is no pointer: a result without
/// those coordinates is not masked, because the model could not get the same bytes back.
fn pinned_read_pointer(observation: &Value, arguments: &Value, repository_id: &str) -> Option<Value> {
    let source_sha = observation["source_sha"].as_str().filter(|sha| is_git_object_id(sha))?;
    let path = observation["path"].as_str()?;
    let (start_line, end_line) = (observation["start_line"].as_u64()?, observation["end_line"].as_u64()?);
    let mut source = json!({
        "repository_id": arguments["repo_id"].as_str().unwrap_or(repository_id),
        "source_sha": source_sha, "path": path, "start_line": start_line, "end_line": end_line,
    });
    for field in ["total_lines", "truncated", "next_cursor"] {
        if let Some(value) = observation.get(field) {
            source[field] = value.clone();
        }
    }
    Some(json!({
        "observation_masked": true,
        "formatter_version": MASKED_OBSERVATION_FORMAT_VERSION,
        "source": source,
        "arguments": arguments,
        "note": "An older result, left out of this request. Read these lines again with the same arguments: at this source_sha they are the same."
    }))
}

/// The pointer that stands for the successful read-only result `content` of call `call_id`, as text: a pinned read by its coordinates,
/// any other result by this run's journal entry (only when the journal is on, since that is where the original stays). `None` for an
/// error, a result already replaced, or one that has no way back. The same input gives the same bytes every time.
fn observation_pointer(call_id: &str, arguments: &Value, content: &str, repository_id: &str, run_id: &str, journal_enabled: bool) -> Option<String> {
    let result = serde_json::from_str::<Value>(content).ok()?;
    if is_error_observation(&result) || result["observation_masked"] == true || result["observation_reused"] == true {
        return None;
    }
    let observation = result.get("structuredContent").filter(|item| item.is_object()).unwrap_or(&result);
    let pointer = if observation.get("source_sha").is_some() || observation.get("source_ref").is_some() {
        pinned_read_pointer(observation, arguments, repository_id)
    } else if journal_enabled {
        Some(json!({
            "observation_masked": true,
            "formatter_version": MASKED_OBSERVATION_FORMAT_VERSION,
            "tool_call_id": call_id,
            "original_source": { "run_id": run_id, "journal_kind": "tool_call", "call_id": call_id },
            "note": "Restore the exact result from this run's journal entry; do not refetch from the current branch."
        }))
    } else {
        None
    };
    pointer.map(|pointer| pointer.to_string())
}

/// The newest rounds of tool results that the bound on the input leaves whole while older ones can still make room.
const INPUT_BOUND_KEPT_RECENT_ROUNDS: usize = 4;

/// What the bound on the input did to one request copy.
#[derive(Debug, Default, PartialEq, Eq)]
struct InputBound {
    /// The estimate of the request copy after the bound, in characters of its serialized messages and tools.
    chars: usize,
    /// Results replaced by this step, and the characters it freed; `None` when the request stayed under the upper mark.
    step: Option<(usize, usize)>,
    /// How many results are replaced in this copy, by this step and the ones before it.
    replaced: usize,
}

fn serialized_chars(value: &Value) -> usize {
    value.to_string().chars().count()
}

/// Bring the request copy `messages` under the upper mark of `budget` by chunked compaction (REQ-MAR-006, D5). The calls in `compacted` --
/// the ones earlier steps replaced -- are replaced again, each by the same pointer, so a request is only appended to between steps. When
/// the estimate is over `high_chars`, completed read-only results are replaced oldest first until it is at `low_chars`, newest rounds last;
/// the results the model has not been shown yet (the round that ends the history), errors, writes, and the rest of the message list stay.
/// The caller refuses the request when `chars` is still over `high_chars`: what is left is the part that must be sent.
fn bound_request_input(messages: &mut [Value], tools: &[Value], budget: agent_controller_core::InputBudgetProfile, compacted: &mut std::collections::BTreeSet<String>, repository_id: &str, run_id: &str, journal_enabled: bool) -> InputBound {
    let mut calls = std::collections::HashMap::<String, (String, Value)>::new();
    let mut rounds: Vec<Vec<String>> = Vec::new();
    for message in messages.iter() {
        let round_calls = message["tool_calls"].as_array().filter(|round_calls| message["role"] == "assistant" && !round_calls.is_empty());
        let Some(round_calls) = round_calls else { continue };
        let mut ids = Vec::new();
        for call in round_calls {
            let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str()) else { continue };
            let arguments = match call["function"]["arguments"].as_str() {
                Some(raw) => serde_json::from_str::<Value>(raw).unwrap_or(Value::Null),
                None => call["function"]["arguments"].clone(),
            };
            calls.insert(id.to_owned(), (name.to_owned(), arguments));
            ids.push(id.to_owned());
        }
        rounds.push(ids);
    }
    let tools_chars = tools.iter().map(serialized_chars).sum::<usize>();
    let mut replaced = 0usize;
    let replace = |message: &mut Value, call_id: &str, arguments: &Value| -> Option<usize> {
        let content = message["content"].as_str()?;
        let pointer = observation_pointer(call_id, arguments, content, repository_id, run_id, journal_enabled)?;
        let (was, now) = (serialized_chars(&Value::String(content.to_owned())), serialized_chars(&Value::String(pointer.clone())));
        if now >= was {
            return None;
        }
        message["content"] = Value::String(pointer);
        Some(was - now)
    };
    // The steps before this one: the same calls, the same pointers.
    for message in messages.iter_mut() {
        if message["role"] != "tool" {
            continue;
        }
        let Some(call_id) = message["tool_call_id"].as_str().map(str::to_owned) else { continue };
        if !compacted.contains(&call_id) {
            continue;
        }
        let Some((_, arguments)) = calls.get(&call_id) else { continue };
        if replace(message, &call_id, arguments).is_some() {
            replaced += 1;
        }
    }
    let mut chars = serialized_chars(&Value::Array(messages.to_vec())) + tools_chars;
    if chars <= budget.high_chars {
        return InputBound { chars, step: None, replaced };
    }
    // Results of the newest round have not been shown to the model yet: they are the part that must be sent.
    let shown = rounds.len().saturating_sub(1);
    let kept_from = rounds.len().saturating_sub(limits().input_bound_kept_recent_rounds);
    let round_of: std::collections::HashMap<&str, usize> = rounds.iter().enumerate().flat_map(|(index, ids)| ids.iter().map(move |id| (id.as_str(), index))).collect();
    let (mut results, mut freed) = (0usize, 0usize);
    // First the rounds older than the newest few; only when that is not enough, the few as well (oldest first, the newest round never).
    for limit in [kept_from, shown] {
        for message in messages.iter_mut() {
            if chars <= budget.low_chars {
                break;
            }
            if message["role"] != "tool" {
                continue;
            }
            let Some(call_id) = message["tool_call_id"].as_str().map(str::to_owned) else { continue };
            let Some((tool, arguments)) = calls.get(&call_id) else { continue };
            if !is_maskable_read_only_tool(tool) || compacted.contains(&call_id) || round_of.get(call_id.as_str()).is_none_or(|round| *round >= limit) {
                continue;
            }
            if let Some(saved) = replace(message, &call_id, arguments) {
                compacted.insert(call_id);
                chars = chars.saturating_sub(saved);
                freed += saved;
                results += 1;
            }
        }
        if chars <= budget.high_chars {
            break;
        }
    }
    InputBound { chars, step: (results > 0).then_some((results, freed)), replaced: replaced + results }
}

/// Replace, in the request-only copy `messages`, a successful read-only result older than `profile.window_rounds` tool
/// rounds and longer than `profile.min_chars` with a pointer (REQ-HTE-001). Errors, results inside the window and
/// pointers already made stay as they are. A read of a pinned source is replaced by its coordinates; any other result
/// by a reference to this run's journal, and only when the journal is on, since that is where the original stays.
/// The loop's own history and its checkpoint are never given to this function. Returns the number of results replaced and
/// the characters saved.
fn mask_old_read_only_observations(messages: &mut [Value], profile: agent_controller_core::MaskingProfile, repository_id: &str, run_id: &str, journal_enabled: bool) -> (usize, usize) {
    let mut calls = std::collections::HashMap::<String, (String, Value)>::new();
    for message in messages.iter() {
        if message["role"] != "assistant" {
            continue;
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str()) else { continue };
            let arguments = match call["function"]["arguments"].as_str() {
                Some(raw) => serde_json::from_str::<Value>(raw).unwrap_or(Value::Null),
                None => call["function"]["arguments"].clone(),
            };
            calls.insert(id.to_owned(), (name.to_owned(), arguments));
        }
    }

    let mut recent_call_ids = std::collections::HashSet::<String>::new();
    let mut recent_turns = 0usize;
    for message in messages.iter().rev() {
        let round_calls = message["tool_calls"].as_array().filter(|round_calls| message["role"] == "assistant" && !round_calls.is_empty());
        let Some(round_calls) = round_calls else { continue };
        recent_turns += 1;
        if recent_turns > profile.window_rounds {
            break;
        }
        recent_call_ids.extend(round_calls.iter().filter_map(|call| call["id"].as_str().map(str::to_owned)));
    }

    let (mut masked, mut saved) = (0, 0);
    for message in messages.iter_mut() {
        if message["role"] != "tool" {
            continue;
        }
        let Some(call_id) = message["tool_call_id"].as_str().map(str::to_owned) else { continue };
        let Some((tool, arguments)) = calls.get(&call_id) else { continue };
        if !is_maskable_read_only_tool(tool) || recent_call_ids.contains(&call_id) {
            continue;
        }
        let Some(content) = message["content"].as_str() else { continue };
        let was = content.chars().count();
        if was < profile.min_chars {
            continue;
        }
        let Some(pointer) = observation_pointer(&call_id, arguments, content, repository_id, run_id, journal_enabled) else { continue };
        let now = pointer.chars().count();
        if now >= was {
            continue;
        }
        message["content"] = Value::String(pointer);
        saved += was - now;
        masked += 1;
    }
    (masked, saved)
}

/// Remove only byte-for-byte repeated repository context from working-agreement results.
/// Keep every scoped rule and the newest full context available to the model.
fn deduplicate_agreement_context(messages: &mut [Value]) -> (usize, usize) {
    let mut names = std::collections::HashMap::<String, String>::new();
    for message in messages.iter() {
        if message["role"] != "assistant" {
            continue;
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str()) {
                names.insert(id.to_owned(), name.to_owned());
            }
        }
    }

    let mut seen = std::collections::HashSet::<String>::new();
    let mut removed = 0;
    let mut saved_chars = 0;
    for message in messages.iter_mut().rev() {
        if message["role"] != "tool"
            || !message["tool_call_id"].as_str().and_then(|id| names.get(id)).is_some_and(|name| name.ends_with("get_working_agreement"))
        {
            continue;
        }
        let Some(content) = message["content"].as_str() else { continue };
        let Ok(mut result) = serde_json::from_str::<Value>(content) else { continue };
        let scoped = if result.get("structuredContent").is_some_and(Value::is_object) {
            result.get_mut("structuredContent").expect("structured content was checked as an object")
        } else {
            &mut result
        };
        let Some(context) = scoped.get("context").and_then(Value::as_str) else { continue };
        if seen.insert(context.to_owned()) {
            continue;
        }
        let before = content.chars().count();
        if let Some(fields) = scoped.as_object_mut() {
            fields.remove("context");
            fields.insert("context_reused".into(), json!(true));
        }
        let compacted = result.to_string();
        saved_chars += before.saturating_sub(compacted.chars().count());
        message["content"] = Value::String(compacted);
        removed += 1;
    }
    (removed, saved_chars)
}

const PINNED_OBSERVATION_FORMAT_VERSION: u64 = 1;

fn is_git_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Compact only successful observations from immutable source reads. The MCP call has already passed
/// through the live authorization path before its result reaches this request-only copy.
fn deduplicate_pinned_read_observations(messages: &mut [Value], repository_id: &str) -> (usize, usize) {
    let mut calls = std::collections::HashMap::<String, (String, Value)>::new();
    for message in messages.iter() {
        if message["role"] != "assistant" {
            continue;
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str()) else { continue };
            let arguments = match call["function"]["arguments"].as_str() {
                Some(value) => match serde_json::from_str::<Value>(value) {
                    Ok(arguments) => arguments,
                    Err(_) => continue,
                },
                None => call["function"]["arguments"].clone(),
            };
            calls.insert(id.to_owned(), (name.to_owned(), arguments));
        }
    }

    let mut seen = std::collections::HashMap::<String, String>::new();
    let mut key_by_call_id = std::collections::HashMap::<String, String>::new();
    let mut reused = 0;
    let mut saved_chars = 0;
    for message in messages.iter_mut() {
        if message["role"] != "tool" {
            continue;
        }
        let Some(call_id) = message["tool_call_id"].as_str().map(str::to_owned) else { continue };
        let Some((tool, arguments)) = calls.get(&call_id) else { continue };
        if !matches!(tool.as_str(), "mcp__get_file_content" | "mcp__search_code") {
            continue;
        }
        let Some(content) = message["content"].as_str() else { continue };
        let Ok(result) = serde_json::from_str::<Value>(content) else { continue };
        if result["isError"].as_bool() == Some(true) || result.get("error").is_some() {
            continue;
        }
        let observation = result.get("structuredContent").filter(|value| value.is_object()).unwrap_or(&result);
        if observation["formatter_version"].as_u64() == Some(PINNED_OBSERVATION_FORMAT_VERSION)
            && let Some(original_id) = observation["observation_reused_from_call_id"].as_str()
            && let Some(key) = key_by_call_id.get(original_id).cloned() {
                key_by_call_id.insert(call_id, key);
                continue;
            }
        let Some(source_sha) = observation["source_sha"].as_str().filter(|sha| is_git_object_id(sha)) else { continue };
        let scope_repository = arguments["repo_id"].as_str().unwrap_or(repository_id);
        let key = json!({
            "formatter_version": PINNED_OBSERVATION_FORMAT_VERSION,
            "repository_id": scope_repository,
            "tool": tool,
            "arguments": arguments,
            "source_sha": source_sha,
            "observation": observation,
        }).to_string();
        key_by_call_id.insert(call_id.clone(), key.clone());
        let Some(original_id) = seen.get(&key) else {
            seen.insert(key, call_id);
            continue;
        };

        let mut source = json!({"repository_id": scope_repository, "source_sha": source_sha});
        for field in ["path", "start_line", "end_line", "total_lines", "truncated", "next_cursor"] {
            if let Some(value) = observation.get(field) {
                source[field] = value.clone();
            }
        }
        let replacement = json!({
            "observation_reused": true,
            "formatter_version": PINNED_OBSERVATION_FORMAT_VERSION,
            "observation_reused_from_call_id": original_id,
            "source": source,
            "arguments": arguments,
            "note": "This pinned read succeeded again. Full observation remains in the referenced tool result."
        }).to_string();
        let original_chars = content.chars().count();
        let replacement_chars = replacement.chars().count();
        if replacement_chars < original_chars {
            saved_chars += original_chars - replacement_chars;
            message["content"] = Value::String(replacement);
            reused += 1;
        }
    }
    (reused, saved_chars)
}

#[cfg(test)]
mod pinned_observation_tests {
    use super::*;

    #[test]
    fn repeated_successful_file_read_uses_pointer_to_original_observation() {
        let source_sha = "a".repeat(40);
        let arguments = json!({"repo_id":"repo-1","path":"src/lib.rs","ref":"master","start_line":1,"end_line":2});
        let source_content = "pub fn answer() {}\n".repeat(40);
        let result = json!({"structuredContent":{
            "path":"src/lib.rs","source_sha":source_sha,"content":source_content,
            "start_line":1,"end_line":40,"total_lines":40,"truncated":false
        }});
        let call = |id: &str| json!({"id":id,"type":"function","function":{
            "name":"mcp__get_file_content","arguments":arguments.to_string()
        }});
        let mut messages = vec![
            json!({"role":"assistant","tool_calls":[call("read-1")]}),
            json!({"role":"tool","tool_call_id":"read-1","content":result.to_string()}),
            json!({"role":"assistant","tool_calls":[call("read-2")]}),
            json!({"role":"tool","tool_call_id":"read-2","content":result.to_string()}),
        ];

        let (reused, saved_chars) = deduplicate_pinned_read_observations(&mut messages, "repo-1");

        assert_eq!(reused, 1);
        assert!(saved_chars > 0);
        assert_eq!(messages[1]["content"], result.to_string(), "keep original evidence");
        let pointer: Value = serde_json::from_str(messages[3]["content"].as_str().unwrap()).unwrap();
        assert_eq!(pointer["observation_reused_from_call_id"], "read-1");
        assert_eq!(pointer["source"]["source_sha"], source_sha);
        assert_eq!(pointer["source"]["path"], "src/lib.rs");
    }

    #[test]
    fn observations_from_different_commits_are_not_reused() {
        let arguments = json!({"repo_id":"repo-1","path":"src/lib.rs","ref":"master"});
        let call = |id: &str| json!({"id":id,"type":"function","function":{
            "name":"mcp__get_file_content","arguments":arguments.to_string()
        }});
        let result = |sha: &str| json!({"structuredContent":{
            "path":"src/lib.rs","source_sha":sha,"content":"pub fn answer() {}\n"
        }}).to_string();
        let mut messages = vec![
            json!({"role":"assistant","tool_calls":[call("read-1")]}),
            json!({"role":"tool","tool_call_id":"read-1","content":result(&"a".repeat(40))}),
            json!({"role":"assistant","tool_calls":[call("read-2")]}),
            json!({"role":"tool","tool_call_id":"read-2","content":result(&"b".repeat(40))}),
        ];

        let (reused, _) = deduplicate_pinned_read_observations(&mut messages, "repo-1");

        assert_eq!(reused, 0);
    }

    #[test]
    fn mutable_status_result_is_never_compacted_as_a_pinned_observation() {
        let result = json!({"structuredContent":{"status":"OPEN","updated_at":"now"}});
        let call = |id: &str| json!({"id":id,"type":"function","function":{
            "name":"mcp__get_merge_request_feedback","arguments":"{}"
        }});
        let mut messages = vec![
            json!({"role":"assistant","tool_calls":[call("status-1")]}),
            json!({"role":"tool","tool_call_id":"status-1","content":result.to_string()}),
            json!({"role":"assistant","tool_calls":[call("status-2")]}),
            json!({"role":"tool","tool_call_id":"status-2","content":result.to_string()}),
        ];
        let before = messages.clone();

        let (reused, saved_chars) = deduplicate_pinned_read_observations(&mut messages, "repo-1");

        assert_eq!((reused, saved_chars), (0, 0));
        assert_eq!(messages, before);
    }
}

/// The ceiling of the model-round budget a profile may pin. It is the same bound the worker's own
/// `AGENT_WORKER_MAX_MODEL_ROUNDS` validation enforces (1..=128); a smaller engine ceiling used to
/// truncate the pin silently — a 48-round profile planned the 23 tool rounds of a 32-round budget
/// (live A-consult-06), so a paired benchmark measured a budget the attempt never got.
const MAX_MODEL_ROUNDS: usize = 128;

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
    /// Reviews a merge request read-only (`managed-mr-ai-review`); it publishes findings, never edits.
    Review,
}

impl WorkerMode {
    /// Explore and propose never check out, edit, commit or run a command.
    pub fn is_read_only(self) -> bool {
        matches!(self, WorkerMode::Explore | WorkerMode::Propose | WorkerMode::Review)
    }
}

/// Who admits a model request and reports its usage (REQ-MGW-008). The controller pins the mode on the run and hands it to the Job.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayMode {
    /// No gateway: the worker admits, calls the provider and reports.
    Direct,
    /// The call goes through the gateway, but the worker still admits and reports; the gateway only observes.
    Shadow,
    /// The gateway admits, calls and writes the ledger; the worker does neither admit nor report.
    Enforce,
}

fn parse_gateway_mode(value: &str) -> Result<GatewayMode> {
    match value.trim() {
        "" => Ok(GatewayMode::Direct),
        "shadow" => Ok(GatewayMode::Shadow),
        "enforce" => Ok(GatewayMode::Enforce),
        other => bail!("AGENT_WORKER_GATEWAY_MODE must be shadow or enforce when set, got {other}"),
    }
}

fn parse_worker_mode(value: &str) -> Result<WorkerMode> {
    match value.trim() {
        "" | "coding" => Ok(WorkerMode::Coding),
        "explore" => Ok(WorkerMode::Explore),
        "propose" => Ok(WorkerMode::Propose),
        "review" => Ok(WorkerMode::Review),
        other => bail!("AGENT_WORKER_MODE must be coding, explore, propose or review, got {other}"),
    }
}

type EventTap = std::sync::Arc<dyn Fn(&HarnessEvent) + Send + Sync>;
type MessagesTap = std::sync::Arc<dyn Fn(&[Value]) + Send + Sync>;

/// What the `AgentRuntime` wrapper (REQ-ART-001, REQ-ART-002) hands to a run to watch and to steer it. A worker without one runs as it always
/// did: its own gate, no stop, nothing watched.
#[derive(Clone, Default)]
struct RuntimeTap {
    /// The gate the session was given; the worker's own when `None`.
    gate: Option<std::sync::Arc<dyn ModelCallGate>>,
    /// 0 none, 1 paused, 2 cancelled. Looked at before every model call.
    stop: std::sync::Arc<std::sync::atomic::AtomicU8>,
    on_event: Option<EventTap>,
    /// The messages of the stage in hand, before each model request.
    on_messages: Option<MessagesTap>,
}

/// The platform asked the session to stop before its next model call (D3 of the `agent-runtime` change). Not a failure of the attempt.
#[derive(Debug)]
struct StopRequested(StopReason);

impl std::fmt::Display for StopRequested {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "the platform asked the session to stop ({:?})", self.0)
    }
}

impl std::error::Error for StopRequested {}

use agent_controller_core::ReviewFixCheckout;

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
    /// The ref a published artifact targets; differs from `base_ref` when a
    /// checkpoint continuation clones its restored branch but publishes onto
    /// the interrupted run's original base.
    pub publish_base_ref: String,
    pub review_fix: Option<ReviewFixCheckout>,
    pub workspace: PathBuf,
    pub model_url: String,
    pub model_id: String,
    pub model_api_key: String,
    pub model_tool_call_mode: ModelToolCallMode,
    /// How long a model request may stay silent before it is given up: the deployment's setting
    /// (`AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS`), 180 s when the controller names none.
    pub model_request_timeout: Duration,
    pub gateway_mode: GatewayMode,
    /// Profile-pinned limits shared by coding, explore and propose workers.
    pub max_model_rounds: usize,
    pub max_tool_calls: usize,
    pub task_prompt: String,
    pub check_command: Vec<String>,
    /// REQ-MAR-015: the fixed compile check the coding model can call as `workspace__check_compilation`
    /// and the worker itself runs after the stage's `check_every_n_edits` edits without one. Pinned by
    /// `AGENT_WORKER_COMPILE_CHECK_COMMAND`, overridable per repository (`.platform/agent.yaml`); empty
    /// means the profile pins none and the tool refuses saying so. The model never chooses any part of it.
    pub compile_check_command: Vec<String>,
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
    /// The longest a command may run however busy it is (`AGENT_WORKER_COMMAND_HARD_CAP_SECONDS`); the idle limit above is the other bound.
    pub command_hard_cap_seconds: u64,
    pub tls_insecure: bool,
    /// The model deployment's skills profile (`AGENT_WORKER_SKILLS`); `None`
    /// means the deployment declares none.
    pub skills: Option<skills::SkillsProfile>,
    /// Exact stage skillset content resolved and pinned by the platform Start transaction.
    pub stage_skillsets: Vec<skills::StageSkillsetPin>,
    /// The deployment's history budget in characters
    /// (`AGENT_WORKER_HISTORY_MAX_CHARS`); `None` means it declares none.
    pub history_max_chars: Option<usize>,
    /// The deployment's masking window (REQ-HTE-001). None: the default window.
    pub masking: Option<agent_controller_core::MaskingProfile>,
    /// The deployment's marks for the input of a coding request (`AGENT_WORKER_INPUT_BUDGET`). None: the default marks.
    pub input_budget: Option<agent_controller_core::InputBudgetProfile>,
    /// The deployment's cut of the output of a command the model asks for (`AGENT_WORKER_COMMAND_OUTPUT`, REQ-HTE-005). None: the default limit.
    pub command_output: Option<agent_controller_core::CommandOutputProfile>,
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
        let (check_command, compile_check_command, proof_stages, evidence_test_command, allowed_commands) = if mode.is_read_only() {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        } else {
            // Not required: the repository may name its own (`.platform/agent.yaml`, read after the clone); a worker that
            // ends with none from either source stops before the model is asked.
            let check_command = parse_command(&env::var("AGENT_WORKER_CHECK_COMMAND").unwrap_or_default())?;
            // REQ-MAR-015: also not required -- a profile that pins none refuses the compile-check tool
            // with the reason instead of pretending to check anything.
            let compile_check_command = parse_command(&env::var("AGENT_WORKER_COMPILE_CHECK_COMMAND").unwrap_or_default())?;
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
            (check_command, compile_check_command, proof_stages, evidence_test_command, allowed_commands)
        };
        let coding_only = |name: &str| -> Result<String> {
            if mode.is_read_only() {
                Ok(env::var(name).unwrap_or_default())
            } else {
                required(name)
            }
        };
        let max_model_rounds = env::var("AGENT_WORKER_MAX_MODEL_ROUNDS").unwrap_or_else(|_| "32".into())
            .parse::<usize>().context("AGENT_WORKER_MAX_MODEL_ROUNDS must be an integer")?;
        let max_tool_calls = env::var("AGENT_WORKER_MAX_TOOL_CALLS").unwrap_or_else(|_| "256".into())
            .parse::<usize>().context("AGENT_WORKER_MAX_TOOL_CALLS must be an integer")?;
        if !(1..=128).contains(&max_model_rounds) {
            bail!("AGENT_WORKER_MAX_MODEL_ROUNDS must be between 1 and 128");
        }
        if !(1..=4096).contains(&max_tool_calls) {
            bail!("AGENT_WORKER_MAX_TOOL_CALLS must be between 1 and 4096");
        }
        let base_ref = env::var("AGENT_WORKER_BASE_REF").unwrap_or_else(|_| "master".into());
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
            base_ref: base_ref.clone(),
            publish_base_ref: env::var("AGENT_WORKER_PUBLISH_BASE_REF").unwrap_or(base_ref),
            review_fix: env::var("AGENT_WORKER_REVIEW_FIX").ok().filter(|value| !value.is_empty())
                .map(|value| serde_json::from_str(&value)).transpose().context("invalid review fix checkout")?,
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
            gateway_mode: parse_gateway_mode(&env::var("AGENT_WORKER_GATEWAY_MODE").unwrap_or_default())?,
            max_model_rounds,
            max_tool_calls,
            task_prompt: required("AGENT_WORKER_TASK_PROMPT")?,
            check_command,
            compile_check_command,
            proof_stages,
            evidence_test_command,
            validation_image: env::var("AGENT_WORKER_VALIDATION_IMAGE").ok().filter(|image| !image.trim().is_empty()),
            allowed_commands,
            max_command_seconds: env::var("AGENT_WORKER_COMMAND_TIMEOUT_SECONDS")
                .unwrap_or_else(|_| "300".into())
                .parse()
                .context("AGENT_WORKER_COMMAND_TIMEOUT_SECONDS must be an integer")?,
            command_hard_cap_seconds: parse_command_hard_cap(&env::var("AGENT_WORKER_COMMAND_HARD_CAP_SECONDS").unwrap_or_default())?,
            tls_insecure: env::var("AGENT_WORKER_TLS_INSECURE").is_ok_and(|value| value == "true"),
            skills: skills::parse_skills_profile(&env::var("AGENT_WORKER_SKILLS").unwrap_or_default())?,
            stage_skillsets: skills::parse_stage_skillsets(&env::var("AGENT_WORKER_STAGE_SKILLSETS").unwrap_or_default())?,
            history_max_chars: history::parse_history_budget(&env::var("AGENT_WORKER_HISTORY_MAX_CHARS").unwrap_or_default())?,
            masking: parse_masking_profile(&env::var("AGENT_WORKER_MASKING").unwrap_or_default())?,
            input_budget: parse_input_budget_profile(&env::var("AGENT_WORKER_INPUT_BUDGET").unwrap_or_default())?,
            command_output: parse_command_output_profile(&env::var("AGENT_WORKER_COMMAND_OUTPUT").unwrap_or_default())?,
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

/// `AGENT_WORKER_MASKING`: the deployment's masking profile as JSON; empty means the default window.
fn parse_masking_profile(raw: &str) -> Result<Option<agent_controller_core::MaskingProfile>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let profile: agent_controller_core::MaskingProfile = serde_json::from_str(raw).context("AGENT_WORKER_MASKING is not a valid masking profile")?;
    profile.validate().map_err(|reason| anyhow!("AGENT_WORKER_MASKING: {reason}"))?;
    Ok(Some(profile))
}

/// `AGENT_WORKER_INPUT_BUDGET`: the deployment's input marks as JSON; empty means the default marks.
fn parse_input_budget_profile(raw: &str) -> Result<Option<agent_controller_core::InputBudgetProfile>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let profile: agent_controller_core::InputBudgetProfile = serde_json::from_str(raw).context("AGENT_WORKER_INPUT_BUDGET is not a valid input budget")?;
    profile.validate().map_err(|reason| anyhow!("AGENT_WORKER_INPUT_BUDGET: {reason}"))?;
    Ok(Some(profile))
}

/// The modification time every vendored file gets: 2001-01-01 00:00:00 UTC, older than any image the worker runs in.
const VENDORED_SOURCES_AGE_SECONDS: u64 = 978_307_200;

/// Sets the modification time of every file and directory below `vendor` (symlinks are left alone) to [`VENDORED_SOURCES_AGE_SECONDS`].
/// Only the time changes, never the content. A missing `vendor` directory is not an error: the repository vendors nothing.
fn age_vendored_sources(vendor: &Path) -> Result<()> {
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(VENDORED_SOURCES_AGE_SECONDS);
    let mut pending = match std::fs::symlink_metadata(vendor) {
        Ok(meta) if meta.is_dir() => vec![vendor.to_path_buf()],
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("inspect the vendor directory"),
    };
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                std::fs::File::options().write(true).open(entry.path()).and_then(|file| file.set_modified(time)).with_context(|| format!("age {}", entry.path().display()))?;
            }
        }
        std::fs::File::open(&dir).and_then(|file| file.set_modified(time)).with_context(|| format!("age {}", dir.display()))?;
    }
    Ok(())
}

/// `AGENT_WORKER_COMMAND_HARD_CAP_SECONDS`: the longest a command may run; empty means the hour it was when it was a constant.
fn parse_command_hard_cap(raw: &str) -> Result<u64> {
    if raw.trim().is_empty() {
        return Ok(command_wait::COMMAND_HARD_CAP_DEFAULT_SECONDS);
    }
    match raw.trim().parse::<u64>() {
        Ok(seconds) if seconds > 0 => Ok(seconds),
        _ => bail!("AGENT_WORKER_COMMAND_HARD_CAP_SECONDS must be a whole number of seconds above zero"),
    }
}

/// `AGENT_WORKER_COMMAND_OUTPUT`: the deployment's cut of a command output as JSON; empty means the default limit.
fn parse_command_output_profile(raw: &str) -> Result<Option<agent_controller_core::CommandOutputProfile>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let profile: agent_controller_core::CommandOutputProfile = serde_json::from_str(raw).context("AGENT_WORKER_COMMAND_OUTPUT is not a valid command output limit")?;
    profile.validate().map_err(|reason| anyhow!("AGENT_WORKER_COMMAND_OUTPUT: {reason}"))?;
    Ok(Some(profile))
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
    /// A command has run for a while and is waited for: what moved last (`output`, `cpu`) and how long nothing did. Stays in the Job log.
    CommandWaiting { command: Vec<String>, waited_seconds: u64, last_progress: String, quiet_seconds: u64 },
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
    /// REQ-SEC-003: a list command was run before or after the `write_test` stage; `tests` is the number of names it printed.
    EvidenceTestsListed { command: Vec<String>, when: String, tests: usize },
    /// REQ-SEC-003: the list command failed. The worker can repair a compile error after writing the test.
    EvidenceListUnavailable { command: Vec<String>, exit_code: i32 },
    /// REQ-SEC-003: the tests the `write_test` stage added, by the difference of the two lists; `hint_new` says whether the name the model gave is among them.
    EvidenceTestsFound { names: Vec<String>, hint_new: Option<bool> },
    /// REQ-SEC-004: the attempt cannot be proven; it ends before any model call.
    EvidenceInvalid { reason: String },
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
    /// A read-only worker repeated an unchanged pinned observation after the answer reminder.
    NoProgress { stage: String, tool: String, fingerprint: String, repeated_calls: usize },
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

/// State for detecting a repeated read-only observation without treating a changed source or an effect as repetition.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct NoProgressFingerprint {
    last: Option<String>,
    repeats: usize,
}

fn is_read_only_observation(tool: &str) -> bool {
    matches!(tool,
        "workspace__read_file" | "workspace__search"
            | "mcp__semantic_search_files" | "mcp__semantic_search_specifications"
            | "mcp__semantic_search_architecture" | "mcp__find_code_references"
            | "mcp__get_file_content" | "mcp__get_requirement" | "mcp__search_commits"
            | "mcp__explain_commit" | "mcp__get_blame" | "mcp__get_repo_tree"
    )
}

fn observation_fingerprint(stage: &str, tool: &str, arguments: &Value, result: &Value) -> String {
    use std::hash::{Hash, Hasher};
    let observation = serde_json::json!({"stage": stage, "tool": tool, "arguments": arguments, "result": result}).to_string();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    observation.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

impl NoProgressFingerprint {
    fn observe(&mut self, stage: &str, tool: &str, arguments: &Value, result: &Value) -> Option<String> {
        if !is_read_only_observation(tool) {
            self.last = None;
            self.repeats = 0;
            return None;
        }
        let fingerprint = observation_fingerprint(stage, tool, arguments, result);
        if self.last.as_deref() == Some(&fingerprint) {
            self.repeats = self.repeats.saturating_add(1);
        } else {
            self.last = Some(fingerprint.clone());
            self.repeats = 0;
        }
        (self.repeats >= 2).then_some(fingerprint)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
    /// Whatever else the endpoint reported in `usage` (for example `prompt_tokens_details.cached_tokens`). Nothing here is counted
    /// or reported to the platform; it is kept so that the run journal shows the endpoint's own account of a request.
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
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
    let sum = total.get_or_insert(Usage { prompt_tokens: Some(0), completion_tokens: Some(0), total_tokens: Some(0), extra: serde_json::Map::new() });
    sum.prompt_tokens = sum.prompt_tokens.and_then(|value| value.checked_add(input));
    sum.completion_tokens = sum.completion_tokens.and_then(|value| value.checked_add(output));
    sum.total_tokens = sum.total_tokens.and_then(|value| value.checked_add(input.checked_add(output)?));
}

/// Keep provider counters beside normalized totals. On this OpenAI-compatible response shape, prompt_tokens already
/// includes the cached portion; cache reads are descriptive and must not be added to input again.
fn provider_usage_receipt(usage: Option<&Usage>) -> Value {
    let Some(usage) = usage else { return Value::Null };
    let original = serde_json::to_value(usage).unwrap_or(Value::Null);
    model_core::provider_usage_receipt(&original)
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
    [openrouter, google].into_iter().flatten().filter(|seconds| *seconds <= limits().max_reset_wait_seconds).max()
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
    let from_headers = seconds_until_reset(headers, now).filter(|seconds| *seconds <= limits().max_reset_wait_seconds);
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

fn model_request_outcome(error: &anyhow::Error) -> &'static str {
    if error.chain().any(|cause| cause.is::<ModelDeadlineExceeded>()) {
        return "transient_failure";
    }
    if let Some(http) = error.chain().find_map(|cause| cause.downcast_ref::<ModelHttpError>()) {
        return match http.status {
            400 | 401 | 403 => "permanent_failure",
            _ => "transient_failure",
        };
    }
    if error.chain().any(|cause| {
        cause.downcast_ref::<reqwest::Error>()
            .is_some_and(|request| request.is_timeout() || request.is_connect())
    }) {
        "transient_failure"
    } else {
        "permanent_failure"
    }
}

/// The probe request of a half-open breaker ran past the deadline of its permit and was given up.
#[derive(Debug)]
pub(super) struct ModelDeadlineExceeded {
    pub seconds: u64,
}

impl std::fmt::Display for ModelDeadlineExceeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "the probe model request ran past its deadline of {} seconds", self.seconds)
    }
}

impl std::error::Error for ModelDeadlineExceeded {}

/// The model answered, and the platform could not record what the answer used. The failure is the platform's, so a run that ends with it
/// must not be reported as a failed model endpoint.
#[derive(Debug)]
pub(super) struct UsageRecordFailed(String);

impl std::fmt::Display for UsageRecordFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "the platform could not record the model response's usage: {}", self.0)
    }
}

impl std::error::Error for UsageRecordFailed {}

/// Admission refused a model request because the deployment budget is exhausted.
/// The controller uses the retry time to keep the durable intent waiting.
#[derive(Debug)]
pub(super) struct DeploymentBudgetUnavailable {
    pub retry_at: Option<String>,
    /// `deployment_budget` (the token window is full) or `circuit_breaker` (the deployment's breaker is open, REQ-PLW-017). Neither is
    /// a call to the model: neither spends an attempt of the chain.
    pub limit_source: &'static str,
}

impl std::fmt::Display for DeploymentBudgetUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.limit_source {
            "circuit_breaker" => write!(formatter, "deployment circuit breaker is open (deployment_circuit_open)"),
            _ => write!(formatter, "deployment token budget is unavailable (token_budget)"),
        }
    }
}

/// What a refused admission means to the worker, from the body of the refusal; `None` for any other refusal.
fn known_usage(usage: Option<&Usage>) -> Option<(i64, i64)> {
    usage
        .and_then(|usage| usage.prompt_tokens.zip(usage.completion_tokens))
        .and_then(|(input, output)| Some((i64::try_from(input).ok()?, i64::try_from(output).ok()?)))
}

/// The gateway refuses with the status and code of the server's admit (REQ-MGW-004), so a refusal in enforce becomes the same typed error
/// the worker raises for the server's own refusal. Anything else is the error of the call, unchanged.
fn gateway_refusal(error: anyhow::Error) -> anyhow::Error {
    let refusal = error.downcast_ref::<ModelHttpError>().and_then(|http| admission_refusal(&http.body));
    refusal.unwrap_or(error)
}

fn admission_refusal(body: &str) -> Option<anyhow::Error> {
    admission_denial(body).map(denial_error)
}

/// What a refused admission means, from the body of the refusal; `None` for any other refusal.
fn admission_denial(body: &str) -> Option<ModelCallDenial> {
    let value = serde_json::from_str::<Value>(body).ok()?;
    let retry_at = || value.get("retry_at").and_then(Value::as_str).map(str::to_owned);
    match value.get("code").and_then(Value::as_str)? {
        "token_budget" => Some(ModelCallDenial::BudgetUnavailable { retry_at: retry_at(), breaker_open: false }),
        "deployment_circuit_open" => Some(ModelCallDenial::BudgetUnavailable { retry_at: retry_at(), breaker_open: true }),
        "token_request_exceeds_budget" => Some(ModelCallDenial::ExceedsBudget {
            message: value.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
            needed_tokens: value.get("needed_tokens").and_then(Value::as_u64),
            token_limit: value.get("token_limit").and_then(Value::as_u64),
        }),
        _ => None,
    }
}

/// The typed error the worker raises for a refused admission, whoever refused it.
fn denial_error(denial: ModelCallDenial) -> anyhow::Error {
    match denial {
        ModelCallDenial::BudgetUnavailable { retry_at, breaker_open } => {
            anyhow::Error::new(DeploymentBudgetUnavailable { retry_at, limit_source: if breaker_open { "circuit_breaker" } else { "deployment_budget" } })
        }
        ModelCallDenial::ExceedsBudget { message, needed_tokens, token_limit } => anyhow::Error::new(RequestExceedsBudget { message, needed_tokens, token_limit }),
    }
}

fn admission_journal_outcome(error: &anyhow::Error) -> &'static str {
    if error.is::<RequestExceedsBudget>() {
        return "budget_refused";
    }
    if let Some(refusal) = error.downcast_ref::<DeploymentBudgetUnavailable>() {
        return if refusal.limit_source == "deployment_budget" { "budget_refused" } else { "circuit_open" };
    }
    "admission_refused"
}

impl std::error::Error for DeploymentBudgetUnavailable {}

/// Admission refused a model request because it needs more tokens than the whole token limit of the deployment
/// (`token_request_exceeds_budget`). No window ever admits it, so the attempt is not retried.
#[derive(Debug)]
pub(super) struct RequestExceedsBudget {
    pub message: String,
    pub needed_tokens: Option<u64>,
    pub token_limit: Option<u64>,
}

impl std::fmt::Display for RequestExceedsBudget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "model request is larger than the whole deployment token limit (token_request_exceeds_budget): {}", self.message)
    }
}

impl std::error::Error for RequestExceedsBudget {}

/// The part of a coding request that must be sent does not fit under the upper mark of the deployment's input budget, after every completed
/// read-only result that could be replaced has been (REQ-MAR-006). Refused before the request is admitted or sent: no window mends it.
#[derive(Debug)]
pub(super) struct RequestExceedsInputBound {
    pub chars: usize,
    pub high_chars: usize,
}

impl std::fmt::Display for RequestExceedsInputBound {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "the input of a coding request is {} characters after every old read-only result was replaced by a pointer, over the upper mark of {} (input_budget_exceeded)", self.chars, self.high_chars)
    }
}

impl std::error::Error for RequestExceedsInputBound {}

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
        let message = match budget.limit_source {
            "circuit_breaker" => "provider_unavailable: the deployment circuit breaker is open",
            _ => "provider_unavailable: deployment token budget is exhausted",
        };
        return Some(AttemptFailure::new(
            "provider_unavailable",
            message.to_owned(),
            json!({ "status": 429, "retry_after_seconds": retry_after_seconds, "retry_at": budget.retry_at, "limit_source": budget.limit_source }),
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
    if error.chain().any(|cause| cause.is::<ModelDeadlineExceeded>()) {
        return Some(AttemptFailure::new("provider_unavailable", "provider_unavailable: the probe model request ran past its deadline".to_owned(), json!({ "status": null, "message": "probe deadline" })));
    }
    None
}

/// The attempt asked for more tokens than the whole limit of its deployment: its own class, because waiting does not mend it.
/// The same class holds a request whose part that must be sent is over the deployment's input bound (REQ-MAR-006).
fn request_too_large(error: &anyhow::Error) -> Option<AttemptFailure> {
    if let Some(bound) = error.chain().find_map(|cause| cause.downcast_ref::<RequestExceedsInputBound>()) {
        return Some(AttemptFailure::new(
            "request_too_large",
            format!("request_too_large: {bound}"),
            json!({ "reason": "input_budget_exceeded", "input_chars": bound.chars, "high_chars": bound.high_chars, "next_action": "raise the input marks of the deployment or shorten the task; waiting does not mend it" }),
        ));
    }
    let refusal = error.chain().find_map(|cause| cause.downcast_ref::<RequestExceedsBudget>())?;
    Some(AttemptFailure::new(
        "request_too_large",
        format!("request_too_large: {}", refusal.message),
        json!({ "needed_tokens": refusal.needed_tokens, "token_limit": refusal.token_limit, "message": tail(&refusal.message, 500) }),
    ))
}

/// The run's error, with the provider's failure made the attempt's own class; an error that already is the attempt's
/// own failure (a plan that could not be verified, a check that failed) keeps its class.
fn with_provider_class(error: anyhow::Error, repository_limit: Option<u64>) -> anyhow::Error {
    if attempt_failure_of(&error).is_none() && let Some(failure) = request_too_large(&error) {
        return anyhow::Error::new(failure);
    }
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

    fn request_body(&self, messages: &[Value], tools: &[Value], tool_choice: Option<Value>, output_cap: Option<u64>) -> Value {
        let mut request = json!({"model": self.model, "messages": messages, "tools": tools, "stream": true, "stream_options": { "include_usage": true }});
        if let Some(tool_choice) = tool_choice { request["tool_choice"] = tool_choice; }
        if let Some(output_cap) = output_cap { request["max_tokens"] = json!(output_cap); }
        request
    }

    /// The sizes of a request and the estimate of its input. The estimate is `model-core`'s: the Model Gateway reads the same function, so the worker and
    /// the gateway cannot estimate one request differently.
    fn request_measurements(request: &Value) -> Result<Value> {
        model_core::request_measurements(request).context("measure the final model request")
    }

    #[cfg(test)]
    async fn stream_chat_with_output_cap(&self, messages: &[Value], tools: &[Value], tool_choice: Option<Value>, output_cap: Option<u64>) -> Result<AssistantTurn> {
        let request = self.request_body(messages, tools, tool_choice, output_cap);
        self.stream_chat_request(request, None, GatewayMode::Direct, &mut None).await
    }

    async fn stream_chat_request(&self, request: Value, identity: Option<(&str, &str)>, mode: GatewayMode, provider_contact: &mut Option<&'static str>) -> Result<AssistantTurn> {
        let mut outbound = self.client.post(&self.url).bearer_auth(&self.api_key).json(&request);
        if let Some((request_key, origin)) = identity {
            outbound = outbound.header("X-Request-Key", request_key).header("X-Request-Origin", origin);
        }
        let response = outbound
            .send()
            .await
            .map_err(|error| if error.is_connect() {
                anyhow::Error::new(ModelConnectionError(error))
            } else {
                anyhow::Error::new(error)
            })
            .context("send OpenAI-compatible chat request")?;
        *provider_contact = if mode == GatewayMode::Direct {
            Some("confirmed")
        } else {
            match response.headers().get("x-aep-provider-contact").map(|header| header.as_bytes()) {
                Some(b"confirmed") => Some("confirmed"),
                Some(b"not_sent") => Some("not_sent"),
                _ => None,
            }
        };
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
        || matches!(name,
            "mcp__get_merge_request" | "mcp__get_merge_request_feedback" | "mcp__get_diff"
                | "mcp__list_comments" | "mcp__list_replies" | "mcp__list_review_task_history"
                | "mcp__post_comment" | "mcp__transition_review_task"
        )
        // Reading code by words: offered to the coding stages so the model finds the file of a task without
        // walking the tree by hand (locate-economy, REQ-CFB-006). Read-only.
        || name == "mcp__search_code"
        || (name.starts_with("mcp__external__") && name.len() > "mcp__external__".len())
}

fn permitted_worker_mcp_tools(tools: Vec<Value>) -> Vec<Value> {
    tools
        .into_iter()
        .filter(|tool| {
            tool["function"]["name"]
                .as_str()
                .is_some_and(worker_mcp_tool_allowed)
        })
        .collect()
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

/// The worker's MCP session. A clone shares the session, so whoever reports a model call's usage (the gate) speaks on the same session as the
/// tool loop, and the platform sees no second `initialize`. The calls are one at a time, as they were when the worker owned the session.
#[derive(Clone)]
struct McpBridge {
    client: Client,
    session: std::sync::Arc<tokio::sync::Mutex<McpSessionState>>,
}

impl McpBridge {
    fn new(config: &WorkerConfig) -> Result<Self> {
        let state = McpSessionState::new(config)?;
        Ok(Self { client: state.client.clone(), session: std::sync::Arc::new(tokio::sync::Mutex::new(state)) })
    }

    /// Whether both handles are the one session.
    #[cfg(test)]
    fn shares_session_with(&self, other: &McpBridge) -> bool {
        std::sync::Arc::ptr_eq(&self.session, &other.session)
    }

    async fn initialize(&self) -> Result<()> {
        self.session.lock().await.initialize().await
    }

    async fn tools(&self) -> Result<Vec<Value>> {
        self.session.lock().await.tools().await
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<Value> {
        self.session.lock().await.call(name, arguments).await
    }
}

struct McpSessionState {
    client: Client,
    url: String,
    token: String,
    session_id: Option<String>,
    next_id: u64,
}

impl McpSessionState {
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
    if failure.class == "stuck" {
        let reason = failure.data.get("reason").and_then(Value::as_str)
            .unwrap_or("the worker exhausted a pinned profile budget or repeated work without progress");
        let next_action = failure.data.get("next_action").and_then(Value::as_str)
            .unwrap_or("revise the task or its pinned limits before starting another run");
        return Some(("failed", truncate(&format!("{reason}; {next_action}. Run {run_id}.")), "no_progress"));
    }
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
    tool_calls_exhausted: bool,
    tool_calls_used: usize,
    rounds_used: usize,
    rounds_limit: usize,
    tool_calls_limit: usize,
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

use agent_controller_core::evidence::{check_output_is_compile_error, evidence_verdict, EvidenceVerdict, TestTally};

/// REQ-ACI-011: the class of an attempt whose check failed, from what the attempt did. Nothing edited
/// says why (refused calls, an exhausted budget, or simply no call); something edited is judged by
/// the log of the check.
fn classify_failed_check(edited: bool, signals: &EditSignals, exit_code: i32, output: &str) -> (&'static str, Value) {
    if !edited {
        if signals.refused_edit_calls > 0 {
            return ("invalid_call", json!({ "refused_calls": signals.refused_edit_calls, "last_refusal": signals.last_refusal }));
        }
        if signals.rounds_exhausted {
            return ("stuck", json!({
                "reason": "the pinned profile model-round budget is exhausted",
                "budget": "rounds",
                "spent": signals.rounds_used,
                "limit": signals.rounds_limit,
                "remaining": signals.rounds_limit.saturating_sub(signals.rounds_used),
                "next_action": "revise the task or its pinned limits; this retry chain will not repeat the exhausted budget"
            }));
        }
        if signals.tool_calls_exhausted {
            return ("stuck", json!({
                "reason": "the pinned profile tool-call budget is exhausted",
                "budget": "tool_calls",
                "spent": signals.tool_calls_used,
                "limit": signals.tool_calls_limit,
                "remaining": signals.tool_calls_limit.saturating_sub(signals.tool_calls_used),
                "next_action": "revise the task or its pinned limits; this retry chain will not repeat the exhausted budget"
            }));
        }
        return ("no_edit", json!({}));
    }
    let class = if check_output_is_compile_error(output) { "compile_error" } else { "test_failed" };
    (class, json!({ "exit_code": exit_code, "output_tail": tail(output, limits().max_failure_evidence) }))
}

/// How the task's evidence test is run when the deployment names no other runner (ACI28 path A).
pub const DEFAULT_EVIDENCE_TEST_COMMAND: &str = "cargo test -p {package} {name}";

/// The task's evidence test as the `write_test` stage named it (ACI28 path A, REQ-ACI-015).
#[derive(Clone, Debug, Eq, PartialEq)]
struct EvidenceTest {
    package: String,
    name: String,
}

fn declared_check_verdict(exit_code: i32, output: &str, declared: bool) -> EvidenceVerdict {
    if !declared {
        return evidence_verdict(exit_code, output);
    }
    if exit_code == 0 {
        EvidenceVerdict::Green(TestTally { passed: 1, failed: 0 })
    } else {
        EvidenceVerdict::Red(TestTally { passed: 0, failed: 1 })
    }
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
    /// Directories of workspace members the task names, part of the same area: a plan may enter an existing file
    /// under one even though the pack shows no file of that crate.
    scope_dirs: Vec<String>,
    /// How the previous attempt of this task failed, filled with the context (REQ-ACI-011).
    previous_failure: Option<PreviousFailure>,
    /// REQ-ACI-039: the platform's decision of the commands that prove a path-A task, read from the context pack; empty when the pack has none.
    evidence_commands: Vec<evidence_tests::EvidenceCommand>,
    /// REQ-SEC-004: what the platform decided about the proof command of the edit scope, from the context pack.
    evidence_decision: Option<evidence_tests::Decision>,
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
    /// The history of a session resumed through the `AgentRuntime` contract: the messages of its checkpoint, which the run goes on from
    /// instead of building the history of a new attempt.
    resume_messages: Option<Vec<Value>>,
    checkpoint_continuation: bool,
    /// The base commit a restored continuation publishes against; `None` for a
    /// fresh run, whose artifact is the last commit it makes.
    restored_base: Option<String>,
    terminal_usage: Option<(u64, u64)>,
    known_usage_count: u64,
    /// Calls whose completed read-only results the bound on the input of a coding request has replaced by pointers
    /// (REQ-MAR-006). Remembered from step to step, so the request keeps its bytes between steps and the provider's prefix cache
    /// is lost once per step, not every round. Never read by the loop's history or its checkpoint.
    input_compacted: std::collections::BTreeSet<String>,
    /// Where the milestones of this attempt go to be sent to the platform (task 5.1); `None` until the relay starts.
    events_tx: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    events_relay: Option<tokio::task::JoinHandle<()>>,
    /// The detailed journal of this run (REQ-ARJ-002): off unless the platform says the run was created with it on.
    journal: journal::Journal,
    /// What the `AgentRuntime` wrapper watches and controls; empty when the worker runs on its own.
    tap: RuntimeTap,
    /// Model calls asked for so far, the round the gate is told.
    model_calls: u32,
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
        init_limits().map_err(|error| anyhow::anyhow!("invalid AGENT_WORKER_* harness limits: {error}"))?;
        let model = OpenAiCompatibleAdapter::new(&config)?;
        let mcp = McpBridge::new(&config)?;
        Ok(Self {
            config,
            model,
            mcp,
            scope_paths: Vec::new(),
            scope_dirs: Vec::new(),
            previous_failure: None,
            evidence_commands: Vec::new(),
            evidence_decision: None,
            check_rank: std::sync::atomic::AtomicUsize::new(0),
            check_tiers: std::sync::atomic::AtomicUsize::new(0),
            advisor_consultations_used: 0,
            repo_wait_limit_seconds: None,
            resume_state: None,
            resume_messages: None,
            checkpoint_continuation: false,
            restored_base: None,
            terminal_usage: Some((0, 0)),
            known_usage_count: 0,
            input_compacted: std::collections::BTreeSet::new(),
            events_tx: None,
            events_relay: None,
            journal: journal::Journal::off(),
            tap: RuntimeTap::default(),
            model_calls: 0,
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
        if self.config.mode == WorkerMode::Review {
            return self.run_review().await;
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
        if let Some(fix) = &self.config.review_fix
            && self.head_sha().await? != fix.head_sha
        {
            bail!("review fix source moved before the worker checked it out");
        }
        self.emit(HarnessEvent::CheckoutCompleted {
            reference: self.config.base_ref.clone(),
        });
        // The repository's own settings, from the commit just cloned: before the model edits anything and before a
        // checkpoint of an earlier attempt is put back, so neither can change them.
        self.apply_repo_settings().await?;
        self.mcp.initialize().await?;
        if self.config.review_fix.is_none() {
            self.restore_best_checkpoint().await?;
            self.checkpoint_workspace("checkout completed").await?;
        }
        let mcp_tools = permitted_worker_mcp_tools(self.mcp.tools().await?);
        let tools = local_tool_definitions()
            .into_iter()
            .chain(mcp_tools)
            .collect::<Vec<_>>();

        // The process the controller resolved from the profile's `process_ref` (REQ-ACI-018), the
        // built-in default when it sent none; the executor walks it, the host below gives stages effect.
        let process = self.process();
        let checkpoint_continuation = self.checkpoint_continuation;
        let resume_state = self.resume_state.take();
        let resumed_messages = self.resume_messages.take();
        let mut host = CodingStages::new(self, resumed_messages.clone().unwrap_or_default(), tools);
        host.history_resumed = resumed_messages.is_some();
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
        // A restored continuation already has the checkpoint's change committed
        // by the platform. A clean working tree is then not a no-op: the diff
        // against the interrupted run's base is the artifact to publish.
        let uncommitted = self.has_changes().await?;
        let restored_work = match &self.restored_base {
            Some(base) => !self.diff_is_empty(base).await?,
            None => false,
        };
        if !changed && !uncommitted && !restored_work {
            let reason = "check passed and the model produced no workspace diff";
            let outcome = if self.config.review_fix.is_some() { "review_fix_no_progress" } else { "verified_noop" };
            self.emit(HarnessEvent::NoOp {
                reason: reason.into(),
            });
            self.report_terminal("completed", reason, outcome).await?;
            self.emit(HarnessEvent::Finished {
                outcome: outcome.into(),
            });
            return Ok(());
        }
        let sha = if uncommitted { self.commit_workspace().await? } else { self.head_sha().await? };
        self.emit(HarnessEvent::Committed { sha: sha.clone() });
        let (branch, merge_request_id, published_commit) = self.publish_artifact(&sha).await?;
        if self.config.review_fix.is_some() {
            self.report_terminal(
                "completed",
                &format!("applied review fix {published_commit} in {branch} for merge request {merge_request_id}"),
                "review_fix_applied",
            ).await?;
            self.emit(HarnessEvent::Finished { outcome: "review_fix_applied".into() });
            return Ok(());
        }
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
        if let Some(fix) = &self.config.review_fix {
            let applied = self.mcp.call("mcp__apply_review_fix", json!({
                "repo_id": self.config.repository_id,
                "merge_request_id": fix.merge_request_id,
                "message": "managed worker: apply confirmed review fix",
                "files": files,
            })).await.context("apply managed review fix")?;
            let result = structured_result(&applied);
            let branch = result["branch"].as_str().ok_or_else(|| anyhow!("apply_review_fix returned no branch"))?;
            let commit = result["commit"].as_str().ok_or_else(|| anyhow!("apply_review_fix returned no commit"))?;
            return Ok((branch.to_owned(), fix.merge_request_id.clone(), commit.to_owned()));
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
                    "base_ref": self.config.publish_base_ref,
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
                    "target_branch": self.config.publish_base_ref,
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
            .run_sandbox_command(&match &self.restored_base {
                Some(base) => git_name_status_args(&[base.as_str(), "HEAD"]),
                None => git_name_status_args(&["HEAD^", "HEAD"]),
            })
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
        let changed_files = checkpoint_changes(
            status["output"].as_str().unwrap_or_default(),
            untracked["output"].as_str().unwrap_or_default(),
        )?;
        let mut artifacts = Vec::new();
        let mut file_state = Vec::new();
        for (kind, path) in &changed_files {
            match kind.as_str() {
                "A" | "M" => {
                let bytes = std::fs::read(self.config.workspace.join(path))
                    .with_context(|| format!("read checkpoint artifact {path}"))?;
                let blob_sha = git_blob_sha(&bytes, &self.config.workspace)
                    .with_context(|| format!("hash checkpoint artifact {path}"))?;
                artifacts.push(json!({
                    "path": path,
                    "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                    "required": true,
                    "content_type": "application/octet-stream"
                }));
                file_state.push(json!({ "path": path, "git_blob_sha": blob_sha }));
                }
                "D" => {
                    artifacts.push(json!({"path": path, "is_deleted": true, "required": true}));
                    file_state.push(json!({ "path": path, "deleted": true }));
                }
                other => bail!("unsupported checkpoint status {other} for {path}"),
            }
        }
        let mut manifest = json!({
            "repository": { "source_sha": source_sha },
            "task_prompt": self.config.task_prompt,
            "next_step": reason,
            "verification": {
                "rank": self.check_rank.load(std::sync::atomic::Ordering::SeqCst),
                "tiers": self.check_tiers.load(std::sync::atomic::Ordering::SeqCst),
            },
        });
        if let Some(mut process_state) = process_state {
            process_state["next"] = json!(reason);
            process_state["files"] = json!(file_state);
            process_state["source_hashes"]["repository_base_sha"] = json!(source_sha);
            let pinned_sources = self.config.stage_skillsets.iter().map(|pin| {
                let content = serde_json::to_vec(&pin.content).context("serialize pinned stage skillset for checkpoint")?;
                let content_sha = git_blob_sha(&content, &self.config.workspace).context("hash pinned stage skillset for checkpoint")?;
                Ok(json!({ "skillset": pin.skillset, "version": pin.version, "content_sha": content_sha }))
            }).collect::<Result<Vec<_>>>()?;
            process_state["source_hashes"]["stage_skillsets"] = json!(pinned_sources);
            let bytes = serde_json::to_vec(&process_state).map_or(usize::MAX, |value| value.len());
            if bytes > limits().max_process_state_bytes {
                return Err(MandatoryCheckpointStateTooLarge { bytes }.into());
            }
            let summary = json!({
                "kind": "deterministic_checkpoint_summary",
                "is_evidence": false,
                "goal": process_state["goal"].as_str().unwrap_or_default().chars().take(512).collect::<String>(),
                "next": reason,
                "plan": process_state["current_plan"],
                "files": file_state.iter().map(|file| file["path"].clone()).collect::<Vec<_>>(),
            });
            self.journal.record("note", None, json!({ "note": "checkpoint_summary", "summary": summary }));
            let journal_cursor = self.journal.cursor();
            process_state["journal_cursor"] = json!(journal_cursor);
            process_state["journal_range"] = json!({
                "from_seq": if journal_cursor > 0 { Some(1) } else { None },
                "through_seq": if journal_cursor > 0 { Some(journal_cursor) } else { None },
            });
            manifest["summary_checkpoint"] = summary;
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
        // A continuation run's workspace was already restored by the platform
        // from this checkpoint, so its HEAD is the restored commit, not the
        // checkpoint's source_sha. Applying the artifacts again is wrong; what
        // matters is resuming the process stages from the stored state.
        let workspace_restored = reply["workspace_restored"].as_bool() == Some(true);
        let head = self.run_sandbox_command(&["git".into(), "rev-parse".into(), "HEAD".into()]).await?;
        let head = head["output"].as_str().unwrap_or_default().trim().to_owned();
        if !workspace_restored && checkpoint["manifest"]["repository"]["source_sha"].as_str() != Some(head.as_str()) {
            self.emit(HarnessEvent::CheckpointNotRestored { id, reason: "it was taken on another base commit".into() });
            return Ok(());
        }
        let mut files = 0;
        for artifact in checkpoint["artifacts"].as_array().into_iter().flatten().filter(|_| !workspace_restored) {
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
            if workspace_restored {
                let base = checkpoint["manifest"]["repository"]["source_sha"].as_str().unwrap_or_default();
                self.ensure_restored_base(base).await?;
                self.restored_base = Some(base.to_owned());
            }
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

    /// Adds the usage a response reported to the totals sent with the terminal transition.
    fn add_known_usage(&mut self, usage: Option<&Usage>) {
        if let Some((input, output)) = known_usage(usage) {
            self.known_usage_count = self.known_usage_count.saturating_add(1);
            self.terminal_usage = self.terminal_usage.and_then(|(sum_input, sum_output)| {
                sum_input.checked_add(input as u64).zip(sum_output.checked_add(output as u64))
            });
        }
    }

    async fn managed_model_turn(&mut self, origin: &str, messages: &[Value], tools: &[Value], tool_choice: Option<Value>) -> Result<AssistantTurn> {
        let model = self.model.clone();
        self.managed_model_turn_for(&model, origin, None, messages, tools, tool_choice).await
    }

    async fn managed_model_turn_for(&mut self, model: &OpenAiCompatibleAdapter, origin: &str, deployment_catalog_entity_id: Option<&str>, messages: &[Value], tools: &[Value], tool_choice: Option<Value>) -> Result<AssistantTurn> {
        let request_key = format!("{}:{}", self.config.agent_run_id, uuid::Uuid::new_v4());
        let mut compacted_messages = messages.to_vec();
        let (pinned_observations_reused, pinned_observation_chars_saved) =
            deduplicate_pinned_read_observations(&mut compacted_messages, &self.config.repository_id);
        let (agreement_contexts_deduplicated, agreement_chars_saved) = deduplicate_agreement_context(&mut compacted_messages);
        // REQ-HTE-001: only the copy sent to the model is masked; the caller's history and its checkpoint keep every result whole.
        // A deployment without a `masking` profile masks nothing: a rewritten old result changes the request from that message on, and
        // the provider's prefix cache is lost from there (`evidence/cache-3-2.md`). The profile is for an endpoint without such a cache.
        let (observations_masked, observation_chars_saved) = match self.config.masking {
            Some(profile) if masks_old_observations(origin) => {
                mask_old_read_only_observations(&mut compacted_messages, profile, &self.config.repository_id, &self.config.agent_run_id, self.journal.enabled())
            }
            _ => (0, 0)
        };
        if observations_masked > 0 {
            self.emit(HarnessEvent::ToolHistoryTrimmed { results: observations_masked, chars: observation_chars_saved });
        }
        // REQ-MAR-006: the input of a coding request is bounded before it is admitted or sent. Over the upper mark, old completed read-only
        // results are replaced by pointers in one step, down to the lower mark; the calls replaced are remembered, so until the next step
        // the request only grows at its end. Without marks on the deployment, the defaults apply.
        let input_bound = if origin == "coding-edit" {
            let budget = self.config.input_budget.unwrap_or_default();
            let journal_enabled = self.journal.enabled();
            let bound = bound_request_input(&mut compacted_messages, tools, budget, &mut self.input_compacted, &self.config.repository_id, &self.config.agent_run_id, journal_enabled);
            if let Some((results, chars)) = bound.step {
                self.emit(HarnessEvent::ToolHistoryTrimmed { results, chars });
                self.journal.record("note", Some(self.journal.current_round() + 1), json!({ "note": "tool_history_trimmed", "results": results, "chars": chars, "input_chars": bound.chars, "high_chars": budget.high_chars, "low_chars": budget.low_chars }));
            }
            if bound.chars > budget.high_chars {
                return Err(anyhow::Error::new(RequestExceedsInputBound { chars: bound.chars, high_chars: budget.high_chars }));
            }
            Some(bound)
        } else {
            None
        };
        let messages = compacted_messages.as_slice();
        let admission_body = model.request_body(messages, tools, tool_choice.clone(), None);
        let admission_measurements = OpenAiCompatibleAdapter::request_measurements(&admission_body)?;
        let estimated_input_tokens = i64::try_from(admission_measurements["estimated_input_tokens"].as_u64().unwrap_or(0))
            .context("managed model input estimate exceeds the admission API range")?;
        // REQ-MGW-008: in enforce the gateway admits, caps the output and writes the ledger, so the worker sends the request and
        // nothing else; a second admit or a report here would be the conflicting repeat the ledger refuses.
        let gateway_admits = self.config.gateway_mode == GatewayMode::Enforce;
        // REQ-ART-001: the platform's check in front of the call is the gate the session was given, or the worker's own. A session may ask the
        // worker to stop first (D3): the call is not made, and the run is neither failed nor reported.
        match self.tap.stop.load(std::sync::atomic::Ordering::SeqCst) {
            0 => {}
            1 => return Err(anyhow::Error::new(StopRequested(StopReason::Paused))),
            _ => return Err(anyhow::Error::new(StopRequested(StopReason::Cancelled))),
        }
        let platform_gate = gate::PlatformModelGate::new(&self.config, self.mcp.clone());
        let given_gate = self.tap.gate.clone();
        let gate: &dyn ModelCallGate = given_gate.as_deref().unwrap_or(&platform_gate);
        let gate_error = |error: adapter_contracts::Error| if given_gate.is_some() { anyhow::Error::new(error) } else { platform_gate.recover(error) };
        let gate_call = ModelCallRequest {
            call_key: request_key.clone(),
            round: self.model_calls,
            origin: origin.to_owned(),
            deployment_id: deployment_catalog_entity_id.map(str::to_owned),
            estimated_input_tokens: u64::try_from(estimated_input_tokens).ok(),
        };
        self.model_calls = self.model_calls.saturating_add(1);
        let journal_round = if origin.starts_with("advisor") { self.journal.current_round() } else { self.journal.begin_round() };
        let admission = match gate.admit(&gate_call).await {
            Ok(ModelCallAdmission::Allowed { max_output_tokens, probe_deadline_seconds }) => Ok((max_output_tokens, probe_deadline_seconds)),
            Ok(ModelCallAdmission::Denied(denial)) => Err(denial_error(denial)),
            Err(error) => Err(gate_error(error)),
        };
        let (output_cap, probe_deadline) = match admission {
            Ok(admission) => admission,
            Err(error) => {
                if self.journal.enabled() {
                    self.journal.record("model_response", Some(journal_round), json!({
                        "origin": origin, "request_key": request_key, "deployment_catalog_entity_id": deployment_catalog_entity_id,
                        "provider_contact": "not_sent", "outcome": admission_journal_outcome(&error), "usage_state": "not_applicable",
                        "error": format!("{error:#}"),
                    }));
                }
                return Err(error);
            }
        };
        let request_body = model.request_body(messages, tools, tool_choice.clone(), output_cap);
        let request_measurements = OpenAiCompatibleAdapter::request_measurements(&request_body)?;
        // Measurements describe the exact serialized body sent below. Token estimates stay distinct from provider-reported usage.
        if self.journal.enabled() {
            self.journal.record("model_request", Some(journal_round), json!({
                "origin": origin, "request_key": request_key, "deployment_catalog_entity_id": deployment_catalog_entity_id,
                "model": model.model, "messages": messages, "tools": tools, "tool_choice": tool_choice, "max_output_tokens": output_cap,
                "request_measurements": request_measurements,
                "agreement_contexts_deduplicated": agreement_contexts_deduplicated,
                "agreement_chars_saved": agreement_chars_saved,
                "pinned_observations_reused": pinned_observations_reused,
                "pinned_observation_chars_saved": pinned_observation_chars_saved,
                "observations_masked": observations_masked,
                "observation_chars_saved": observation_chars_saved,
                "input_chars": input_bound.as_ref().map(|bound| bound.chars),
                "input_results_replaced": input_bound.as_ref().map(|bound| bound.replaced),
                "input_compaction_step": input_bound.as_ref().and_then(|bound| bound.step).map(|(results, chars)| json!({ "results": results, "chars": chars })),
            }));
        }
        let started = std::time::Instant::now();
        // REQ-PLW-017: the request that holds the probe permit of a half-open breaker may run only as long as the permit lives; past that
        // it is given up as a temporary failure, so a stream that never ends cannot hold the breaker.
        let mut provider_contact = None;
        let call = model.stream_chat_request(request_body, Some((&request_key, origin)), self.config.gateway_mode, &mut provider_contact);
        let result = match probe_deadline {
            Some(seconds) => match tokio::time::timeout(std::time::Duration::from_secs(seconds), call).await {
                Ok(result) => result,
                Err(_) => Err(anyhow::Error::new(ModelDeadlineExceeded { seconds })),
            },
            None => call.await,
        };
        if self.journal.enabled() {
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let mut body = match &result {
                Ok(turn) => json!({ "origin": origin, "request_key": request_key, "text": turn.text, "tool_calls": turn.tool_calls, "usage": turn.usage, "duration_ms": duration_ms }),
                Err(error) => {
                    let http_status = error.chain().find_map(|cause| cause.downcast_ref::<ModelHttpError>()).map(|http| http.status);
                    json!({ "origin": origin, "request_key": request_key, "error": format!("{error:#}"), "http_status": http_status, "duration_ms": duration_ms })
                }
            };
            body["provider_contact"] = json!(provider_contact.unwrap_or("unknown"));
            body["deployment_catalog_entity_id"] = json!(deployment_catalog_entity_id);
            body["outcome"] = json!(match (&result, provider_contact) {
                (Ok(_), _) => "success",
                (Err(error), Some("not_sent")) => error.downcast_ref::<ModelHttpError>()
                    .and_then(|http| admission_refusal(&http.body))
                    .as_ref()
                    .map_or("admission_refused", admission_journal_outcome),
                (Err(error), Some("confirmed")) if error.is::<ModelHttpError>() => "provider_error",
                (Err(_), Some("confirmed")) => "response_incomplete",
                (Err(_), _) => "outcome_unknown",
            });
            body["usage_state"] = json!(match (&result, provider_contact) {
                (_, Some("not_sent")) => "not_applicable",
                (Ok(turn), _) if known_usage(turn.usage.as_ref()).is_some() => "reported",
                _ => "unknown",
            });
            self.journal.record("model_response", Some(journal_round), body);
        }
        match result {
            Ok(mut turn) => {
                // In enforce the ledger row is the gateway's and the gate's settle is empty; the run's own totals follow what the stream
                // reported either way.
                let usage = RuntimeUsage {
                    input_tokens: turn.usage.as_ref().and_then(|usage| usage.prompt_tokens),
                    output_tokens: turn.usage.as_ref().and_then(|usage| usage.completion_tokens),
                    reported_cost_micros: None,
                    source: None,
                };
                gate.settle(&gate_call, ModelCallOutcome::Completed { usage, receipt: Some(provider_usage_receipt(turn.usage.as_ref())) })
                    .await
                    .map_err(gate_error)
                    .map_err(|error| anyhow::Error::new(UsageRecordFailed(format!("{error:#}"))))?;
                self.add_known_usage(turn.usage.as_ref());
                turn.request_key = request_key;
                Ok(turn)
            }
            Err(error) => {
                let failure = if model_request_outcome(&error) == "transient_failure" { ModelCallFailure::Transient } else { ModelCallFailure::Permanent };
                gate.settle(&gate_call, ModelCallOutcome::Failed { failure, reason: format!("{error:#}") })
                    .await
                    .map_err(gate_error)
                    .context("persist model request outcome after an incomplete response")?;
                Err(if gateway_admits && provider_contact != Some("confirmed") { gateway_refusal(error) } else { error })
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
        // The worker image builds the dependencies of the repository ahead of the check (ops task 457de7ab). Cargo rebuilds a vendored
        // crate whose files are newer than that build, and a fresh clone makes every file new, so the clone is aged to before the image.
        if env::var("AGENT_WORKER_AGE_VENDORED_SOURCES").is_ok_and(|value| value == "true") {
            let vendor = self.config.workspace.join("vendor");
            tokio::task::spawn_blocking(move || age_vendored_sources(&vendor)).await.context("age the vendored sources")??;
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
                }
                let content = fs::read_to_string(&path).await.context("read workspace file for edit")?;
                let occurrences = content.matches(old_string).count();
                if occurrences != 1 {
                    bail!(
                        "old_string must occur exactly once in {}; found {occurrences} occurrence(s)",
                        path.display()
                    );
                }
                let updated = content.replacen(old_string, new_string, 1);
                fs::write(&path, updated).await.context("write workspace file after edit")?;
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
                let limit = self.config.command_output.unwrap_or_default().max_bytes;
                self.run_sandbox_command_cut(&command, |output| truncate_command_output(output, limit)).await
            }
            // REQ-MAR-015: the fixed, profile-pinned compile check. Nothing the model wrote takes part:
            // a refusal of the pinned command by allowed_commands and a profile that pins none are
            // both errors with the reason, which the tool loop journals and shows in the model's context.
            "workspace__check_compilation" => {
                let command = self.config.compile_check_command.clone();
                if command.is_empty() {
                    bail!("this profile pins no compile-check command; name one as AGENT_WORKER_COMPILE_CHECK_COMMAND (the controller passes its APP_WORKER_COMPILE_CHECK_COMMAND through) or `compile_check_command` in .platform/agent.yaml of the repository");
                }
                let limit = self.config.command_output.unwrap_or_default().max_bytes;
                self.run_sandbox_command_cut(&command, |output| truncate_command_output(output, limit)).await
            }
            _ => bail!("unknown worker tool {name}"),
        }
    }

    /// Finds an exact piece of text in the files of the checkout, so a model that was not shown the code it
    /// needs can look for it. A fixed string, never a pattern; no shell. Tracked and new files only (what
    /// `.gitignore` hides, `target/` and `node_modules/` included, is not searched). A few lines per file and
    /// a cap on the whole answer keep a common word from filling the model's history.
    async fn search_workspace(&self, pattern: &str, path: Option<&str>) -> Result<Value> {
        let pattern = pattern.trim();
        if !(2..=limits().search_pattern_max_chars).contains(&pattern.chars().count()) || pattern.contains('\n') {
            bail!("pattern must be one line of 2 to {} characters", limits().search_pattern_max_chars);
        }
        let mut command = Command::new("git");
        command.args(["--literal-pathspecs", "grep", "-n", "-I", "-F", "--untracked", "--exclude-standard", "--no-color", "-e", pattern]);
        if let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) {
            self.safe_path(path)?;
            command.args(["--", path]);
        }
        let output = timeout(
            Duration::from_secs(self.config.max_command_seconds),
            command.current_dir(&self.config.workspace).stdin(Stdio::null()).kill_on_drop(true).output(),
        )
        .await
        .context("search exceeded its policy deadline")?
        .context("start the search")?;
        // `git grep` exits 1 when nothing matches; any other failure is a real error.
        if !output.status.success() && output.status.code() != Some(1) {
            bail!("search failed: {}", truncate(&String::from_utf8_lossy(&output.stderr)));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut matches: Vec<Value> = Vec::new();
        let (mut total, mut files, mut last_file, mut in_file) = (0usize, 0usize, String::new(), 0usize);
        for line in text.lines() {
            let mut parts = line.splitn(3, ':');
            let (Some(file), Some(number), Some(found)) = (parts.next(), parts.next(), parts.next()) else { continue };
            total += 1;
            if file != last_file {
                files += 1;
                last_file = file.to_owned();
                in_file = 0;
            }
            in_file += 1;
            if in_file <= limits().search_lines_per_file && matches.len() < limits().search_max_matches {
                matches.push(json!({ "path": file, "line": number.parse::<u64>().unwrap_or(0), "text": found.trim().chars().take(limits().search_line_max_chars).collect::<String>() }));
            }
        }
        Ok(json!({ "matches": matches, "found_total": total, "files": files, "shown": matches.len() }))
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
        self.run_sandbox_command_cut(command, truncate).await
    }

    /// [`Self::run_sandbox_command`] with the cut of the output chosen by the caller: the commands the worker runs for its own use keep the
    /// first bytes (`truncate`), the command the model asked for keeps both ends (REQ-HTE-005).
    async fn run_sandbox_command_cut(&self, command: &[String], cut: impl Fn(&str) -> String) -> Result<Value> {
        let program = command.first().ok_or_else(|| anyhow!("command is empty"))?;
        if !self
            .config
            .allowed_commands
            .iter()
            .any(|allowed| allowed == program)
        {
            bail!("command {program} is not allowed by the worker profile");
        }
        let mut process = Command::new(program);
        process.args(&command[1..]).current_dir(&self.config.workspace);
        // `max_command_seconds` is how long a command may make no progress, not how long it may run: see `worker_command.rs`.
        let output = command_wait::run_waiting_for_progress(
            process,
            program,
            Duration::from_secs(self.config.max_command_seconds),
            Duration::from_secs(self.config.command_hard_cap_seconds),
            command_wait::COMMAND_POLL,
            command_wait::COMMAND_NOTE_EVERY,
            |waiting| {
                self.emit(HarnessEvent::CommandWaiting {
                    command: command.to_vec(),
                    waited_seconds: waiting.waited_seconds,
                    last_progress: waiting.last_progress.into(),
                    quiet_seconds: waiting.quiet_seconds,
                })
            },
        )
        .await?;
        let output_text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(json!({
            "exit_code": output.status.code().unwrap_or(-1),
            "output": cut(&output_text)
        }))
    }

    /// agent-coding-iteration REQ-ACI-013: earlier, cheaper stages run
    /// first (a build of the affected package, then the task's own proof
    /// test, configured as `proof_stages`) and the full profile check runs
    /// last, only if every earlier stage passed. The first failing stage's
    /// own output goes to the caller -- a weak model gets a short, precise
    /// signal (a compiler error) instead of a full, noisy test-suite run
    /// that never got there.
    ///
    /// The task's evidence test (ACI28) is the stage between the build and the full check. It
    /// passes only green with at least one test run; any other verdict is returned with it and a
    /// non-zero exit code, even when the runner itself exited 0 on a filter that matched nothing.
    /// Each evidence entry is one test with the commands it needs (a declared check's repository
    /// task and its dependencies), run in order; every entry must be green.
    async fn run_check(&self, evidence: &[Vec<Vec<String>>], declared_check: bool) -> Result<(i32, String, Option<EvidenceVerdict>)> {
        use std::sync::atomic::Ordering::SeqCst;
        // The rungs, lowest first: each proof stage, the evidence tests together, the full check.
        self.check_tiers.store(self.config.proof_stages.len() + usize::from(!evidence.is_empty()) + 1, SeqCst);
        let mut passed = 0;
        for stage in &self.config.proof_stages {
            let (exit_code, output) = self.run_check_stage(stage).await?;
            if exit_code != 0 {
                self.check_rank.fetch_max(passed, SeqCst);
                return Ok((exit_code, output, None));
            }
            passed += 1;
        }
        for commands in evidence {
            let (mut exit_code, mut output) = (0, String::new());
            for command in commands {
                let (code, text) = self.run_check_stage(command).await?;
                (exit_code, output) = (code, output + &text);
                if code != 0 {
                    break;
                }
            }
            let verdict = declared_check_verdict(exit_code, &output, declared_check);
            if !matches!(verdict, EvidenceVerdict::Green(_)) {
                self.check_rank.fetch_max(passed, SeqCst);
                return Ok((if exit_code == 0 { 1 } else { exit_code }, output, Some(verdict)));
            }
        }
        if !evidence.is_empty() {
            passed += 1;
        }
        let (exit_code, output) = self.run_check_stage(&self.config.check_command).await?;
        self.check_rank.fetch_max(passed + usize::from(exit_code == 0), SeqCst);
        Ok((exit_code, output, None))
    }

    async fn run_check_stage(&self, command: &[String]) -> Result<(i32, String)> {
        self.run_check_stage_output(command, false).await
    }

    async fn run_check_stage_output(&self, command: &[String], full_output: bool) -> Result<(i32, String)> {
        self.emit(HarnessEvent::CheckStarted {
            command: command.to_vec(),
        });
        let result = self.run_sandbox_command_cut(command, str::to_owned).await?;
        let exit_code = result["exit_code"].as_i64().unwrap_or(-1) as i32;
        let output = result["output"].as_str().unwrap_or_default();
        let logged_output = truncate(output);
        self.emit(HarnessEvent::CheckFinished {
            command: command.to_vec(),
            exit_code,
            output: logged_output.clone(),
        });
        Ok((exit_code, if full_output { output.to_owned() } else { logged_output }))
    }

    async fn has_changes(&self) -> Result<bool> {
        let result = self.run_sandbox_command(&[
            "git".into(),
            "status".into(),
            "--porcelain".into(),
        ]).await?;
        if result["exit_code"].as_i64() != Some(0) {
            bail!("git status failed: {}", result["output"]);
        }
        Ok(!result["output"].as_str().unwrap_or_default().trim().is_empty())
    }

    /// The continuation clones its restored branch with `--depth 1`, so the
    /// commit it was restored from is absent and `git diff <base> HEAD` fails
    /// with "bad object". Deepen the shallow history by that one commit.
    async fn ensure_restored_base(&self, base: &str) -> Result<()> {
        if base.trim().is_empty() {
            bail!("the restored checkpoint names no base commit");
        }
        let known = self
            .run_sandbox_command(&["git".into(), "cat-file".into(), "-e".into(), format!("{base}^{{commit}}")])
            .await?;
        if known["exit_code"].as_i64() == Some(0) {
            return Ok(());
        }
        let authorization = base64::engine::general_purpose::STANDARD
            .encode(format!("git:{}", self.config.platform_token));
        let mut command = Command::new("git");
        command
            .args(["fetch", "--deepen=1", "origin", &self.config.base_ref])
            .current_dir(&self.config.workspace)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env("GIT_CONFIG_VALUE_0", format!("Authorization: Basic {authorization}"));
        if self.config.tls_insecure {
            command.env("GIT_SSL_NO_VERIFY", "true");
        }
        let output = command.output().await.context("fetch the restored base commit")?;
        if !output.status.success() {
            bail!("git fetch --deepen failed: {}", truncate(&String::from_utf8_lossy(&output.stderr)));
        }
        let known = self
            .run_sandbox_command(&["git".into(), "cat-file".into(), "-e".into(), format!("{base}^{{commit}}")])
            .await?;
        if known["exit_code"].as_i64() != Some(0) {
            bail!("the restored base {base} is not in the fetched history");
        }
        Ok(())
    }

    async fn head_sha(&self) -> Result<String> {
        let sha = self.run_sandbox_command(&["git".into(), "rev-parse".into(), "HEAD".into()]).await?;
        if sha["exit_code"].as_i64() != Some(0) {
            bail!("git rev-parse failed: {}", sha["output"]);
        }
        Ok(sha["output"].as_str().unwrap_or_default().trim().to_owned())
    }

    /// Whether `git diff <base> HEAD` is empty; 0 means no difference, 1 a difference.
    async fn diff_is_empty(&self, base: &str) -> Result<bool> {
        let result = self
            .run_sandbox_command(&["git".into(), "diff".into(), "--quiet".into(), base.to_owned(), "HEAD".into()])
            .await?;
        match result["exit_code"].as_i64() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => bail!("git diff failed: {}", result["output"]),
        }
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

    /// Starts sending the milestones of this attempt to the platform (task 5.1). Best effort by design: a
    /// platform that cannot be reached costs the page its stages, never the attempt.
    fn start_event_relay(&mut self) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let url = format!("{}/repos/{}/agent-runs/{}/events", self.config.platform_url, self.config.repository_id, self.config.agent_run_id);
        let (token, insecure) = (self.config.platform_token.clone(), self.config.tls_insecure);
        self.events_relay = Some(tokio::spawn(async move {
            let Ok(client) = Client::builder().danger_accept_invalid_certs(insecure).timeout(Duration::from_secs(10)).build() else { return };
            while let Some(body) = rx.recv().await {
                // REST takes a PAT only as HTTP Basic `git:<token>`; a Bearer is read as a JWT and refused.
                let sent = client.post(&url).basic_auth("git", Some(&token)).json(&body).send().await;
                if let Err(error) = sent.and_then(reqwest::Response::error_for_status) {
                    eprintln!("{}", json!({ "event": "event_relay_failed", "error": error.to_string() }));
                }
            }
        }));
        self.events_tx = Some(tx);
    }

    /// Sends what is queued and stops the relay; later events only reach stdout.
    async fn flush_events(&mut self) {
        self.events_tx = None;
        if let Some(relay) = self.events_relay.take() {
            let _ = timeout(Duration::from_secs(15), relay).await;
        }
    }

    fn emit(&self, event: HarnessEvent) {
        if let Some(on_event) = &self.tap.on_event {
            on_event(&event);
        }
        #[cfg(test)]
        if let Some(sink) = &self.sink {
            sink.lock().unwrap().push(serde_json::to_value(&event).unwrap());
        }
        if let Some(tx) = &self.events_tx
            && let Ok(mut value) = serde_json::to_value(&event)
            && let Some(name) = value["event"].as_str().filter(|name| RELAYED_EVENTS.contains(name)).map(str::to_owned)
        {
            if let Some(fields) = value.as_object_mut() {
                fields.remove("event");
            }
            clip_strings(&mut value, limits().relayed_string_chars);
            let _ = tx.send(json!({ "event": name, "data": value }));
        }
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

fn git_name_status_args(revisions: &[&str]) -> Vec<String> {
    ["git", "diff", "--name-status", "--no-renames"]
        .into_iter()
        .chain(revisions.iter().copied())
        .map(ToOwned::to_owned)
        .collect()
}

fn local_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "workspace__read_file",
                "description": "Read a UTF-8 file from the ephemeral checkout. A short file is returned whole. For a long file give start_line and end_line (1-based, inclusive, at most 400 lines at once); without them only the first lines are returned, with total_lines telling how long the file is. The text is the file's own, without line numbers.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer" },
                        "end_line": { "type": "integer" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "workspace__search",
                "description": "Find an exact text (a function name, a constant, a phrase) in the files of the checkout. Returns path, line and the line itself for the first matches in each file. Not a pattern: the text is looked for as written. Optional path narrows the search to a file or a directory.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string" }
                    }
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
                "name": "workspace__edit_file",
                "description": "Change one exact, unique occurrence of old_string to new_string in a file inside the ephemeral checkout, without reproducing the rest of the file. Fails if old_string occurs zero or more than one time.",
                "parameters": {
                    "type": "object",
                    "required": ["path", "old_string", "new_string"],
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" }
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
        json!({
            "type": "function",
            "function": {
                "name": "workspace__check_compilation",
                "description": "Run this profile's pinned compile check in the ephemeral checkout and get its bounded output. No arguments: the command is fixed by the profile, no shell, nothing you choose. Call it while editing to see compiler errors before the final verification; the exit code and the last lines of the output are where the diagnosis stands.",
                "parameters": {
                    "type": "object",
                    "properties": {}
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
    if value.len() <= limits().max_tool_output {
        return value.to_owned();
    }
    // Never inside a multi-byte character: slicing there panics.
    let mut cut = limits().max_tool_output;
    while !value.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n...[truncated {} bytes]...", &value[..cut], value.len() - cut)
}

/// REQ-HTE-005: the output of a command the model asked for, cut once, when it is written to the history. The end of a build or test log is
/// where its error and its summary stand, so what stays is the first and the last half of `limit` bytes, each on a character boundary, with
/// the number of bytes cut between them and a header that gives the size and the line count of the whole output. The header and the mark come
/// on top of `limit`. Applied to the new result only: a result already in the history is never rewritten, so the prefix of the next request
/// does not change (the provider's prefix cache keeps hitting).
fn truncate_command_output(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.to_owned();
    }
    let mut head = limit / 2;
    while !value.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = value.len() - (limit - limit / 2);
    while !value.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "[output cut: {} bytes and {} lines in all; the first {head} bytes and the last {} bytes follow]\n{}\n...[{} bytes cut]...\n{}",
        value.len(),
        value.lines().count(),
        value.len() - tail,
        &value[..head],
        tail - head,
        &value[tail..]
    )
}

/// A file shown whole up to this many bytes; a longer one is shown from its top, in whole lines, and the model
/// asks for the lines it needs. A 13 000-line file used to fill the history with its first 64 KiB on every read
/// and its later lines were out of reach (live stand 2026-10-02).
const READ_WHOLE_FILE_BYTES: usize = 24 * 1024;
/// The most lines one ranged read returns.
const READ_RANGE_MAX_LINES: u64 = 400;

/// What `workspace__read_file` answers. The content is the file's own text, never numbered: the model copies
/// from it into `workspace__edit_file`, which must match exactly. `start_line` and `end_line` are 1-based and
/// inclusive; `total_lines` says how long the file is.
fn read_window(content: &str, start_line: Option<u64>, end_line: Option<u64>) -> Result<Value> {
    let total_lines = content.lines().count() as u64;
    if start_line.is_none() && end_line.is_none() && content.len() <= limits().read_whole_file_bytes {
        return Ok(json!({ "content": content }));
    }
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let (start, end, note) = if start_line.is_none() && end_line.is_none() {
        let (mut shown, mut bytes) = (0usize, 0usize);
        while shown < lines.len() && bytes + lines[shown].len() <= limits().read_whole_file_bytes {
            bytes += lines[shown].len();
            shown += 1;
        }
        (1, shown.max(1) as u64, Some(format!("The file has {total_lines} lines and only the first are shown. Ask for the lines you need with start_line and end_line (workspace__search gives line numbers).")))
    } else {
        let start = start_line.unwrap_or(1).max(1);
        let wanted_end = end_line.unwrap_or(start + limits().read_range_max_lines - 1);
        if wanted_end < start {
            bail!("end_line must not be before start_line");
        }
        if start > total_lines {
            bail!("the file has {total_lines} lines; start_line {start} is past the end");
        }
        let end = wanted_end.min(start + limits().read_range_max_lines - 1).min(total_lines);
        let note = (end < wanted_end && end < total_lines).then(|| format!("At most {} lines are returned at once; ask again from line {} for the rest.", limits().read_range_max_lines, end + 1));
        (start, end, note)
    };
    let window: String = lines[(start - 1) as usize..(end as usize).min(lines.len())].concat();
    let mut answer = json!({ "content": truncate(&window), "start_line": start, "end_line": end, "total_lines": total_lines });
    if let Some(note) = note {
        answer["note"] = json!(note);
    }
    Ok(answer)
}

/// What a tool call looks at, short enough for a log line.
fn tool_detail(name: &str, arguments: &Value) -> Option<String> {
    let text = |key: &str| arguments.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
    let number = |key: &str| arguments.get(key).and_then(Value::as_u64);
    let detail = match name {
        "workspace__read_file" => {
            let range = match (number("start_line"), number("end_line")) {
                (None, None) => String::new(),
                (start, end) => format!(":{}-{}", start.map_or(String::new(), |n| n.to_string()), end.map_or(String::new(), |n| n.to_string())),
            };
            format!("{}{range}", text("path")?)
        }
        "workspace__search" => match text("path") {
            Some(path) => format!("{} in {path}", text("pattern")?),
            None => text("pattern")?.to_owned(),
        },
        "workspace__write_file" | "workspace__edit_file" => text("path")?.to_owned(),
        "mcp__semantic_search_files" => text("query")?.to_owned(),
        _ => return None,
    };
    Some(detail.chars().take(160).collect())
}


/// The coding worker as the executor's host (REQ-ACI-018): what each stage
/// primitive and each `model` stage does for one attempt. Behaviour of the
/// built-in process is the behaviour the worker had before stages existed.
struct CodingStages<'a> {
    worker: &'a mut Worker,
    messages: Vec<Value>,
    tools: Vec<Value>,
    total_usage: Option<Usage>,
    changed: bool,
    /// `verify` ran and passed: publishing needs it.
    verified: bool,
    signals: EditSignals,
    /// The task's evidence test, once the `write_test` stage named it (ACI28 path A).
    evidence: Option<EvidenceTest>,
    /// REQ-SEC-003: the tests the `write_test` stage added, found by the difference of the lists; empty on the old path (the model's name).
    evidence_tests: Vec<evidence_tests::NewTest>,
    /// REQ-SEC-004: the checks before the first model call have run.
    prechecked: bool,
    /// `prove_red` saw the evidence test fail before any product code was edited (REQ-ACI-015).
    red_seen: bool,
    /// Rounds of the budget the running stage must leave unspent, for a turn that is not a tool round (the `write_test` stage keeps
    /// one for naming its test).
    reserved_rounds: usize,
    /// The `write_test` stage is running: its edits are the test, not the task's change.
    writing_test: bool,
    /// The `write_test` stage changed the workspace.
    test_written: bool,
    /// REQ-MAR-015: successful edits since the last compile check -- the model's own
    /// `workspace__check_compilation` call or the worker's platform-run one after the stage's
    /// `check_every_n_edits` edits. Not checkpointed: a restart re-triggers the check, which is
    /// exactly the feedback the pin wants, so the cadence only ever fires sooner.
    edits_since_check: usize,
    /// ACI28 path B: the task's declared checks as the platform ran them on the base, once asked.
    /// Empty: the task declares none and the attempt proves itself (path A).
    declared: Option<Vec<DeclaredCheck>>,
    /// The `tools` the running stage names (REQ-ACI-023); empty narrows nothing.
    stage_tools: Vec<String>,
    /// Files the platform's own search tools returned to the model in this attempt (`workspace__search`,
    /// `mcp__semantic_search_files`): real files the model did not invent, so a plan may name them even though
    /// the platform's area did not.
    found_paths: Vec<String>,
    /// The stages that finished, in order: the boundaries a checkpoint is taken at (REQ-ACI-027).
    completed_stages: Vec<String>,
    /// The plan as the platform verified it (the parsed places), not the model's text (REQ-ACI-027).
    accepted_plan: Option<Value>,
    /// The process this attempt walks, by id and version: a continuation applies only to the same process.
    process_identity: Value,
    checkpoint_continuation: bool,
    stage_rounds_used: BTreeMap<String, usize>,
    tool_calls_used: usize,
    no_progress: NoProgressFingerprint,
    current_stage: Option<String>,
    open_errors: Vec<Value>,
    pending_action: Option<Value>,
    /// The stages the interrupted attempt finished (REQ-ACI-027): not run again, their output restored.
    resumed_stages: Vec<String>,
    /// `messages` came from the checkpoint of a session resumed through the `AgentRuntime` contract, so `locate` does not build them again.
    history_resumed: bool,
}

impl<'a> CodingStages<'a> {
    fn new(worker: &'a mut Worker, messages: Vec<Value>, tools: Vec<Value>) -> Self {
        Self {
            worker,
            messages,
            tools,
            total_usage: None,
            changed: false,
            verified: false,
            signals: EditSignals::default(),
            evidence: None,
            evidence_tests: Vec::new(),
            prechecked: false,
            red_seen: false,
            reserved_rounds: 0,
            writing_test: false,
            test_written: false,
            edits_since_check: 0,
            declared: None,
            stage_tools: Vec::new(),
            found_paths: Vec::new(),
            completed_stages: Vec::new(),
            accepted_plan: None,
            process_identity: Value::Null,
            checkpoint_continuation: false,
            stage_rounds_used: BTreeMap::new(),
            tool_calls_used: 0,
            no_progress: NoProgressFingerprint::default(),
            current_stage: None,
            open_errors: Vec::new(),
            pending_action: None,
            resumed_stages: Vec::new(),
            history_resumed: false,
        }
    }

    /// REQ-ACI-023: the tools the model is offered on the running stage. The run's scope is a permission
    /// for the whole chain; the model is shown only what this stage names. A stage naming none shows all,
    /// and the worker's own `workspace__*` tools are not platform tools and are not narrowed.
    fn offered_tools(&self) -> Vec<Value> {
        // `*` names every tool: the stage narrows nothing, as a stage naming none.
        if self.stage_tools.is_empty() || self.stage_tools.iter().any(|named| named.trim() == "*") {
            return self.tools.clone();
        }
        self.tools
            .iter()
            .filter(|tool| {
                let name = tool["function"]["name"].as_str().unwrap_or_default();
                !name.starts_with("mcp__") || self.stage_tools.iter().any(|named| named == name)
            })
            .cloned()
            .collect()
    }
}

/// Skill variants this worker can turn into a prompt today. A `model` stage naming none of them
/// has nothing to run and is skipped visibly; registering a skill here is all a new one takes.
const RUNNABLE_STAGE_SKILLS: &[&str] = &["write_test", "plan", "edit"];

/// What the `plan` stage asks of the model (REQ-ACI-010): a structured list of places, nothing else.
const PLAN_STAGE_INSTRUCTION: &str = "Before any edit, write the plan of this task. Reply with ONLY a JSON array; each element is an object with exactly three string fields: \"file\" (a path that exists in the repository, relative to it), \"symbol\" (a function, type or constant that already exists in that file, where the change is made or next to which code is added) and \"change\" (one sentence: what to change there). Use only files from the context above or files a search found earlier in this attempt. Do not call any tool in this reply: tools are listed only so that this request matches the earlier ones, and a call is not made. Do not split the task, do not change its wording, do not add other fields. At most 8 places.";

/// What the `write_test` stage asks of the model (ACI28 path A): the task's evidence test, and its name.
const WRITE_TEST_STAGE_INSTRUCTION: &str = "Before any change to product code, write the automated test that proves this task: it must fail on the current code and pass once the task is done. Add it with workspace__edit_file next to the code it tests. Change nothing else, with one exception: if the test needs a function, method, type or constant that does not exist yet, you may declare exactly that in product code so the test compiles, with a body that fails when called (todo!() or unimplemented!() in Rust, raise NotImplementedError in Python, throw new Error(\"not implemented\") in JavaScript). The same exception covers an existing declaration that is private to the module of your test (for example a function that is not pub): you may widen its visibility to exactly what the test needs (pub(super), pub(crate), export) and change nothing else in it. Never put the behavior of the task into these declarations: the test must fail by that failure or by its own assertion, not by a compile error. When the test is written, reply with ONLY a JSON object {\"test\": {\"package\": \"<package that contains the test>\", \"name\": \"<test function name>\"}}. If what proves this task cannot be an automated test, reply with ONLY {\"test\": null, \"reason\": \"<why>\"} Not finding the code to test is not such a reason: search for it first.";

/// The last turn of the `write_test` stage when its rounds are spent: the answer is asked for without another tool round.
const WRITE_TEST_NAMING_INSTRUCTION: &str = "The round budget of this stage is spent; no more tool calls will be run. Reply now with ONLY a JSON object {\"test\": {\"package\": \"<package that contains the test>\", \"name\": \"<test function name>\"}} naming the test you wrote with workspace__edit_file. If you wrote no test, reply with ONLY {\"test\": null, \"reason\": \"<why>\"}.";

/// The rounds-left notice of the `write_test` stage is sent only when this many rounds are left, so the prompt prefix between the
/// thresholds stays the same (REQ-HTE-004).
const WRITE_TEST_ROUND_NOTICES: [usize; 3] = [8, 4, 2];

/// Reads files of the checkout for the platform's check of a plan.
struct WorkspaceView<'a>(&'a Worker);

impl agent_controller_core::plan::SourceView for WorkspaceView<'_> {
    fn read(&self, file: &str) -> Option<String> {
        let path = self.0.safe_path(file).ok()?;
        std::fs::read_to_string(path).ok()
    }
}

impl CodingStages<'_> {
    /// ACI28 path A: the model writes the task's evidence test and names it. Its edits are the test,
    /// not the task's change, and the name it gives is what `prove_red` and `verify` run.
    async fn write_test_stage(&mut self) -> Result<StageFlow> {
        if self.worker.config.review_fix.as_ref().is_some_and(agent_controller_core::ReviewFixCheckout::has_server_evidence) {
            self.worker.emit(HarnessEvent::StageSkipped { stage: "write_test".into(), reason: "the server bound a failed declared check on the exact review head".into() });
            return Ok(StageFlow::Continue);
        }
        if !self.ensure_declared().await?.is_empty() {
            self.worker.emit(HarnessEvent::StageSkipped { stage: "write_test".into(), reason: "the task declares its evidence check".into() });
            return Ok(StageFlow::Continue);
        }
        let listed_before = self.list_evidence_tests("before").await?;
        self.messages.push(json!({ "role": "user", "content": WRITE_TEST_STAGE_INSTRUCTION }));
        let mut drafting = true;
        loop {
            match self.write_test_once(listed_before.as_deref(), drafting).await {
                Ok(flow) => return Ok(flow),
                Err(error) => {
                    self.request_test_compile_repair(error)?;
                    drafting = false;
                }
            }
        }
    }

    async fn write_test_once(&mut self, listed_before: Option<&[(usize, std::collections::BTreeSet<String>)]>, drafting: bool) -> Result<StageFlow> {
        self.writing_test = true;
        // One round of the budget is kept for the answer: a model that explores until the budget is gone would otherwise be cut
        // off with its test written and no turn left to name it (defect dd7e7449).
        let chain_used = self.stage_rounds_used.values().fold(0usize, |sum, rounds| sum.saturating_add(*rounds));
        let round_limit = self.worker.config.max_model_rounds.min(limits().max_model_rounds);
        let available = round_limit.saturating_sub(chain_used);
        // Leave room for the first compiler result to be actionable. Repairs
        // draw from the remaining shared budget without another reservation.
        let followup_rounds = if drafting && available >= 8 { available / 4 } else { 0 };
        let can_reserve = available >= 2;
        self.reserved_rounds = followup_rounds + usize::from(can_reserve);
        if followup_rounds > 0 {
            self.messages.push(json!({ "role": "user", "content": format!(
                "Write and name the first runnable draft in {} model rounds. The runner then checks it and keeps {followup_rounds} rounds for compiler feedback and follow-up work.",
                available - followup_rounds
            ) }));
        }
        let looped = self.tool_loop().await;
        self.reserved_rounds = 0;
        self.writing_test = false;
        let (flow, mut reply) = looped?;
        if flow == StageFlow::Finish {
            return Ok(flow);
        }
        let exhausted = self.signals.rounds_exhausted;
        if exhausted && can_reserve {
            reply = self.write_test_naming_turn().await?;
        }
        let naming = parse_evidence_naming(&reply);
        // REQ-SEC-003: with a list command the platform finds the tests itself; the name the model gave is a hint, not a condition.
        if let Some(before) = listed_before
            && let Some(after) = self.list_evidence_tests("after").await?
        {
            let hint = match &naming {
                EvidenceNaming::Named(test) => Some(test.name.as_str()),
                _ => None,
            };
            let mut found = Vec::new();
            for (index, listed) in &after {
                let empty = std::collections::BTreeSet::new();
                let earlier = before.iter().find(|(known, _)| known == index).map_or(&empty, |(_, names)| names);
                found.extend(evidence_tests::new_names(earlier, listed, hint).into_iter().map(|name| evidence_tests::NewTest { command: *index, name }));
            }
            if found.is_empty() {
                return Err(AttemptFailure::new(
                    "test_not_red",
                    "test_not_red: the write_test stage added no test: the list of tests is the same as before it".to_owned(),
                    json!({ "reason": "no_new_test", "tests_before": before.iter().map(|(_, names)| names.len()).sum::<usize>(), "reply_tail": tail(&reply, 500) }),
                )
                .into());
            }
            let hint_new = hint.map(|name| found.iter().any(|test| test.name == name || test.name.rsplit("::").next() == Some(name)));
            self.worker.emit(HarnessEvent::EvidenceTestsFound { names: found.iter().map(|test| test.name.clone()).collect(), hint_new });
            self.evidence_tests = found;
            return Ok(StageFlow::Continue);
        }
        match naming {
            EvidenceNaming::Named(test) => {
                self.worker.emit(HarnessEvent::EvidenceTestNamed { package: test.package.clone(), name: test.name.clone() });
                self.evidence = Some(test);
                Ok(StageFlow::Continue)
            }
            EvidenceNaming::NotATest(reason) => {
                Err(AttemptFailure::new("unclear_task", format!("unclear_task: the task's evidence is not an automated test: {reason}"), json!({ "reason": reason })).into())
            }
            EvidenceNaming::Missing if exhausted && followup_rounds > 0 => Err(AttemptFailure::new(
                "stuck",
                "the initial evidence draft did not name a test before the compiler feedback boundary".into(),
                json!({
                    "reason": "the initial evidence draft did not name a test before the compiler feedback boundary",
                    "stage": "write_test",
                    "rounds_spent": self.signals.rounds_used,
                    "rounds_limit": round_limit,
                    "rounds_reserved": followup_rounds,
                    "test_written": self.test_written,
                    "reply_tail": tail(&reply, 500),
                    "next_action": "give the test stage a narrower task or a more concrete starting point"
                }),
            ).into()),
            EvidenceNaming::Missing if exhausted => Err(AttemptFailure::new(
                "stuck",
                format!("stuck: the write_test stage spent its {} model rounds without naming an evidence test", self.signals.rounds_limit),
                json!({
                    "reason": "the pinned profile model-round budget is exhausted before the evidence test was named",
                    "budget": "rounds",
                    "stage": "write_test",
                    "spent": self.signals.rounds_used,
                    "limit": self.signals.rounds_limit,
                    "test_written": self.test_written,
                    "reply_tail": tail(&reply, 500),
                    "next_action": "narrow the task, or raise the pinned round limit; this retry chain will not repeat the exhausted budget"
                }),
            )
            .into()),
            EvidenceNaming::Missing => Err(AttemptFailure::new(
                "test_not_red",
                "test_not_red: the write_test stage named no evidence test".to_owned(),
                json!({ "reason": "no test named", "reply_tail": tail(&reply, 500) }),
            )
            .into()),
        }
    }

    fn request_test_compile_repair(&mut self, error: anyhow::Error) -> Result<()> {
        let Some(failure) = attempt_failure_of(&error).filter(|failure| failure.class == "compile_error") else {
            return Err(error);
        };
        let spent = self.stage_rounds_used.values().fold(0usize, |sum, rounds| sum.saturating_add(*rounds));
        let limit = self.worker.config.max_model_rounds.min(limits().max_model_rounds);
        let diagnostics = failure.data["output_tail"].as_str().unwrap_or(&failure.text);
        if spent >= limit {
            return Err(AttemptFailure::new(
                "stuck",
                "the pinned model-round budget is exhausted while repairing the evidence test".into(),
                json!({ "budget": "rounds", "stage": "write_test", "spent": spent, "limit": limit, "output_tail": diagnostics }),
            ).into());
        }
        self.messages.push(json!({ "role": "user", "content": format!(
            "The evidence test did not compile in the current workspace. Fix the compiler errors in the existing test, preserving its name and assertions. Follow the write_test restrictions; do not implement the product change yet. Reply with the evidence test name again after the fix. Compiler output:\n{diagnostics}"
        ) }));
        Ok(())
    }

    /// The answer turn of the `write_test` stage once its tool rounds are spent. The tools stay in the request so that it matches the
    /// earlier ones (the cache key), a call the model makes in this turn is not run, and the turn counts as a round.
    async fn write_test_naming_turn(&mut self) -> Result<String> {
        self.messages.push(json!({ "role": "user", "content": WRITE_TEST_NAMING_INSTRUCTION }));
        self.record_stage_round();
        self.checkpoint_before_model_request("before write_test naming request").await?;
        let offered_tools = self.offered_tools();
        let turn = match self.worker.managed_model_turn("coding-edit", &self.messages, &offered_tools, None).await {
            Ok(turn) => turn,
            Err(error) => {
                self.reconcile_failed_model_round(&error).await?;
                self.checkpoint_budget_refusal(&error).await?;
                return Err(error);
            }
        };
        accumulate_usage(&mut self.total_usage, turn.usage.as_ref());
        if !turn.text.is_empty() {
            self.worker.emit(HarnessEvent::ModelText { text: turn.text.clone() });
        }
        self.messages.push(json!({ "role": "assistant", "content": turn.text.clone() }));
        Ok(turn.text)
    }

    /// REQ-SEC-004: before the first model call the attempt must be provable: the platform decided a command for the edit scope,
    /// the worker may run its program, and the attempt has the tools of every stage. Otherwise it ends `evidence_invalid` with
    /// one reason of the fixed list, the model never asked, and the chain stops for a person.
    async fn precheck_evidence(&mut self) -> Result<()> {
        let config = &self.worker.config;
        let stages: Vec<(String, Vec<String>)> = self.worker.process().stages.iter()
            .filter(|stage| stage.kind == agent_controller_core::ProcessStageKind::Model)
            .map(|stage| (stage.name.clone(), stage.tools.clone()))
            .collect();
        let offered: std::collections::BTreeSet<String> = self.tools.iter().filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned)).collect();
        let (fallback_command, allowed) = (config.evidence_test_command.clone(), config.allowed_commands.clone());
        let decision = self.worker.evidence_decision.clone();
        let mut verdict = evidence_tests::precheck(decision.as_ref(), &fallback_command, &allowed, &stages, &offered, true);
        // A task that declares its own check (path B) is proven by the platform's run of it, not by a command of the worker.
        if verdict.as_ref().is_err_and(evidence_tests::Invalid::is_about_the_path_a_command) && !self.ensure_declared().await?.is_empty() {
            verdict = evidence_tests::precheck(decision.as_ref(), &fallback_command, &allowed, &stages, &offered, false);
        }
        let Err(invalid) = verdict else { return Ok(()) };
        self.worker.emit(HarnessEvent::EvidenceInvalid { reason: invalid.reason().to_owned() });
        Err(AttemptFailure::new("evidence_invalid", format!("evidence_invalid: {}", invalid.text()), invalid.data()).into())
    }

    /// ACI28 path B: asks the platform, once per attempt and before any model call, to run the
    /// task's declared checks on the attempt's base. A declared check the base cannot run ends the
    /// attempt as `evidence_invalid`.
    async fn ensure_declared(&mut self) -> Result<&[DeclaredCheck]> {
        if self.declared.is_none() {
            let config = &self.worker.config;
            let arguments = json!({ "repo_id": config.repository_id, "agent_run_id": config.agent_run_id, "ref": config.base_ref, "image": config.validation_image });
            let result = self.worker.mcp.call("mcp__prove_task_evidence", arguments).await.context("run the task's declared checks on the base")?;
            let checks = parse_declared_checks(structured_result(&result)).map_err(|reason| {
                AttemptFailure::new("evidence_invalid", format!("evidence_invalid: {reason}"), json!({ "reason": tail(&reason, 1_000) }))
            })?;
            for check in &checks {
                self.worker.emit(HarnessEvent::DeclaredCheck { context: check.context.clone(), verdict: check.verdict.clone() });
            }
            self.declared = Some(checks);
        }
        Ok(self.declared.as_deref().unwrap_or_default())
    }

    /// ACI28 path B: the declared checks decide before the edit. Any that proves nothing (no test,
    /// no build, an unreadable log) is `evidence_invalid`; all green is the legitimate no-op of
    /// REQ-ACI-022, reported without a model call; otherwise at least one is red.
    async fn prove_declared_red(&mut self) -> Result<StageFlow> {
        let declared = self.declared.clone().unwrap_or_default();
        if let Some(broken) = declared.iter().find(|check| !matches!(check.verdict.as_str(), "red" | "green")) {
            return Err(AttemptFailure::new(
                "evidence_invalid",
                format!("evidence_invalid: the declared check {} was {} on the base", broken.context, broken.verdict),
                json!({ "context": broken.context, "verdict": broken.verdict, "output_tail": tail(&broken.logs_tail, limits().max_failure_evidence) }),
            )
            .into());
        }
        if declared.iter().all(|check| check.verdict == "green") {
            let contexts: Vec<&str> = declared.iter().map(|check| check.context.as_str()).collect();
            let reason = format!("the task's declared checks already pass on the base commit: {}", contexts.join(", "));
            self.worker.emit(HarnessEvent::NoOp { reason: reason.clone() });
            self.worker.report_terminal("completed", &reason, "verified_noop").await?;
            self.worker.emit(HarnessEvent::Finished { outcome: "verified_noop".into() });
            return Ok(StageFlow::Finish);
        }
        self.red_seen = true;
        let red: Vec<&str> = declared.iter().filter(|check| check.verdict == "red").map(|check| check.context.as_str()).collect();
        self.messages.push(json!({ "role": "user", "content": format!(
            "The platform ran the task's declared checks on the current code: {} fail, as they must. Change the product code so that they pass. Do not weaken, rename or delete their tests.",
            red.join(", ")) }));
        Ok(StageFlow::Continue)
    }

    /// REQ-SEC-003: the names each listing command prints now, `None` when the platform's decision has no list command or one of
    /// them is unavailable. A compile error after writing the test goes back to the model without losing the baseline.
    async fn list_evidence_tests(&mut self, when: &str) -> Result<Option<Vec<(usize, std::collections::BTreeSet<String>)>>> {
        let commands = self.worker.evidence_commands.clone();
        let mut listed = Vec::new();
        for (index, command) in commands.iter().enumerate().filter(|(_, command)| !command.list.is_empty()) {
            // Compare the complete lists; the diagnostic log can omit later test names.
            let (exit_code, output) = self.worker.run_check_stage_output(&command.list, true).await?;
            if exit_code != 0 {
                self.worker.emit(HarnessEvent::EvidenceListUnavailable { command: command.list.clone(), exit_code });
                if when == "after" && check_output_is_compile_error(&output) {
                    return Err(AttemptFailure::new(
                        "compile_error",
                        "the test listing does not compile after writing the evidence test".into(),
                        json!({ "stage": "write_test", "exit_code": exit_code, "output_tail": tail(&output, limits().max_failure_evidence) }),
                    ).into());
                }
                return Ok(None);
            }
            let names = evidence_tests::parse_test_names(&output);
            self.worker.emit(HarnessEvent::EvidenceTestsListed { command: command.list.clone(), when: when.to_owned(), tests: names.len() });
            listed.push((index, names));
        }
        Ok(if listed.is_empty() { None } else { Some(listed) })
    }

    /// The command that runs one test the `write_test` stage added, narrowed by the command's `filter`.
    fn command_of_new_test(&self, test: &evidence_tests::NewTest) -> Result<Vec<String>> {
        let Some(command) = self.worker.evidence_commands.get(test.command) else { bail!("the evidence command {} is not in the platform's decision", test.command) };
        evidence_tests::narrowed(command, &test.name).map_err(|reason| {
            AttemptFailure::new("test_not_red", format!("test_not_red: {reason}"), json!({ "reason": "unusable_test_name", "name": test.name })).into()
        })
    }

    /// REQ-SEC-003: every test the `write_test` stage added must be seen failing before the edit, each by its own run of the command's `filter`.
    async fn prove_listed_red(&mut self) -> Result<StageFlow> {
        for test in self.evidence_tests.clone() {
            let command = self.command_of_new_test(&test)?;
            let (exit_code, output) = self.worker.run_check_stage_output(&command, true).await?;
            match evidence_verdict(exit_code, &output) {
                EvidenceVerdict::Red(tally) => self.worker.emit(HarnessEvent::EvidenceRed { command, failed: tally.failed }),
                EvidenceVerdict::CompileError => {
                    return Err(AttemptFailure::new(
                        "compile_error",
                        format!("compile_error: the evidence test {} does not compile", test.name),
                        json!({ "stage": "prove_red", "test": test.name, "exit_code": exit_code, "output_tail": tail(&output, limits().max_failure_evidence) }),
                    )
                    .into())
                }
                verdict => {
                    return Err(AttemptFailure::new(
                        "test_not_red",
                        format!("test_not_red: the evidence test {} was {} before the edit, not red", test.name, verdict.name()),
                        json!({ "name": test.name, "verdict": verdict.name(), "tests_run": verdict.tests_run(), "output_tail": tail(&output, limits().max_failure_evidence) }),
                    )
                    .into())
                }
            }
        }
        self.red_seen = true;
        let names: Vec<&str> = self.evidence_tests.iter().map(|test| test.name.as_str()).collect();
        self.messages.push(json!({ "role": "user", "content": format!(
            "The platform ran the evidence test(s) {} that this stage added: they fail on the current code, as they must. Now change the product code so that they pass. Do not weaken, rename or delete the test(s).",
            names.join(", ")) }));
        Ok(StageFlow::Continue)
    }

    /// REQ-ACI-015: the evidence test must be seen failing before the edit. Only a run in which a
    /// test ran and failed counts; a compile error of the test is the test's `compile_error`.
    async fn prove_red(&mut self) -> Result<StageFlow> {
        loop {
            let error = match self.prove_red_once().await {
                Ok(flow) => return Ok(flow),
                Err(error) => error,
            };
            let process = self.worker.process();
            let Some(stage) = process.stages.iter().find(|stage| {
                stage.kind == agent_controller_core::ProcessStageKind::Model
                    && stage.skills.iter().any(|skill| matches!(skill.as_str(), "write_test" | "write-test"))
            }) else {
                return Err(error);
            };
            self.request_test_compile_repair(error)?;
            self.current_stage = Some(stage.name.clone());
            self.stage_tools.clone_from(&stage.tools);
            self.writing_test = true;
            let repaired = self.tool_loop().await;
            self.writing_test = false;
            self.stage_tools.clear();
            self.current_stage = None;
            if repaired?.0 == StageFlow::Finish {
                return Ok(StageFlow::Finish);
            }
        }
    }

    async fn prove_red_once(&mut self) -> Result<StageFlow> {
        if let Some(fix) = self.worker.config.review_fix.as_ref().filter(|fix| fix.has_server_evidence()) {
            self.red_seen = true;
            self.messages.push(json!({ "role": "user", "content": format!(
                "The platform verified that declared check execution {} failed on this exact review head. Fix the reported issue; the same declared checks will run again after your edit.",
                fix.evidence_execution_id.as_deref().unwrap_or_default(),
            ) }));
            return Ok(StageFlow::Continue);
        }
        if !self.evidence_tests.is_empty() {
            return self.prove_listed_red().await;
        }
        if self.evidence.is_none() && !self.ensure_declared().await?.is_empty() {
            return self.prove_declared_red().await;
        }
        let Some(test) = self.evidence.clone() else {
            return Err(AttemptFailure::new("test_not_red", "test_not_red: no evidence test was named before the edit".to_owned(), json!({ "reason": "no test named" })).into());
        };
        let command = evidence_command(&self.worker.config.evidence_test_command, &test);
        let (exit_code, output) = self.worker.run_check_stage_output(&command, true).await?;
        match evidence_verdict(exit_code, &output) {
            EvidenceVerdict::Red(tally) => {
                self.worker.emit(HarnessEvent::EvidenceRed { command, failed: tally.failed });
                self.red_seen = true;
                self.messages.push(json!({ "role": "user", "content": format!(
                    "The platform ran the evidence test {} in {}: it fails on the current code, as it must. Now change the product code so that it passes. Do not weaken, rename or delete the test.",
                    test.name, test.package) }));
                Ok(StageFlow::Continue)
            }
            EvidenceVerdict::CompileError => Err(AttemptFailure::new(
                "compile_error",
                format!("compile_error: the evidence test {} does not compile", test.name),
                json!({ "stage": "prove_red", "test": test.name, "exit_code": exit_code, "output_tail": tail(&output, limits().max_failure_evidence) }),
            )
            .into()),
            verdict => Err(AttemptFailure::new(
                "test_not_red",
                format!("test_not_red: the evidence test {} was {} before the edit, not red", test.name, verdict.name()),
                json!({ "package": test.package, "name": test.name, "verdict": verdict.name(), "tests_run": verdict.tests_run(), "output_tail": tail(&output, limits().max_failure_evidence) }),
            )
            .into()),
        }
    }

    /// REQ-ACI-008/010: ask the model for a plan, let the platform check it against the area it found,
    /// and only then let the edit stage run. An unverifiable plan ends the attempt with the class
    /// `plan_invalid` in its error, never an edit on a guess.
    ///
    /// REQ-HTE-004: the request carries the tools of the stage, as the edit requests around it do. The provider keys
    /// its prefix cache on the tool list, and a plan request with an empty one missed the cache of the whole history
    /// it repeats. The instruction asks for no tool call instead; a call written in the reply is not made, because
    /// only the text of the reply is read, so a reply without a plan is `plan_invalid`.
    async fn plan_stage(&mut self) -> Result<StageFlow> {
        use agent_controller_core::plan::{check_plan, parse_plan, PlanProblem};
        let mut correction: Option<(String, String)> = None;
        let mut problems = Vec::new();
        for attempt in 0..=1 {
            let mut asked = self.messages.clone();
            asked.push(json!({ "role": "user", "content": PLAN_STAGE_INSTRUCTION }));
            if let Some((reply, reason)) = correction.take() {
                asked.push(json!({ "role": "assistant", "content": reply }));
                asked.push(json!({ "role": "user", "content": format!("The previous reply was rejected because it did not contain a readable plan: {reason}. Reply now with ONLY the required JSON array. Do not call a tool or add prose.") }));
            }
            self.record_stage_round();
            self.checkpoint_before_model_request("before coding plan model request").await?;
            let offered_tools = self.offered_tools();
            let turn = match self.worker.managed_model_turn("coding-plan", &asked, &offered_tools, None).await {
                Ok(turn) => turn,
                Err(error) => {
                    self.reconcile_failed_model_round(&error).await?;
                    self.checkpoint_budget_refusal(&error).await?;
                    return Err(error);
                }
            };
            accumulate_usage(&mut self.total_usage, turn.usage.as_ref());
            if !turn.text.is_empty() {
                self.worker.emit(HarnessEvent::ModelText { text: turn.text.clone() });
            }
            problems = match parse_plan(&turn.text) {
                Err(problem) => vec![problem],
                Ok(places) => {
                    let area: Vec<String> = self.worker.scope_paths.iter().chain(&self.worker.scope_dirs).chain(&self.found_paths).cloned().collect();
                    let problems = check_plan(&places, &area, &WorkspaceView(self.worker));
                    if problems.is_empty() {
                        self.worker.emit(HarnessEvent::PlanAccepted { places: places.len() });
                        self.accepted_plan = Some(serde_json::to_value(&places)?);
                        // The edit stage sees the plan the platform verified, not the model's raw reply.
                        self.messages.push(json!({ "role": "assistant", "content": serde_json::to_string(&places)? }));
                        self.messages.push(json!({ "role": "user", "content": "The platform checked this plan: every file and symbol exists inside the area found for the task. Carry it out place by place with workspace__edit_file, and change nothing outside these places." }));
                        return Ok(StageFlow::Continue);
                    }
                    problems
                }
            };
            if attempt == 0 && matches!(problems.as_slice(), [PlanProblem::Unreadable(_)]) {
                correction = Some((turn.text, problems[0].to_string()));
                continue;
            }
            break;
        }
        // Only a plan whose every place checks out and that is merely too long says the task is too
        // big for one attempt (ACI27); an over-limit plan with any other problem is the model's.
        let too_large = match problems.as_slice() {
            [PlanProblem::TooManyPlaces { found, max }] => Some(json!({ "places": found, "max": max })),
            _ => None,
        };
        let problems: Vec<String> = problems.iter().map(ToString::to_string).collect();
        self.worker.emit(HarnessEvent::PlanInvalid { problems: problems.clone() });
        let (class, data) = match too_large {
            Some(data) => ("task_too_large", data),
            None => ("plan_invalid", json!({ "problems": problems })),
        };
        Err(AttemptFailure::new(class, format!("{class}: {}", problems.join("; ")), data).into())
    }
}


impl CodingStages<'_> {
    /// REQ-ACI-027 (task 3.3): takes over what the interrupted attempt left, from its checkpoint's process state. Only
    /// the same process (id and version) and schema 1 are applied; anything else runs from the first stage, and says why.
    fn resume_from(&mut self, state: &Value) {
        if !matches!(state["schema"].as_u64(), Some(1 | 2)) || state["process"] != self.process_identity {
            self.worker.emit(HarnessEvent::ProcessStateIgnored { reason: "the state is of another process or schema".into() });
            return;
        }
        if state["schema"].as_u64() == Some(2) {
            let current_pins: Result<Vec<Value>> = self.worker.config.stage_skillsets.iter().map(|pin| {
                let content = serde_json::to_vec(&pin.content).context("serialize pinned stage skillset for restore")?;
                let content_sha = git_blob_sha(&content, &self.worker.config.workspace).context("hash pinned stage skillset for restore")?;
                Ok(json!({ "skillset": pin.skillset, "version": pin.version, "content_sha": content_sha }))
            }).collect();
            if current_pins.as_ref().map_or(true, |pins| state["source_hashes"]["stage_skillsets"] != json!(pins)) {
                self.worker.emit(HarnessEvent::ProcessStateIgnored { reason: "a pinned stage skillset changed".into() });
                return;
            }
        }
        let stages: Vec<String> = state["completed_stages"].as_array().into_iter().flatten().filter_map(|name| name.as_str().map(str::to_owned)).collect();
        let outputs = &state["stage_outputs"];
        if let Some(write_test) = outputs.get("write_test") {
            self.evidence = match (write_test["evidence"]["package"].as_str(), write_test["evidence"]["name"].as_str()) {
                (Some(package), Some(name)) => Some(EvidenceTest { package: package.to_owned(), name: name.to_owned() }),
                _ => None,
            };
            self.test_written = write_test["test_written"].as_bool() == Some(true);
            self.evidence_tests = write_test["evidence_tests"].as_array().into_iter().flatten().filter_map(|test| {
                Some(evidence_tests::NewTest { command: usize::try_from(test["command"].as_u64()?).ok()?, name: test["name"].as_str()?.to_owned() })
            }).collect();
        }
        if let Some(red) = outputs.get("prove_red") {
            self.red_seen = red["red_seen"].as_bool() == Some(true);
        }
        if let Some(plan) = outputs.get("plan").map(|plan| plan["accepted_plan"].clone()).filter(|plan| !plan.is_null()) {
            self.accepted_plan = Some(plan);
        }
        let declared: Vec<DeclaredCheck> = state["declared_checks"].as_array().into_iter().flatten().filter_map(|check| {
            Some(DeclaredCheck { context: check["context"].as_str()?.to_owned(), commands: serde_json::from_value(check["commands"].clone()).ok()?, verdict: check["verdict"].as_str()?.to_owned(), logs_tail: String::new() })
        }).collect();
        if !declared.is_empty() {
            self.declared = Some(declared);
        }
        self.found_paths = state["found_paths"].as_array().into_iter().flatten().filter_map(|path| path.as_str().map(str::to_owned)).collect();
        self.worker.advisor_consultations_used = state["advisor_consultations_used"].as_u64().unwrap_or(0) as u32;
        self.stage_rounds_used = serde_json::from_value(state["stage_rounds_used"].clone()).unwrap_or_default();
        self.tool_calls_used = state["tool_calls_used"].as_u64().unwrap_or(0) as usize;
        self.signals.rounds_used = self.stage_rounds_used.values().fold(0usize, |sum, count| sum.saturating_add(*count));
        self.signals.rounds_limit = self.worker.config.max_model_rounds.min(limits().max_model_rounds);
        self.signals.tool_calls_used = self.tool_calls_used;
        self.signals.tool_calls_limit = self.worker.config.max_tool_calls;
        self.no_progress = serde_json::from_value(state["no_progress"].clone()).unwrap_or_default();
        self.open_errors = state["open_errors"].as_array().cloned().unwrap_or_default();
        self.pending_action = state["pending_actions"].as_array().and_then(|actions| actions.first()).cloned();
        if self.accepted_plan.is_none() {
            self.accepted_plan = state.get("current_plan").filter(|plan| !plan.is_null()).cloned();
        }
        self.completed_stages = stages.clone();
        self.resumed_stages = stages;
    }

    /// Whether a stage is not run again: the model stages the interrupted attempt finished, and `prove_red` once its red
    /// was seen. `locate`, `verify` and the publication always run.
    fn skips(&self, stage: &str) -> bool {
        match stage {
            "locate" | "verify" | "classify" => false,
            "prove_red" => self.red_seen && self.resumed_stages.iter().any(|name| name == stage),
            _ => self.resumed_stages.iter().any(|name| name == stage),
        }
    }

    /// The one message the continuation starts with: the evidence test and the accepted plan the attempt had. The model's
    /// own dialogue is not kept (REQ-ACI-027).
    fn resumed_context(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(test) = self.evidence.as_ref().filter(|_| self.resumed_stages.iter().any(|name| name == "write_test")) {
            parts.push(format!("The evidence test of this task is {} in package {}; the platform wrote it in an earlier run of this task and it is in the workspace.", test.name, test.package));
        }
        if let Some(plan) = &self.accepted_plan {
            parts.push(format!("The platform checked and accepted this plan in an earlier run of this task. Carry it out place by place with workspace__edit_file, and change nothing outside these places: {plan}"));
        }
        if let Some(action) = &self.pending_action {
            parts.push(format!("An earlier run checkpointed this action before dispatch, and its outcome is unknown. Do not repeat it automatically; inspect the task/run state or ask for clarification: {action}"));
        }
        if !self.open_errors.is_empty() {
            parts.push(format!("Open errors from the previous attempt that still need resolution: {:?}", self.open_errors));
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

/// REQ-ACI-027: the process state is cut to this many bytes of JSON before it goes into a checkpoint.
const MAX_PROCESS_STATE_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct MandatoryCheckpointStateTooLarge { bytes: usize }

impl std::fmt::Display for MandatoryCheckpointStateTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "mandatory_checkpoint_state_exceeds_budget: {} bytes exceeds {}", self.bytes, limits().max_process_state_bytes)
    }
}

impl std::error::Error for MandatoryCheckpointStateTooLarge {}

impl CodingStages<'_> {
    async fn checkpoint_budget_refusal(&mut self, error: &anyhow::Error) -> Result<()> {
        let Some(unavailable) = error.chain().find_map(|cause| cause.downcast_ref::<DeploymentBudgetUnavailable>()) else {
            return Ok(());
        };
        let reason = unavailable.retry_at.as_ref()
            .map(|retry_at| format!("deployment budget recheck at {retry_at}"))
            .unwrap_or_else(|| "deployment budget wait".to_owned());
        self.checkpoint(&reason).await.context("checkpoint coding workspace before deployment budget wait")?;
        Ok(())
    }

    fn record_stage_round(&mut self) {
        let stage = self.current_stage.as_deref().unwrap_or("unknown").to_owned();
        let rounds = self.stage_rounds_used.entry(stage).or_default();
        *rounds = rounds.saturating_add(1);
        self.signals.rounds_used = self.stage_rounds_used.values().fold(0usize, |sum, count| sum.saturating_add(*count));
        self.signals.rounds_limit = self.worker.config.max_model_rounds.min(limits().max_model_rounds);
    }

    async fn checkpoint_before_model_request(&mut self, reason: &str) -> Result<()> {
        if let Some(on_messages) = &self.worker.tap.on_messages {
            on_messages(&self.messages);
        }
        if self.worker.config.allowed_commands.iter().any(|command| command == "git")
            && self.worker.config.workspace.join(".git").exists()
        {
            self.checkpoint(reason).await?;
        }
        Ok(())
    }

    fn rollback_stage_round(&mut self) {
        let stage = self.current_stage.as_deref().unwrap_or("unknown");
        if let Some(rounds) = self.stage_rounds_used.get_mut(stage) {
            *rounds = rounds.saturating_sub(1);
            if *rounds == 0 {
                self.stage_rounds_used.remove(stage);
            }
        }
        self.signals.rounds_used = self.stage_rounds_used.values().fold(0usize, |sum, count| sum.saturating_add(*count));
    }

    async fn reconcile_failed_model_round(&mut self, error: &anyhow::Error) -> Result<()> {
        let refused_before_provider = error.chain().any(|cause| {
            cause.is::<DeploymentBudgetUnavailable>() || cause.is::<RequestExceedsBudget>() || cause.is::<RequestExceedsInputBound>()
        });
        if refused_before_provider {
            self.rollback_stage_round();
            self.checkpoint_before_model_request("model request refused before provider").await?;
        }
        Ok(())
    }

    /// The attempt's process state at a boundary, schema 1 (design.md §5.1). Over the limit, `found_paths` go first and
    /// then the declared checks; each cut is an event. `None` when it is still over the limit after both.
    fn checkpoint_state(&self) -> Option<Value> {
        let size = |state: &Value| serde_json::to_vec(state).map_or(usize::MAX, |bytes| bytes.len());
        let mut state = self.process_state();
        if size(&state) <= limits().max_process_state_bytes {
            return Some(state);
        }
        let mut dropped = vec!["found_paths".to_owned()];
        state["found_paths"] = json!([]);
        if size(&state) > limits().max_process_state_bytes {
            dropped.push("declared_checks".to_owned());
            state["declared_checks"] = json!([]);
            state["checks"] = json!([]);
        }
        let bytes = size(&state);
        if bytes > limits().max_process_state_bytes {
            self.worker.emit(HarnessEvent::ProcessStateDropped { bytes });
            return None;
        }
        self.worker.emit(HarnessEvent::ProcessStateTrimmed { bytes, dropped });
        Some(state)
    }

    /// The state a continuation starts from: what each finished stage left, the checks, and the advisor's count.
    fn process_state(&self) -> Value {
        let journal_cursor = self.worker.journal.cursor();
        let finished = |stage: &str| self.completed_stages.iter().any(|name| name == stage);
        let mut outputs = serde_json::Map::new();
        if finished("write_test") {
            let evidence = self.evidence.as_ref().map(|test| json!({ "package": test.package, "name": test.name }));
            let tests: Vec<Value> = self.evidence_tests.iter().map(|test| json!({ "command": test.command, "name": test.name })).collect();
            let mut written = json!({ "evidence": evidence, "test_written": self.test_written });
            if !tests.is_empty() {
                written["evidence_tests"] = json!(tests);
            }
            outputs.insert("write_test".into(), written);
        }
        if finished("prove_red") {
            outputs.insert("prove_red".into(), json!({ "red_seen": self.red_seen }));
        }
        if finished("plan") {
            outputs.insert("plan".into(), json!({ "accepted_plan": self.accepted_plan }));
        }
        let declared: Vec<Value> = self.declared.iter().flatten().map(|check| json!({ "context": check.context, "verdict": check.verdict, "commands": check.commands })).collect();
        let mut decisions = Vec::new();
        if let Some(plan) = &self.accepted_plan {
            decisions.push(json!({ "kind": "accepted_plan", "plan": plan }));
        }
        json!({
            "schema": 2,
            "process": self.process_identity,
            "goal": self.worker.config.task_prompt,
            "constraints": self.worker.scope_paths,
            "decisions": decisions,
            "current_plan": self.accepted_plan,
            "completed_stages": self.completed_stages,
            "stage_rounds_used": self.stage_rounds_used,
            "tool_calls_used": self.tool_calls_used,
            "no_progress": self.no_progress,
            "stage_outputs": outputs,
            "declared_checks": declared,
            "checks": declared,
            "open_errors": self.open_errors,
            "pending_actions": self.pending_action.clone().into_iter().collect::<Vec<_>>(),
            "next": self.current_stage.as_deref().unwrap_or("continue current process"),
            "source_hashes": {},
            "journal_range": { "from_seq": if journal_cursor > 0 { Some(1) } else { None }, "through_seq": if journal_cursor > 0 { Some(journal_cursor) } else { None } },
            "journal_cursor": journal_cursor,
            "found_paths": self.found_paths,
            "advisor_consultations_used": self.worker.advisor_consultations_used,
        })
    }

    /// A checkpoint of the workspace that carries the attempt's process state (REQ-ACI-027).
    async fn checkpoint(&mut self, reason: &str) -> Result<String> {
        let state = self.checkpoint_state().ok_or_else(|| {
            let bytes = serde_json::to_vec(&self.process_state()).map_or(usize::MAX, |value| value.len());
            anyhow::Error::new(MandatoryCheckpointStateTooLarge { bytes })
        })?;
        self.worker.checkpoint_workspace_with(reason, Some(state)).await
    }
}

impl agent_controller_core::stages::StageHost for CodingStages<'_> {
    type Error = anyhow::Error;

    /// REQ-ACI-027: every finished stage is a boundary. A failed checkpoint there costs only the continuation, as a
    /// failed verification checkpoint does, so the attempt goes on.
    async fn stage_finished(&mut self, stage: &agent_controller_core::ProcessStage) -> Result<()> {
        // A stage the continuation skipped is already among the finished ones, and its boundary is the one already kept.
        if self.skips(&stage.name) {
            return Ok(());
        }
        self.completed_stages.push(stage.name.clone());
        if let Err(error) = self.checkpoint(&format!("stage {} finished", stage.name)).await {
            eprintln!("{}", json!({ "event": "stage_checkpoint_failed", "stage": stage.name, "error": format!("{error:#}") }));
        }
        Ok(())
    }

    async fn platform(&mut self, primitive: agent_controller_core::stages::PlatformPrimitive) -> Result<StageFlow> {
        use agent_controller_core::stages::PlatformPrimitive;
        if self.skips(primitive.name()) {
            self.worker.emit(HarnessEvent::StageResumed { stage: primitive.name().into() });
            return Ok(StageFlow::Continue);
        }
        match primitive {
            // The platform builds the scope of the attempt (the Context Pack) before any model call.
            PlatformPrimitive::Locate => {
                if !self.history_resumed {
                    self.messages = self.worker.coding_messages().await;
                }
                if self.checkpoint_continuation && self.worker.previous_failure.as_ref().is_some_and(|failure| failure.class == "provider_unavailable") {
                    self.worker.previous_failure = None;
                }
                if let Some(context) = self.resumed_context().filter(|_| !self.history_resumed) {
                    self.messages.push(json!({ "role": "user", "content": context }));
                }
            }
            PlatformPrimitive::Verify => {
                if self.total_usage.is_some() {
                    self.worker.emit(HarnessEvent::ModelText {
                        text: format!("usage={}", serde_json::to_string(&self.total_usage)?),
                    });
                }
                let listed_tests: Vec<Vec<Vec<String>>> = self.evidence_tests.iter().filter_map(|test| self.command_of_new_test(test).ok()).map(|command| vec![command]).collect();
                let server_declared_check = self.worker.config.review_fix.as_ref().is_some_and(agent_controller_core::ReviewFixCheckout::has_server_evidence);
                let evidence: Vec<Vec<Vec<String>>> = match (self.declared.as_deref(), self.evidence.as_ref()) {
                    (Some(declared), _) if !declared.is_empty() => declared.iter().map(|check| check.commands.clone()).collect(),
                    _ if server_declared_check => self.worker.config.review_fix.as_ref().map(|fix| vec![fix.evidence_commands.clone()]).unwrap_or_default(),
                    _ if !listed_tests.is_empty() => listed_tests,
                    (_, Some(test)) => vec![vec![evidence_command(&self.worker.config.evidence_test_command, test)]],
                    _ => Vec::new(),
                };
                let (check_exit, check_output, verdict) = self.worker.run_check(&evidence, server_declared_check).await?;
                // The state this check judged, with the rung it reached: what the next attempt of the chain may
                // start from (REQ-ACI-014). Losing it only costs the rollback, never the attempt.
                if let Err(error) = self.checkpoint("verification").await {
                    eprintln!("{}", json!({ "event": "verification_checkpoint_failed", "error": format!("{error:#}") }));
                }
                if check_exit != 0 {
                    // A workspace that cannot say whether it changed must not hide the failed check;
                    // once a test was written, only the edit stage's own calls count as the change.
                    let edited = self.changed || (!self.test_written && self.worker.has_changes().await.unwrap_or(false));
                    let (class, mut data) = classify_failed_check(edited, &self.signals, check_exit, &check_output);
                    if let Some(verdict) = verdict {
                        let named = self.evidence.as_ref().map(|test| format!("{}::{}", test.package, test.name)).or_else(|| self.evidence_tests.first().map(|test| test.name.clone()));
                        data["evidence_test"] = json!({ "name": named, "verdict": verdict.name(), "tests_run": verdict.tests_run() });
                    }
                    let text = match verdict {
                        Some(verdict) => format!("the evidence test was {} after the edit, not green: {}", verdict.name(), truncate(&check_output)),
                        None => format!("check command failed with exit code {check_exit}: {}", truncate(&check_output)),
                    };
                    return Err(AttemptFailure::new(class, text, data).into());
                }
                // REQ-ACI-015: a diff with a green check is not a success unless the evidence test
                // was seen red before the edit. Nothing changed stays the no-op it was.
                let edited = self.changed || self.test_written || self.worker.has_changes().await.unwrap_or(false);
                if edited && !self.red_seen {
                    return Err(AttemptFailure::new(
                        "test_not_red",
                        "test_not_red: the check passed, but no evidence test was seen failing before the edit".to_owned(),
                        json!({ "reason": "no red before the edit" }),
                    )
                    .into());
                }
                self.verified = true;
            }
            PlatformPrimitive::ProveRed => return self.prove_red().await,
            // A failed attempt is classified where it fails (plan, verify), with the evidence at hand.
            PlatformPrimitive::Classify => {}
        }
        Ok(StageFlow::Continue)
    }

    async fn model(&mut self, stage: &agent_controller_core::ProcessStage) -> Result<StageFlow> {
        if self.skips(&stage.name) {
            self.worker.emit(HarnessEvent::StageResumed { stage: stage.name.clone() });
            return Ok(StageFlow::Continue);
        }
        if !self.prechecked {
            self.prechecked = true;
            self.precheck_evidence().await?;
        }
        // A catalog slug has no underscore (`valid_slug`), so a process document can only spell the
        // `write_test` skill `write-test`; both spellings name the same skill.
        let Some(skill) = stage.skills.iter().map(|skill| skill.replace('-', "_")).find(|skill| RUNNABLE_STAGE_SKILLS.contains(&skill.as_str())) else {
            self.worker.emit(HarnessEvent::StageSkipped {
                stage: stage.name.clone(),
                reason: "no runnable skill variant for this stage".into(),
            });
            return Ok(StageFlow::Continue);
        };
        self.current_stage = Some(stage.name.clone());
        self.put_skill_variant(stage);
        self.stage_tools = stage.tools.clone();
        let offered_names: Vec<String> = if skill == "plan" { Vec::new() } else {
            self.offered_tools().iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned)).collect()
        };
        let selected_tools = skills::stage_skillset_tools(&self.worker.config.stage_skillsets, &offered_names);
        if !selected_tools.is_empty() {
            self.messages.push(json!({
                "role": "user",
                "content": format!("Tools selected by the pinned stage skillsets and already available for this phase: {}.", selected_tools.join(", "))
            }));
        }
        self.consult_for_stage(&skill).await;
        if skill != "plan" {
            // The plan stage may not call a tool (REQ-HTE-004), so only the stages that do are told how to look for code.
            let hint = self.finding_hint();
            self.messages.push(json!({ "role": "user", "content": hint }));
        }
        let flow = if skill == "plan" {
            self.plan_stage().await
        } else if skill == "write_test" {
            self.write_test_stage().await
        } else {
            self.tool_loop().await.map(|(flow, _)| flow)
        };
        self.stage_tools.clear();
        self.current_stage = None;
        flow
    }
}

/// The semantic search the platform offers by description; named in the hint only when the run is offered it.
const SEMANTIC_SEARCH_TOOL: &str = "mcp__semantic_search_files";
/// The platform's search of code by words, and by an English description of what code does.
const SEARCH_CODE_TOOL: &str = "mcp__search_code";
const SEMANTIC_CODE_TOOL: &str = "mcp__semantic_search_code";

impl CodingStages<'_> {
    /// What the model is told before a stage that reads or edits code: the code it needs may not be in the
    /// context, and giving up is the wrong answer to that. Names only tools this run is really offered.
    fn finding_hint(&self) -> String {
        let offered = self.offered_tools();
        let has = |name: &str| offered.iter().any(|tool| tool["function"]["name"] == name);
        let mut hint = "If the code you need is not in the context above, find it before you decide anything else: workspace__search looks for an exact text in the checkout (a function name, a constant; give the shortest word that is distinctive)".to_owned();
        if has(SEARCH_CODE_TOOL) {
            hint.push_str(&format!("; {SEARCH_CODE_TOOL} ranks files by the words you give (identifiers or plain English words) and shows their best lines with line numbers"));
        }
        if has(SEMANTIC_CODE_TOOL) {
            hint.push_str(&format!("; {SEMANTIC_CODE_TOOL} finds code by an English description of what it does (translate the task into English first)"));
        }
        if has(SEMANTIC_SEARCH_TOOL) {
            hint.push_str(&format!("; {SEMANTIC_SEARCH_TOOL} finds files by a description of what they do"));
        }
        hint.push_str(". Then read the lines around it with workspace__read_file (start_line and end_line; a long file is not returned whole). A place you found this way is allowed in the plan.");
        hint
    }

    /// Files a search tool returned this attempt (see `found_paths`).
    fn remember_found_paths(&mut self, tool: &str, arguments: &Value, result: &Value) {
        let paths: Vec<String> = match tool {
            // A file the worker read is as real as a search hit: it observed the path and its content, so a plan
            // naming it is grounded, not invented. Live run 492d8295 read crates/spec/src/change_set.rs and was
            // then refused with `plan_invalid` because only search results widened the area.
            "workspace__read_file" | "mcp__get_file_content" | "get_file_content" => arguments["path"].as_str().map(str::to_owned).into_iter().collect(),
            "workspace__search" => result["matches"].as_array().into_iter().flatten().filter_map(|found| found["path"].as_str().map(str::to_owned)).collect(),
            SEMANTIC_SEARCH_TOOL | SEARCH_CODE_TOOL | SEMANTIC_CODE_TOOL => structured_result(result)["hits"].as_array().into_iter().flatten().filter_map(|hit| hit["path"].as_str().map(str::to_owned)).collect(),
            _ => return,
        };
        for path in paths {
            if !self.found_paths.contains(&path) {
                self.found_paths.push(path);
            }
        }
    }

    /// REQ-ACI-016: the platform consults the advisor at the stage where advice helps -- the plan, and the
    /// edit that follows a failed attempt -- and puts the answer into the executor's history as a message.
    /// The executor never asks: it cannot spend the limit, and a refusal is an event, not a silence.
    async fn consult_for_stage(&mut self, skill: &str) {
        let failure = self.worker.previous_failure.as_ref().map(|failure| failure.class.clone());
        let (purpose, question) = match (skill, &failure) {
            // REQ-ACI-035: a run that fails at write_test used to reach no advisor at all, because the consultation
            // lived only on plan/edit. The red test is the first place advice helps a weaker model.
            ("write_test", _) => ("write_test", "Which test should prove this task, in which file and package, and what behaviour must it assert? Name the command that runs it.".to_owned()),
            ("plan", _) => ("plan", "Which files and symbols should this task change, and in what order? Name the risks of the plan.".to_owned()),
            ("edit", Some(class)) => ("failure", format!("The previous attempt at this task failed with the class `{class}`. What went wrong most likely, and what should the next attempt do differently?")),
            _ => return,
        };
        let context = format!("Task:\n{}", self.worker.config.task_prompt);
        if let advisor::Consultation::Advice(advice) = self.worker.consult_advisor(purpose, &question, &context).await {
            self.messages.push(json!({ "role": "user", "content": format!("Advice from a stronger model (you still do the work; it has no access to the repository):\n{advice}") }));
        }
    }

    /// REQ-ACI-003: the stage's skill variant for how the previous attempt failed, put before the stage
    /// asks the model anything. Only its notes go in: the tools the run offers are the same on every
    /// attempt of a chain, so a change of variant never widens or narrows what the model may do.
    fn put_skill_variant(&mut self, stage: &agent_controller_core::ProcessStage) {
        let failure_class = self.worker.previous_failure.as_ref().map(|failure| failure.class.as_str());
        let Some((variant, notes)) = stage.variant_for(failure_class) else { return };
        self.messages.push(json!({ "role": "user", "content": format!("Notes for the {} stage:\n{notes}", stage.name) }));
        self.worker.emit(HarnessEvent::SkillVariant { stage: stage.name.clone(), variant: variant.to_owned(), failure_class: failure_class.map(str::to_owned) });
    }

    /// The model's tool loop of a stage: turns until the model stops calling tools. Returns how the
    /// stage ended and the model's last text.
    /// REQ-MAR-015: the stage's `check_every_n_edits` guarantee. A reminder the model may ignore
    /// closed nothing (Run 3949c86e: 32 rounds, zero compilations), so the worker runs the pinned
    /// compile check itself after N successful edits without one and puts the bounded output into
    /// the model's context before the next request. Not a model round and not a model tool call:
    /// platform-run feedback, journaled as its own entry with `initiated_by: worker`. A stage
    /// without the pin, a profile without a pinned command, or a run that fails to start changes
    /// nothing beyond the honest message the model sees.
    async fn run_required_compile_check(&mut self, stage: &str) -> Result<()> {
        let every = self.worker.process().stages.iter()
            .find(|candidate| candidate.name == stage)
            .and_then(|candidate| candidate.check_every_n_edits)
            .unwrap_or(usize::MAX);
        if every == usize::MAX || self.edits_since_check < every {
            return Ok(());
        }
        let command = self.worker.config.compile_check_command.clone();
        let edits = self.edits_since_check;
        self.edits_since_check = 0;
        if command.is_empty() {
            self.worker.emit(HarnessEvent::StageSkipped { stage: stage.into(), reason: "the stage requires a compile check every N edits but the profile pins no command (APP_WORKER_COMPILE_CHECK_COMMAND / .platform/agent.yaml)".into() });
            return Ok(());
        }
        let limit = self.worker.config.command_output.unwrap_or_default().max_bytes;
        let started = std::time::Instant::now();
        let result = self.worker.run_sandbox_command_cut(&command, |output| truncate_command_output(output, limit)).await;
        let journal_error: Option<String> = result.as_ref().err().map(|error| error.to_string());
        let note = match &result {
            Ok(value) => format!(
                "The stage requires a compile check every {every} edits; the worker ran the pinned command itself ({}):\n{}",
                command.join(" "),
                value["output"].as_str().unwrap_or_default()
            ),
            Err(error) => format!("The stage requires a compile check every {every} edits; the worker tried the pinned command itself ({}) and it could not run: {error:#}", command.join(" ")),
        };
        self.messages.push(json!({ "role": "user", "content": note }));
        self.worker.journal_tool_call(
            "workspace__check_compilation",
            &format!("worker-check-every-{every}-edits"),
            &json!({ "initiated_by": "worker", "edits": edits }),
            match &result {
                Ok(value) => Ok(value),
                Err(_) => Err(journal_error.as_deref().unwrap_or("the pinned compile check could not run")),
            },
            started,
        );
        Ok(())
    }

    async fn tool_loop(&mut self) -> Result<(StageFlow, String)> {
        let mut last_text = String::new();
        let mut ended = false;
        let stage_key = self.current_stage.clone().unwrap_or_else(|| "unknown".into());
        let rounds_used = self.stage_rounds_used.get(&stage_key).copied().unwrap_or(0).min(limits().max_model_rounds);
        let round_limit = self.worker.config.max_model_rounds.min(limits().max_model_rounds);
        self.signals.rounds_limit = round_limit;
        self.signals.tool_calls_limit = self.worker.config.max_tool_calls;
        let chain_rounds_used = self.stage_rounds_used.values().fold(0usize, |sum, rounds| sum.saturating_add(*rounds));
        self.signals.rounds_used = chain_rounds_used;
        let remaining_rounds = round_limit.saturating_sub(chain_rounds_used).saturating_sub(self.reserved_rounds);
        for round in rounds_used..rounds_used.saturating_add(remaining_rounds) {
            if self.writing_test {
                let left = rounds_used.saturating_add(remaining_rounds).saturating_sub(round);
                if limits().write_test_round_notices.contains(&left) {
                    self.messages.push(json!({ "role": "user", "content": format!(
                        "Round budget: {left} model rounds left in this stage. Write the test with workspace__edit_file before they run out; the last round is kept for naming it.") }));
                }
            }
            // REQ-MAR-015: the stage's `check_every_n_edits` guarantee is platform-run, so it lands
            // in the context before the next model request, not after the budget is already spent.
            self.run_required_compile_check(&stage_key).await?;
            if self.tool_calls_used >= self.worker.config.max_tool_calls {
                self.signals.tool_calls_exhausted = true;
                self.signals.tool_calls_used = self.tool_calls_used;
                return Err(AttemptFailure::new("stuck", format!("coding worker reached the pinned profile tool-call limit ({})", self.worker.config.max_tool_calls), json!({
                    "reason": "the pinned profile tool-call budget is exhausted", "budget": "tool_calls",
                    "spent": self.tool_calls_used, "limit": self.worker.config.max_tool_calls, "remaining": 0,
                    "rounds_spent": self.signals.rounds_used, "rounds_limit": self.signals.rounds_limit,
                    "next_action": "revise the task or its pinned limits; this retry chain will not repeat the exhausted budget"
                })).into());
            }
            self.worker.emit(HarnessEvent::ModelTurnStarted { round: round + 1 });
            self.record_stage_round();
            self.checkpoint_before_model_request("before coding model request").await?;
            let offered_tools = self.offered_tools();
            let turn = match self.worker.managed_model_turn("coding-edit", &self.messages, &offered_tools, None).await {
                Ok(turn) => turn,
                Err(error) => {
                    self.reconcile_failed_model_round(&error).await?;
                    self.checkpoint_budget_refusal(&error).await?;
                    return Err(error);
                }
            };
            accumulate_usage(&mut self.total_usage, turn.usage.as_ref());
            if !turn.text.is_empty() {
                self.worker.emit(HarnessEvent::ModelText {
                    text: turn.text.clone(),
                });
            }
            last_text = turn.text.clone();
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
            self.messages.push(json!({
                "role": "assistant",
                "content": if turn.text.is_empty() { Value::Null } else { Value::String(turn.text.clone()) },
                "tool_calls": assistant_tool_calls
            }));
            if turn.tool_calls.is_empty() {
                ended = true;
                break;
            }
            for call in turn.tool_calls {
                if self.tool_calls_used >= self.worker.config.max_tool_calls {
                    self.signals.tool_calls_exhausted = true;
                    self.signals.tool_calls_used = self.tool_calls_used;
                    return Err(AttemptFailure::new("stuck", format!("coding worker reached the pinned profile tool-call limit ({})", self.worker.config.max_tool_calls), json!({
                        "reason": "the pinned profile tool-call budget is exhausted", "budget": "tool_calls",
                        "spent": self.tool_calls_used, "limit": self.worker.config.max_tool_calls, "remaining": 0,
                        "rounds_spent": self.signals.rounds_used, "rounds_limit": self.signals.rounds_limit,
                        "next_action": "revise the task or its pinned limits; this retry chain will not repeat the exhausted budget"
                    })).into());
                }
                self.tool_calls_used = self.tool_calls_used.saturating_add(1);
                self.signals.tool_calls_used = self.tool_calls_used;
                self.worker.emit(HarnessEvent::ToolStarted {
                    name: call.name.clone(),
                    call_id: call.id.clone(),
                    detail: tool_detail(&call.name, &call.arguments),
                });
                let tool_started = std::time::Instant::now();
                let asked_arguments = call.arguments.clone();
                let mut arguments = call.arguments;
                // An early human wait would skip the platform-owned ProveRed/Verify stages.
                // Treat it as a rejected tool call until the automated verification has passed.
                let waiting_for_human = call.name == "mcp__transition_agent_run"
                    && arguments.get("status").and_then(Value::as_str)
                        == Some("waiting_human")
                    && self.verified;
                let requesting_clarification = call.name == "mcp__request_clarification";
                if waiting_for_human {
                    bind_wait_transition_identity(
                        &mut arguments,
                        &self.worker.config.repository_id,
                        &self.worker.config.agent_run_id,
                    );
                    self.pending_action = Some(json!({ "tool": &call.name, "call_id": &call.id, "arguments": &arguments, "outcome": "pending" }));
                    self.checkpoint("waiting for human feedback").await?;
                }
                let clarification_checkpoint = if requesting_clarification {
                    self.pending_action = Some(json!({ "tool": &call.name, "call_id": &call.id, "arguments": &arguments, "outcome": "pending" }));
                    Some(self.checkpoint("clarification requested").await?)
                } else {
                    None
                };
                let observed_arguments = arguments.clone();
                if let Some(checkpoint_id) = clarification_checkpoint.as_deref() {
                    bind_clarification_checkpoint(&mut arguments, checkpoint_id);
                }
                let result = if call.name.starts_with("mcp__")
                    && !worker_mcp_tool_allowed(&call.name)
                {
                    Err(anyhow!("MCP tool {} is outside the managed worker allowlist", call.name))
                } else if call.name == "mcp__transition_agent_run" && !waiting_for_human {
                    Err(anyhow!("managed workers may only request waiting_human after automated verification succeeds; all other run transitions are platform-owned"))
                } else if call.name.starts_with("mcp__") {
                    if call.name == "mcp__get_working_agreement" {
                        bind_working_agreement_identity(
                            &mut arguments,
                            &self.worker.config.repository_id,
                            &self.worker.config.base_ref,
                        );
                    }
                    self.worker.mcp.call(&call.name, arguments).await
                } else {
                    self.worker.local_tool(&call.name, arguments).await
                };
                let ok = result.is_ok();
                let error = result
                    .as_ref()
                    .err()
                    .map(|error| truncate(&error.to_string()));
                if let Some(message) = error.as_ref() {
                    self.open_errors.push(json!({ "tool": call.name, "call_id": call.id, "error": message }));
                    if self.open_errors.len() > 8 {
                        self.open_errors.remove(0);
                    }
                }
                if waiting_for_human || requesting_clarification {
                    self.pending_action = None;
                }
                let value = result.unwrap_or_else(|error| json!({ "error": error.to_string() }));
                if requesting_clarification && ok {
                    self.worker.emit(HarnessEvent::WaitingForHuman {
                        summary: "clarification request recorded; task is blocked until the approved intent is updated".to_owned(),
                    });
                    return Ok((StageFlow::Finish, last_text));
                }
                if waiting_for_human && ok {
                    self.worker.emit(HarnessEvent::WaitingForHuman {
                        summary: value["summary"]
                            .as_str()
                            .unwrap_or("run is waiting for human feedback")
                            .to_owned(),
                    });
                    return Ok((StageFlow::Finish, last_text));
                }
                if ok {
                    self.remember_found_paths(&call.name, &observed_arguments, &value);
                }
                if matches!(call.name.as_str(), "workspace__write_file" | "workspace__edit_file") {
                    if self.writing_test {
                        self.test_written |= ok;
                    } else if ok {
                        self.changed = true;
                        // REQ-MAR-015: every successful edit brings the pinned compile check closer.
                        self.edits_since_check += 1;
                    } else {
                        self.signals.refused_edit_calls += 1;
                        self.signals.last_refusal = error.clone();
                    }
                }
                if ok && call.name == "workspace__check_compilation" {
                    self.edits_since_check = 0;
                }
                if ok && matches!(call.name.as_str(), "workspace__write_file" | "workspace__edit_file" | "workspace__run_command") {
                    self.checkpoint(&format!("completed tool {}", call.name)).await?;
                }
                self.worker.journal_tool_call(&call.name, &call.id, &asked_arguments, if ok { Ok(&value) } else { Err(error.as_deref().unwrap_or("tool failed")) }, tool_started);
                self.worker.emit(HarnessEvent::ToolFinished {
                    name: call.name.clone(),
                    call_id: call.id.clone(),
                    ok,
                    error,
                });
                let tool_name = call.name.clone();
                let no_progress_fingerprint = self.no_progress.observe(&stage_key, &tool_name, &observed_arguments, &value);
                self.messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": value.to_string()
                }));
                if let Some(fingerprint) = no_progress_fingerprint {
                    let repeated_calls = self.no_progress.repeats;
                    self.checkpoint("stopped after repeated read-only observation").await?;
                    self.worker.emit(HarnessEvent::NoProgress {
                        stage: stage_key.clone(),
                        tool: tool_name.clone(),
                        fingerprint: fingerprint.clone(),
                        repeated_calls,
                    });
                    return Err(AttemptFailure::new("stuck", format!("stuck: stage {stage_key} repeated an unchanged read-only observation {repeated_calls} times"), json!({
                        "reason": "the same pinned read-only observation repeated without progress",
                        "stage": stage_key, "tool": tool_name, "fingerprint": fingerprint, "repeated_calls": repeated_calls,
                        "rounds_spent": self.signals.rounds_used, "rounds_limit": self.signals.rounds_limit,
                        "rounds_remaining": self.signals.rounds_limit.saturating_sub(self.signals.rounds_used),
                        "tool_calls_spent": self.tool_calls_used, "tool_calls_limit": self.worker.config.max_tool_calls,
                        "tool_calls_remaining": self.worker.config.max_tool_calls.saturating_sub(self.tool_calls_used),
                        "next_action": "change the source, phase, or task instructions; do not retry this unchanged observation"
                    })).into());
                }
            }
        }
        self.signals.rounds_exhausted = !ended;
        Ok((StageFlow::Continue, last_text))
    }
}

#[cfg(test)]
mod tests {
    include!("worker_gateway_tests.rs");
    include!("worker_runtime_tests.rs");
    include!("worker_runtime_contract_tests.rs");
    include!("worker_shadow_driver.rs");
    use super::{
        terminal_failure_report, attempt_failure_of, classify_failed_check, tail, terminal_arguments, AttemptFailure, CodingStages, EditSignals, PreviousFailure, NEEDS_DECOMPOSITION,
        bind_wait_transition_identity, bind_working_agreement_identity, checkpoint_changes, decode_mcp_envelope, git_name_status_args, mcp_application_error, normalize_tool_schema,
        parse_command, permitted_worker_mcp_tools, parse_ollama_json_tool_call, test_lock, truncate, worker_mcp_tool_allowed, GatewayMode, ModelToolCallMode,
        OpenAiCompatibleAdapter, Worker, WorkerConfig, WorkerMode,
    };
    use std::{
        fs,
        net::SocketAddr,
        process::Command as StdCommand,
        time::{SystemTime, UNIX_EPOCH},
    };
    use std::path::PathBuf;
    use base64::Engine;
    use anyhow::anyhow;
    use serde_json::{json, Value};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    #[test]
    fn mcp_response_decodes_json_payload_from_sse_transport() {
        let body = concat!(
            "data: \n",
            "id: 0\n",
            "retry: 3000\n",
            "\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"capabilities\":{\"tools\":{}}}}\n",
            "\n"
        );

        let envelope = decode_mcp_envelope(body).unwrap();
        assert_eq!(
            envelope.result.unwrap()["capabilities"]["tools"],
            serde_json::json!({})
        );
    }

    #[test]
    fn tool_schema_normalizes_boolean_json_schemas_without_rewriting_defaults() {
        let normalized = normalize_tool_schema(serde_json::json!({
            "type": "object",
            "properties": {
                "payload": true,
                "impossible": false,
                "enabled": {"type": "boolean", "default": true}
            }
        }));

        assert_eq!(normalized["properties"]["payload"], serde_json::json!({}));
        assert_eq!(normalized["properties"]["impossible"], serde_json::json!({"not": {}}));
        assert_eq!(normalized["properties"]["enabled"]["default"], true);
    }

    #[test]
    fn the_worker_offers_the_code_search_tool_and_nothing_else_of_the_search_family() {
        let definition = |name: &str| json!({"type": "function", "function": {"name": name}});
        let offered = permitted_worker_mcp_tools(vec![definition("mcp__search_code"), definition("mcp__complete_task"), definition("mcp__submit_review")]);
        let names: Vec<&str> = offered.iter().filter_map(|tool| tool["function"]["name"].as_str()).collect();
        assert_eq!(names, ["mcp__search_code"], "mcp__search_code reaches the model; tools outside the allowlist still do not");
        assert!(worker_mcp_tool_allowed("mcp__search_code"), "a call to it is not refused as outside the allowlist");
    }

    #[test]
    fn managed_worker_exposes_scoped_review_follow_up_tools() {
        assert!(worker_mcp_tool_allowed("mcp__get_working_agreement"));
        assert!(worker_mcp_tool_allowed("mcp__transition_agent_run"));
        assert!(worker_mcp_tool_allowed("mcp__request_clarification"));
        assert!(worker_mcp_tool_allowed("mcp__external__notes__read"));
        for tool in [
            "mcp__get_merge_request",
            "mcp__get_merge_request_feedback",
            "mcp__get_diff",
            "mcp__list_comments",
            "mcp__list_replies",
            "mcp__list_review_task_history",
            "mcp__post_comment",
            "mcp__transition_review_task",
        ] {
            assert!(worker_mcp_tool_allowed(tool), "{tool} must be available to a scoped review follow-up");
        }
        assert!(!worker_mcp_tool_allowed("mcp__submit_review"), "the worker cannot cast a human review vote");
        assert!(!worker_mcp_tool_allowed("mcp__submit_conversation_action"));
        assert!(!worker_mcp_tool_allowed("mcp__complete_task"));
    }

    #[test]
    fn mcp_application_errors_are_not_treated_as_successful_tool_calls() {
        let error = mcp_application_error(&serde_json::json!({
            "isError": true,
            "content": [{"type": "text", "text": "run is not allowed to transition"}]
        }));
        assert_eq!(error.as_deref(), Some("run is not allowed to transition"));
        assert!(mcp_application_error(&serde_json::json!({"isError": false})).is_none());
    }

    #[test]
    fn managed_worker_binds_wait_transition_to_its_own_run() {
        let mut arguments = serde_json::json!({
            "repo_id": "model-typo",
            "run_id": "another-run",
            "status": "waiting_human",
            "summary": "need approval"
        });
        bind_wait_transition_identity(&mut arguments, "repo-1", "run-1");
        assert_eq!(arguments["repo_id"], "repo-1");
        assert_eq!(arguments["run_id"], "run-1");
        assert_eq!(arguments["summary"], "need approval");
    }

    #[test]
    fn managed_worker_binds_working_agreement_to_runtime_repository_and_ref() {
        let mut arguments = serde_json::json!({
            "repo_id": "mvp-ai-programming-path",
            "ref": "mvp-ai-programming-path"
        });
        bind_working_agreement_identity(&mut arguments, "repo-1", "master");
        assert_eq!(arguments["repo_id"], "repo-1");
        assert_eq!(arguments["ref"], "master");
    }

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
    fn checkpoint_diff_arguments_work_with_git_on_a_real_repository() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = std::env::temp_dir().join(format!("agent-worker-git-diff-{unique}"));
        fs::create_dir(&repo).unwrap();
        let run_git = |args: &[&str]| {
            StdCommand::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
        };

        assert!(run_git(&["init", "-q"]).status.success());
        assert!(run_git(&["config", "user.name", "Worker Test"]).status.success());
        assert!(run_git(&["config", "user.email", "worker@example.invalid"]).status.success());
        fs::write(repo.join("tracked.txt"), "before\n").unwrap();
        assert!(run_git(&["add", "tracked.txt"]).status.success());
        assert!(run_git(&["commit", "-qm", "baseline"]).status.success());
        fs::write(repo.join("tracked.txt"), "after\n").unwrap();

        let args = git_name_status_args(&["HEAD"]);
        let output = StdCommand::new(&args[0])
            .args(&args[1..])
            .current_dir(&repo)
            .output()
            .unwrap();

        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "M\ttracked.txt\n");
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn worker_config_never_uses_a_public_default_model() {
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
            publish_base_ref: "master".into(), review_fix: None,
            workspace: PathBuf::from("/tmp/workspace"),
            model_url: "https://model".into(),
            model_id: "internal-coder".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::Standard, gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180),
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "change a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            compile_check_command: Vec::new(),
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
            command_hard_cap_seconds: 3600,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
        };
        assert!(!config.model_url.contains("openai.com"));
        assert!(!config.model_url.contains("api.openai.com"));
    }

    /// 1.2: the MCP session is shared, so a clone of the bridge (the gate's) speaks on the session the tool loop opened: the platform sees one
    /// `initialize`, and the call made through the clone carries the id of the session the original got.
    #[tokio::test]
    async fn a_clone_of_the_bridge_speaks_on_the_session_of_the_original() {
        use axum::{extract::State, http::HeaderMap, routing::post, Json, Router};
        type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;
        async fn mcp(State(seen): State<Seen>, headers: HeaderMap, Json(body): Json<Value>) -> (HeaderMap, Json<Value>) {
            let method = body["method"].as_str().unwrap_or_default().to_owned();
            let session = headers.get("Mcp-Session-Id").and_then(|value| value.to_str().ok()).map(str::to_owned);
            seen.lock().unwrap().push((method.clone(), session));
            let mut reply = HeaderMap::new();
            if method == "initialize" {
                reply.insert("Mcp-Session-Id", "session-1".parse().unwrap());
                return (reply, Json(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": "2025-06-18" } })));
            }
            (reply, Json(json!({ "jsonrpc": "2.0", "id": 2, "result": { "content": [] } })))
        }
        let seen = Seen::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route("/mcp", post(mcp)).with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut worker = worker_with_workspace(unique_workspace("mcp-shared-session"));
        worker.config.platform_url = url;
        let bridge = super::McpBridge::new(&worker.config).unwrap();
        bridge.initialize().await.unwrap();
        let clone = bridge.clone();
        clone.call("mcp__ping", json!({})).await.unwrap();

        let seen = seen.lock().unwrap().clone();
        let methods: Vec<&str> = seen.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(methods, ["initialize", "notifications/initialized", "tools/call"], "one handshake, and the clone made no second one");
        assert_eq!(seen[2].1.as_deref(), Some("session-1"), "the call through the clone carries the session of the original");
    }

    fn worker_with_workspace(workspace: PathBuf) -> Worker {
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
            publish_base_ref: "master".into(), review_fix: None,
            workspace,
            model_url: "https://model".into(),
            model_id: "internal-coder".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::Standard, gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180),
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "change a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            compile_check_command: Vec::new(),
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
            command_hard_cap_seconds: 3600,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
        };
        Worker::new(config).unwrap()
    }

    /// Coding-stage fixtures use a reachable ledger while exercising the real worker call path.
    fn test_usage_platform_url() -> String {
        use std::io::{Read, Write};
        static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        URL.get_or_init(|| {
            let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
                return "http://127.0.0.1:9".into();
            };
            let url = listener.local_addr().map_or_else(|_| "http://127.0.0.1:9".to_owned(), |address| format!("http://{address}"));
            std::thread::spawn(move || {
                for connection in listener.incoming() {
                    let Ok(mut socket) = connection else { break };
                    let mut bytes = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let request = loop {
                        let Ok(read) = socket.read(&mut chunk) else { break None };
                        if read == 0 { break None }
                        bytes.extend_from_slice(&chunk[..read]);
                        let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else { continue };
                        let header_text = String::from_utf8_lossy(bytes.get(..end).unwrap_or_default()).to_string();
                        let header = header_text.to_lowercase();
                        let length = header.lines().find_map(|line| line.strip_prefix("content-length:")).and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(0);
                        if bytes.len() >= end + 4 + length {
                            let path = header_text.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("/").to_owned();
                            let body = bytes.get(end + 4..).and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok());
                            break body.map(|body| (path, body));
                        }
                    };
                    let Some((path, request)) = request else { continue };
                    let (reply, headers) = if path.ends_with("/model-requests/admit") {
                        let reply = json!({"request_id":"request-1", "request_key":request.get("request_key"), "send_to_model":true, "request_state":"reserved", "reserved_tokens":100, "max_output_tokens":64}).to_string();
                        (reply, String::new())
                    } else {
                    let result = match request.get("method").and_then(serde_json::Value::as_str) {
                        Some("initialize") => json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
                        _ => json!({"structuredContent": {"created": true}}),
                    };
                    let reply = json!({"jsonrpc": "2.0", "id": request.get("id"), "result": result}).to_string();
                        (reply, "Mcp-Session-Id: test-session\r\n".to_owned())
                    };
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{headers}Connection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                    let _ = socket.write_all(response.as_bytes());
                }
            });
            url
        }).clone()
    }

    fn worker_with_check_stages(
        workspace: PathBuf,
        proof_stages: Vec<Vec<String>>,
        check_command: Vec<String>,
    ) -> Worker {
        let config = WorkerConfig {
            mode: WorkerMode::Coding,
            repository_id: "repo".into(),
            agent_run_id: "run".into(),
            agent_task_id: "task".into(),
            repository_change_id: "change".into(),
            platform_url: test_usage_platform_url(),
            platform_token: "secret".into(),
            repository_url: "https://git/repo".into(),
            base_ref: "master".into(),
            publish_base_ref: "master".into(), review_fix: None,
            workspace,
            model_url: "https://model".into(),
            model_id: "internal-coder".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::Standard, gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180),
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "change a file".into(),
            check_command,
            compile_check_command: Vec::new(),
            proof_stages,
            evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["sh".into()],
            max_command_seconds: 300,
            command_hard_cap_seconds: 3600,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
        };
        Worker::new(config).unwrap()
    }

    fn unique_workspace(label: &str) -> PathBuf {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("agent-worker-edit-file-{label}-{unique}"))
    }

    /// REQ-ACI-013: an earlier stage's failure returns its own output and
    /// never runs the later stages -- a weak model gets the compiler error,
    /// not a full test-suite run that never got there.
    #[tokio::test]
    async fn run_check_stops_at_the_first_failing_stage_and_never_runs_the_rest() {
        let workspace = unique_workspace("check-stages-fail");
        fs::create_dir_all(&workspace).unwrap();
        let worker = worker_with_check_stages(
            workspace.clone(),
            vec![vec!["sh".into(), "-c".into(), "echo BUILD_ERROR >&2; exit 1".into()]],
            vec!["sh".into(), "-c".into(), "echo SHOULD_NOT_RUN".into()],
        );

        let (exit_code, output, _) = worker.run_check(&[], false).await.unwrap();

        assert_eq!(exit_code, 1);
        assert!(output.contains("BUILD_ERROR"), "{output}");
        assert!(!output.contains("SHOULD_NOT_RUN"), "{output}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A check that works for longer than `max_command_seconds` but keeps writing is not a stuck check: the limit is how long a command may
    /// make no progress. A cold `cargo test` of a package with a C dependency is the case this was found on.
    #[tokio::test]
    async fn a_check_that_keeps_writing_outlives_the_command_limit_and_a_silent_one_does_not() {
        let workspace = unique_workspace("command-progress");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into()]);
        worker.config.allowed_commands = vec!["sh".into()];
        worker.config.max_command_seconds = 2;

        let started = std::time::Instant::now();
        let busy = worker
            .run_sandbox_command(&["sh".into(), "-c".into(), "for i in 1 2 3 4 5 6 7 8; do echo step$i; sleep 0.6; done".into()])
            .await
            .expect("a command that writes is waited for");
        assert!(started.elapsed() > std::time::Duration::from_secs(4), "it ran past the limit of 2 seconds");
        assert_eq!(busy["exit_code"], 0);
        assert!(busy["output"].as_str().unwrap().contains("step8"));

        let silent = worker.run_sandbox_command(&["sh".into(), "-c".into(), "sleep 30".into()]).await.expect_err("a silent command is killed");
        assert!(silent.to_string().contains("exceeded its policy deadline"), "{silent}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// Ops task `457de7ab`: the vendored sources of a fresh clone are aged so the dependencies the image built are not built again. Files, nested
    /// directories and the directory itself get the old time; content, a symlink and what it points at outside `vendor` are not touched, and a
    /// repository without `vendor` is fine.
    #[test]
    fn the_vendored_sources_of_a_clone_are_aged_and_nothing_else_is() {
        let root = unique_workspace("age-vendor");
        let vendor = root.join("vendor");
        std::fs::create_dir_all(vendor.join("serde/src")).unwrap();
        std::fs::write(vendor.join("serde/src/lib.rs"), "pub fn serde() {}").unwrap();
        std::fs::write(vendor.join("serde/Cargo.toml"), "[package]").unwrap();
        std::fs::write(root.join("outside.txt"), "outside").unwrap();
        std::os::unix::fs::symlink(root.join("outside.txt"), vendor.join("link")).unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(978_307_200);
        let modified = |path: &std::path::Path| std::fs::metadata(path).unwrap().modified().unwrap();
        let outside_before = modified(&root.join("outside.txt"));

        super::age_vendored_sources(&vendor).unwrap();

        for path in [vendor.clone(), vendor.join("serde"), vendor.join("serde/src"), vendor.join("serde/src/lib.rs"), vendor.join("serde/Cargo.toml")] {
            assert_eq!(modified(&path), old, "{} is aged", path.display());
        }
        assert_eq!(std::fs::read_to_string(vendor.join("serde/src/lib.rs")).unwrap(), "pub fn serde() {}", "the content is not touched");
        assert_eq!(modified(&root.join("outside.txt")), outside_before, "what a symlink points at is not aged");
        super::age_vendored_sources(&root.join("no-vendor-here")).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Ops task `8f086792`: the hard cap is the worker's setting, not a constant. A command that keeps writing is stopped at the cap of the config,
    /// where the constant would let it run for an hour.
    #[tokio::test]
    async fn a_busy_command_is_stopped_at_the_hard_cap_of_the_worker_config() {
        let workspace = unique_workspace("command-hard-cap");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into()]);
        worker.config.allowed_commands = vec!["sh".into()];
        worker.config.max_command_seconds = 60;
        worker.config.command_hard_cap_seconds = 2;

        let started = std::time::Instant::now();
        let error = worker
            .run_sandbox_command(&["sh".into(), "-c".into(), "while true; do echo busy; sleep 0.1; done".into()])
            .await
            .expect_err("a loop is stopped at the cap");
        assert!(error.to_string().contains("the longest a command may run"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "stopped at 2 seconds, not at the hour of the old constant");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn the_command_hard_cap_is_read_from_the_job_environment_and_a_malformed_one_is_refused() {
        assert_eq!(super::parse_command_hard_cap("").unwrap(), 3600, "no variable: the hour it was");
        assert_eq!(super::parse_command_hard_cap("7200").unwrap(), 7200);
        for bad in ["0", "-1", "an hour", "1.5"] {
            let error = super::parse_command_hard_cap(bad).unwrap_err().to_string();
            assert!(error.contains("AGENT_WORKER_COMMAND_HARD_CAP_SECONDS"), "{bad}: {error}");
        }
    }

    /// REQ-ACI-013: every earlier stage passing runs the final, full check.
    #[tokio::test]
    async fn run_check_runs_the_final_stage_once_earlier_stages_pass() {
        let workspace = unique_workspace("check-stages-pass");
        fs::create_dir_all(&workspace).unwrap();
        let worker = worker_with_check_stages(
            workspace.clone(),
            vec![vec!["sh".into(), "-c".into(), "exit 0".into()]],
            vec!["sh".into(), "-c".into(), "echo ALL_GOOD".into()],
        );

        let (exit_code, output, _) = worker.run_check(&[], false).await.unwrap();

        assert_eq!(exit_code, 0);
        assert!(output.contains("ALL_GOOD"), "{output}");
        fs::remove_dir_all(workspace).unwrap();
    }

    fn process_of(stages: Vec<agent_controller_core::ProcessStage>) -> agent_controller_core::ProcessDefinition {
        agent_controller_core::ProcessDefinition { id: "t".into(), version: 1, stages }
    }

    fn stage_of(name: &str, kind: agent_controller_core::ProcessStageKind, skills: &[&str]) -> agent_controller_core::ProcessStage {
        agent_controller_core::ProcessStage { name: name.into(), kind, skills: skills.iter().map(|s| s.to_string()).collect(), tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None }
    }

    #[tokio::test]
    async fn coding_plan_and_edit_responses_are_each_recorded_before_the_next_request() -> anyhow::Result<()> {
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let (model_url, _, requests) = mock_model_recording_observing_usage(vec!["not a structured plan".into(), "still not a structured plan".into(), "edits complete".into()], vec![Some((7, 3)), Some((11, 5)), Some((13, 6))], Some(calls.clone())).await;
        let mut worker = evidence_worker(PathBuf::from("unused-coding-usage-test"), &model_url);
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config)?;
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        assert!(host.plan_stage().await.is_err(), "the invalid plan ends that stage after its usage is saved");
        host.tool_loop().await?;
        assert_eq!(host.total_usage.as_ref().and_then(|usage| usage.prompt_tokens), Some(31));
        assert_eq!(host.total_usage.as_ref().and_then(|usage| usage.completion_tokens), Some(14));
        let reports = test_lock(&calls).iter().filter(|call| call.get("name").and_then(serde_json::Value::as_str) == Some("record_agent_run_usage")).filter_map(|call| call.get("arguments").cloned()).collect::<Vec<_>>();
        assert_eq!(reports.len(), 3);
        assert_eq!(reports.iter().map(|args| args.get("origin").and_then(serde_json::Value::as_str)).collect::<Vec<_>>(), vec![Some("coding-plan"), Some("coding-plan"), Some("coding-edit")]);
        assert_eq!(reports.iter().map(|args| (args.get("input_tokens").and_then(serde_json::Value::as_i64), args.get("output_tokens").and_then(serde_json::Value::as_i64))).collect::<Vec<_>>(), vec![(Some(7), Some(3)), (Some(11), Some(5)), (Some(13), Some(6))]);
        assert_eq!(test_lock(&requests).iter().map(|body| body.get("_usage_reports_before_request").and_then(serde_json::Value::as_u64)).collect::<Vec<_>>(), vec![Some(0), Some(1), Some(2)]);
        Ok(())
    }

    fn read_file_call(id: &str, path: &str) -> String {
        json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": { "name": "workspace__read_file", "arguments": json!({ "path": path }).to_string() } }] }).to_string()
    }

    #[tokio::test]
    async fn coding_stops_after_two_identical_read_only_observations() -> anyhow::Result<()> {
        let workspace = unique_workspace("no-progress");
        fs::create_dir_all(&workspace)?;
        fs::write(workspace.join("same.txt"), "pinned content")?;
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status()?.success());
        }
        let (model_url, hits) = mock_model(vec![read_file_call("c1", "same.txt"), read_file_call("c2", "same.txt"), read_file_call("c3", "same.txt"), "done".into()]).await;
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.platform_url = platform;
        worker.config.allowed_commands.push("git".into());
        worker.mcp = super::McpBridge::new(&worker.config)?;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"inspect same.txt"})], vec![json!({"type":"function","function":{"name":"workspace__read_file","parameters":{}}})]);
        let error = host.tool_loop().await.expect_err("unchanged observation must stop the loop");
        assert!(error.to_string().contains("stuck: stage unknown"), "{error:#}");
        let terminal = super::terminal_failure_report(&error, "run-1", None)
            .expect("a no-progress stop must be durably reported to the platform");
        assert_eq!(terminal.2, "no_progress", "the retry chain must not restart unchanged work");
        let failure = error.downcast_ref::<super::AttemptFailure>().expect("the durable report carries a typed failure");
        assert_eq!(failure.class, "stuck");
        assert_eq!((failure.data["rounds_spent"].as_u64(), failure.data["rounds_limit"].as_u64(), failure.data["rounds_remaining"].as_u64()), (Some(3), Some(32), Some(29)));
        assert_eq!((failure.data["tool_calls_spent"].as_u64(), failure.data["tool_calls_limit"].as_u64(), failure.data["tool_calls_remaining"].as_u64()), (Some(3), Some(256), Some(253)));
        assert!(failure.data["next_action"].as_str().is_some_and(|action| action.contains("do not retry")));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3);
        let stopped = test_lock(&events).iter().find(|event| event["event"] == "no_progress").cloned().expect("fingerprint diagnostic");
        assert_eq!(stopped["tool"], "workspace__read_file");
        assert_eq!(stopped["repeated_calls"], 2);
        assert!(!stopped["fingerprint"].as_str().unwrap_or_default().is_empty());
        let first_checkpoint = test_lock(&calls).iter().find(|call| call["name"] == "create_checkpoint").cloned().expect("model round is checkpointed before the POST");
        assert_eq!(first_checkpoint["arguments"]["manifest"]["process_state"]["stage_rounds_used"]["unknown"], 1);
        assert_eq!(first_checkpoint["arguments"]["manifest"]["process_state"]["tool_calls_used"], 0);
        fs::remove_dir_all(workspace)?;
        Ok(())
    }

    #[tokio::test]
    async fn coding_tool_call_limit_is_durable_and_stops_before_an_extra_post() -> anyhow::Result<()> {
        let workspace = unique_workspace("tool-call-limit");
        fs::create_dir_all(&workspace)?;
        fs::write(workspace.join("same.txt"), "pinned content")?;
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status()?.success());
        }
        let (model_url, hits) = mock_model(vec![read_file_call("c1", "same.txt"), read_file_call("c2", "same.txt")]).await;
        let (platform, _calls) = mock_platform_answering(json!({})).await;
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.platform_url = platform;
        worker.config.allowed_commands.push("git".into());
        worker.config.max_tool_calls = 1;
        worker.mcp = super::McpBridge::new(&worker.config)?;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"inspect same.txt"})], vec![json!({"type":"function","function":{"name":"workspace__read_file","parameters":{}}})]);
        let error = host.tool_loop().await.expect_err("the pinned call limit ends the attempt");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "no extra paid model POST follows the pinned call limit");
        let terminal = super::terminal_failure_report(&error, "run-1", None).expect("profile exhaustion is durably reported");
        assert_eq!(terminal.2, "no_progress", "the retry chain cannot reset an exhausted profile budget");
        let failure = error.downcast_ref::<super::AttemptFailure>().expect("typed failure data is retained");
        assert_eq!((failure.data["budget"].as_str(), failure.data["spent"].as_u64(), failure.data["limit"].as_u64(), failure.data["remaining"].as_u64()), (Some("tool_calls"), Some(1), Some(1), Some(0)));
        assert!(failure.data["next_action"].as_str().is_some_and(|action| action.contains("revise the task")));
        fs::remove_dir_all(workspace)?;
        Ok(())
    }

    #[tokio::test]
    async fn coding_journal_distinguishes_model_attempts() -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = hits.clone();
        let endpoint = super::explore::tests::serve(move |_, _| {
            match counted.fetch_add(1, Ordering::SeqCst) {
                0 => ("application/json", vec![("X-Test-Status", "429 Too Many Requests".into()), ("x-aep-provider-contact", "not_sent".into())], json!({"code": "token_budget"}).to_string()),
                1 => ("application/json", vec![("X-Test-Status", "429 Too Many Requests".into()), ("x-aep-provider-contact", "confirmed".into())], json!({"code": "token_budget"}).to_string()),
                2 => ("text/event-stream", vec![("x-aep-provider-contact", "confirmed".into())], "data: invalid-json\n\n".into()),
                _ => ("application/json", vec![("X-Test-Status", "502 Bad Gateway".into())], "{}".into()),
            }
        }).await;
        let entries = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = entries.clone();
        let journal = super::explore::tests::serve(move |path, entry| {
            if path.ends_with("/agent-runs/run") {
                return ("application/json", vec![], json!({"journal_enabled": true}).to_string());
            }
            if path.contains("/journal/") && entry["kind"] == "model_response" {
                test_lock(&recorded).push(entry["body"].clone());
            }
            ("application/json", vec![], json!({"recorded": true}).to_string())
        }).await;

        let mut worker = evidence_worker(unique_workspace("model-attempt-journal"), &format!("http://{endpoint}"));
        worker.config.gateway_mode = super::GatewayMode::Enforce;
        worker.journal = super::journal::Journal::start(&format!("http://{journal}"), "repo", "run", "secret", false).await;
        for _ in 0..4 {
            assert!(worker.managed_model_turn("coding-edit", &[], &[], None).await.is_err());
        }
        let (platform, _) = mock_platform_budget_refusal(json!({})).await;
        worker.config.platform_url = platform;
        worker.config.gateway_mode = super::GatewayMode::Direct;
        worker.mcp = super::McpBridge::new(&worker.config)?;
        assert!(worker.managed_model_turn("coding-edit", &[], &[], None).await.is_err());
        worker.journal.finish().await;
        let entries = test_lock(&entries);
        let observed: Vec<_> = entries.iter().map(|entry| (
            entry["provider_contact"].as_str(), entry["outcome"].as_str(), entry["usage_state"].as_str(),
        )).collect();
        assert_eq!(hits.load(Ordering::SeqCst), 4, "the local admission refusal never reaches the endpoint");
        assert_eq!(observed, [
            (Some("not_sent"), Some("budget_refused"), Some("not_applicable")),
            (Some("confirmed"), Some("provider_error"), Some("unknown")),
            (Some("confirmed"), Some("response_incomplete"), Some("unknown")),
            (Some("unknown"), Some("outcome_unknown"), Some("unknown")),
            (Some("not_sent"), Some("budget_refused"), Some("not_applicable")),
        ]);
        let keys: std::collections::BTreeSet<_> = entries.iter().filter_map(|entry| entry["request_key"].as_str()).collect();
        assert_eq!(keys.len(), 5);
        Ok(())
    }

    /// agent-images-and-run-journal 2.3 (REQ-ARJ-002): the coding worker journals what went to the model AFTER the history was cut to fit
    /// its context -- not the prompt as it stood before -- and each tool call with its result, in order.
    #[tokio::test]
    async fn a_coding_run_journals_the_trimmed_request_that_was_sent_and_its_tool_calls() -> anyhow::Result<()> {
        let workspace = unique_workspace("journal-coding");
        fs::create_dir_all(&workspace)?;
        let big = format!("BIGFILE-MARKER {}", "x".repeat(30_000));
        fs::write(workspace.join("big.txt"), &big)?;
        fs::write(workspace.join("big-2.txt"), format!("SECONDBIG-MARKER {}", "y".repeat(30_000)))?;
        for index in 1..=6 {
            fs::write(workspace.join(format!("small-{index}.txt")), format!("small {index}"))?;
        }
        let (model_url, _, requests) = mock_model_recording(vec![
            read_file_call("c1", "big.txt"), read_file_call("c2", "big-2.txt"), read_file_call("c3", "small-1.txt"), read_file_call("c4", "small-2.txt"),
            read_file_call("c5", "small-3.txt"), read_file_call("c6", "small-4.txt"), read_file_call("c7", "small-5.txt"), read_file_call("c8", "small-6.txt"), "done".into(),
        ]).await;
        let (platform, _) = mock_platform_answering(json!({})).await;
        let kept = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(i64, Value)>::new()));
        let recorded = kept.clone();
        let journal_platform = super::explore::tests::serve(move |path, body| {
            if path.ends_with("/agent-runs/run") {
                return ("application/json", vec![], json!({"journal_enabled": true}).to_string());
            }
            if let Some((_, seq)) = path.split_once("/journal/") {
                recorded.lock().unwrap().push((seq.parse().unwrap_or(0), body));
            }
            ("application/json", vec![], json!({"recorded": true}).to_string())
        }).await;

        let mut worker = evidence_worker(workspace.clone(), &model_url);
        worker.config.platform_url = platform;
        worker.config.input_budget = Some(agent_controller_core::InputBudgetProfile { high_chars: 50_000, low_chars: 35_000 });
        worker.mcp = super::McpBridge::new(&worker.config)?;
        worker.journal = super::journal::Journal::start(&format!("http://{journal_platform}"), "repo", "run", "secret", false).await;
        {
            let mut host = CodingStages::new(&mut worker, Vec::new(), vec![json!({"type": "function", "function": {"name": "workspace__read_file", "parameters": {}}})]);
            host.tool_loop().await?;
        }
        worker.journal.finish().await;

        let mut entries = kept.lock().unwrap().clone();
        entries.sort_by_key(|(seq, _)| *seq);
        let kinds: Vec<&str> = entries.iter().map(|(_, entry)| entry["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds.iter().filter(|kind| **kind == "model_request").count(), 9, "{kinds:?}");
        assert_eq!(kinds.iter().filter(|kind| **kind == "tool_call").count(), 8, "{kinds:?}");
        assert_eq!(entries.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), (1..=entries.len() as i64).collect::<Vec<_>>(), "no gaps");
        // The first tool call carries what the model asked and what the file held.
        let first_tool = entries.iter().find(|(_, entry)| entry["kind"] == "tool_call").map(|(_, entry)| entry["body"].clone()).unwrap();
        assert_eq!((first_tool["name"].as_str(), first_tool["arguments"]["path"].as_str(), first_tool["ok"].as_bool()), (Some("workspace__read_file"), Some("big.txt"), Some(true)));
        assert!(first_tool["result"].to_string().contains("BIGFILE-MARKER"), "the journal holds the whole result, whatever the model is later shown");
        // Every request in the journal is exactly what the endpoint received, and by the last one the big result has been cut
        // out of the model's history -- so the journal must not show it either.
        let sent = requests.lock().unwrap().clone();
        let requests_in_journal: Vec<&Value> = entries.iter().filter(|(_, entry)| entry["kind"] == "model_request").map(|(_, entry)| &entry["body"]).collect();
        for (journaled, received) in requests_in_journal.iter().zip(sent.iter()) {
            assert_eq!(journaled["messages"], received["messages"]);
            assert_eq!(journaled["origin"], "coding-edit");
        }
        let last = requests_in_journal.last().unwrap()["messages"].to_string();
        assert!(!last.contains("BIGFILE-MARKER"), "the old big result was replaced before the last request, and the journal shows the replaced one");
        assert!(last.contains("observation_masked") && last.contains("SECONDBIG-MARKER"), "a pointer stands for the old result; the newer big one is whole: {last}");
        let trimmed: Vec<&Value> = entries.iter().filter(|(_, entry)| entry["kind"] == "note" && entry["body"]["note"] == "tool_history_trimmed").map(|(_, entry)| &entry["body"]).collect();
        assert_eq!(trimmed.len(), 1, "one step: the cut itself is noted once, with its counters: {trimmed:?}");
        assert_eq!((trimmed[0]["results"].as_u64(), trimmed[0]["high_chars"].as_u64(), trimmed[0]["low_chars"].as_u64()), (Some(1), Some(50_000), Some(35_000)));
        let steps: Vec<&Value> = requests_in_journal.iter().map(|request| &request["input_compaction_step"]).filter(|step| !step.is_null()).collect();
        assert_eq!(steps.len(), 1, "the request that carried the step says so in the journal: {steps:?}");
        fs::remove_dir_all(workspace)?;
        Ok(())
    }

    /// REQ-ACI-018: the `verify` primitive is the worker's own check, run through
    /// the executor -- a failing check stops the run with the check's error, a passing
    /// one is what lets the run publish.
    #[tokio::test]
    async fn the_verify_stage_runs_the_check_and_gates_publishing() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::Platform};
        let workspace = unique_workspace("stage-verify");
        fs::create_dir_all(&workspace).unwrap();
        let verify_only = process_of(vec![stage_of("verify", Platform, &[])]);

        let mut passing = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        let mut host = CodingStages::new(&mut passing, Vec::new(), Vec::new());
        run_stages(&verify_only, &mut host).await.unwrap();
        assert!(host.verified);

        let mut failing = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "echo BROKEN; exit 3".into()]);
        let mut host = CodingStages::new(&mut failing, Vec::new(), Vec::new());
        let error = run_stages(&verify_only, &mut host).await.unwrap_err();
        assert!(!host.verified);
        assert!(format!("{error:?}").contains("check command failed with exit code 3"), "{error:?}");
        // The attempt's own failure is one the worker reports as `failed`, so the chain (3.2) may go on.
        let agent_controller_core::stages::StageRunError::Host(failure) = error else { panic!("a host error was expected") };
        assert_eq!(terminal_failure_report(&failure, "run", None).map(|(status, _, outcome)| (status, outcome)), Some(("failed", "failed")));
        // Nothing was edited and the check fails: the class says so, and keeps no log to quote.
        assert_eq!(attempt_failure_of(&failure).map(|failure| failure.class), Some("no_edit"));

        // A process without a verify stage never marks the work verified.
        let mut none = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        let mut host = CodingStages::new(&mut none, Vec::new(), Vec::new());
        run_stages(&process_of(vec![stage_of("classify", Platform, &[])]), &mut host).await.unwrap();
        assert!(!host.verified);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// What the worker tells the platform when it stops with an error. Only a failure of the attempt's
    /// own work is `failed` (the chain may retry it); anything else -- a checkout that could not be made,
    /// a provider that is down -- is left to the controller, which records the Job's failure.
    #[test]
    fn only_a_failure_of_the_attempts_own_work_is_reported_as_failed() {
        let infrastructure = anyhow!("git clone failed: connection refused");
        assert_eq!(terminal_failure_report(&infrastructure, "run", None), None);
        let own = anyhow::Error::new(AttemptFailure::new("plan_invalid", "plan_invalid: symbol x does not exist".into(), json!({})));
        let (status, summary, outcome) = terminal_failure_report(&own, "run", None).unwrap();
        assert_eq!((status, outcome), ("failed", "failed"));
        assert_eq!(summary, "plan_invalid: symbol x does not exist");
        // The report survives an error chain built with `.context(...)`.
        let wrapped = own.context("while running the plan stage");
        assert!(terminal_failure_report(&wrapped, "run", None).is_some());
    }

    /// REQ-ACI-011: every failed check gets exactly one class, decided from what the attempt did.
    #[test]
    fn a_failed_check_gets_one_class_from_the_evidence_of_the_attempt() {
        let quiet = EditSignals::default();
        let refused = EditSignals { refused_edit_calls: 2, last_refusal: Some("old_string not found".into()), rounds_exhausted: true, ..EditSignals::default() };
        let exhausted = EditSignals { rounds_exhausted: true, ..EditSignals::default() };
        let rustc = "error[E0308]: mismatched types\n  --> src/a.rs:1:1";
        let cases: [(&str, bool, &EditSignals, &str, &str); 7] = [
            ("nothing edited, nothing said", false, &quiet, "test result: FAILED", "no_edit"),
            ("edit calls refused (outranks the exhausted budget)", false, &refused, "", "invalid_call"),
            ("budget exhausted without an edit", false, &exhausted, "", "stuck"),
            ("edited, rustc error", true, &quiet, rustc, "compile_error"),
            ("edited, cargo could not compile", true, &quiet, "error: could not compile `x`", "compile_error"),
            ("edited, a test failed", true, &quiet, "test a::b ... FAILED\ntest result: FAILED. 1 failed", "test_failed"),
            ("edited, a log nobody knows", true, &exhausted, "boom", "test_failed"),
        ];
        for (what, edited, signals, output, expected) in cases {
            let (class, data) = classify_failed_check(edited, signals, 101, output);
            assert_eq!(class, expected, "{what}");
            assert!(metadata::FAILURE_CLASSES.contains(&class), "{what}: {class} is not a class the platform accepts");
            assert!(data.is_object(), "{what}");
            assert!(serde_json::to_vec(&data).unwrap().len() <= metadata::MAX_FAILURE_DATA_BYTES, "{what}");
        }
        let (_, data) = classify_failed_check(false, &refused, 1, "");
        assert_eq!(data["refused_calls"], 2);
        assert_eq!(data["last_refusal"], "old_string not found");
        let (_, data) = classify_failed_check(true, &quiet, 101, rustc);
        assert_eq!(data["exit_code"], 101);
        assert!(data["output_tail"].as_str().unwrap().contains("E0308"));
    }

    /// The evidence of a huge build log is its end, cut at a character boundary and under the platform's limit.
    #[test]
    fn the_evidence_of_a_huge_log_is_its_tail_and_never_splits_a_character() {
        let log = format!("{}ЗАВЕРШЕНИЕ error[E0308]", "я".repeat(20_000));
        let (_, data) = classify_failed_check(true, &EditSignals::default(), 1, &log);
        let kept = data["output_tail"].as_str().unwrap();
        assert!(kept.ends_with("error[E0308]") && kept.len() <= 4000, "{}", kept.len());
        assert!(serde_json::to_vec(&data).unwrap().len() <= metadata::MAX_FAILURE_DATA_BYTES);
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("яя", 3), "я");
    }

    /// The worker's last word carries the class in the very call that says `failed`.
    #[test]
    fn the_failed_transition_carries_the_class_and_a_success_carries_none() {
        let failed = terminal_arguments("repo", "run", "failed", "why", "failed", Some(("compile_error", json!({ "exit_code": 101 }))));
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["outcome"], "failed");
        assert_eq!(failed["failure"], json!({ "class": "compile_error", "data": { "exit_code": 101 } }));
        let done = terminal_arguments("repo", "run", "completed", "ok", "verified_noop", None);
        assert!(done.get("failure").is_none(), "{done}");
    }

    fn previous(class: &str) -> PreviousFailure {
        PreviousFailure { class: class.into(), run_id: "previous-run".into() }
    }

    /// REQ-ACI-017: only a too-large task ends the chain in the worker; a second `plan_invalid` in a
    /// row is reported as `failed` and the platform decides between escalation and a stop (4.6).
    #[test]
    fn only_a_too_large_task_ends_the_chain_in_the_worker() {
        let cases: [(&str, Option<PreviousFailure>, &str); 8] = [
            ("plan_invalid", None, "failed"),
            ("plan_invalid", Some(previous("plan_invalid")), "failed"),
            ("plan_invalid", Some(previous("compile_error")), "failed"),
            ("compile_error", Some(previous("plan_invalid")), "failed"),
            ("task_too_large", None, NEEDS_DECOMPOSITION),
            ("task_too_large", Some(previous("test_failed")), NEEDS_DECOMPOSITION),
            ("no_edit", Some(previous("no_edit")), "failed"),
            ("test_failed", None, "failed"),
        ];
        for (class, before, expected) in cases {
            let error = anyhow::Error::new(AttemptFailure::new(match class {
                "plan_invalid" => "plan_invalid", "compile_error" => "compile_error", "task_too_large" => "task_too_large",
                "no_edit" => "no_edit", _ => "test_failed",
            }, format!("{class}: the reason"), json!({})));
            let (status, _, outcome) = terminal_failure_report(&error, "this-run", before.as_ref()).unwrap();
            assert_eq!((status, outcome), ("failed", expected), "{class} after {before:?}");
        }
    }

    /// The request a person reads names what happened, asks for a split and carries the trace of the chain.
    #[test]
    fn the_request_to_split_the_task_carries_the_reason_and_the_trace() {
        let error = anyhow::Error::new(AttemptFailure::new("task_too_large", "task_too_large: the plan names 9 places, at most 8 are allowed".into(), json!({})));
        let (_, summary, outcome) = terminal_failure_report(&error, "this-run", Some(&previous("test_failed"))).unwrap();
        // The wire value, not the constant: the controller continues a chain only from these outcomes.
        assert_eq!(outcome, "needs_decomposition");
        assert!(!["failed", "verified_noop"].contains(&outcome), "the controller would go on with {outcome}");
        for wanted in ["Разбейте задачу", "оставшиеся попытки не расходуются", "эта попытка this-run, предыдущая previous-run", "the plan names 9 places"] {
            assert!(summary.contains(wanted), "{wanted} missing: {summary}");
        }
        let error = anyhow::Error::new(AttemptFailure::new("task_too_large", "task_too_large: the plan names 9 places, at most 8 are allowed".into(), json!({})));
        let (_, summary, _) = terminal_failure_report(&error, "this-run", None).unwrap();
        assert!(summary.contains("эта попытка this-run.") && summary.contains("больше мест правки"), "{summary}");
    }

    /// A model server that answers the next request with the next reply (one SSE stream each) and
    /// counts the requests it got, so a test can tell "the model was called" from "was not".
    async fn mock_model(replies: Vec<String>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let (url, hits, _) = mock_model_recording(replies).await;
        (url, hits)
    }

    /// [`mock_model`] that also keeps the body of every request it got.
    async fn mock_model_recording(replies: Vec<String>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        mock_model_recording_with_usage(replies, Vec::new()).await
    }

    async fn mock_model_recording_with_usage(replies: Vec<String>, usage: Vec<Option<(u64, u64)>>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        mock_model_recording_observing_usage(replies, usage, None).await
    }

    async fn mock_model_recording_observing_usage(replies: Vec<String>, usage: Vec<Option<(u64, u64)>>, platform_calls: Option<std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        use tokio::io::AsyncReadExt;
        let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = bodies.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        tokio::spawn(async move {
            for (index, reply) in replies.into_iter().enumerate() {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                // Read the whole request (headers, then the body its Content-Length announces).
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(read) = socket.read(&mut chunk).await {
                    if read == 0 { break }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length { break }
                    }
                }
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(start) = request.windows(4).position(|w| w == b"\r\n\r\n")
                    && let Ok(mut body) = serde_json::from_slice::<serde_json::Value>(&request[start + 4..]) {
                        if let Some(calls) = &platform_calls
                            && let Some(fields) = body.as_object_mut() {
                                fields.insert("_usage_reports_before_request".into(), json!(test_lock(calls).iter().filter(|call| call.get("name").and_then(serde_json::Value::as_str) == Some("record_agent_run_usage")).count()));
                            }
                        // The key the request was sent under, so a test can tell whose credential a call used.
                        let head = String::from_utf8_lossy(&request[..start]).to_string();
                        let key = head.lines().find_map(|l| l.to_lowercase().starts_with("authorization:").then(|| l["authorization:".len()..].trim().to_owned()));
                        body["_authorization"] = json!(key);
                        body["_path"] = json!(head.lines().next().unwrap_or_default().split_whitespace().nth(1));
                        for (field, header) in [("_request_key", "x-request-key:"), ("_request_origin", "x-request-origin:")] {
                            body[field] = json!(head.lines().find_map(|line| line.to_lowercase().starts_with(header).then(|| line[header.len()..].trim().to_owned())));
                        }
                        recorded.lock().unwrap().push(body);
                    }
                // A reply that is a JSON object with `tool_calls` is streamed as that delta, any other as text.
                let delta = match serde_json::from_str::<serde_json::Value>(&reply) {
                    Ok(delta) if delta.get("tool_calls").is_some() => delta,
                    _ => json!({ "content": reply }),
                };
                let usage = usage.get(index).copied().flatten().map(|(input, output)| format!("data: {}\n\n", json!({"choices": [], "usage": {"prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output}}))).unwrap_or_default();
                let body = format!("data: {}\n\n{usage}data: [DONE]\n\n", json!({"choices":[{"delta": delta}]}));
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, hits, bodies)
    }

    /// A platform whose consultation count grants `limit` consultations and then refuses; every request
    /// (path, bearer token) is recorded. The count itself is the server's, proven against the real
    /// database in the server's own tests: this one stands in for it only to drive the worker.
    async fn mock_consultation_counter(limit: u32) -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, String, Value)>>>) {
        use tokio::io::AsyncReadExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = seen.clone();
        tokio::spawn(async move {
            let mut used = 0u32;
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(read) = socket.read(&mut chunk).await {
                    if read == 0 { break }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length { break }
                    }
                }
                let head = String::from_utf8_lossy(&request).to_string();
                let path = head.lines().next().unwrap_or_default().split(' ').nth(1).unwrap_or_default().to_owned();
                let token = head.lines().find_map(|l| l.to_lowercase().starts_with("authorization:").then(|| l["authorization:".len()..].trim().to_owned())).unwrap_or_default();
                let header_end = request.windows(4).position(|window| window == b"\r\n\r\n").unwrap_or(request.len());
                let body = request.get(header_end.saturating_add(4)..).and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok()).unwrap_or(Value::Null);
                recorded.lock().unwrap().push((path.clone(), token, body.clone()));
                let (content_type, extra_headers, reply) = if path.ends_with("/advisor-consultations") {
                    let granted = used < limit;
                    if granted { used += 1 }
                    ("application/json", String::new(), json!({ "granted": granted, "used": used, "limit": limit }).to_string())
                } else if path.ends_with("/model-requests/admit") {
                    ("application/json", String::new(), json!({ "request_id": "advisor-request", "request_key": body.get("request_key"), "send_to_model": true, "request_state": "reserved", "reserved_tokens": 100, "max_output_tokens": 64 }).to_string())
                } else if path == "/mcp" {
                    let method = body.get("method").and_then(Value::as_str).unwrap_or_default();
                    let id = body.get("id").cloned().unwrap_or(Value::Null);
                    let result = match method {
                        "initialize" => json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
                        "tools/call" => json!({ "structuredContent": { "created": true } }),
                        _ => json!({}),
                    };
                    let mut headers = String::new();
                    if method != "notifications/initialized" { headers.push_str("Mcp-Session-Id: test-session\r\n"); }
                    ("application/json", headers, if method == "notifications/initialized" { String::new() } else { json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string() })
                } else {
                    ("application/json", String::new(), "{}".to_owned())
                };
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n{extra_headers}Connection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, seen)
    }

    /// The worker of [`worker_talking_to`] with an advisor at `advisor_url` and a count at `platform`.
    fn worker_with_advisor(workspace: PathBuf, model_url: &str, advisor_url: &str, platform: &str) -> Worker {
        let mut worker = worker_talking_to(workspace, model_url);
        worker.config.model_api_key = "EXECUTOR-KEY".into();
        worker.config.platform_token = "RUN-GRANT".into();
        worker.config.platform_url = platform.to_owned();
        worker.config.advisor = Some(super::advisor::AdvisorConfig { deployment_catalog_entity_id: "00000000-0000-0000-0000-000000000111".into(), model_url: advisor_url.to_owned(), model_id: "strong".into(), api_key: "ADVISOR-KEY".into(), request_timeout: std::time::Duration::from_secs(180) });
        worker
    }

    /// REQ-ACI-016, the task's trap: the advisor request carries no tools, and it goes out under the
    /// advisor deployment's key -- not the executor's key, and not the run's grant, which would give the
    /// advisor the executor's rights. The count is the one call that does use the run's grant.
    #[tokio::test]
    async fn the_advisor_request_has_no_tools_and_not_the_runs_grant() -> anyhow::Result<()> {
        let workspace = unique_workspace("advisor-request");
        fs::create_dir_all(&workspace).unwrap();
        let (advisor_url, _hits, advisor_requests) = mock_model_recording(vec!["Start with src/a.rs.".to_owned()]).await;
        let (platform, counted_calls) = mock_consultation_counter(1).await;
        let mut worker = worker_with_advisor(workspace.clone(), "http://127.0.0.1:1", &advisor_url, &platform);
        worker.mcp = super::McpBridge::new(&worker.config)?;

        let answer = worker.consult_advisor("plan", "where to change?", "Task:\nfix it").await;

        assert_eq!(answer, super::advisor::Consultation::Advice("Start with src/a.rs.".into()));
        let requests = advisor_requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0]["tools"], json!([]), "the advisor is offered no tools: {}", requests[0]);
        assert!(requests[0].get("tool_choice").is_none(), "{}", requests[0]);
        assert_eq!(requests[0]["model"], "strong");
        assert_eq!(requests[0]["_authorization"], "Bearer ADVISOR-KEY", "the advisor is called under its own key");
        let sent = requests[0].to_string();
        assert!(!sent.contains("RUN-GRANT") && !sent.contains("EXECUTOR-KEY"), "neither the run's grant nor the executor's key reaches the advisor: {sent}");
        let counted = counted_calls.lock().unwrap().iter().filter(|(path, _, _)| path.ends_with("/advisor-consultations")).map(|(path, token, _)| (path.clone(), token.clone())).collect::<Vec<_>>();
        // REST takes a PAT only as HTTP Basic `git:<token>` (a Bearer is read as a JWT and refused); MCP is the one that
        // takes it as a Bearer. The count is a REST call.
        use base64::Engine as _;
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("git:RUN-GRANT"));
        assert_eq!(counted, [("/repos/repo/agent-runs/run/advisor-consultations".to_owned(), basic)]);
        let calls = counted_calls.lock().unwrap();
        let admission = calls.iter().find(|(path, _, _)| path.ends_with("/model-requests/admit")).map(|(_, _, body)| body);
        assert_eq!(admission.and_then(|body| body.get("deployment_catalog_entity_id")).and_then(Value::as_str), Some("00000000-0000-0000-0000-000000000111"));
        let usage = calls.iter().find(|(_, _, body)| body.get("method").and_then(Value::as_str) == Some("tools/call") && body.get("params").and_then(|params| params.get("name")).and_then(Value::as_str) == Some("record_agent_run_usage")).and_then(|(_, _, body)| body.get("params").and_then(|params| params.get("arguments")));
        assert_eq!(usage.and_then(|args| args.get("deployment_catalog_entity_id")).and_then(Value::as_str), Some("00000000-0000-0000-0000-000000000111"), "{calls:?}");
        fs::remove_dir_all(workspace).unwrap();
        Ok(())
    }

    /// REQ-ACI-016: after the limit the next consultation is not made -- no request reaches the advisor --
    /// and the refusal is an event with its reason, not a silent skip. Zero consultations disable the advisor.
    #[tokio::test]
    async fn after_the_limit_a_new_consultation_is_refused_visibly_without_calling_the_advisor() {
        let workspace = unique_workspace("advisor-limit");
        fs::create_dir_all(&workspace).unwrap();
        let (advisor_url, hits, _) = mock_model_recording(vec!["advice one".to_owned(), "advice two".to_owned()]).await;
        let (platform, _counted) = mock_consultation_counter(1).await;
        let mut worker = worker_with_advisor(workspace.clone(), "http://127.0.0.1:1", &advisor_url, &platform);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());

        let first = worker.consult_advisor("plan", "q", "c").await;
        let second = worker.consult_advisor("failure", "q", "c").await;

        assert!(matches!(first, super::advisor::Consultation::Advice(_)));
        let super::advisor::Consultation::Refused(reason) = second else { panic!("the second consultation must be refused") };
        assert!(reason.contains("1 of 1"), "{reason}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "the refused consultation made no model request");
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e["event"] == "advisor_consulted" && e["purpose"] == "plan" && e["used"] == 1 && e["limit"] == 1), "{seen:?}");
        assert!(seen.iter().any(|e| e["event"] == "advisor_refused" && e["purpose"] == "failure"), "{seen:?}");

        // Limit zero: the platform never grants, so the advisor is never called.
        let (advisor_url, hits, _) = mock_model_recording(vec!["never".to_owned()]).await;
        let (platform, _) = mock_consultation_counter(0).await;
        let mut worker = worker_with_advisor(workspace.clone(), "http://127.0.0.1:1", &advisor_url, &platform);
        assert!(matches!(worker.consult_advisor("plan", "q", "c").await, super::advisor::Consultation::Refused(_)));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        // No advisor configured at all: refused the same way, visibly.
        let mut worker = worker_with_advisor(workspace.clone(), "http://127.0.0.1:1", &advisor_url, &platform);
        worker.config.advisor = None;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        assert!(matches!(worker.consult_advisor("plan", "q", "c").await, super::advisor::Consultation::Refused(_)));
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "advisor_refused"));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-016 through the stages the executor really runs: the plan stage consults the advisor, the
    /// answer lands in the executor's history, the executor's own request is still the executor's (its
    /// key, its tools), and the stage list does not change what the executor may do.
    #[tokio::test]
    async fn the_plan_stage_consults_the_advisor_and_the_executor_keeps_its_own_key_and_tools() {
        use agent_controller_core::stages::run_stages;
        let workspace = unique_workspace("advisor-stage");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
        let plan = r#"{"places":[{"file":"src/a.rs","symbol":"real","change":"make it return 1"}]}"#;
        let (url, _hits, executor_requests) = mock_model_recording(vec![plan.to_owned(), "nothing more to do".to_owned()]).await;
        let (advisor_url, _, _) = mock_model_recording(vec!["ADVICE-TEXT".to_owned()]).await;
        let (platform, _) = mock_consultation_counter(1).await;
        let mut worker = worker_with_advisor(workspace.clone(), &url, &advisor_url, &platform);
        worker.model = OpenAiCompatibleAdapter::new(&worker.config).unwrap();
        worker.scope_paths = vec!["src/a.rs".into()];
        let tools = vec![json!({"type": "function", "function": {"name": "workspace__edit_file", "parameters": {}}})];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], tools.clone());

        run_stages(&plan_and_edit(), &mut host).await.unwrap();

        let handed = host.messages.iter().map(|m| m["content"].to_string()).collect::<Vec<_>>().join("\n");
        assert!(handed.contains("ADVICE-TEXT"), "the advice is in the executor's history: {handed}");
        let requests = executor_requests.lock().unwrap().clone();
        assert!(requests.iter().all(|r| r["_authorization"] == "Bearer EXECUTOR-KEY"), "{requests:?}");
        assert!(requests.iter().any(|r| r["messages"].to_string().contains("ADVICE-TEXT")));
        assert_eq!(host.tools, tools);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-035: a run that fails at `write_test` never reaches `plan`, so the red-test stage must
    /// consult the advisor itself, under its own purpose -- otherwise an advisor arm records zero
    /// consultations and measures nothing (A-consult-02).
    #[tokio::test]
    async fn the_write_test_stage_consults_the_advisor_with_its_own_purpose() -> anyhow::Result<()> {
        let workspace = unique_workspace("advisor-write-test");
        fs::create_dir_all(&workspace).unwrap();
        let (advisor_url, hits, _) = mock_model_recording(vec!["Write `fn red() { assert!(false) }` in src/a.rs and run cargo test.".to_owned()]).await;
        let (platform, counted) = mock_consultation_counter(2).await;
        let mut worker = worker_with_advisor(workspace.clone(), "http://127.0.0.1:1", &advisor_url, &platform);
        worker.mcp = super::McpBridge::new(&worker.config)?;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());

        host.consult_for_stage("write_test").await;

        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "the red-test stage reaches the advisor");
        let purposes = counted.lock().unwrap().iter()
            .filter(|(path, _, _)| path.ends_with("/advisor-consultations"))
            .map(|(_, _, body)| body["purpose"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(purposes, ["write_test"], "the count names the stage it was taken for");
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e["event"] == "advisor_consulted" && e["purpose"] == "write_test"), "{seen:?}");
        assert!(host.messages.iter().any(|m| m["content"].to_string().contains("src/a.rs")), "the advice is in the executor's history");
        fs::remove_dir_all(workspace).unwrap();
        Ok(())
    }

    fn worker_talking_to(workspace: PathBuf, model_url: &str) -> Worker {
        let mut worker = worker_with_check_stages(workspace, Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        worker.config.model_url = model_url.to_owned();
        worker.model = OpenAiCompatibleAdapter::new(&worker.config).unwrap();
        worker
    }

    fn plan_and_edit() -> agent_controller_core::ProcessDefinition {
        use agent_controller_core::ProcessStageKind::Model;
        process_of(vec![stage_of("plan", Model, &["plan"]), stage_of("edit", Model, &["edit"])])
    }

    #[tokio::test]
    async fn a_narrative_plan_reply_gets_one_json_only_correction_round() {
        use agent_controller_core::stages::StageFlow;
        let workspace = unique_workspace("plan-correction");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
        let plan = r#"[{"file":"src/a.rs","symbol":"real","change":"Keep the failure value distinct from success."}]"#;
        let (url, hits) = mock_model(vec![
            "I'll start by getting the working agreement as required.".into(),
            plan.into(),
        ]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"fix the failure status"})], Vec::new());

        assert!(matches!(host.plan_stage().await.unwrap(), StageFlow::Continue));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(host.accepted_plan.is_some());
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-008/010: the edit stage does not start on a plan the platform cannot verify. A
    /// semantically invalid plan is refused without retry; unreadable replies get one correction.
    #[tokio::test]
    async fn a_plan_naming_a_symbol_the_file_lacks_is_refused_and_the_edit_stage_never_runs() {
        use agent_controller_core::stages::run_stages;
        let workspace = unique_workspace("plan-invalid");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
        let plan = r#"[{"file":"src/a.rs","symbol":"ghost_function","change":"rename it"}]"#;
        let (url, hits) = mock_model(vec![plan.to_owned(), "the edit stage must not ask for this".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());

        let error = run_stages(&plan_and_edit(), &mut host).await.unwrap_err();

        let text = format!("{error:?}");
        assert!(text.contains("plan_invalid") && text.contains("ghost_function"), "{text}");
        let agent_controller_core::stages::StageRunError::Host(failure) = error else { panic!("a host error was expected") };
        let (status, summary, outcome) = terminal_failure_report(&failure, "run", None).expect("an unverifiable plan is the attempt's own failure");
        assert_eq!((status, outcome), ("failed", "failed"));
        assert!(summary.contains("plan_invalid") && summary.contains("ghost_function"), "{summary}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "only the plan was asked for");
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e["event"] == "plan_invalid"), "{seen:?}");
        assert!(!seen.iter().any(|e| e["event"] == "model_turn_started"), "the edit loop must not have started: {seen:?}");
        assert!(!host.changed);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The plan check's own words become the class and the evidence: an unknown symbol is
    /// `plan_invalid` with the problems listed, a plan over the limit whose every place checks out
    /// is `task_too_large`, and an over-limit plan with any other problem is `plan_invalid` (ACI27).
    #[tokio::test]
    async fn a_refused_plan_carries_its_class_and_its_problems() {
        use agent_controller_core::stages::run_stages;
        for (plan, class, key) in [
            (r#"[{"file":"src/a.rs","symbol":"ghost_function","change":"rename it"}]"#.to_owned(), "plan_invalid", "problems"),
            (format!("[{}]", [r#"{"file":"src/a.rs","symbol":"real","change":"x"}"#; 9].join(",")), "task_too_large", "places"),
            (
                format!("[{},{}]", [r#"{"file":"src/a.rs","symbol":"real","change":"x"}"#; 8].join(","), r#"{"file":"src/a.rs","symbol":"ghost_function","change":"x"}"#),
                "plan_invalid",
                "problems",
            ),
        ] {
            let workspace = unique_workspace("plan-class");
            fs::create_dir_all(workspace.join("src")).unwrap();
            fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
            let (url, _) = mock_model(vec![plan]).await;
            let mut worker = worker_talking_to(workspace.clone(), &url);
            worker.scope_paths = vec!["src/a.rs".into()];
            let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
            let agent_controller_core::stages::StageRunError::Host(failure) = run_stages(&plan_and_edit(), &mut host).await.unwrap_err() else { panic!("a host error was expected") };
            let failure = attempt_failure_of(&failure).expect("the attempt's own failure");
            assert_eq!(failure.class, class);
            assert!(failure.data.get(key).is_some(), "{class}: {}", failure.data);
            assert!(failure.text.starts_with(class), "{}", failure.text);
            fs::remove_dir_all(workspace).unwrap();
        }
    }

    /// The edit loop's own evidence reaches the class: a model whose only edit call is refused ends
    /// with `invalid_call` and the refusal, not with the `no_edit` of a model that did not try.
    #[tokio::test]
    async fn an_edit_the_tool_refuses_makes_the_failed_check_invalid_call() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = unique_workspace("edit-refused");
        fs::create_dir_all(&workspace).unwrap();
        let call = json!({ "tool_calls": [{ "index": 0, "id": "c1", "type": "function", "function": {
            "name": "workspace__edit_file",
            "arguments": json!({ "path": "src/ghost.rs", "old_string": "a", "new_string": "b" }).to_string() } }] }).to_string();
        let (url, _) = mock_model(vec![call, "I cannot edit it".to_owned()]).await;
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 1".into()]);
        worker.config.model_url = url;
        worker.model = OpenAiCompatibleAdapter::new(&worker.config).unwrap();
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        let process = process_of(vec![stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(failure) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        let failure = attempt_failure_of(&failure).expect("the attempt's own failure");
        assert_eq!(failure.class, "invalid_call", "{}", failure.data);
        assert_eq!(failure.data["refused_calls"], 1);
        assert!(!failure.data["last_refusal"].is_null(), "{}", failure.data);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The search gives line numbers, so the read must reach them: the handler the model found at line 10198 of
    /// a 13 000-line file was out of reach when a read returned only the first 64 KiB, and every read filled the
    /// history (live stand 2026-10-02). Real files, real worker; the text is the file's own so an edit still
    /// matches it.
    #[tokio::test]
    async fn a_long_file_is_read_by_line_range_and_a_short_one_whole() {
        let workspace = unique_workspace("read-window");
        fs::create_dir_all(&workspace).unwrap();
        let long: String = (1..=3000).map(|n| format!("line {n}\n")).collect();
        fs::write(workspace.join("long.txt"), &long).unwrap();
        fs::write(workspace.join("short.txt"), "one\ntwo\n").unwrap();
        let worker = worker_with_check_stages(workspace.clone(), Vec::new(), Vec::new());
        let read = |args: serde_json::Value| { let worker = &worker; async move { worker.local_tool("workspace__read_file", args).await } };

        let short = read(json!({"path": "short.txt"})).await.unwrap();
        assert_eq!(short, json!({"content": "one\ntwo\n"}), "a short file is returned whole and unchanged");

        let top = read(json!({"path": "long.txt"})).await.unwrap();
        let shown = top["end_line"].as_u64().unwrap();
        assert!(shown < 3000 && top["total_lines"] == 3000 && top["note"].as_str().unwrap().contains("start_line"), "a long file starts from its top and says how to go on: {top}");
        let expected_top: String = (1..=shown).map(|n| format!("line {n}\n")).collect();
        assert_eq!(top["content"], expected_top.as_str(), "whole lines, nothing numbered, nothing cut inside a line");
        assert!(top["content"].as_str().unwrap().len() <= super::READ_WHOLE_FILE_BYTES);

        let middle = read(json!({"path": "long.txt", "start_line": 1500, "end_line": 1502})).await.unwrap();
        assert_eq!(middle["content"], "line 1500\nline 1501\nline 1502\n", "exactly the lines asked for, as the file has them");
        assert_eq!((&middle["start_line"], &middle["end_line"], &middle["total_lines"]), (&json!(1500), &json!(1502), &json!(3000)));
        assert!(middle.get("note").is_none());

        let capped = read(json!({"path": "long.txt", "start_line": 1, "end_line": 2000})).await.unwrap();
        assert_eq!(capped["end_line"], super::READ_RANGE_MAX_LINES, "at most so many lines at once");
        assert!(capped["note"].as_str().unwrap().contains("from line 401"), "{capped}");
        let open_ended = read(json!({"path": "long.txt", "start_line": 2991})).await.unwrap();
        assert_eq!((&open_ended["end_line"], open_ended["content"].as_str().unwrap().lines().count()), (&json!(3000), 10), "from a line to the end of the file");
        let past_the_end = read(json!({"path": "long.txt", "start_line": 2990, "end_line": 9999})).await.unwrap();
        assert_eq!(past_the_end["end_line"], 3000, "an end past the file is the end of the file");
        assert!(past_the_end.get("note").is_none(), "nothing is left to ask for: {past_the_end}");

        assert!(read(json!({"path": "long.txt", "start_line": 3001})).await.is_err(), "past the end of the file");
        assert!(read(json!({"path": "long.txt", "start_line": 10, "end_line": 5})).await.is_err(), "an end before the start");
        assert!(read(json!({"path": "../outside.txt"})).await.is_err(), "the checkout is still the limit");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-HTE-005 (task 4.5): a command whose output is longer than the limit reaches the model with its beginning and its end. The end
    /// of a build or test log is where the error and the summary stand; cutting only the end of the log lost exactly that.
    #[tokio::test]
    async fn a_long_command_output_reaches_the_model_with_its_last_lines_and_a_header() {
        let workspace = unique_workspace("long-command-output");
        fs::create_dir_all(&workspace).unwrap();
        let worker = worker_with_check_stages(workspace.clone(), Vec::new(), Vec::new());
        let script = "i=0; while [ $i -lt 5000 ]; do echo \"line $i of the build log with some filler text\"; i=$((i+1)); done; echo 'thread panicked at LAST-MARKER'";

        let result = worker.local_tool("workspace__run_command", json!({"command": ["sh", "-c", script]})).await.unwrap();

        let output = result["output"].as_str().unwrap();
        assert_eq!(result["exit_code"], 0);
        assert!(output.contains("LAST-MARKER"), "the end of the output must reach the model: {}", &output[output.len().saturating_sub(200)..]);
        assert!(output.contains("line 0 of the build log"), "the beginning stays too");
        assert!(output.contains("bytes cut") && output.contains("5001 lines"), "the header says the output is cut and how long it was: {}", &output[..output.len().min(300)]);
        assert!(output.len() <= super::MAX_TOOL_OUTPUT + 512, "the cut output fits the limit with its header: {}", output.len());
        assert!(!output.contains("line 2500 of the build log"), "the middle is what goes");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-MAR-015: the coding loop has a fixed, profile-pinned compile check the model can call as
    /// `workspace__check_compilation` -- no shell, no model-chosen arguments, the same bounded cut as
    /// any command output. The live incident this closes (Run 3949c86e, round 26): the model called
    /// `bash -lc "cargo check"`, the worker refused `bash` in 0 ms, and 32 rounds passed with no
    /// compilation at all, the production-edit plan born in rounds 31-32 of 32.
    #[tokio::test]
    async fn the_pinned_compile_check_reaches_the_model_bounded_like_any_command_output() {
        let workspace = unique_workspace("compile-check-bounded");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), Vec::new());
        worker.config.allowed_commands = vec!["sh".into()];
        let script = "i=0; while [ $i -lt 5000 ]; do echo \"line $i of the build log with some filler text\"; i=$((i+1)); done; echo 'error[E0308]: COMPILE-CHECK-MARKER'";
        worker.config.compile_check_command = vec!["sh".into(), "-c".into(), script.into()];

        let result = worker.local_tool("workspace__check_compilation", json!({})).await.unwrap();

        let output = result["output"].as_str().unwrap();
        assert_eq!(result["exit_code"], 0);
        assert!(output.contains("COMPILE-CHECK-MARKER"), "the end of the compiler output must reach the model: {}", &output[output.len().saturating_sub(200)..]);
        assert!(output.contains("line 0 of the build log"), "the beginning stays too");
        assert!(output.contains("bytes cut") && output.contains("5001 lines"), "the header says the output is cut and how long it was");
        assert!(output.len() <= super::MAX_TOOL_OUTPUT + 512, "the cut output fits the existing byte limit: {}", output.len());
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-MAR-015: a refusal of the pinned command by `allowed_commands` is not a silent ok:false --
    /// the journal records the tool with the command's name and the refusal text, and the model sees
    /// the reason in its own context, so it can retry with an allowed program instead of guessing.
    #[tokio::test]
    async fn a_compile_check_refusal_is_journaled_and_shown_to_the_model() -> anyhow::Result<()> {
        let workspace = unique_workspace("compile-check-refused");
        fs::create_dir_all(&workspace).unwrap();
        let call = json!({ "tool_calls": [{ "index": 0, "id": "refused-1", "type": "function", "function": { "name": "workspace__check_compilation", "arguments": "{}" } }] }).to_string();
        let (model_url, _) = mock_model(vec![call, "done".into()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.allowed_commands = vec!["sh".into()];
        worker.config.compile_check_command = vec!["ninja".into(), "build".into()];
        let (journal, journal_entries) = super::journal::Journal::capture_for_test();
        worker.journal = journal;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"compile it"})], Vec::new());
        host.tool_loop().await?;

        let entries = journal_entries.lock().unwrap();
        let refusal = entries.iter().find(|entry| entry.body["name"] == "workspace__check_compilation")
            .expect("the refused compile check is journaled by name");
        assert_eq!(refusal.body["ok"], false, "the refusal is not a silent success: {:?}", refusal.body);
        assert!(refusal.body["error"].as_str().unwrap().contains("command ninja is not allowed by the worker profile"), "the journal names the refused command: {:?}", refusal.body);
        let seen = host.messages.iter().find(|message| message["role"] == "tool")
            .expect("the model got the tool result");
        assert!(seen["content"].as_str().unwrap().contains("command ninja is not allowed by the worker profile"), "the model context carries the reason: {seen}");
        fs::remove_dir_all(workspace).unwrap();
        Ok(())
    }

    /// REQ-MAR-015: a profile that pins no compile check refuses the tool with the reason and the two
    /// places a command can be named, instead of pretending to check anything.
    #[tokio::test]
    async fn a_profile_without_a_pinned_compile_check_says_where_one_can_be_named() {
        let workspace = unique_workspace("compile-check-unpinned");
        fs::create_dir_all(&workspace).unwrap();
        let worker = worker_with_check_stages(workspace.clone(), Vec::new(), Vec::new());

        let error = worker.local_tool("workspace__check_compilation", json!({})).await.expect_err("no pinned command refuses");

        let text = error.to_string();
        assert!(text.contains("no compile-check command"), "{text}");
        assert!(text.contains("AGENT_WORKER_COMPILE_CHECK_COMMAND"), "the controller's place for one is named: {text}");
        assert!(text.contains(".platform/agent.yaml"), "the repository's place for one is named: {text}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-MAR-015, the MAY the user chose: a stage may require a compile check every N edits, and the
    /// guarantee is platform-run -- after N successful edits without one the worker runs the pinned
    /// command itself and puts its bounded output into the model's context before the next request.
    #[tokio::test]
    async fn the_worker_runs_the_pinned_compile_check_after_n_edits_without_one() -> anyhow::Result<()> {
        let workspace = unique_workspace("compile-check-every-n");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("lib.txt"), "one\ntwo\n")?;
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status()?.success());
        }
        let edit_call = |id: &str, old: &str, new: &str| json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": { "name": "workspace__edit_file", "arguments": json!({ "path": "lib.txt", "old_string": old, "new_string": new }).to_string() } }] }).to_string();
        let (model_url, _, requests) = mock_model_recording(vec![
            edit_call("e1", "one", "uno"),
            edit_call("e2", "two", "dos"),
            "done".into(),
        ]).await;
        let (platform, _calls) = mock_platform_answering(json!({})).await;
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker.config.allowed_commands = vec!["sh".into(), "git".into()];
        worker.config.compile_check_command = vec!["sh".into(), "-c".into(), "echo COMPILE-INJECTED-MARKER; exit 1".into()];
        worker.config.process = Some(process_of(vec![agent_controller_core::ProcessStage {
            name: "edit".into(),
            kind: agent_controller_core::ProcessStageKind::Model,
            skills: vec!["edit".into()],
            tools: Vec::new(),
            variants: Default::default(),
            notes: Default::default(),
            check_every_n_edits: Some(2),
        }]));
        let (journal, journal_entries) = super::journal::Journal::capture_for_test();
        worker.journal = journal;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"edit the file"})], Vec::new());
        host.current_stage = Some("edit".into());
        host.tool_loop().await?;

        let bodies = test_lock(&requests).clone();
        let third = bodies.last().expect("three model requests: two edits and the close");
        let last_messages = third["messages"].as_array().unwrap();
        assert!(
            last_messages.iter().any(|message| message["role"] == "user"
                && message["content"].as_str().unwrap().contains("COMPILE-INJECTED-MARKER")),
            "the worker itself put the pinned compile check's output into the model's context after two edits: {third}"
        );
        let entries = journal_entries.lock().unwrap();
        let injected = entries.iter().find(|entry| entry.body["name"] == "workspace__check_compilation" && entry.body["arguments"]["initiated_by"] == "worker")
            .expect("the platform-run check is journaled as the worker's own");
        assert_eq!(injected.body["arguments"]["edits"], 2, "the journal says which edit triggered it: {:?}", injected.body);
        assert_eq!(injected.body["ok"], true, "the command ran: {:?}", injected.body);
        fs::remove_dir_all(workspace).unwrap();
        Ok(())
    }

    /// A cut at a fixed byte count lands inside a multi-byte character for some text, and slicing there panics:
    /// a file in Russian or with `€` in it would end the whole attempt.
    #[test]
    fn a_long_tool_output_is_cut_on_a_character_boundary() {
        let text = "€".repeat(30_000); // 90 000 bytes; the limit 65 536 is not a multiple of 3
        let cut = super::truncate(&text);
        assert!(cut.starts_with("€€€") && cut.contains("[truncated"), "{}", &cut[cut.len().saturating_sub(60)..]);
        assert!(cut.chars().filter(|c| *c == '€').count() * 3 <= super::MAX_TOOL_OUTPUT);
    }

    /// REQ-HTE-005: the cut from the middle keeps both ends, each on a character boundary whatever the limit, and names the size it cut from.
    #[test]
    fn a_command_output_is_cut_from_the_middle_on_character_boundaries() {
        let text = format!("{}MIDDLE{}", "€".repeat(30_000), "ж".repeat(30_000)); // 90 000 + 6 + 60 000 bytes, no limit a multiple of 2 and 3 at once
        for limit in [65_536, 65_535, 1_001] {
            let cut = super::truncate_command_output(&text, limit);
            assert!(cut.starts_with("[output cut: 150006 bytes and 1 lines in all"), "{limit}: {}", &cut[..80]);
            assert!(cut.contains("€€€") && cut.ends_with("жжж") && !cut.contains("MIDDLE"), "{limit}: both ends stay and the middle goes");
            assert!(cut.len() <= limit + 256, "{limit}: {}", cut.len());
        }
    }

    /// REQ-HTE-005: an output within the limit is the output, with no header and no mark.
    #[test]
    fn a_command_output_within_the_limit_is_returned_unchanged() {
        let text = "x".repeat(65_536);
        assert_eq!(super::truncate_command_output(&text, 65_536), text);
        assert_eq!(super::truncate_command_output("", 65_536), "");
    }

    /// The log of a live run says what each call looked at: without it a run of 20 searches and 44 reads could
    /// not be read afterwards.
    #[test]
    fn a_tool_event_says_what_the_call_looked_at() {
        let detail = |name: &str, args: serde_json::Value| super::tool_detail(name, &args);
        assert_eq!(detail("workspace__read_file", json!({"path": "a/b.rs"})).as_deref(), Some("a/b.rs"));
        assert_eq!(detail("workspace__read_file", json!({"path": "a/b.rs", "start_line": 10, "end_line": 50})).as_deref(), Some("a/b.rs:10-50"));
        assert_eq!(detail("workspace__search", json!({"pattern": "publish_explore_result"})).as_deref(), Some("publish_explore_result"));
        assert_eq!(detail("workspace__search", json!({"pattern": "x_y", "path": "crates"})).as_deref(), Some("x_y in crates"));
        assert_eq!(detail("workspace__edit_file", json!({"path": "a.rs", "old_string": "secret", "new_string": "SECRET"})).as_deref(), Some("a.rs"), "never the text of an edit");
        assert_eq!(detail("mcp__semantic_search_files", json!({"query": "where answers are published"})).as_deref(), Some("where answers are published"));
        assert_eq!(detail("mcp__transition_agent_run", json!({"status": "running"})), None);
        assert_eq!(detail("workspace__read_file", json!({})), None);
        assert_eq!(detail("workspace__search", json!({"pattern": "é".repeat(500)})).unwrap().chars().count(), 160, "a line of a log is short");
        let event = serde_json::to_value(super::HarnessEvent::ToolStarted { name: "workspace__read_file".into(), call_id: "c".into(), detail: Some("a.rs:1-9".into()) }).unwrap();
        assert_eq!(event["detail"], "a.rs:1-9");
        let bare = serde_json::to_value(super::HarnessEvent::ToolStarted { name: "x".into(), call_id: "c".into(), detail: None }).unwrap();
        assert!(bare.get("detail").is_none(), "no detail, no field");
    }

    /// A real git checkout with the files given, `.gitignore` obeyed by `git grep` as in a clone.
    fn git_checkout(label: &str, files: &[(&str, String)]) -> PathBuf {
        let workspace = unique_workspace(label);
        fs::create_dir_all(&workspace).unwrap();
        for (path, content) in files {
            let full = workspace.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, content).unwrap();
        }
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&workspace).output().unwrap().status.success(), "git {args:?}");
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "base"]);
        workspace
    }

    /// The worker was given no way to look for code it was not shown (live stand 2026-10-02: the model
    /// could not find the handler, answered `test: null` and the chain closed as `unclear_task`). The
    /// search runs on a real checkout: where the text is, not where an ignored directory repeats it, a
    /// few lines per file, a cap on the whole answer, the text as written (not a pattern), and never
    /// outside the checkout.
    #[tokio::test]
    async fn the_worker_finds_text_in_its_checkout_and_nowhere_else() {
        let many_lines = (0..10).map(|n| format!("let call{n} = publish_explore_result();\n")).collect::<String>();
        let mut files = vec![
            ("crates/gw/src/lib.rs", "pub fn other() {}\nasync fn publish_explore_result() {}\n".to_owned()),
            ("target/debug/gen.rs", "fn publish_explore_result() {}\n".to_owned()),
            (".gitignore", "target/\n".to_owned()),
            ("src/many.rs", many_lines),
            ("notes.txt", "axb\nand a.b and --version\n".to_owned()),
        ];
        let wide: Vec<(String, String)> = (0..50).map(|n| (format!("wide/f{n:02}.txt"), "needle_common\n".to_owned())).collect();
        files.extend(wide.iter().map(|(path, content)| (path.as_str(), content.clone())));
        let workspace = git_checkout("search", &files);
        // A file the model has just written is not tracked yet and is still looked in.
        fs::write(workspace.join("fresh_test.rs"), "fn fresh_untracked_marker() {}\n").unwrap();
        let worker = worker_with_check_stages(workspace.clone(), Vec::new(), Vec::new());
        let search = |pattern: &str, path: Option<&str>| {
            let args = match path { Some(path) => json!({"pattern": pattern, "path": path}), None => json!({"pattern": pattern}) };
            let worker = &worker;
            async move { worker.local_tool("workspace__search", args).await }
        };

        let found = search("publish_explore_result", None).await.unwrap();
        let hits: Vec<(&str, u64)> = found["matches"].as_array().unwrap().iter().map(|m| (m["path"].as_str().unwrap(), m["line"].as_u64().unwrap())).collect();
        assert!(hits.contains(&("crates/gw/src/lib.rs", 2)), "the definition is found with its line: {found}");
        assert!(!hits.iter().any(|(path, _)| path.starts_with("target/")), "an ignored directory is not searched: {found}");
        let in_many = hits.iter().filter(|(path, _)| *path == "src/many.rs").count();
        assert_eq!((in_many, found["found_total"].as_u64()), (super::SEARCH_LINES_PER_FILE, Some(11)), "a few lines per file, the true total reported: {found}");

        let broad = search("needle_common", None).await.unwrap();
        assert_eq!((broad["matches"].as_array().unwrap().len(), broad["found_total"].as_u64(), broad["files"].as_u64()), (super::SEARCH_MAX_MATCHES, Some(50), Some(50)), "the whole answer is capped: {broad}");

        let narrowed = search("publish_explore_result", Some("src")).await.unwrap();
        assert!(narrowed["matches"].as_array().unwrap().iter().all(|m| m["path"].as_str().unwrap().starts_with("src/")), "a path narrows the search: {narrowed}");

        assert_eq!(search("fresh_untracked_marker", None).await.unwrap()["found_total"], 1, "a new, untracked file is searched too");
        assert_eq!(search("a.b", None).await.unwrap()["found_total"], 1, "a text, not a pattern: `a.b` does not match `axb`");
        assert_eq!(search("--version", None).await.unwrap()["found_total"], 1, "a text that looks like a flag is a text");
        assert_eq!(search("no_such_text_anywhere", None).await.unwrap()["matches"].as_array().unwrap().len(), 0, "no match is an empty answer, not an error");
        assert!(search("x", None).await.is_err(), "one character is not a search");
        assert!(search("two\nlines", None).await.is_err(), "one line only");
        assert!(search("publish_explore_result", Some("../outside")).await.is_err(), "the checkout is the limit");
        assert!(search("publish_explore_result", Some("/etc")).await.is_err(), "an absolute path is refused");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The hint names only tools the run is really offered, and the stages that can use them are told.
    #[tokio::test]
    async fn the_stages_that_read_code_are_told_how_to_find_it_and_only_with_tools_they_have() {
        use agent_controller_core::{stages::run_stages, ProcessStage, ProcessStageKind::Model};
        let definition = |name: &str| json!({"type": "function", "function": {"name": name, "parameters": {}}});
        let offered_locally = super::local_tool_definitions().iter().map(|tool| tool["function"]["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert!(offered_locally.iter().any(|name| name == "workspace__search"), "the tool the hint names is one the worker offers");

        let workspace = unique_workspace("finding-hint");
        fs::create_dir_all(&workspace).unwrap();
        let (url, _hits) = mock_model(vec!["nothing more to do".to_owned(); 2]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        let mut without = CodingStages::new(&mut worker, Vec::new(), vec![definition("workspace__search")]);
        let hint = without.finding_hint();
        assert!(hint.contains("workspace__search") && !hint.contains("semantic") && !hint.contains("search_code"), "no platform search offered, none named: {hint}");
        without.tools.push(definition("mcp__semantic_search_files"));
        assert!(without.finding_hint().contains("mcp__semantic_search_files"), "offered, so named");
        without.tools.push(definition("mcp__search_code"));
        without.tools.push(definition("mcp__semantic_search_code"));
        let full = without.finding_hint();
        assert!(full.contains("mcp__search_code") && full.contains("mcp__semantic_search_code") && full.contains("translate the task into English"), "the code searches are named and the model is told to describe in English: {full}");
        drop(without);

        let stage = |name: &str, skill: &str| ProcessStage { name: name.into(), kind: Model, skills: vec![skill.into()], tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None };
        let mut host = CodingStages::new(&mut worker, Vec::new(), vec![definition("workspace__search")]);
        run_stages(&process_of(vec![stage("edit", "edit")]), &mut host).await.unwrap();
        let handed = host.messages.iter().map(|m| m["content"].to_string()).collect::<Vec<_>>().join("\n");
        assert!(handed.contains("find it before you decide anything else"), "the edit stage is told how to look for code: {handed}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A file the worker's own search returned is real and the model did not invent it, so the plan may name
    /// it even though the platform's area did not; a file nobody found is still outside the area.
    #[tokio::test]
    async fn a_plan_may_name_a_file_a_search_found_but_not_one_nobody_found() {
        use agent_controller_core::stages::run_stages;
        let workspace = git_checkout("plan-found", &[
            ("src/a.rs", "fn real() {}\n".to_owned()),
            ("src/b.rs", "fn handler_of_the_task() {}\n".to_owned()),
        ]);
        let plan = r#"[{"file":"src/b.rs","symbol":"handler_of_the_task","change":"record the run's model"}]"#;
        let (url, _hits) = mock_model(vec![plan.to_owned(), plan.to_owned(), "nothing more to do".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];

        let mut unsearched = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        let refused = run_stages(&plan_and_edit(), &mut unsearched).await.unwrap_err();
        assert!(format!("{refused:?}").contains("src/b.rs"), "a file outside the area that nobody found is refused: {refused:?}");
        drop(unsearched);

        let searched = worker.local_tool("workspace__search", json!({"pattern": "handler_of_the_task"})).await.unwrap();
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        host.remember_found_paths("workspace__search", &json!({"pattern": "handler_of_the_task"}), &searched);
        let trace = run_stages(&plan_and_edit(), &mut host).await.unwrap();
        assert_eq!(trace.ran, ["plan", "edit"], "the file the search returned is allowed in the plan");

        let mut by_description = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        by_description.remember_found_paths("mcp__semantic_search_files", &json!({}), &json!({"structuredContent": {"hits": [{"path": "src/b.rs", "distance": 0.1}]}}));
        assert_eq!(by_description.found_paths, ["src/b.rs"], "semantic search hits count the same");
        by_description.remember_found_paths("mcp__search_code", &json!({}), &json!({"structuredContent": {"hits": [{"path": "src/c.rs", "score": 3.0, "lines": []}]}}));
        by_description.remember_found_paths("mcp__semantic_search_code", &json!({}), &json!({"structuredContent": {"hits": [{"path": "src/d.rs", "start_line": 1, "end_line": 9}]}}));
        assert_eq!(by_description.found_paths, ["src/b.rs", "src/c.rs", "src/d.rs"], "so do the hits of the code searches");
        // A read observes the path itself: live run 492d8295 read crates/spec/src/change_set.rs and then had its
        // plan refused because only search results counted. Writing a read path is not invention.
        by_description.remember_found_paths("workspace__read_file", &json!({"path": "src/e.rs"}), &json!({"content": "fn e() {}"}));
        assert_eq!(by_description.found_paths, ["src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs"], "a read file is observed too");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// Live run 492d8295 read `crates/spec/src/change_set.rs` and then planned it; the plan was refused because
    /// only search results widened the area. A file the worker read is grounded: it observed the path and content.
    #[tokio::test]
    async fn a_plan_may_name_a_file_the_worker_read_but_did_not_search() {
        use agent_controller_core::stages::run_stages;
        let workspace = git_checkout("plan-read", &[
            ("src/a.rs", "fn real() {}\n".to_owned()),
            ("src/b.rs", "fn handler_of_the_task() {}\n".to_owned()),
        ]);
        let plan = r#"[{"file":"src/b.rs","symbol":"handler_of_the_task","change":"record the run's model"}]"#;
        let (url, _hits) = mock_model(vec![plan.to_owned(), "nothing more to do".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        host.remember_found_paths("workspace__read_file", &json!({"path": "src/b.rs"}), &json!({"content": "fn handler_of_the_task() {}"}));

        let trace = run_stages(&plan_and_edit(), &mut host).await.unwrap();

        assert_eq!(trace.ran, ["plan", "edit"], "a file the worker read is grounded enough to plan");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn a_verified_plan_is_handed_to_the_edit_stage() {
        use agent_controller_core::stages::run_stages;
        let workspace = unique_workspace("plan-valid");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
        let plan = r#"{"places":[{"file":"src/a.rs","symbol":"real","change":"make it return 1"}]}"#;
        let (url, hits) = mock_model(vec![plan.to_owned(), "nothing more to do".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());

        let trace = run_stages(&plan_and_edit(), &mut host).await.unwrap();

        assert_eq!(trace.ran, ["plan", "edit"]);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2, "one request for the plan, one for the edit stage");
        let handed = host.messages.iter().map(|m| m["content"].to_string()).collect::<Vec<_>>().join("\n");
        assert!(handed.contains("make it return 1") && handed.contains("src/a.rs"), "the edit stage must see the verified plan: {handed}");
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e["event"] == "plan_accepted" && e["places"] == 1), "{seen:?}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-HTE-004 (task 4.4): the plan request carries the same `tools` and `tool_choice` as the edit request that follows it. The provider keys its
    /// prefix cache on both, so a plan request sent with an empty tool list missed the cache of the whole history it repeats.
    #[tokio::test]
    async fn the_plan_request_carries_the_tools_and_tool_choice_of_the_edit_request() {
        use agent_controller_core::stages::run_stages;
        let workspace = unique_workspace("plan-same-tools");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
        let plan = r#"{"places":[{"file":"src/a.rs","symbol":"real","change":"make it return 1"}]}"#;
        let (url, _hits, requests) = mock_model_recording(vec![plan.to_owned(), "nothing more to do".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];
        let tools = vec![
            json!({"type": "function", "function": {"name": "workspace__edit_file", "parameters": {}}}),
            json!({"type": "function", "function": {"name": "workspace__read_file", "parameters": {}}}),
        ];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], tools.clone());

        run_stages(&plan_and_edit(), &mut host).await.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "one request for the plan, one for the edit stage");
        assert_eq!(requests[0]["tools"], json!(tools), "the plan request offers the tools of the run: {}", requests[0]);
        assert_eq!(requests[0]["tools"], requests[1]["tools"]);
        assert_eq!(requests[0].get("tool_choice"), requests[1].get("tool_choice"));
        let asked = requests[0]["messages"].as_array().and_then(|messages| messages.last()).map(|message| message["content"].to_string()).unwrap_or_default();
        assert!(asked.contains("Do not call any tool"), "the plan is asked for by the message, not by an empty tool list: {asked}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-HTE-004 (task 4.4): a call the model writes in the reply to the plan request is not made, and two replies without a plan end the attempt
    /// with `plan_invalid`, as when the request offered no tools.
    #[tokio::test]
    async fn a_call_written_in_the_reply_to_the_plan_request_is_not_made() {
        use agent_controller_core::stages::run_stages;
        let workspace = unique_workspace("plan-call-not-made");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/a.rs"), "fn real() {}\n").unwrap();
        let (url, hits) = mock_model(vec![read_file_call("p1", "src/a.rs"), "the edit stage must not ask for this".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.scope_paths = vec!["src/a.rs".into()];
        let tools = vec![json!({"type": "function", "function": {"name": "workspace__read_file", "parameters": {}}})];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], tools);

        let error = run_stages(&plan_and_edit(), &mut host).await.unwrap_err();

        assert!(format!("{error:?}").contains("plan_invalid"), "{error:?}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2, "the unreadable plan gets one correction request");
        assert!(host.messages.iter().all(|message| message["role"] != "tool"), "the call was made: {:?}", host.messages);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-003: after `compile_error` the edit stage gets the variant assigned to that class, after
    /// `test_failed` the one assigned to that, and on neither attempt do the tools it is offered change.
    #[tokio::test]
    async fn the_edit_stage_takes_the_variant_of_the_previous_failure_with_the_same_tools() {
        use agent_controller_core::{stages::run_stages, ProcessStage, ProcessStageKind::Model};
        let stage = ProcessStage {
            name: "edit".into(), kind: Model, skills: vec!["edit".into(), "edit-compiler".into(), "edit-tests".into()], tools: Vec::new(),
            variants: [("compile_error".to_owned(), "edit-compiler".to_owned()), ("test_failed".to_owned(), "edit-tests".to_owned())].into(),
            notes: [("edit-compiler", "COMPILER-NOTES"), ("edit-tests", "TEST-NOTES")].map(|(slug, notes)| (slug.to_owned(), notes.to_owned())).into(),
            check_every_n_edits: None,
        };
        let tools = vec![json!({"type": "function", "function": {"name": "workspace__edit_file", "parameters": {}}})];
        let mut seen = Vec::new();
        for class in ["compile_error", "test_failed", "compile_error"] {
            let workspace = unique_workspace("variant");
            fs::create_dir_all(&workspace).unwrap();
            let (url, _hits) = mock_model(vec!["nothing more to do".to_owned()]).await;
            let mut worker = worker_talking_to(workspace.clone(), &url);
            worker.previous_failure = Some(PreviousFailure { class: class.into(), run_id: "previous".into() });
            let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            worker.sink = Some(events.clone());
            let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], tools.clone());

            run_stages(&process_of(vec![stage.clone()]), &mut host).await.unwrap();

            let handed = host.messages.iter().map(|m| m["content"].to_string()).collect::<Vec<_>>().join("\n");
            let (mine, other) = if class == "compile_error" { ("COMPILER-NOTES", "TEST-NOTES") } else { ("TEST-NOTES", "COMPILER-NOTES") };
            assert!(handed.contains(mine) && !handed.contains(other), "{class}: the stage must get the variant assigned to it: {handed}");
            assert_eq!(host.tools, tools, "{class}: a variant never changes the tools the run is offered");
            let events = events.lock().unwrap().clone();
            assert!(events.iter().any(|e| e["event"] == "skill_variant" && e["failure_class"] == class), "{events:?}");
            seen.push(handed.contains("COMPILER-NOTES"));
            fs::remove_dir_all(workspace).unwrap();
        }
        assert_eq!(seen, [true, false, true], "the third attempt, after compile_error again, takes the compiler variant again: no rotation");
    }

    /// REQ-ACI-003/020, task 8.5: the variant a stage takes comes from that stage's own list of the process
    /// the profile names, along the whole path the platform uses -- catalog feed, the profile's
    /// `process_ref`, the document the Job carries, the worker's reading of it -- and not from the
    /// deployment's common skills profile, which stays in the worker's config beside it.
    #[tokio::test]
    async fn a_stage_variant_comes_from_the_stage_list_not_the_deployments_common_skill() {
        use agent_controller_core::{stages::run_stages, DispatchCatalog, ProcessDefinition, ProcessStage, ProcessStageKind::Model};
        let edit = ProcessStage {
            name: "edit".into(), kind: Model, skills: vec!["edit".into(), "edit-compiler".into()], tools: Vec::new(),
            variants: [("compile_error".to_owned(), "edit-compiler".to_owned())].into(),
            notes: [("edit-compiler".to_owned(), "STAGE-LIST-VARIANT".to_owned())].into(),
            check_every_n_edits: None,
        };
        let process = ProcessDefinition { id: "weak-model-cycle".into(), version: 4, stages: vec![edit] };
        let profile: agent_controller_core::AgentProfile = serde_json::from_value(json!({
            "id": "coding", "version": 1, "ready": true, "capabilities": [], "allowed_tools": [], "isolation": "standard",
            "image_digest": "registry.example/agent@sha256:abc", "service_account": "agent-runner", "cpu_limit": "100m",
            "memory_limit": "256Mi", "deadline_seconds": 60, "process_ref": "weak-model-cycle"
        })).unwrap();
        // The controller's feed, as it travels, and what the controller sends the Job for this profile.
        let feed = serde_json::to_string(&DispatchCatalog { processes: vec![process.clone()], ..Default::default() }).unwrap();
        let resolved = DispatchCatalog::from_json(feed.as_bytes()).unwrap().process_for(&profile).into_owned();
        let given = super::parse_process(&serde_json::to_string(&resolved).unwrap()).unwrap().expect("the document reaches the worker");
        assert_eq!(given, process);

        let workspace = unique_workspace("stage-list-variant");
        fs::create_dir_all(&workspace).unwrap();
        let (url, _hits) = mock_model(vec!["nothing more to do".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.config.process = Some(given);
        worker.config.skills = super::skills::parse_skills_profile(r#"{"max_chars": 4000, "form": "json-call", "notes": "DEPLOYMENT-COMMON-NOTES"}"#).unwrap();
        worker.previous_failure = Some(PreviousFailure { class: "compile_error".into(), run_id: "previous".into() });
        let walked = worker.process();
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());

        run_stages(&walked, &mut host).await.unwrap();

        let handed = host.messages.iter().map(|m| m["content"].to_string()).collect::<Vec<_>>().join("\n");
        assert!(handed.contains("STAGE-LIST-VARIANT"), "after compile_error the stage takes the variant its own list assigns: {handed}");
        assert!(!handed.contains("DEPLOYMENT-COMMON-NOTES"), "the deployment's common skill is not the stage's variant: {handed}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-023: the run's scope is a permission for the chain; the model is shown only the tools of the
    /// stage that is running. Two model stages naming different tools each offer their own, and a stage
    /// naming none offers all.
    #[tokio::test]
    async fn the_model_is_offered_only_the_tools_of_the_running_stage() {
        use agent_controller_core::{stages::run_stages, ProcessStage, ProcessStageKind::Model};
        let stage = |name: &str, skill: &str, tools: &[&str]| ProcessStage {
            name: name.into(), kind: Model, skills: vec![skill.into()], tools: tools.iter().map(|t| t.to_string()).collect(),
            variants: Default::default(), notes: Default::default(), check_every_n_edits: None,
        };
        let definition = |name: &str| json!({"type": "function", "function": {"name": name, "parameters": {}}});
        let tools = vec![definition("workspace__edit_file"), definition("mcp__get_file_content"), definition("mcp__find_code_references")];
        let workspace = unique_workspace("stage-tools");
        fs::create_dir_all(&workspace).unwrap();
        let (url, _hits, requests) = mock_model_recording(vec!["done".to_owned(); 4]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], tools);
        let process = process_of(vec![
            stage("edit", "edit", &["mcp__get_file_content"]),
            stage("second-edit", "edit", &["mcp__find_code_references"]),
            stage("third-edit", "edit", &[]),
            stage("star-edit", "edit", &["*"]),
        ]);

        run_stages(&process, &mut host).await.unwrap();

        let offered: Vec<Vec<String>> = requests.lock().unwrap().iter()
            .map(|body| body["tools"].as_array().map(|tools| tools.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default())
            .collect();
        assert_eq!(offered, [
            vec!["workspace__edit_file", "mcp__get_file_content"],
            vec!["workspace__edit_file", "mcp__find_code_references"],
            vec!["workspace__edit_file", "mcp__get_file_content", "mcp__find_code_references"],
            vec!["workspace__edit_file", "mcp__get_file_content", "mcp__find_code_references"],
        ], "each stage offers what it names; the worker's own tools stay; a stage naming none, or `*`, offers all");
        assert!(host.stage_tools.is_empty(), "no stage's list outlives it");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-027: every finished stage is a checkpoint boundary, and the state it carries holds the stages done, the
    /// plan as the platform accepted it (the parsed places, not the model's text) and the evidence test's name.
    #[tokio::test]
    async fn a_stage_boundary_checkpoint_carries_the_plan_the_platform_accepted_and_the_test_name() {
        use agent_controller_core::ProcessStageKind::Model;
        use agent_controller_core::stages::StageHost;
        use super::EvidenceTest;
        let workspace = cargo_fixture("process-state", FIXTURE_LIB);
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let plan = r#"[{"file":"src/lib.rs","symbol":"answer","change":"return 42"}]"#;
        let (url, _) = mock_model(vec![plan.to_owned()]).await;
        let mut worker = evidence_worker(workspace.clone(), &url);
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker.scope_paths = vec!["src/lib.rs".into()];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role": "user", "content": "task"})], Vec::new());

        agent_controller_core::stages::run_stages(&process_of(vec![stage_of("plan", Model, &["plan"])]), &mut host).await.unwrap();
        host.process_identity = json!({ "id": "t", "version": 1 });
        host.evidence = Some(EvidenceTest { package: "fixture".into(), name: "answer_is_forty_two".into() });
        host.test_written = true;
        host.stage_finished(&stage_of("write_test", Model, &["write_test"])).await.unwrap();

        let checkpoints: Vec<Value> = test_lock(&calls).iter().filter(|call| call["name"] == "mcp__create_checkpoint" || call["name"] == "create_checkpoint").cloned().collect();
        assert_eq!(checkpoints.len(), 3, "one pre-request budget checkpoint plus one per finished stage");
        let before_request = &checkpoints[0]["arguments"]["manifest"]["process_state"];
        assert_eq!(before_request["stage_rounds_used"]["plan"], 1);
        let state = &checkpoints[2]["arguments"]["manifest"]["process_state"];
        assert_eq!(state["schema"], 2);
        assert_eq!(state["process"], json!({ "id": "t", "version": 1 }));
        assert_eq!(state["completed_stages"], json!(["plan", "write_test"]));
        assert_eq!(state["stage_outputs"]["plan"]["accepted_plan"][0]["symbol"], "answer", "{state}");
        assert_eq!(state["stage_outputs"]["write_test"], json!({ "evidence": { "package": "fixture", "name": "answer_is_forty_two" }, "test_written": true }));
        assert!(state["stage_outputs"].get("prove_red").is_none(), "a stage that did not finish leaves no output");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn a_coding_checkpoint_persists_structured_state_and_file_hashes_for_restart() {
        let workspace = cargo_fixture("structured-process-state", FIXTURE_LIB);
        fs::write(workspace.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
        let expected_blob = StdCommand::new("git").args(["hash-object", "src/lib.rs"]).current_dir(&workspace).output().unwrap();
        assert!(expected_blob.status.success());
        let expected_blob = String::from_utf8(expected_blob.stdout).unwrap().trim().to_owned();
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let mut worker = evidence_worker(workspace.clone(), "http://127.0.0.1:1");
        worker.config.platform_url = platform;
        worker.config.allowed_commands.push("git".into());
        worker.config.task_prompt = "Implement answer and preserve its evidence".into();
        worker.scope_paths = vec!["src/lib.rs".into()];
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let (journal, journal_entries) = super::journal::Journal::capture_for_test();
        worker.journal = journal;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        host.process_identity = json!({ "id": "coding", "version": 1 });
        host.accepted_plan = Some(json!([{ "file": "src/lib.rs", "symbol": "answer", "change": "return 42" }]));
        host.completed_stages = vec!["plan".into()];
        host.current_stage = Some("edit".into());

        host.checkpoint("resume the edit stage").await.unwrap();
        host.worker.journal.finish().await;
        let summary = journal_entries.lock().unwrap().iter().find(|entry| entry.body["note"] == "checkpoint_summary").cloned().unwrap();
        assert_eq!(summary.body["summary"]["is_evidence"], false, "a summary is never verification evidence");

        let checkpoint = {
            let captured = test_lock(&calls);
            captured.iter().find(|call| call["name"] == "mcp__create_checkpoint" || call["name"] == "create_checkpoint").unwrap().clone()
        };
        let state = &checkpoint["arguments"]["manifest"]["process_state"];
        assert_eq!(state["goal"], "Implement answer and preserve its evidence");
        assert_eq!(state["constraints"], json!(["src/lib.rs"]));
        assert_eq!(state["decisions"][0]["kind"], "accepted_plan");
        assert_eq!(state["current_plan"][0]["symbol"], "answer");
        assert_eq!(state["files"][0]["path"], "src/lib.rs");
        assert_eq!(state["files"][0]["git_blob_sha"], expected_blob);
        assert_eq!(state["checks"], json!([]));
        assert_eq!(state["open_errors"], json!([]));
        assert_eq!(state["pending_actions"], json!([]));
        assert_eq!(state["next"], "resume the edit stage");
        assert_eq!(state["source_hashes"]["repository_base_sha"], checkpoint["arguments"]["manifest"]["repository"]["source_sha"]);
        let state = state.clone();
        let artifacts = checkpoint["arguments"]["artifacts"].clone();
        let source_sha = checkpoint["arguments"]["manifest"]["repository"]["source_sha"].clone();
        drop(host);

        fs::write(workspace.join("src/lib.rs"), FIXTURE_LIB).unwrap();
        let best = json!({
            "checkpoint": {
                "id": "structured-resume", "run_id": "prior-run",
                "manifest": { "repository": { "source_sha": source_sha }, "process_state": state },
                "artifacts": artifacts,
            },
            "rank": 0, "continuation": true,
        });
        let (platform, _) = mock_platform_answering_best(json!({}), best).await;
        let mut resumed_worker = evidence_worker(workspace.clone(), "http://127.0.0.1:1");
        resumed_worker.config.platform_url = platform;
        resumed_worker.config.task_prompt = "Implement answer and preserve its evidence".into();
        resumed_worker.config.allowed_commands.push("git".into());
        resumed_worker.mcp = super::McpBridge::new(&resumed_worker.config).unwrap();
        resumed_worker.restore_best_checkpoint().await.unwrap();
        assert_eq!(fs::read(workspace.join("src/lib.rs")).unwrap(), b"pub fn answer() -> u32 { 42 }\n");
        let restored_state = resumed_worker.resume_state.take().unwrap();
        let mut resumed = CodingStages::new(&mut resumed_worker, Vec::new(), Vec::new());
        resumed.process_identity = json!({ "id": "coding", "version": 1 });
        resumed.resume_from(&restored_state);
        assert_eq!(resumed.accepted_plan.as_ref().unwrap()[0]["symbol"], "answer");
        assert!(resumed.resumed_context().unwrap().contains("answer"));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A continuation clones its restored branch with `--depth 1`; the commit
    /// the branch was restored from is not in that clone, so the artifact diff
    /// failed with "bad object". The worker deepens the history by that commit.
    #[tokio::test]
    async fn a_shallow_continuation_fetches_the_base_it_was_restored_from() {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../evidence/fixtures")
            .join(format!("basefetch-src-{unique}"));
        fs::create_dir_all(source.join("src")).unwrap();
        fs::write(source.join("src/lib.rs"), "pub fn base() -> bool { false }\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&source).status().unwrap().success(), "git {args:?}");
        }
        let base = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&source).output().unwrap().stdout).unwrap().trim().to_owned();
        fs::write(source.join("src/lib.rs"), "pub fn base() -> bool { true }\n").unwrap();
        for args in [&["add", "-A"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "restored"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&source).status().unwrap().success(), "git {args:?}");
        }
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../evidence/fixtures")
            .join(format!("basefetch-{unique}"));
        assert!(StdCommand::new("git")
            .args(["clone", "-q", "--depth", "1", "--branch", "master", &format!("file://{}", source.display()), workspace.to_str().unwrap()])
            .status().unwrap().success());
        let present = || StdCommand::new("git").args(["cat-file", "-e", &format!("{base}^{{commit}}")]).current_dir(&workspace).status().unwrap().success();
        assert!(!present(), "the shallow clone must not have the restored base");
        let mut worker = evidence_worker(workspace.clone(), "http://127.0.0.1:1");
        worker.config.base_ref = "master".into();
        worker.ensure_restored_base(&base).await.unwrap();
        assert!(present(), "the base is fetched before publishing");
        fs::remove_dir_all(workspace).unwrap();
        fs::remove_dir_all(source).unwrap();
    }

    #[tokio::test]
    async fn review_fix_worker_publishes_the_patch_to_the_bound_merge_request() {
        let workspace = git_checkout("review-fix", &[("src/lib.rs", "pub const VALUE: u8 = 1;\n".into())]);
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let mut worker = evidence_worker(workspace.clone(), "http://127.0.0.1:1");
        worker.config.platform_url = platform;
        worker.config.review_fix = Some(super::ReviewFixCheckout {
            merge_request_id: "existing-review-mr".into(),
            source_branch: "feature".into(),
            head_sha: worker.head_sha().await.unwrap(),
            evidence_execution_id: None,
            evidence_commands: Vec::new(),
        });
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        fs::write(workspace.join("src/lib.rs"), "pub const VALUE: u8 = 2;\n").unwrap();
        let commit = worker.commit_workspace().await.unwrap();

        let (branch, mr, sha) = worker.publish_artifact(&commit).await.unwrap();
        assert_eq!((branch.as_str(), mr.as_str(), sha.as_str()), ("feature", "existing-review-mr", "deadbeef"));
        let calls = calls.lock().unwrap();
        let names: Vec<_> = calls.iter().filter_map(|call| call["name"].as_str()).collect();
        assert_eq!(names, ["apply_review_fix"]);
        assert_eq!(calls[0]["arguments"]["merge_request_id"], "existing-review-mr");
        assert_eq!(calls[0]["arguments"]["files"][0]["path"], "src/lib.rs");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The continuation publishes the change the platform restored, not a new
    /// commit: the tree is clean, so `commit_workspace` would fail and the
    /// no-op guard would drop the artifact. The proposal targets the original
    /// base, never the continuation branch it cloned from.
    #[tokio::test]
    async fn a_restored_continuation_publishes_the_committed_change_on_the_original_base() {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../evidence/fixtures")
            .join(format!("coding-publish-{unique}"));
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/lib.rs"), "pub fn base() -> bool { false }\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
        let base = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap().stdout).unwrap().trim().to_owned();
        fs::write(workspace.join("src/lib.rs"), "pub fn base() -> bool { true }\n").unwrap();
        fs::write(workspace.join("src/extra.rs"), "pub fn extra() -> bool { true }\n").unwrap();
        for args in [&["add", "-A"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "restored"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
        let restored = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap().stdout).unwrap().trim().to_owned();
        let (platform, calls) = mock_platform_answering(json!({})).await;
        let mut worker = evidence_worker(workspace.clone(), "http://127.0.0.1:1");
        worker.config.platform_url = platform;
        worker.config.base_ref = "agent/continuation/run-1".into();
        worker.config.publish_base_ref = "master".into();
        worker.restored_base = Some(base);
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();

        let (branch, mr, commit) = worker.publish_artifact(&restored).await.unwrap();
        assert_eq!((branch.as_str(), mr.as_str(), commit.as_str()), ("agent/managed/test", "mr-1", "deadbeef"));
        let head = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap().stdout).unwrap().trim().to_owned();
        assert_eq!(head, restored, "the restored commit is published, not replaced by a new one");
        let calls = calls.lock().unwrap().clone();
        let propose = calls.iter().find(|call| call["name"] == "propose_file_change").expect("a proposal is published");
        assert_eq!(propose["arguments"]["base_ref"], "master", "the artifact targets the original base, not the continuation branch");
        assert_eq!(propose["arguments"]["files"], json!([
            { "path": "src/extra.rs", "content": "pub fn extra() -> bool { true }\n", "mode": "regular" },
            { "path": "src/lib.rs", "content": "pub fn base() -> bool { true }\n", "mode": "regular" },
        ]), "the whole artifact since the base, not only the last commit");
        let mr = calls.iter().find(|call| call["name"] == "open_merge_request").expect("a merge request is opened");
        assert_eq!(mr["arguments"]["target_branch"], "master");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A checkpoint-resumed run's workspace is already the restored tree: its
    /// HEAD is the restored commit, not the checkpoint's source_sha. Applying
    /// the artifacts again would overwrite the restored work, and skipping the
    /// stage state made the worker rerun `write_test`/`prove_red` on a tree
    /// that already contains the change, failing with `test_not_red`.
    #[tokio::test]
    async fn a_platform_restored_continuation_resumes_stages_without_reapplying_artifacts() {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../evidence/fixtures")
            .join(format!("coding-restored-{unique}"));
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/lib.rs"), "pub fn restored() -> bool { false }\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "restored"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
        let base = String::from_utf8(StdCommand::new("git").args(["rev-parse", "HEAD"]).current_dir(&workspace).output().unwrap().stdout).unwrap().trim().to_owned();
        fs::write(workspace.join("src/lib.rs"), "pub fn restored() -> bool { true }\n").unwrap();
        for args in [&["add", "-A"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "restored workspace"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
        let best = json!({
            "checkpoint": {
                "id": "restored", "run_id": "parent-run",
                "manifest": {
                    "repository": { "source_sha": base },
                    "process_state": {
                        "schema": 2,
                        "process": { "id": "coding", "version": 1 },
                        "source_hashes": { "stage_skillsets": [] },
                        "completed_stages": ["locate", "write_test", "prove_red", "plan", "edit", "verify", "classify"],
                        "stage_outputs": { "prove_red": { "red_seen": true } },
                        "next": "stage classify finished",
                    },
                },
                "artifacts": [{
                    "path": "src/lib.rs", "is_deleted": false,
                    "content_base64": base64::engine::general_purpose::STANDARD.encode("pub fn restored() -> bool { false }\n"),
                }],
            },
            "rank": 2, "continuation": true, "workspace_restored": true,
        });
        let (platform, _) = mock_platform_answering_best(json!({}), best).await;
        let mut worker = evidence_worker(workspace.clone(), "http://127.0.0.1:1");
        worker.config.platform_url = platform;
        worker.config.allowed_commands.push("git".into());
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker.restore_best_checkpoint().await.unwrap();
        assert_eq!(fs::read(workspace.join("src/lib.rs")).unwrap(), b"pub fn restored() -> bool { true }\n", "artifacts are not applied over a workspace the platform already restored");
        assert!(worker.checkpoint_continuation);
        let state = worker.resume_state.take().unwrap();
        let mut stages = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        stages.process_identity = json!({ "id": "coding", "version": 1 });
        stages.resume_from(&state);
        assert!(stages.red_seen, "the earlier attempt's red is part of the resumed state");
        assert!(stages.skips("prove_red") && stages.skips("edit"), "finished stages are not replayed");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn coding_budget_refusal_checkpoints_workspace_and_the_last_completed_stage() {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../evidence/fixtures")
            .join(format!("coding-budget-{unique}"));
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/lib.rs"), "pub fn changed() -> bool { false }\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]] {
            assert!(StdCommand::new("git").args(args).current_dir(&workspace).status().unwrap().success(), "git {args:?}");
        }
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
        let (platform, _) = mock_platform_answering_best_with_budget(json!({}), best, false, None).await;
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
        let error = host.checkpoint("must refuse before model request").await.unwrap_err();
        assert!(error.downcast_ref::<super::MandatoryCheckpointStateTooLarge>().is_some(), "mandatory state gets a typed refusal: {error:#}");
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

    #[test]
    fn a_continuation_rejects_changed_pins_and_preserves_an_unresolved_action() {
        let mut worker = evidence_worker(PathBuf::from(env!("CARGO_MANIFEST_DIR")), "http://127.0.0.1:1");
        worker.config.stage_skillsets = vec![super::skills::StageSkillsetPin {
            skillset: "edit".into(), version: 2, content: json!({ "prompt": "new pin" }),
        }];
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let hash_pin = |content: Value| super::git_blob_sha(&serde_json::to_vec(&content).unwrap(), std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut changed_pin = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        changed_pin.process_identity = json!({ "id": "coding", "version": 1 });
        changed_pin.resume_from(&json!({
            "schema": 2, "process": { "id": "coding", "version": 1 },
            "source_hashes": { "stage_skillsets": [{ "skillset": "edit", "version": 1, "content_sha": hash_pin(json!({ "prompt": "old pin" })) }] },
            "completed_stages": ["plan"], "stage_outputs": {},
        }));
        assert!(changed_pin.resumed_stages.is_empty(), "a changed pin must not reuse prior state");
        assert!(events.lock().unwrap().iter().any(|event| event["event"] == "process_state_ignored"));
        drop(changed_pin);

        let mut resumed = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        resumed.process_identity = json!({ "id": "coding", "version": 1 });
        resumed.resume_from(&json!({
            "schema": 2, "process": { "id": "coding", "version": 1 }, "source_hashes": { "stage_skillsets": [{ "skillset": "edit", "version": 2, "content_sha": hash_pin(json!({ "prompt": "new pin" })) }] },
            "completed_stages": [], "stage_outputs": {}, "pending_actions": [{ "tool": "mcp__request_clarification", "call_id": "c-1", "outcome": "pending" }],
            "open_errors": [{ "tool": "workspace__edit_file", "error": "stale source" }],
        }));
        let context = resumed.resumed_context().unwrap();
        assert!(context.contains("Do not repeat it automatically"), "unknown side effects are not retried: {context}");
        assert!(context.contains("stale source"), "open errors survive restart: {context}");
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
        assert_eq!(worker.run_check(&[], false).await.unwrap().0, 1);
        assert_eq!(worker.check_rank.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A later attempt that breaks the build does not lower what the workspace reached.
        worker.config.proof_stages = vec![bad(), ok()];
        assert_eq!(worker.run_check(&[], false).await.unwrap().0, 1);
        assert_eq!(worker.check_rank.load(std::sync::atomic::Ordering::SeqCst), 1, "a worse check never lowers the rung");
        worker.config.proof_stages = vec![ok(), ok()];
        assert_eq!(worker.run_check(&[], false).await.unwrap().0, 0);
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
            ProcessStage { name: "second-look".into(), kind: Model, skills: vec!["review".into()], tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None },
            ProcessStage { name: "verify".into(), kind: Platform, skills: Vec::new(), tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None },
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
        assert_eq!(super::declared_check_verdict(0, "TASK_RESULT id=status-messages status=success exit_code=0", true), EvidenceVerdict::Green(TestTally { passed: 1, failed: 0 }));
        assert_eq!(super::declared_check_verdict(1, "TASK_RESULT id=status-messages status=failure exit_code=1", true), EvidenceVerdict::Red(TestTally { passed: 0, failed: 1 }));
        assert_eq!(super::declared_check_verdict(0, "all good, trust me", false), EvidenceVerdict::Unproven);
    }

    #[tokio::test]
    async fn a_server_declared_shell_check_uses_its_exit_status_after_the_edit() {
        use agent_controller_core::evidence::{EvidenceVerdict, TestTally};
        let workspace = unique_workspace("review-fix-declared-check");
        fs::create_dir_all(&workspace).unwrap();
        let worker = worker_with_check_stages(workspace.clone(), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        let command = vec!["sh".into(), "-c".into(), "exit 0".into()];
        let (exit_code, _, verdict) = worker.run_check(&[vec![command]], true).await.unwrap();
        assert_eq!(exit_code, 0);
        assert_eq!(verdict, None);

        let failing = vec!["sh".into(), "-c".into(), "exit 1".into()];
        let (exit_code, _, verdict) = worker.run_check(&[vec![failing]], true).await.unwrap();
        assert_eq!(exit_code, 1);
        assert_eq!(verdict, Some(EvidenceVerdict::Red(TestTally { passed: 0, failed: 1 })));
        fs::remove_dir_all(workspace).unwrap();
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
        mock_platform_answering_best_with_budget(declared, best, false, None).await
    }

    async fn mock_platform_budget_refusal(best: serde_json::Value) -> (String, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        mock_platform_answering_best_with_budget(json!({}), best, true, None).await
    }

    async fn mock_platform_answering_best_with_budget(declared: serde_json::Value, best: serde_json::Value, refuse_budget: bool, probe_deadline: Option<u64>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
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
                        let mut reply = json!({ "request_id": "request", "request_key": admission.get("request_key"), "send_to_model": true, "request_state": "reserved", "reserved_tokens": 100, "max_output_tokens": 64 });
                        if let Some(seconds) = probe_deadline { reply["probe_deadline_seconds"] = json!(seconds); }
                        ("200 OK", reply.to_string())
                    };
                    let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", reply.len(), reply);
                    let _ = socket.write_all(response.as_bytes()).await;
                    continue;
                }
                let request = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
                let content = match request["params"]["name"].as_str() {
                    Some("prove_task_evidence") => declared.clone(),
                    Some("get_best_checkpoint") => best.clone(),
                    Some("propose_file_change") => json!({ "branch": "agent/managed/test", "commit": "deadbeef" }),
                    Some("apply_review_fix") => json!({ "branch": "feature", "commit": "deadbeef" }),
                    Some("open_merge_request") => json!({ "id": "mr-1" }),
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

    /// scenario-evidence-contract 2.2 (REQ-SEC-003): the platform's decision of the proof command, as the context pack carries it.
    fn listed_evidence_command() -> super::evidence_tests::EvidenceCommand {
        use super::evidence_tests::{EvidenceCommand, EvidenceFilter};
        let argv = |parts: &[&str]| parts.iter().map(|part| (*part).to_owned()).collect::<Vec<_>>();
        EvidenceCommand {
            task_id: "fixture".into(),
            command: argv(&["cargo", "test", "-q"]),
            list: argv(&["cargo", "test", "-q", "--", "--list"]),
            filter: Some(EvidenceFilter { argv: argv(&["cargo", "test", "-q", "--", "--exact", "{test}"]), identifier: true }),
        }
    }

    /// REQ-SEC-003: the model names the new test wrongly (`a b`), and writes `tests::answer_is_forty_two`. The platform finds the test by
    /// the difference of the two lists of a real `cargo test -- --list`, and `prove_red` runs it by its real name and sees it red. The package
    /// already has a test (`answer_is_positive`), which the difference must not count as new.
    #[tokio::test]
    async fn the_test_the_stage_added_is_found_by_the_lists_whatever_name_the_model_gave() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        // Put the new test after the command log's byte limit in Cargo's sorted list.
        let prefix = "a".repeat(512);
        let mut preceding_tests = String::new();
        for index in 0..160 {
            preceding_tests.push_str(&format!("    #[test]\n    fn {prefix}_{index:03}() {{}}\n"));
        }
        let fixture = FIXTURE_LIB.replace("    // evidence tests go here", &(preceding_tests + "    // evidence tests go here"));
        let workspace = cargo_fixture("listed-red", &fixture);
        let (url, _) = mock_model(vec![
            edit_call("t1", "    // evidence tests go here", EVIDENCE_TEST),
            r#"{"test": {"package": "fixture", "name": "a b"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.evidence_commands = vec![listed_evidence_command()];
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert_eq!(host.evidence_tests.iter().map(|test| test.name.as_str()).collect::<Vec<_>>(), ["tests::answer_is_forty_two"], "only the added test, not the old one");
        assert!(host.red_seen, "prove_red ran the added test by its real name and saw it fail");
        let seen = events.lock().unwrap().clone();
        let found = seen.iter().find(|event| event["event"] == "evidence_tests_found").expect("the platform reports what it found");
        assert!(found["hint_new"].is_null(), "a name that is not a test name is no hint: {found}");
        assert!(seen.iter().any(|event| event["event"] == "evidence_red" && event["command"].to_string().contains("tests::answer_is_forty_two")), "{seen:?}");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn a_test_that_does_not_compile_is_repaired_twice_before_proving_red() {
        for listed in [true, false] {
            assert_two_test_compile_repairs_then_red_and_green(listed).await;
        }
    }

    async fn assert_two_test_compile_repairs_then_red_and_green(listed: bool) {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("repair-test-compile", FIXTURE_LIB);
        let broken = EVIDENCE_TEST.replace("42", "missing_first");
        let still_broken = EVIDENCE_TEST.replace("42", "missing_second");
        let named = r#"{"test":{"package":"fixture","name":"tests::answer_is_forty_two"}}"#;
        let (url, _) = mock_model(vec![
            edit_call("t1", "    // evidence tests go here", &broken),
            named.to_owned(),
            edit_call("t2", &broken, &still_broken),
            named.to_owned(),
            edit_call("t3", &still_broken, EVIDENCE_TEST),
            named.to_owned(),
            edit_call("t4", "    41", "    42"),
            "The product behavior now matches the test.".to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        if listed {
            worker.evidence_commands = vec![listed_evidence_command()];
        }
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert!(host.red_seen);
        assert!(!host.changed, "compiling repairs belong to the test stage");
        let messages = host.messages.iter().filter_map(|message| message["content"].as_str()).collect::<Vec<_>>();
        assert!(messages.iter().any(|message| message.contains("cannot find value") && message.contains("missing_first")));
        assert!(messages.iter().any(|message| message.contains("cannot find value") && message.contains("missing_second")));
        let verify = process_of(vec![stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]);
        run_stages(&verify, &mut host).await.unwrap();
        assert!(host.verified);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-SEC-003: an existing test named by the model is not a new test.
    #[tokio::test]
    async fn a_stage_that_adds_no_test_ends_with_no_new_test_even_when_the_model_names_an_old_one() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::Model};
        let workspace = cargo_fixture("listed-none", FIXTURE_LIB);
        let (url, _) = mock_model(vec![r#"{"test": {"package": "fixture", "name": "answer_is_positive"}}"#.to_owned()]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.evidence_commands = vec![listed_evidence_command()];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!((failure.class, failure.data["reason"].as_str()), ("test_not_red", Some("no_new_test")), "{}", failure.data);
        assert!(host.evidence_tests.is_empty() && !host.red_seen);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-SEC-003: `prove_red` runs the command once per added test; one test that already passes ends the attempt, and names that test.
    #[tokio::test]
    async fn every_added_test_must_be_red_and_the_green_one_is_named() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("listed-one-green", FIXTURE_LIB);
        let two_tests = format!("{EVIDENCE_TEST}\n    #[test]\n    fn answer_is_not_zero() {{\n        assert_ne!(answer(), 0);\n    }}");
        let (url, _) = mock_model(vec![edit_call("t1", "    // evidence tests go here", &two_tests), r#"{"test": {"package": "fixture", "name": "answer_is_forty_two"}}"#.to_owned()]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.evidence_commands = vec![listed_evidence_command()];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!((failure.class, failure.data["name"].as_str(), failure.data["verdict"].as_str()), ("test_not_red", Some("tests::answer_is_not_zero"), Some("green")), "{}", failure.data);
        assert_eq!(host.evidence_tests.len(), 2, "both added tests were found");
        assert!(!host.red_seen);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The pack's record of the platform's decision about the proof command, as `evidence_command_record` writes it (REQ-ACI-039).
    fn pack_with_decision(state: &str, commands: serde_json::Value, uncovered: &[&str]) -> serde_json::Value {
        json!({ "manifest": { "authoritative": { "evidence_command": { "source_sha": "a".repeat(40), "state": state, "commands": commands, "uncovered_paths": uncovered, "error": null } } } })
    }

    /// REQ-SEC-004: an attempt the platform cannot prove ends before the first model call. The model here fails the test on any request.
    async fn precheck_failure(pack: serde_json::Value, process: agent_controller_core::ProcessDefinition, allowed: &[&str]) -> (anyhow::Error, usize) {
        use agent_controller_core::stages::run_stages;
        let workspace = cargo_fixture("precheck", FIXTURE_LIB);
        let (url, hits) = mock_model(vec!["the model must not be asked".to_owned()]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.allowed_commands = allowed.iter().map(|program| (*program).to_owned()).collect();
        worker.config.process = Some(process.clone());
        worker.evidence_decision = super::evidence_tests::decision_from_pack(&pack);
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"change web/src/x.tsx"})], Vec::new());
        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };
        fs::remove_dir_all(workspace).unwrap();
        (error, hits.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// REQ-SEC-004 / REQ-ACI-039: the scope `web/src/x.tsx` is covered by no command; the attempt ends `evidence_invalid` with the
    /// paths, asks a person, and the model is never asked. The trap: the check after `write_test` lets the model spend the attempt.
    #[tokio::test]
    async fn a_path_no_command_covers_stops_the_attempt_before_the_model() {
        let (error, hits) = precheck_failure(pack_with_decision("uncovered", json!([]), &["web/src/x.tsx"]), full_process(), &["cargo", "git"]).await;
        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!((failure.class, failure.data["reason"].as_str(), failure.data["paths"].clone()), ("evidence_invalid", Some("no_evidence_command_for_path"), json!(["web/src/x.tsx"])), "{}", failure.data);
        let (status, summary, outcome) = terminal_failure_report(&error, "run", None).unwrap();
        assert_eq!((status, outcome), ("failed", "needs_clarification"));
        assert!(summary.contains("web/src/x.tsx") && summary.contains(".platform/tasks.yaml"), "{summary}");
        assert_eq!(hits, 0, "not one request to the model");
    }

    /// REQ-SEC-004: the command is `npx vitest`, the worker may run `cargo` and `git` only.
    #[tokio::test]
    async fn a_command_whose_program_the_worker_may_not_run_stops_the_attempt_before_the_model() {
        let commands = json!([{ "task_id": "web", "command": ["npx", "vitest", "run"], "paths": ["web/**"], "list": [], "covers": ["web/src/x.tsx"], "filter": null }]);
        let (error, hits) = precheck_failure(pack_with_decision("resolved", commands, &[]), full_process(), &["cargo", "git"]).await;
        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!((failure.class, failure.data["reason"].as_str(), failure.data["program"].as_str()), ("evidence_invalid", Some("program_not_allowed"), Some("npx")), "{}", failure.data);
        assert_eq!(terminal_failure_report(&error, "run", None).map(|(_, _, outcome)| outcome), Some("needs_clarification"));
        assert_eq!(hits, 0);
    }

    /// REQ-SEC-004: a stage names a tool the attempt's grant does not offer.
    #[tokio::test]
    async fn a_stage_tool_the_attempt_does_not_have_stops_the_attempt_before_the_model() {
        use agent_controller_core::ProcessStageKind::{Model, Platform};
        let mut write_test = stage_of("write_test", Model, &["write_test"]);
        write_test.tools = vec!["mcp__search_code".to_owned()];
        let process = process_of(vec![write_test, stage_of("prove_red", Platform, &[])]);
        let (error, hits) = precheck_failure(pack_with_decision("no_scope", json!([]), &[]), process, &["cargo", "git"]).await;
        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!((failure.class, failure.data["reason"].as_str(), failure.data["tool"].as_str()), ("evidence_invalid", Some("missing_stage_tool"), Some("mcp__search_code")), "{}", failure.data);
        assert_eq!(hits, 0);
    }

    /// REQ-SEC-004: a task that declares its own check (path B) is proven by the platform's run of it, so a scope no command of the
    /// registry covers does not stop it; and a legitimate attempt (a covered scope, an allowed program) goes on to its stages.
    #[tokio::test]
    async fn a_declared_check_waives_the_path_command_and_a_covered_scope_goes_on() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let process = || process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);
        let workspace = cargo_fixture("precheck-b", FIXTURE_LIB);
        let (url, hits) = mock_model(vec!["the model must not be asked".to_owned()]).await;
        let mut worker = evidence_worker(workspace.clone(), &url);
        worker.config.platform_url = mock_platform_answering(declared("red")).await.0;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker.evidence_decision = super::evidence_tests::decision_from_pack(&pack_with_decision("uncovered", json!([]), &["web/src/x.tsx"]));
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        run_stages(&process(), &mut host).await.expect("a declared check is proven by the platform");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        fs::remove_dir_all(workspace).unwrap();

        let commands = json!([{ "task_id": "controller", "command": ["cargo", "test"], "paths": ["src/**"], "list": ["cargo", "test", "--", "--list"], "covers": ["src/lib.rs"], "filter": null }]);
        let workspace = cargo_fixture("precheck-ok", FIXTURE_LIB);
        let (url, _) = mock_model(vec![r#"{"test": {"package": "fixture", "name": "answer_is_positive"}}"#.to_owned()]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.evidence_decision = super::evidence_tests::decision_from_pack(&pack_with_decision("resolved", commands, &[]));
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        // The model answered, so the checks let the attempt reach `write_test`; what it does next is not this test's concern.
        let _ = run_stages(&process(), &mut host).await;
        assert!(host.prechecked, "the checks ran and let the attempt reach the model");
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

    #[tokio::test]
    async fn a_server_bound_review_check_replaces_the_worker_authored_red_test() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("review-fix-server-evidence", FIXTURE_LIB);
        let (url, hits) = mock_model(Vec::new()).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.review_fix = Some(super::ReviewFixCheckout {
            merge_request_id: "mr".into(),
            source_branch: "feature".into(),
            head_sha: "head".into(),
            evidence_execution_id: Some("execution".into()),
            evidence_commands: vec![vec!["sh".into(), "-c".into(), "test -f src/lib.rs".into()]],
        });
        let mut host = CodingStages::new(&mut worker, Vec::new(), Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let trace = run_stages(&process, &mut host).await.unwrap();

        assert_eq!(trace.ran, ["write_test", "prove_red"]);
        assert!(host.red_seen);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "server proof means the worker must not invent a test");
        assert!(host.messages.iter().any(|message| message["content"].as_str().is_some_and(|text| text.contains("execution"))));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A write_test stage that explores until its rounds are gone must not look like a model that named nothing: the class is
    /// `stuck`, with the budget spent, so the retry chain learns the real reason (defect dd7e7449).
    #[tokio::test]
    async fn a_write_test_stage_that_spends_every_round_exploring_ends_stuck_not_test_not_red() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("explores-forever", FIXTURE_LIB);
        let (url, _) = mock_model((1..=4).map(read_slice).collect()).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.max_model_rounds = 4;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]), stage_of("edit", Model, &["edit"])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!(failure.class, "stuck", "{}", failure.data);
        assert_eq!(failure.data["budget"], "rounds", "{}", failure.data);
        assert_eq!(failure.data["stage"], "write_test", "{}", failure.data);
        assert_eq!(failure.data["limit"], 4, "{}", failure.data);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The last round of the budget is kept for the answer: after the exploring rounds the model is told, in so many words, to reply
    /// with the JSON only, and the test it names then is used (defect dd7e7449).
    #[tokio::test]
    async fn drafting_cannot_spend_the_rounds_needed_to_compile_and_repair() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("reserve-compile-feedback", FIXTURE_LIB);
        let broken = EVIDENCE_TEST.replace("42", "missing_expected");
        let named = r#"{"test":{"package":"fixture","name":"tests::answer_is_forty_two"}}"#;
        // The model would keep exploring past the initial drafting phase. The
        // naming turn uses only its text; it does not execute the extra read.
        let mut naming = serde_json::from_str::<Value>(&read_slice(11)).unwrap();
        naming["content"] = json!(named);
        let mut replies: Vec<_> = (1..=10).map(read_slice).collect();
        replies.extend([
            edit_call("t1", "    // evidence tests go here", &broken),
            naming.to_string(),
            edit_call("t2", &broken, EVIDENCE_TEST),
            named.to_owned(),
            edit_call("t3", "    41", "    42"),
            "Done.".to_owned(),
        ]);
        let (url, _, bodies) = mock_model_recording(replies).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.max_model_rounds = 16;
        worker.evidence_commands = vec![listed_evidence_command()];
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[]),
            stage_of("edit", Model, &["edit"]), stage_of("verify", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert!(host.red_seen && host.verified);
        let requests = bodies.lock().unwrap();
        let repair = requests[12]["messages"].to_string();
        assert!(repair.contains("cannot find value") && repair.contains("missing_expected"), "{repair}");
        assert_eq!(requests.len(), 16, "the shared run budget is still enforced");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[tokio::test]
    async fn the_last_round_of_a_write_test_stage_is_kept_for_naming_the_test() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("naming-turn", FIXTURE_LIB);
        let (url, _, bodies) = mock_model_recording(vec![
            read_slice(1),
            read_slice(2),
            edit_call("t1", "    // evidence tests go here", EVIDENCE_TEST),
            r#"{"test": {"package": "fixture", "name": "answer_is_forty_two"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.max_model_rounds = 4;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert!(host.red_seen, "the named test must have been proven red");
        let seen = bodies.lock().unwrap().clone();
        let last = seen.last().expect("the naming request")["messages"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(last["role"], "user", "{last}");
        assert!(last["content"].as_str().unwrap().contains("round budget of this stage is spent"), "{last}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The round budget a profile pins is the budget the stage runs: a pin of 48 rounds is not silently read as 32.
    /// A live A-consult-06 run declared `max_model_rounds = 48` and planned 23 tool rounds — the arithmetic of 32 —
    /// so the advisor pair measured a budget it never got.
    #[tokio::test]
    async fn a_pinned_round_budget_above_32_is_the_budget_the_write_test_stage_runs() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        // Enough source lines that every round reads a different slice, so the no-progress detector stays quiet.
        let mut lib = String::new();
        for line in 1..=40 {
            lib.push_str(&format!("// line {line}\n"));
        }
        lib.push_str(FIXTURE_LIB);
        let workspace = cargo_fixture("pinned-round-budget", &lib);
        // 35 tool rounds, then the naming turn: 48 planned rounds minus 12 kept for compiler feedback and the reply.
        let mut replies: Vec<_> = (1..=35).map(read_slice).collect();
        replies.push(r#"{"test": null, "reason": "no test was written"}"#.to_owned());
        let (url, _, bodies) = mock_model_recording(replies).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.max_model_rounds = 48;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make answer() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };
        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!(failure.class, "unclear_task", "{}", failure.data);

        let requests = bodies.lock().unwrap();
        assert_eq!(requests.len(), 36, "48 rounds give the write_test stage 35 tool rounds and one naming turn, not the 23 of a 32-round ceiling");
        let first = requests[0]["messages"].to_string();
        assert!(first.contains("first runnable draft in 36 model rounds"), "the stage must plan the pinned budget: {first}");
        let last = requests[35]["messages"].as_array().unwrap().last().unwrap();
        assert!(last["content"].as_str().unwrap().contains("round budget of this stage is spent"), "{last}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A task that adds a declaration gets a red test only if the stage may declare what the test needs (REQ-ACI-031): the model is told
    /// so in the request itself, and the stub it then writes makes the test fail by panic, not by a compile error.
    const STUB_FN_EDIT: &str = "pub fn answer_doubled() -> u32 {\n    todo!()\n}\n\npub fn answer() -> u32 {";
    const STUB_TEST: &str = "    #[test]\n    fn answer_doubled_is_eighty_four() {\n        assert_eq!(answer_doubled(), 84);\n    }";

    #[tokio::test]
    async fn the_write_test_request_allows_a_stub_that_panics_for_a_new_declaration() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("stub-allowed", FIXTURE_LIB);
        let (url, _, bodies) = mock_model_recording(vec![
            edit_call("t1", "pub fn answer() -> u32 {", STUB_FN_EDIT),
            edit_call("t2", "    // evidence tests go here", STUB_TEST),
            r#"{"test": {"package": "fixture", "name": "answer_doubled_is_eighty_four"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"add answer_doubled() returning 84"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert!(host.red_seen, "a test over a panicking stub is red, not a compile error");
        let seen = bodies.lock().unwrap().clone();
        let first = seen.first().expect("the first request")["messages"].to_string();
        assert!(first.contains("may declare"), "the request must allow the declaration: {first}");
        assert!(first.contains("todo!()"), "the request must name the failing body: {first}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-ACI-033: a test over an existing declaration that is closed to its module is red only if the stage may widen that visibility.
    const HIDDEN_LIB: &str = "mod inner {\n    fn hidden() -> u32 {\n        41\n    }\n    pub fn shown() -> u32 {\n        hidden()\n    }\n}\n\npub fn answer() -> u32 {\n    inner::shown()\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    // evidence tests go here\n}\n";
    const HIDDEN_TEST: &str = "    #[test]\n    fn hidden_is_forty_two() {\n        assert_eq!(inner::hidden(), 42);\n    }";
    const WIDEN_EDIT: &str = "    pub(super) fn hidden() -> u32 {\n        41\n    }";

    #[tokio::test]
    async fn the_write_test_request_allows_widening_the_visibility_of_an_existing_declaration() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("visibility-allowed", HIDDEN_LIB);
        let (url, _, bodies) = mock_model_recording(vec![
            edit_call("t1", "    fn hidden() -> u32 {\n        41\n    }", WIDEN_EDIT),
            edit_call("t2", "    // evidence tests go here", HIDDEN_TEST),
            r#"{"test": {"package": "fixture", "name": "hidden_is_forty_two"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make hidden() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        run_stages(&process, &mut host).await.unwrap();

        assert!(host.red_seen, "a test over a widened declaration fails by its assertion, not by a compile error");
        let seen = bodies.lock().unwrap().clone();
        let first = seen.first().expect("the first request")["messages"].to_string();
        assert!(first.contains("visibility"), "the request must allow widening the visibility: {first}");
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A failed compilation cannot advance the test to red even when the shared round budget has run out.
    #[tokio::test]
    async fn a_test_compile_repair_stops_when_the_shared_round_budget_is_exhausted() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("visibility-missing", HIDDEN_LIB);
        let (url, _) = mock_model(vec![
            edit_call("t1", "    // evidence tests go here", HIDDEN_TEST),
            r#"{"test": {"package": "fixture", "name": "hidden_is_forty_two"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.max_model_rounds = 2;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make hidden() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        let failure = attempt_failure_of(&error).expect("the attempt's own failure");
        assert_eq!((failure.class, failure.data["budget"].as_str()), ("stuck", Some("rounds")), "{}", failure.data);
        assert!(!host.red_seen);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// Widening together with the behavior leaves the test green: `test_not_red` (REQ-ACI-033), the guard of ACI28.
    #[tokio::test]
    async fn a_stage_that_widens_and_implements_is_test_not_red() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("visibility-implemented", HIDDEN_LIB);
        let (url, _) = mock_model(vec![
            edit_call("t1", "    fn hidden() -> u32 {\n        41\n    }", &WIDEN_EDIT.replace("41", "42")),
            edit_call("t2", "    // evidence tests go here", HIDDEN_TEST),
            r#"{"test": {"package": "fixture", "name": "hidden_is_forty_two"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"make hidden() return 42"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        assert_eq!(attempt_failure_of(&error).map(|failure| failure.class), Some("test_not_red"));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// A stage that wrote the behavior instead of a stub leaves the test green: `test_not_red` (REQ-ACI-031), the same guard as ACI28.
    #[tokio::test]
    async fn a_stage_that_implements_instead_of_stubbing_is_test_not_red() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("stub-implemented", FIXTURE_LIB);
        let (url, _) = mock_model(vec![
            edit_call("t1", "pub fn answer() -> u32 {", &STUB_FN_EDIT.replace("todo!()", "84")),
            edit_call("t2", "    // evidence tests go here", STUB_TEST),
            r#"{"test": {"package": "fixture", "name": "answer_doubled_is_eighty_four"}}"#.to_owned(),
        ]).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"add answer_doubled() returning 84"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let agent_controller_core::stages::StageRunError::Host(error) = run_stages(&process, &mut host).await.unwrap_err() else { panic!("a host error was expected") };

        assert_eq!(attempt_failure_of(&error).map(|failure| failure.class), Some("test_not_red"));
        fs::remove_dir_all(workspace).unwrap();
    }

    /// The model sees how many rounds are left, but only at thresholds, so the prefix of the prompt stays stable between them.
    #[tokio::test]
    async fn a_write_test_stage_tells_the_model_the_rounds_left_only_at_thresholds() {
        use agent_controller_core::{stages::run_stages, ProcessStageKind::{Model, Platform}};
        let workspace = cargo_fixture("round-notices", FIXTURE_LIB);
        let mut replies: Vec<String> = (1..=11).map(read_slice).collect();
        replies.push(r#"{"test": null, "reason": "enough"}"#.to_owned());
        let (url, _, bodies) = mock_model_recording(replies).await;
        let mut worker = evidence_worker_with_platform(workspace.clone(), &url).await;
        worker.config.max_model_rounds = 12;
        let mut host = CodingStages::new(&mut worker, vec![json!({"role":"user","content":"task"})], Vec::new());
        let process = process_of(vec![stage_of("write_test", Model, &["write_test"]), stage_of("prove_red", Platform, &[])]);

        let _ = run_stages(&process, &mut host).await;

        let seen = bodies.lock().unwrap().clone();
        let notices: Vec<String> = seen.iter().filter_map(|body| {
            let last = body["messages"].as_array()?.last()?.clone();
            let text = last["content"].as_str()?.to_owned();
            (last["role"] == "user" && text.contains("model rounds left")).then_some(text)
        }).collect();
        assert_eq!(notices.len(), 3, "{notices:?}");
        for (notice, left) in notices.iter().zip(["8", "4", "2"]) {
            assert!(notice.contains(&format!("{left} model rounds left")), "{notice}");
        }
        fs::remove_dir_all(workspace).unwrap();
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

    /// Task 3.2 of `harness-token-economy`: the endpoint reports how much of a prompt it served from its cache in
    /// `usage.prompt_tokens_details.cached_tokens`. The adapter used to keep three counters and drop the rest, so the run journal could
    /// never show a hit. The journal records `turn.usage` as it serializes, which is what is asserted here, on a real stream.
    #[tokio::test]
    async fn the_usage_the_endpoint_reports_reaches_the_journal_with_its_cache_fields() {
        let frame = json!({"choices": [], "usage": {"prompt_tokens": 2050, "prompt_tokens_details": {"cached_tokens": 2049}, "completion_tokens": 12, "total_tokens": 2062}});
        let body = format!("data: {}\n\ndata: {frame}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": "ok"}}]}));
        let url = mock_model_answer("200 OK", "", body).await;
        let adapter = OpenAiCompatibleAdapter {
            client: OpenAiCompatibleAdapter::build_client(false, std::time::Duration::from_secs(5)).unwrap(),
            url: format!("{url}/chat/completions"), api_key: "k".into(), model: "m".into(), tool_call_mode: ModelToolCallMode::Standard,
        };

        let turn = adapter.stream_chat(&[json!({"role": "user", "content": "q"})], &[], None).await.unwrap();

        let journaled = serde_json::to_value(&turn.usage).unwrap();
        assert_eq!(journaled["prompt_tokens_details"]["cached_tokens"], 2049, "{journaled}");
        let usage = turn.usage.as_ref().unwrap();
        assert_eq!((usage.prompt_tokens, usage.completion_tokens, usage.total_tokens), (Some(2050), Some(12), Some(2062)), "the counters are read as before");
        assert_eq!(super::known_usage(turn.usage.as_ref()), Some((2050, 12)), "what is reported to the platform is still the two counters");
    }

    #[tokio::test]
    async fn model_receipt_carries_provider_cache_usage_to_the_existing_ledger_boundary() {
        let usage = json!({"prompt_tokens": 2050, "prompt_tokens_details": {"cached_tokens": 2049}, "completion_tokens": 12, "total_tokens": 2062, "prompt_cache_write_tokens": 6, "credit": 0.0123});
        let frame = json!({"choices": [], "usage": usage});
        let body = format!("data: {}\n\ndata: {frame}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": "ok"}}]}));
        let model_url = mock_model_answer("200 OK", "", body).await;
        let (platform_url, calls) = mock_platform_answering(json!({})).await;
        let mut worker = worker_talking_to(PathBuf::from("unused-provider-usage-test"), &model_url);
        worker.config.platform_url = platform_url;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        worker.managed_model_turn("coding", &[json!({"role": "user", "content": "q"})], &[], None).await.unwrap();
        let recorded = test_lock(&calls);
        let receipt = recorded.iter().find(|call| call["name"] == "record_agent_run_usage").expect("the actual provider response is reported");
        assert_eq!(receipt["arguments"]["provider_usage"]["original"]["prompt_tokens_details"]["cached_tokens"], 2049, "{receipt}");
        assert_eq!(receipt["arguments"]["provider_usage"]["normalized"]["cache_read_input_tokens"], 2049, "{receipt}");
        assert_eq!(receipt["arguments"]["provider_usage"]["normalized"]["cache_write_input_tokens"], 6, "{receipt}");
        assert_eq!(receipt["arguments"]["provider_usage"]["normalized"]["input_tokens"], 2050, "cached tokens are already included in input");
        assert_eq!(receipt["arguments"]["provider_usage"]["cost"]["provider_reported"]["amount"], 0.0123, "{receipt}");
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

    /// REQ-PLW-020: admission says the request is larger than the whole token limit; the attempt reports the class
    /// `request_too_large` with both numbers, and that is not a provider failure the chain waits out.
    #[tokio::test]
    async fn an_admission_refusal_for_a_request_larger_than_the_limit_is_the_attempts_own_class() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut chunk = [0u8; 65536];
                let _ = socket.read(&mut chunk).await;
                let reply = json!({ "code": "token_request_exceeds_budget", "message": "needs 16364 tokens, limit 1800", "retry_at": null, "needed_tokens": 16364, "token_limit": 1800 }).to_string();
                let response = format!("HTTP/1.1 422 Unprocessable Entity\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", reply.len(), reply);
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let workspace = std::env::temp_dir().join(format!("request-too-large-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_talking_to(workspace.clone(), "http://127.0.0.1:1");
        worker.config.platform_url = url;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let adapter = super::OpenAiCompatibleAdapter::new(&worker.config).unwrap();

        let error = worker.managed_model_turn_for(&adapter, "coding", None, &[json!({"role": "user", "content": "q"})], &[], None).await.unwrap_err();
        let error = super::with_provider_class(error, None);

        let failure = attempt_failure_of(&error).expect("the refusal becomes the attempt's own failure");
        assert_eq!(failure.class, "request_too_large");
        assert_eq!(failure.data["needed_tokens"], 16364);
        assert_eq!(failure.data["token_limit"], 1800);
        assert!(super::provider_unavailable(&error).is_none(), "waiting does not mend it, so it is not a provider failure");
    }

    /// plw 4.48 (REQ-PLW-017): the refusal of an open breaker is its own code, read by the worker as a wait with the source
    /// `circuit_breaker`, never as a call to the model and never as a failure of the worker's request.
    #[test]
    fn an_open_breaker_is_a_resumable_wait_with_its_own_source() {
        let refusal = |body: serde_json::Value| super::admission_refusal(&body.to_string());
        let open = refusal(json!({ "code": "deployment_circuit_open", "retry_at": "2030-01-01T00:00:00Z" })).expect("the open breaker is a known refusal");
        let failure = super::provider_unavailable(&open).expect("an open breaker pauses the attempt");
        assert_eq!(failure.class, "provider_unavailable");
        assert_eq!(failure.data["limit_source"], "circuit_breaker");
        assert_eq!(failure.data["retry_at"], "2030-01-01T00:00:00Z");
        assert!(failure.data["retry_after_seconds"].as_i64().is_some_and(|seconds| seconds > 0));
        assert!(failure.text.contains("circuit breaker"), "{}", failure.text);

        let budget = refusal(json!({ "code": "token_budget", "retry_at": null })).expect("the budget refusal stays known");
        assert_eq!(super::provider_unavailable(&budget).unwrap().data["limit_source"], "deployment_budget");
        assert!(refusal(json!({ "code": "token_request_exceeds_budget", "message": "too big" })).unwrap().downcast_ref::<super::RequestExceedsBudget>().is_some());
        assert!(refusal(json!({ "code": "something_else" })).is_none() && super::admission_refusal("not json").is_none());
    }

    /// plw 4.48 (REQ-PLW-017): the request that holds the probe permit of a half-open breaker runs only as long as the permit
    /// allows. A model that accepts the connection and never answers is cut off at the deadline named by admission, by the real client,
    /// and the receipt says `transient_failure`: a probe that never ends cannot hold the breaker.
    #[tokio::test]
    async fn a_probe_request_that_never_ends_is_cut_off_at_the_deadline_of_its_permit() {
        let (platform, calls) = mock_platform_answering_best_with_budget(json!({}), json!({}), false, Some(1)).await;
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://{}", silent.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = silent.accept().await { held.push(socket); }
        });
        let workspace = unique_workspace("probe-deadline");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.platform_url = platform;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();

        let started = std::time::Instant::now();
        let error = worker.managed_model_turn("coding", &[json!({"role":"user","content":"hello"})], &[], None).await.expect_err("the silent model never answers");

        assert!(started.elapsed() < std::time::Duration::from_secs(20), "cut off by the deadline of 1 s, not by a read timeout: {:?}", started.elapsed());
        assert!(error.chain().any(|cause| cause.is::<super::ModelDeadlineExceeded>()), "{error:#}");
        assert_eq!(super::model_request_outcome(&error), "transient_failure");
        assert!(super::provider_unavailable(&error).is_some(), "a probe that ran out of time is a provider failure the chain waits on");
        let receipt = test_lock(&calls).iter().find(|call| call["name"] == "record_agent_run_usage").cloned().expect("the outcome is reported");
        assert_eq!(receipt["arguments"]["request_outcome"], "transient_failure", "{receipt}");
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn deployment_budget_refusal_is_a_resumable_provider_failure() {
        let error = anyhow::Error::new(super::DeploymentBudgetUnavailable {
            retry_at: Some("2030-01-01T00:00:00Z".into()),
            limit_source: "deployment_budget",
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
    /// plw 4.47 (REQ-PLW-017): the outcome the worker reports with a model receipt is typed by what happened at the model
    /// boundary: a refusal of the request itself is permanent, a provider or network state is transient.
    #[tokio::test]
    async fn a_model_receipt_carries_the_outcome_the_provider_or_the_network_earned() {
        let http = |status: u16| anyhow::Error::new(super::ModelHttpError { status, body: String::new(), retry_after: None, limit_source: super::LimitSource::Unknown }).context("run the model stage");
        for status in [400, 401, 403] {
            assert_eq!(super::model_request_outcome(&http(status)), "permanent_failure", "{status} is the worker's own request or credential");
        }
        for status in [408, 429, 500, 502, 503] {
            assert_eq!(super::model_request_outcome(&http(status)), "transient_failure", "{status} is the provider's state");
        }
        let refused_connection = reqwest::Client::new().get("http://127.0.0.1:1/").send().await.expect_err("nothing listens on port 1");
        assert_eq!(super::model_request_outcome(&anyhow::Error::new(refused_connection).context("send")), "transient_failure", "a connection failure is transient");
        assert_eq!(super::model_request_outcome(&anyhow::anyhow!("the model stream was invalid")), "permanent_failure", "an unknown failure is not retried as an outage");
    }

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
        fs::write(workspace.join(SETTINGS_PATH), "check_command: pytest -q\nallowed_commands: [pytest, git]\ncompile_check_command: ruff check .\nproof_stages:\n  - ruff check .\nvalidation_image: registry/py:3.12\n").unwrap();
        let applied = worker.apply_repo_settings().await.unwrap();
        assert_eq!(applied, ["check_command", "proof_stages", "allowed_commands", "compile_check_command", "validation_image"]);
        assert_eq!(worker.config.check_command, ["pytest", "-q"]);
        assert_eq!(worker.config.proof_stages, vec![vec!["ruff".to_owned(), "check".into(), ".".into()]]);
        assert_eq!(worker.config.allowed_commands, ["pytest", "git"]);
        assert_eq!(worker.config.compile_check_command, ["ruff", "check", "."], "REQ-MAR-015: the repository names its own compile check");
        assert_eq!(worker.config.validation_image.as_deref(), Some("registry/py:3.12"));
        assert_eq!(worker.config.evidence_test_command, ["cargo", "test", "-p", "{package}"], "a setting the file does not name stays as the controller gave it");
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "repo_settings_applied" && e["fields"].as_array().is_some_and(|f| f.len() == 5)), "{:?}", events.lock().unwrap());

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

    #[tokio::test]
    async fn managed_model_post_compacts_duplicate_pinned_reads_and_keeps_live_history() -> anyhow::Result<()> {
        let workspace = unique_workspace("pinned-observation-request");
        fs::create_dir_all(&workspace).unwrap();
        let (platform_url, _platform_calls) = mock_platform_answering(json!({})).await;
        let (model_url, _, requests) = mock_model_recording(vec!["answer".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &model_url);
        worker.config.platform_url = platform_url;
        worker.mcp = super::McpBridge::new(&worker.config).unwrap();
        let adapter = super::OpenAiCompatibleAdapter::new(&worker.config).unwrap();

        let sha = "a".repeat(40);
        let arguments = json!({"repo_id":worker.config.repository_id,"path":"src/lib.rs","ref":"master"});
        let source_content = "pub fn answer() {}\n".repeat(40);
        let result = json!({"structuredContent":{"path":"src/lib.rs","source_sha":sha,"content":source_content}});
        let call = |id: &str| json!({"id":id,"type":"function","function":{
            "name":"mcp__get_file_content","arguments":arguments.to_string()
        }});
        let messages = vec![
            json!({"role":"user","content":"Read src/lib.rs."}),
            json!({"role":"assistant","tool_calls":[call("read-1")]}),
            json!({"role":"tool","tool_call_id":"read-1","content":result.to_string()}),
            json!({"role":"assistant","tool_calls":[call("read-2")]}),
            json!({"role":"tool","tool_call_id":"read-2","content":result.to_string()}),
        ];

        worker.managed_model_turn_for(&adapter, "coding", None, &messages, &[], None).await?;

        let sent = test_lock(&requests)[0].clone();
        let sent_messages = sent["messages"].as_array().unwrap();
        assert!(sent_messages[2]["content"].as_str().unwrap().contains("pub fn answer"));
        let pointer: Value = serde_json::from_str(sent_messages[4]["content"].as_str().unwrap()).unwrap();
        assert_eq!(pointer["observation_reused_from_call_id"], "read-1");
        assert_eq!(pointer["source"]["source_sha"], sha);
        assert_eq!(messages[4]["content"], result.to_string(), "the durable worker history remains raw");
        let mut baseline_request = sent.clone();
        baseline_request["messages"] = serde_json::to_value(&messages)?;
        let baseline_bytes = serde_json::to_vec(&baseline_request)?.len();
        let actual_bytes = serde_json::to_vec(&sent)?.len();
        eprintln!(
            "request_body_utf8_bytes baseline={baseline_bytes} actual={actual_bytes} saved={}",
            baseline_bytes.saturating_sub(actual_bytes)
        );
        assert!(actual_bytes < baseline_bytes,
            "actual POST body is smaller than duplicate-observation baseline");
        fs::remove_dir_all(workspace).unwrap();
        Ok(())
    }

    /// A read of a different slice of the file each time, so that the no-progress detector (same observation repeated) stays quiet.
    fn read_slice(n: usize) -> String {
        json!({ "tool_calls": [{ "index": 0, "id": format!("r{n}"), "type": "function", "function": {
            "name": "workspace__read_file", "arguments": json!({ "path": "src/lib.rs", "start_line": n, "end_line": n + 1 }).to_string() } }] }).to_string()
    }

    fn read_call(id: &str, path: &str) -> String {
        json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": {
            "name": "workspace__read_file", "arguments": json!({ "path": path }).to_string() } }] }).to_string()
    }

    #[test]
    fn repeated_working_agreement_context_is_removed_but_scoped_rules_remain() {
        let mut messages = vec![
            json!({"role":"assistant","tool_calls":[{"id":"a","function":{"name":"mcp__get_working_agreement"}}]}),
            json!({"role":"tool","tool_call_id":"a","content":json!({"structuredContent":{"context":"shared rules","rule":{"artifact_type":"specs","text":"spec rule"}}}).to_string()}),
            json!({"role":"assistant","tool_calls":[{"id":"b","function":{"name":"mcp__get_working_agreement"}}]}),
            json!({"role":"tool","tool_call_id":"b","content":json!({"structuredContent":{"context":"shared rules","rule":{"artifact_type":"tasks","text":"task rule"}}}).to_string()}),
        ];

        let (removed, saved_chars) = super::deduplicate_agreement_context(&mut messages);

        assert_eq!(removed, 1);
        assert!(saved_chars > 0);
        let first: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
        let latest: Value = serde_json::from_str(messages[3]["content"].as_str().unwrap()).unwrap();
        assert!(first["structuredContent"].get("context").is_none());
        assert_eq!(first["structuredContent"]["rule"]["text"], "spec rule");
        assert_eq!(latest["structuredContent"]["context"], "shared rules");
        assert_eq!(latest["structuredContent"]["rule"]["text"], "task rule");
    }

    #[test]
    fn the_input_budget_is_read_from_the_job_environment_and_a_malformed_one_is_refused() {
        assert_eq!(super::parse_input_budget_profile("").unwrap(), None, "no variable: the default marks");
        assert_eq!(
            super::parse_input_budget_profile(r#"{"high_chars":200000,"low_chars":150000}"#).unwrap(),
            Some(agent_controller_core::InputBudgetProfile { high_chars: 200_000, low_chars: 150_000 })
        );
        assert!(super::parse_input_budget_profile(r#"{"high_chars":100,"low_chars":100}"#).is_err());
        assert!(super::parse_input_budget_profile(r#"{"high_chars":100}"#).is_err());
        assert!(super::parse_input_budget_profile(r#"{"high_chars":100,"low_chars":50,"extra":1}"#).is_err());
    }

    /// REQ-HTE-005 (task 4.5): the limit is read from the Job environment, a malformed one stops the worker, and the default is the 64 KB it was.
    #[test]
    fn the_command_output_limit_is_read_from_the_job_environment_and_a_malformed_one_is_refused() {
        assert_eq!(super::parse_command_output_profile("").unwrap(), None, "no variable: the default limit");
        assert_eq!(
            super::parse_command_output_profile(r#"{"max_bytes":20000}"#).unwrap(),
            Some(agent_controller_core::CommandOutputProfile { max_bytes: 20_000 })
        );
        assert!(super::parse_command_output_profile(r#"{"max_bytes":0}"#).is_err());
        assert!(super::parse_command_output_profile("{}").is_err());
        assert!(super::parse_command_output_profile(r#"{"max_bytes":100,"extra":1}"#).is_err());
        assert_eq!(agent_controller_core::CommandOutputProfile::default().max_bytes, super::MAX_TOOL_OUTPUT, "the default is the old constant");
    }

    /// REQ-HTE-005 (task 4.5): the limit of the deployment is the limit of the cut, not the constant.
    #[tokio::test]
    async fn the_command_output_limit_of_the_deployment_is_the_limit_of_the_cut() {
        let workspace = unique_workspace("command-output-limit");
        fs::create_dir_all(&workspace).unwrap();
        let mut worker = worker_with_check_stages(workspace.clone(), Vec::new(), Vec::new());
        worker.config.command_output = Some(agent_controller_core::CommandOutputProfile { max_bytes: 4_000 });
        let script = "i=0; while [ $i -lt 5000 ]; do echo \"line $i of the build log with some filler text\"; i=$((i+1)); done; echo 'thread panicked at LAST-MARKER'";

        let result = worker.local_tool("workspace__run_command", json!({"command": ["sh", "-c", script]})).await.unwrap();

        let output = result["output"].as_str().unwrap();
        assert!(output.contains("LAST-MARKER") && output.contains("line 0 of the build log") && output.contains("5001 lines"), "{}", &output[..output.len().min(300)]);
        assert!(output.len() <= 4_000 + 512, "the deployment's limit is the cut, not 64 KB: {}", output.len());
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn the_masking_window_is_read_from_the_job_environment_and_a_malformed_one_is_refused() {
        assert_eq!(super::parse_masking_profile("").unwrap(), None, "no variable: the default window");
        assert_eq!(
            super::parse_masking_profile(r#"{"window_rounds":2,"min_chars":700}"#).unwrap(),
            Some(agent_controller_core::MaskingProfile { window_rounds: 2, min_chars: 700 })
        );
        assert!(super::parse_masking_profile(r#"{"window_rounds":0,"min_chars":700}"#).is_err());
        assert!(super::parse_masking_profile(r#"{"window_rounds":2}"#).is_err());
        assert!(super::parse_masking_profile(r#"{"window_rounds":2,"min_chars":700,"extra":1}"#).is_err());
    }

    /// Old successful reads point to their exact journal source while recent turns, pins, errors, rules and writes stay intact.
    fn masked_call(messages: &mut Vec<Value>, id: &str, tool: &str, arguments: Value, result: Value) {
        messages.push(json!({"role": "assistant", "content": null, "tool_calls": [{"id": id, "type": "function", "function": {"name": tool, "arguments": arguments.to_string()}}]}));
        messages.push(json!({"role": "tool", "tool_call_id": id, "content": result.to_string()}));
    }

    fn pinned_result(path: &str) -> Value {
        json!({"path": path, "source_sha": "a".repeat(40), "content": "line\n".repeat(400), "start_line": 1, "end_line": 400, "total_lines": 900, "truncated": true, "next_cursor": "401"})
    }

    /// REQ-HTE-001: what is replaced, and what is not, on the copy of the request.
    #[test]
    fn old_read_only_results_become_pointers_and_the_rest_stays_whole() {
        let profile = agent_controller_core::MaskingProfile { window_rounds: 2, min_chars: 500 };
        let mut messages = vec![json!({"role": "user", "content": "current task"})];
        masked_call(&mut messages, "pinned", "mcp__get_file_content", json!({"repo_id": "repo-9", "path": "src/a.rs"}), pinned_result("src/a.rs"));
        masked_call(&mut messages, "bare", "workspace__read_file", json!({"path": "b.txt"}), json!({"content": "x".repeat(2_000)}));
        masked_call(&mut messages, "failed", "workspace__read_file", json!({"path": "c.txt"}), json!({"error": "no such file", "padding": "x".repeat(2_000)}));
        masked_call(&mut messages, "write", "workspace__write_file", json!({"path": "d.txt"}), json!({"content": "x".repeat(2_000)}));
        masked_call(&mut messages, "small", "workspace__read_file", json!({"path": "e.txt"}), json!({"content": "tiny"}));
        masked_call(&mut messages, "recent-1", "workspace__read_file", json!({"path": "f.txt"}), json!({"content": "x".repeat(2_000)}));
        masked_call(&mut messages, "recent-2", "mcp__get_file_content", json!({"path": "g.rs"}), pinned_result("g.rs"));
        let before = messages.clone();

        let (masked, saved) = super::mask_old_read_only_observations(&mut messages, profile, "repo-1", "run-1", true);

        assert_eq!(masked, 2, "only the pinned read and the bare read are old, successful, read-only and long enough");
        assert!(saved > 3_000);
        for kept in [0, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14] {
            assert_eq!(messages[kept], before[kept], "message {kept} stays whole");
        }
        let pinned: Value = serde_json::from_str(messages[2]["content"].as_str().unwrap()).unwrap();
        assert_eq!(pinned["observation_masked"], true);
        assert_eq!(pinned["source"], json!({"repository_id": "repo-9", "source_sha": "a".repeat(40), "path": "src/a.rs", "start_line": 1, "end_line": 400, "total_lines": 900, "truncated": true, "next_cursor": "401"}));
        assert_eq!(pinned["arguments"], json!({"repo_id": "repo-9", "path": "src/a.rs"}), "the arguments an exact re-read needs");
        let bare: Value = serde_json::from_str(messages[4]["content"].as_str().unwrap()).unwrap();
        assert_eq!(bare["original_source"], json!({"run_id": "run-1", "journal_kind": "tool_call", "call_id": "bare"}));
    }

    /// A result without the coordinates of an exact re-read, or one whose original is nowhere kept, is not replaced.
    #[test]
    fn a_result_that_could_not_be_recovered_is_not_masked() {
        let profile = agent_controller_core::MaskingProfile { window_rounds: 1, min_chars: 500 };
        let mut messages = vec![json!({"role": "user", "content": "task"})];
        let mut without_lines = pinned_result("src/a.rs");
        without_lines.as_object_mut().unwrap().remove("end_line");
        masked_call(&mut messages, "no-lines", "mcp__get_file_content", json!({"path": "src/a.rs"}), without_lines);
        masked_call(&mut messages, "bare", "workspace__read_file", json!({"path": "b.txt"}), json!({"content": "x".repeat(2_000)}));
        masked_call(&mut messages, "latest", "workspace__read_file", json!({"path": "c.txt"}), json!({"content": "x".repeat(2_000)}));
        let before = messages.clone();

        let (masked, _) = super::mask_old_read_only_observations(&mut messages, profile, "repo-1", "run-1", false);

        assert_eq!(masked, 0, "no line range: no exact re-read; no journal: no place the original stays");
        assert_eq!(messages, before);
    }

    /// A result shorter than the threshold stays whole even when a pointer would be shorter still.
    #[test]
    fn a_result_shorter_than_the_threshold_stays_whole() {
        let profile = agent_controller_core::MaskingProfile { window_rounds: 1, min_chars: 1_000 };
        let read = |lines: usize| json!({"path": "src/a.rs", "source_sha": "a".repeat(40), "content": "line\n".repeat(lines), "start_line": 1, "end_line": lines, "total_lines": lines});
        let mut messages = vec![json!({"role": "user", "content": "task"})];
        masked_call(&mut messages, "long", "mcp__get_file_content", json!({"path": "src/a.rs"}), read(400));
        masked_call(&mut messages, "short", "mcp__get_file_content", json!({"path": "src/a.rs"}), read(100));
        masked_call(&mut messages, "latest", "mcp__get_file_content", json!({"path": "src/a.rs"}), read(400));
        let before = messages.clone();

        let (masked, _) = super::mask_old_read_only_observations(&mut messages, profile, "repo-1", "run-1", true);

        assert_eq!(masked, 1);
        assert_ne!(messages[2], before[2], "the long read is replaced");
        assert_eq!(messages[4], before[4], "the short read is under the threshold of 1000 and a pointer would be shorter");
    }

    /// The window is the deployment's setting: the same history, a wider window, fewer pointers.
    #[test]
    fn the_window_decides_how_many_results_are_masked() {
        let history = || {
            let mut messages = vec![json!({"role": "user", "content": "task"})];
            for n in 0..6 {
                masked_call(&mut messages, &format!("c{n}"), "mcp__get_file_content", json!({"path": format!("f{n}.rs")}), pinned_result(&format!("f{n}.rs")));
            }
            messages
        };
        let count = |window_rounds| super::mask_old_read_only_observations(&mut history(), agent_controller_core::MaskingProfile { window_rounds, min_chars: 500 }, "repo-1", "run-1", true).0;
        assert_eq!((count(1), count(2), count(4), count(6)), (5, 4, 2, 0));
    }

    /// REQ-MAR-006 through the real tool loop: a model that keeps reading big files never sends a request larger than the upper mark of the
    /// deployment's input budget; the cut is a step (an event, a note, counters in the journal) that replaces old completed reads by pointers
    /// down to the lower mark; and between two steps a request is its predecessor with messages appended, byte for byte, which is what the
    /// provider's prefix cache needs.
    #[tokio::test]
    async fn the_tool_loop_keeps_every_request_within_the_history_budget() {
        let workspace = unique_workspace("history-budget");
        fs::create_dir_all(&workspace).unwrap();
        // 300 lines of 100 characters: a read shows its first 24 KiB, as a real long file does.
        let big = format!("{}\n", "y".repeat(99)).repeat(300);
        for n in 0..14 {
            fs::write(workspace.join(format!("big-{n}.txt")), &big).unwrap();
        }
        let mut replies: Vec<String> = (0..14).map(|n| read_call(&format!("r{n}"), &format!("big-{n}.txt"))).collect();
        replies.push("done".to_owned());
        let (url, _hits, requests) = mock_model_recording(replies).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.config.input_budget = Some(agent_controller_core::InputBudgetProfile { high_chars: 200_000, low_chars: 100_000 });
        let (journal, journal_entries) = super::journal::Journal::capture_for_test();
        worker.journal = journal;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        worker.sink = Some(events.clone());
        let mut host = CodingStages::new(&mut worker, vec![json!({"role": "user", "content": "task"})], Vec::new());

        let (_, text) = host.tool_loop().await.unwrap();

        assert_eq!(text, "done");
        let sizes: Vec<usize> = requests.lock().unwrap().iter().map(|r| r["messages"].to_string().chars().count()).collect();
        assert_eq!(sizes.len(), 15);
        assert!(sizes.iter().all(|size| *size <= 200_000), "every request stays under the upper mark: {sizes:?}");
        assert!(sizes.iter().any(|size| *size > 150_000), "the request did grow to the upper mark before it was brought down: {sizes:?}");
        let trimmed_events = events.lock().unwrap().iter().filter(|e| e["event"] == "tool_history_trimmed").count();
        worker.journal.finish().await;
        let journal_entries = journal_entries.lock().unwrap();
        let journaled: Vec<&Value> = journal_entries.iter().filter(|entry| entry.kind == "model_request").map(|entry| &entry.body).collect();
        assert_eq!(journaled.len(), 15);
        let steps: Vec<usize> = journaled.iter().enumerate().filter(|(_, request)| !request["input_compaction_step"].is_null()).map(|(index, _)| index).collect();
        assert!(steps.len() >= 2, "a long run takes more than one step: {steps:?}");
        assert_eq!(trimmed_events, steps.len(), "each step is one event, and the other rounds none");
        assert_eq!(journal_entries.iter().filter(|entry| entry.kind == "note" && entry.body["note"] == "tool_history_trimmed").count(), steps.len());
        // Between two steps the request is the previous one with messages added at its end -- the same bytes, not a window moved by age.
        let requests = requests.lock().unwrap();
        let mut appended = 0;
        for index in 1..requests.len() {
            if steps.contains(&index) {
                continue;
            }
            let (before, after) = (requests[index - 1]["messages"].to_string(), requests[index]["messages"].to_string());
            let prefix = before.strip_suffix(']').unwrap();
            assert!(after.starts_with(prefix), "request {index} is not request {} with messages added at the end", index - 1);
            appended += 1;
        }
        assert!(appended >= 10, "most rounds fall between steps: {appended}");
        // A pointer in the last request stands for a result the journal holds whole, and the newest round is whole.
        let messages = requests.last().unwrap()["messages"].as_array().unwrap();
        let masked = messages.iter().filter(|message| message["role"] == "tool").find_map(|message| {
            let content = message["content"].as_str()?;
            let value: Value = serde_json::from_str(content).ok()?;
            (value["observation_masked"] == true).then_some((message, value))
        }).expect("older completed read-only output must carry a recoverable pointer in the worker POST");
        let call_id = masked.0["tool_call_id"].as_str().expect("tool result keeps its protocol call id");
        assert_eq!(masked.1["original_source"]["run_id"], "run");
        assert_eq!(masked.1["original_source"]["journal_kind"], "tool_call");
        assert_eq!(masked.1["original_source"]["call_id"], call_id);
        let original = journal_entries.iter().find(|entry| entry.kind == "tool_call" && entry.body["call_id"] == call_id)
            .expect("the pointer's exact original tool result is retained in the journal");
        assert!(original.body["result"].to_string().contains(&"y".repeat(99)), "the journal keeps the result whole, whatever the model is shown");
        let newest = messages.iter().rev().find(|message| message["role"] == "tool").unwrap();
        assert!(!newest["content"].as_str().unwrap().contains("observation_masked"), "the result the model has not seen yet is whole");
        assert!(messages.iter().filter(|message| message["role"] == "assistant").all(|assistant| assistant["tool_calls"].as_array().is_none_or(|calls| calls.iter().all(|call| {
            messages.iter().any(|message| message["role"] == "tool" && message["tool_call_id"] == call["id"])
        }))), "tool call/result IDs remain paired");
        drop(requests);
        drop(journal_entries);
        fs::remove_dir_all(workspace).unwrap();
    }

    /// REQ-MAR-006: a request whose part that must be sent is over the upper mark is refused before the model is called, as its own class.
    #[tokio::test]
    async fn a_coding_request_over_the_upper_mark_after_every_old_read_is_replaced_is_refused_before_the_post() {
        let workspace = unique_workspace("input-refusal");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("big.txt"), "z".repeat(30_000)).unwrap();
        let (url, hits, requests) = mock_model_recording(vec![read_call("r0", "big.txt"), "done".to_owned()]).await;
        let mut worker = worker_talking_to(workspace.clone(), &url);
        worker.config.input_budget = Some(agent_controller_core::InputBudgetProfile { high_chars: 5_000, low_chars: 2_500 });
        let mut host = CodingStages::new(&mut worker, vec![json!({"role": "user", "content": "task"})], Vec::new());

        let error = host.tool_loop().await.expect_err("the result the model has not seen cannot be replaced, and it does not fit");

        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "only the first request was sent; the one that does not fit never was");
        assert_eq!(requests.lock().unwrap().len(), 1);
        let failure = super::request_too_large(&error).expect("its own class: waiting does not mend it");
        assert_eq!((failure.class, failure.data["reason"].as_str(), failure.data["high_chars"].as_u64()), ("request_too_large", Some("input_budget_exceeded"), Some(5_000)));
        assert!(failure.data["input_chars"].as_u64().unwrap() > 5_000);
        fs::remove_dir_all(workspace).unwrap();
    }

    fn tool_round(id: &str, name: &str, result: &str) -> [Value; 2] {
        [
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": id, "type": "function", "function": {"name": name, "arguments": "{\"path\":\"a.txt\"}"}}]}),
            json!({"role": "tool", "tool_call_id": id, "content": json!({"path": "a.txt", "content": result}).to_string()}),
        ]
    }

    fn bounded(messages: &mut [Value], budget: agent_controller_core::InputBudgetProfile, compacted: &mut std::collections::BTreeSet<String>) -> super::InputBound {
        super::bound_request_input(messages, &[], budget, compacted, "repo-1", "run-1", true)
    }

    /// REQ-MAR-006: the pure bound. Over the upper mark, the oldest completed reads go first, down to the lower mark; the round the model has
    /// not seen yet, an error, and a write stay; once replaced a call stays replaced, with the same bytes, in every later request copy.
    #[test]
    fn the_input_bound_replaces_the_oldest_completed_reads_and_keeps_them_replaced() {
        let mut messages = vec![json!({"role": "user", "content": "task"})];
        for (id, name) in [("c0", "workspace__read_file"), ("c1", "workspace__write_file"), ("c2", "workspace__read_file"), ("c3", "workspace__read_file")] {
            messages.extend(tool_round(id, name, &"x".repeat(2_000)));
        }
        messages[6]["content"] = Value::String(json!({"error": "no such file", "padding": "e".repeat(2_000)}).to_string());
        let original = messages.clone();
        let mut compacted = std::collections::BTreeSet::new();
        // The marks sit just under what the history takes: one old read is enough to come back down.
        let total = bounded(&mut original.clone(), agent_controller_core::InputBudgetProfile { high_chars: usize::MAX, low_chars: 1 }, &mut std::collections::BTreeSet::new());
        assert_eq!(total.step, None, "under the upper mark nothing is replaced");
        let budget = agent_controller_core::InputBudgetProfile { high_chars: total.chars - 100, low_chars: total.chars - 1_000 };
        let mut copy = original.clone();
        let bound = bounded(&mut copy, budget, &mut compacted);
        let (results, freed) = bound.step.expect("over the upper mark: a step");
        assert_eq!(results, 1, "the step stops at the lower mark: {bound:?}");
        assert!(freed > 1_000 && bound.chars <= budget.low_chars, "{bound:?}");
        assert!(compacted.contains("c0"), "the oldest read goes first: {compacted:?}");
        assert!(!compacted.contains("c1"), "a write stays whole");
        assert!(!compacted.contains("c3"), "the round the model has not seen stays whole");
        assert_eq!(copy[6], original[6], "an error stays whole");
        assert_eq!(copy[0], original[0], "the task stays");
        let pointer: Value = serde_json::from_str(copy[2]["content"].as_str().unwrap()).unwrap();
        assert_eq!((pointer["observation_masked"].clone(), pointer["original_source"]["call_id"].clone()), (json!(true), json!("c0")));

        // Later request copies: the original history again, with a message more; the remembered calls are replaced with the same bytes.
        let mut later = original.clone();
        later.extend(tool_round("c4", "workspace__read_file", "short"));
        let again = bounded(&mut later, budget, &mut compacted);
        assert_eq!(again.step, None, "under the upper mark: no step");
        assert_eq!(later[2], copy[2], "the pointer of an earlier step is the same bytes");
        assert_eq!(again.replaced, results);
    }

    /// REQ-MAR-006: when what must be sent does not fit under the upper mark, the bound leaves it over, and the caller refuses the request.
    #[test]
    fn the_input_bound_leaves_a_request_over_the_mark_when_the_part_that_must_be_sent_is_too_big() {
        let budget = agent_controller_core::InputBudgetProfile { high_chars: 5_000, low_chars: 2_500 };
        let mut messages = vec![json!({"role": "user", "content": "task"})];
        messages.extend(tool_round("c0", "workspace__read_file", &"x".repeat(2_000)));
        messages.extend(tool_round("c1", "workspace__read_file", &"z".repeat(9_000)));
        let bound = bounded(&mut messages, budget, &mut std::collections::BTreeSet::new());
        assert!(bound.chars > 5_000, "the newest result is the part that must be sent: {bound:?}");
        assert!(messages[2]["content"].as_str().unwrap().contains("observation_masked"), "the older read was replaced before giving up");
        assert!(messages[4]["content"].as_str().unwrap().contains(&"z".repeat(100)));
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
        let bridge = super::McpBridge::new(&worker.config).unwrap();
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

    /// plw 4.50 (REQ-PLW-019): a managed model request carries a response limit only when admission named one, and then exactly
    /// that number; the adapter adds no limit of its own, so a long tool call is not cut short by the platform.
    #[tokio::test]
    async fn a_model_request_carries_the_admitted_response_limit_or_none() -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bodies: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = bodies.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let (_, body) = read_request(&mut socket).await;
                    test_lock(&seen).push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                    let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let mut worker = worker_with_check_stages(unique_workspace("response-limit"), Vec::new(), vec!["sh".into(), "-c".into(), "exit 0".into()]);
        worker.config.model_url = url;
        let adapter = OpenAiCompatibleAdapter::new(&worker.config)?;
        let messages = [json!({"role": "user", "content": "q"})];
        adapter.stream_chat_with_output_cap(&messages, &[], None, None).await?;
        adapter.stream_chat_with_output_cap(&messages, &[], None, Some(77)).await?;
        let sent = test_lock(&bodies).clone();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].get("max_tokens").is_none() && sent[0].get("max_completion_tokens").is_none(), "no admitted limit, none sent: {}", sent[0]);
        assert_eq!(sent[1]["max_tokens"], 77, "the admitted limit is sent as it is");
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
            publish_base_ref: "master".into(), review_fix: None,
            workspace: PathBuf::from("/tmp/workspace"),
            model_url: format!("http://{address}"),
            model_id: "internal-coder".into(),
            model_api_key: "secret".into(),
            model_tool_call_mode: ModelToolCallMode::Standard, gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180),
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "change a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            compile_check_command: Vec::new(),
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
            command_hard_cap_seconds: 3600,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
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
            platform_url: "https://platform".into(), platform_token: "secret".into(), repository_url: "https://git/repo".into(), base_ref: "master".into(), publish_base_ref: "master".into(), review_fix: None, workspace: PathBuf::from("/tmp/workspace"),
            model_url: format!("http://{address}"), model_id: "compatible-model".into(), model_api_key: "secret".into(), model_tool_call_mode: ModelToolCallMode::Standard, gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180),
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "write proposal".into(), check_command: Vec::new(), proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None, allowed_commands: Vec::new(), max_command_seconds: 30, command_hard_cap_seconds: 3600, tls_insecure: false, skills: None, stage_skillsets: Vec::new(), history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
            compile_check_command: Vec::new(),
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
            publish_base_ref: "master".into(), review_fix: None,
            workspace: PathBuf::from("/tmp/workspace"),
            model_url: format!("http://{address}"),
            model_id: "qwen2.5-coder:1.5b-instruct".into(),
            model_api_key: "secret".into(),
            gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180), model_tool_call_mode: ModelToolCallMode::OllamaJsonContent,
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "read a file".into(),
            check_command: vec!["cargo".into(), "test".into()],
            compile_check_command: Vec::new(),
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: vec!["cargo".into(), "git".into()],
            max_command_seconds: 300,
            command_hard_cap_seconds: 3600,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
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
    /// Harness limits are deployment settings: the defaults are the former
    /// constants, an `AGENT_WORKER_*` value overrides one without a rebuild,
    /// and a zero is refused rather than silently disabling a bound.
    #[test]
    fn worker_harness_limits_read_overrides_and_refuse_zero() {
        let defaults = super::WorkerLimits::from_lookup(&|_| None).unwrap();
        assert_eq!(defaults.max_tool_output, super::MAX_TOOL_OUTPUT);
        assert_eq!(defaults.max_process_state_bytes, super::MAX_PROCESS_STATE_BYTES);
        assert_eq!(defaults.write_test_round_notices, super::WRITE_TEST_ROUND_NOTICES);

        let custom = super::WorkerLimits::from_lookup(&|name| match name {
            "AGENT_WORKER_MAX_TOOL_OUTPUT_BYTES" => Some("1024".into()),
            "AGENT_WORKER_WRITE_TEST_ROUND_NOTICES" => Some("5,1".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(custom.max_tool_output, 1024);
        assert_eq!(custom.write_test_round_notices, vec![5, 1]);

        let zero = super::WorkerLimits::from_lookup(&|name| (name == "AGENT_WORKER_SEARCH_MAX_MATCHES").then(|| "0".into()));
        assert!(zero.unwrap_err().contains("AGENT_WORKER_SEARCH_MAX_MATCHES"));
    }

}
