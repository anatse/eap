//! The `propose` worker: turns an approved conversation into an OpenSpec proposal
//! (`agent-authored-proposal`, REQ-AAP-001, REQ-AAP-010).
//!
//! The model reads the conversation and the repository, takes requirement ids from the
//! platform and hands its result over through one tool, `submit_proposal`; the platform checks
//! it and writes the branch and the draft merge request. The worker gives the model no way to
//! write git, owns every identifier the platform must not take from a model (repository,
//! session, run, idempotency key), and never presents the model's prose as a proposal.

use super::explore::{canonical_offered_tool_name, compact_explore_tool, prepare_explore_arguments, truncate_chars, ExploreToolSpec};
use super::*;

const PROPOSE_CHECKPOINT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProposeCheckpoint {
    version: u32,
    session_id: String,
    intent_sha: Option<String>,
    spec_sha: Option<String>,
    loop_state: agent_controller_core::propose::ProposeLoop,
    last_words: String,
    challenged: bool,
    last_request_key: Option<String>,
    published_proposal: Option<Value>,
    #[serde(default)]
    no_progress: NoProgressFingerprint,
}

fn restore_propose_checkpoint(context: &Value) -> Result<Option<ProposeCheckpoint>> {
    let Some(checkpoint) = context.get("resume_checkpoint").filter(|value| !value.is_null()) else { return Ok(None) };
    let manifest = &checkpoint["manifest"];
    if manifest["kind"].as_str() != Some("propose-loop") || manifest["schema_version"].as_u64() != Some(PROPOSE_CHECKPOINT_VERSION as u64) {
        bail!("the proposal checkpoint has an unsupported kind or schema version");
    }
    let artifact = checkpoint["artifacts"].as_array().into_iter().flatten()
        .find(|artifact| artifact["path"].as_str() == Some("propose/state.json"))
        .context("the proposal checkpoint has no loop state artifact")?;
    let encoded = artifact["content_base64"].as_str().context("the proposal loop state is missing")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).context("the proposal loop state is not base64")?;
    let state: ProposeCheckpoint = serde_json::from_slice(&bytes).context("decode the proposal loop state")?;
    if state.version != PROPOSE_CHECKPOINT_VERSION
        || state.session_id != context["session_id"].as_str().unwrap_or_default()
        || state.intent_sha != context["intent_sha"].as_str().map(str::to_owned)
        || state.spec_sha != context["spec_sha"].as_str().map(str::to_owned)
    {
        bail!("the proposal checkpoint does not match this approved conversation");
    }
    Ok(Some(state))
}

fn published_proposal_outcome(proposal: &Value) -> &'static str {
    if proposal["outcome"].as_str() == Some("updated") {
        "proposal_updated"
    } else {
        "proposal_created"
    }
}

fn new_propose_checkpoint(context: &Value, system_prompt: String, user_prompt: String) -> Result<ProposeCheckpoint> {
    Ok(ProposeCheckpoint {
        version: PROPOSE_CHECKPOINT_VERSION,
        session_id: context["session_id"].as_str().context("the proposal context names no session")?.to_owned(),
        intent_sha: context["intent_sha"].as_str().map(str::to_owned),
        spec_sha: context["spec_sha"].as_str().map(str::to_owned),
        loop_state: agent_controller_core::propose::ProposeLoop::new(system_prompt, user_prompt),
        last_words: String::new(),
        challenged: false,
        last_request_key: None,
        published_proposal: None,
        no_progress: NoProgressFingerprint::default(),
    })
}

/// Every tool a proposal run is offered. The platform grants the same set to the run
/// (`pilot_proposal_scope`); the worker does not trust the grant alone.
fn propose_mcp_tool_allowed(name: &str) -> bool {
    agent_controller_core::propose::tool_allowed(name)
}

/// Arguments the worker sets itself, on every call of these tools, whatever the model sent.
const WORKER_OWNED: &[&str] = &["repo_id", "session_id", "agent_run_id", "client_event_id", "repository_change_id", "agent_task_id", "system_id"];

const PROPOSE_MAX_TOOL_OUTPUT_CHARS: usize = 6000;

/// What the model is shown for one tool: the explore compaction (first sentence, types only),
/// minus the identifiers the worker owns.
fn compact_propose_tool(tool: Value) -> Value {
    let mut compact = compact_explore_tool(tool);
    if let Some(properties) = compact["function"]["parameters"]["properties"].as_object_mut() {
        properties.retain(|key, _| !WORKER_OWNED.contains(&key.as_str()));
    }
    if let Some(required) = compact["function"]["parameters"]["required"].as_array_mut() {
        required.retain(|key| !key.as_str().is_some_and(|k| WORKER_OWNED.contains(&k)));
    }
    compact
}

#[cfg(test)]
fn propose_system_prompt() -> String {
    agent_controller_core::propose::system_prompt(None, false)
}

/// The arguments of a call as one JSON object. A list holding a single object is that object (a small
/// model writes `[{"questions": [...]}]`); anything else that is not an object becomes an empty one, so
/// the call is refused for its missing values and the history the endpoint is sent stays valid.
fn object_arguments(arguments: &Value) -> Value {
    match arguments {
        Value::Object(_) => arguments.clone(),
        Value::Array(items) if items.len() == 1 && items[0].is_object() => items[0].clone(),
        _ => json!({}),
    }
}

/// The rules above, then the administrator's notes for this deployment (`skills.notes`): how a
/// particular model is coaxed into the format is a setting of its deployment, not a build.
fn system_prompt_with_notes(notes: Option<&str>, json_content_mode: bool) -> String {
    agent_controller_core::propose::system_prompt(notes, json_content_mode)
}

fn propose_user_prompt(context: &Value) -> String {
    let mut prompt = format!(
        "Instruction: {}\n\nThe conversation (cite as message:<n>):\n",
        context["instruction"].as_str().unwrap_or(""),
    );
    for message in context["messages"].as_array().into_iter().flatten() {
        prompt.push_str(&format!("message:{} {}: {}\n", message["sequence"], message["actor_subject"].as_str().unwrap_or("?"), message["text"].as_str().unwrap_or("")));
    }
    if let Some(slug) = context["proposal_slug"].as_str() {
        let session = context["session_id"].as_str().unwrap_or("");
        let selected_target = &context["revision_target"];
        if context["amendment_target"].as_bool() == Some(true) {
            prompt.push_str(&format!(
                "\nThe person explicitly requested an amendment to merged change {slug:?} based on merged proposal MR {} at expected proposal commit {}. Keep the same slug. Read the current merged files with get_file_content from the default branch, then submit the complete amended proposal. The platform creates a separate draft amendment MR against the current default branch; its Git diff is the plan diff. Do not apply the amendment or change existing task/run pins. A new approval is required after this MR is merged.",
                selected_target["merge_request_id"].as_str().unwrap_or("?"),
                selected_target["expected_base_sha"].as_str().unwrap_or("?"),
            ));
        } else if selected_target.is_object() {
            prompt.push_str(&format!(
                "\nThe person explicitly requested a revision of the existing open proposal MR {} at expected base {}. Keep slug \"{slug}\" exactly. Read the current files with get_file_content (ref \"agent/proposal/{session}/{slug}\", paths under openspec/changes/{slug}/), then submit the whole updated proposal. The platform checks that the selected MR still has this base before it writes.",
                selected_target["merge_request_id"].as_str().unwrap_or("?"),
                selected_target["expected_base_sha"].as_str().unwrap_or("?"),
            ));
        } else {
            prompt.push_str(&format!(
                "\nThis run revises the existing proposal for its review. Submit with slug \"{slug}\" exactly: the name is fixed, a rename asked for in the review changes the content, not the slug. Read the current files with get_file_content (ref \"agent/proposal/{session}/{slug}\", paths under openspec/changes/{slug}/), then resubmit the whole proposal with the changes."
            ));
        }
        if context["open_review_remarks"].as_array().is_some_and(|remarks| !remarks.is_empty()) {
            prompt.push_str(" Answer every open review issue below in submit_proposal.review_replies, a list of {\"comment_id\": <id>, \"reply\": <what the revision changed for this issue, or why it did not>}.\nOpen review issues:\n");
        }
        for remark in context["open_review_remarks"].as_array().into_iter().flatten() {
            prompt.push_str(&format!("comment_id {}: {}\n", remark["comment_id"].as_str().unwrap_or("?"), remark["body"].as_str().unwrap_or("")));
        }
    }
    prompt
}

impl Worker {
    /// Ends a run the platform did not end itself, with the tokens the model reported when it
    /// reported any. A run whose endpoint reported nothing carries no token numbers at all:
    /// unknown is not zero.
    async fn report_propose_terminal(&mut self, status: &str, summary: &str, outcome: &str) -> Result<()> {
        let mut arguments = json!({
            "repo_id": self.config.repository_id,
            "run_id": self.config.agent_run_id,
            "status": status,
            "summary": summary,
            "outcome": outcome,
        });
        self.add_terminal_usage(&mut arguments);
        self.mcp.call("mcp__transition_agent_run", arguments).await.map(|_| ()).context("report the propose run's outcome")
    }

    async fn checkpoint_propose(&mut self, checkpoint: &ProposeCheckpoint, reason: &str) -> Result<()> {
        let state = serde_json::to_vec(checkpoint).context("serialize the proposal loop state")?;
        let manifest = json!({
            "kind": "propose-loop",
            "schema_version": PROPOSE_CHECKPOINT_VERSION,
            "next_step": reason,
            "propose": {
                "session_id": checkpoint.session_id,
                "intent_sha": checkpoint.intent_sha,
                "spec_sha": checkpoint.spec_sha,
                "round": checkpoint.loop_state.rounds(),
                "request_key": checkpoint.last_request_key,
            }
        });
        let created = self.mcp.call("mcp__create_checkpoint", json!({
            "repo_id": self.config.repository_id,
            "run_id": self.config.agent_run_id,
            "task_id": self.config.agent_task_id,
            "schema_version": 1,
            "manifest": manifest,
            "artifacts": [{
                "path": "propose/state.json",
                "content_base64": base64::engine::general_purpose::STANDARD.encode(state),
                "content_type": "application/json",
                "required": true,
            }],
        })).await.context("publish the proposal loop checkpoint")?;
        let id = structured_result(&created).get("id").and_then(Value::as_str)
            .context("create_checkpoint returned no id")?;
        self.emit(HarnessEvent::CheckpointPublished { id: id.to_owned(), reason: reason.to_owned() });
        Ok(())
    }

    pub(super) async fn run_propose(&mut self) -> Result<()> {
        self.emit(HarnessEvent::Started { model: self.config.model_id.clone(), workspace: "(none: propose is read-only)".into() });
        self.mcp.initialize().await?;
        // Best effort: a run already `running` refuses the transition, which is as good.
        let _ = self.mcp.call("mcp__transition_agent_run", json!({ "repo_id": self.config.repository_id, "run_id": self.config.agent_run_id, "status": "running", "summary": "propose worker started" })).await;

        let mut tools: Vec<Value> = self.mcp.tools().await?.into_iter().filter(|tool| tool["function"]["name"].as_str().is_some_and(propose_mcp_tool_allowed)).map(compact_propose_tool).collect();
        if !tools.iter().any(|tool| tool["function"]["name"] == "mcp__submit_proposal") {
            bail!("the platform does not offer submit_proposal to this run; a proposal cannot be written");
        }
        tools.sort_by_key(|tool| tool["function"]["name"].as_str().unwrap_or("").to_owned());
        let specs: BTreeMap<String, ExploreToolSpec> = tools.iter().filter_map(|tool| Some((tool["function"]["name"].as_str()?.to_owned(), ExploreToolSpec::from_compact_tool(tool)))).collect();
        let offered: Vec<String> = tools.iter().filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned)).collect();

        // The conversation is found through this run's own task, never through what the model says.
        let context = self
            .mcp
            .call("mcp__get_proposal_context", json!({ "repo_id": self.config.repository_id, "agent_run_id": self.config.agent_run_id }))
            .await
            .context("read the conversation this run writes a proposal for")?["structuredContent"]
            .clone();
        let session_id = context["session_id"].as_str().context("the proposal context names no session")?.to_owned();
        if context["published_proposal"].is_object() {
            let outcome = published_proposal_outcome(&context["published_proposal"]);
            let summary = if outcome == "proposal_updated" {
                "the proposal revision was already published for this request"
            } else {
                "the proposal was already published for this request"
            };
            self.report_propose_terminal("completed", summary, outcome).await?;
            self.emit(HarnessEvent::Finished { outcome: outcome.into() });
            return Ok(());
        }

        let json_content_mode = self.config.model_tool_call_mode == ModelToolCallMode::OllamaJsonContent;
        let combined_notes = skills::combined_notes(self.config.skills.as_ref().and_then(|profile| profile.notes.as_deref()), &self.config.stage_skillsets);
        let selected_tools = skills::stage_skillset_tools(&self.config.stage_skillsets, &offered);
        let mut system_prompt = system_prompt_with_notes(combined_notes.as_deref(), json_content_mode);
        if !selected_tools.is_empty() {
            system_prompt.push_str(&format!("\n\nTools selected by the pinned stage skillsets and already available for this phase: {}.", selected_tools.join(", ")));
        }
        let mut checkpoint = match restore_propose_checkpoint(&context)? {
            Some(checkpoint) => checkpoint,
            None => new_propose_checkpoint(
                &context,
                system_prompt,
                propose_user_prompt(&context),
            )?,
        };
        if let Some(published) = &checkpoint.published_proposal {
            let outcome = published_proposal_outcome(published);
            let summary = if outcome == "proposal_updated" {
                "the proposal revision was published on its existing merge request"
            } else {
                "the proposal was written and its draft merge request opened"
            };
            self.report_propose_terminal("completed", summary, outcome).await?;
            self.emit(HarnessEvent::Finished { outcome: outcome.into() });
            return Ok(());
        }
        // A small model asks the person as an easy way out: the first question is answered with the request once.
        self.checkpoint_propose(&checkpoint, "started").await?;
        // The last tool call, when it failed: what the reminder to a model that fell silent should name.
        let round_limit = self.config.max_model_rounds.min(agent_controller_core::propose::MAX_ROUNDS);
        let deadline_rounds = self.config.skills.as_ref().and_then(|profile| profile.write_deadline_rounds).unwrap_or(agent_controller_core::propose::DEFAULT_WRITE_DEADLINE_ROUNDS);
        while let Some(round) = checkpoint.loop_state.begin_turn_with_limit(round_limit) {
            if checkpoint.loop_state.tool_calls() >= self.config.max_tool_calls {
                self.report_propose_terminal("failed", "the pinned profile tool-call limit was reached", "tool_call_limit").await.ok();
                self.emit(HarnessEvent::Finished { outcome: "tool_call_limit".into() });
                bail!("proposal stopped at the pinned profile tool-call limit ({})", self.config.max_tool_calls);
            }
            self.emit(HarnessEvent::ModelTurnStarted { round });
            // The last rounds allow only what ends the run (REQ-HTE-002): a model that only reads is told so once, and may call nothing
            // else; a call outside the narrowed set is refused. The tool list sent to the model stays the one of the earlier rounds: the
            // provider's prefix cache is keyed on it, and a changed list loses the cache of the whole request (`evidence/cache-3-2.md`).
            let (tools_now, offered_now): (Vec<Value>, Vec<String>) = if agent_controller_core::propose::in_write_deadline(round, round_limit, deadline_rounds) {
                checkpoint.loop_state.announce_write_deadline(deadline_rounds);
                (tools.clone(), offered.iter().filter(|name| agent_controller_core::propose::write_deadline_tool_allowed(name)).cloned().collect())
            } else {
                (tools.clone(), offered.clone())
            };
            let turn = match self.managed_model_turn("propose", checkpoint.loop_state.messages(), &tools_now, agent_controller_core::propose::tool_choice(json_content_mode)).await {
                Ok(turn) => turn,
                Err(error) => {
                    let error = with_provider_class(error, self.repo_wait_limit_seconds);
                    if let Some(failure) = attempt_failure_of(&error).filter(|failure| matches!(failure.class, "provider_unavailable" | "request_too_large")) {
                        self.report_terminal_with("failed", &failure.text, "failed", Some((failure.class, failure.data.clone()))).await.ok();
                    } else if error.chain().any(|cause| cause.is::<UsageRecordFailed>()) {
                        // The model answered; the platform could not record the usage. Not the provider's failure.
                        self.report_propose_terminal("failed", "the model answered, but the platform could not record the usage of its response", "usage_record_failed").await.ok();
                    } else {
                        self.report_propose_terminal("failed", "the model endpoint failed before a proposal was written", "model_endpoint_failed").await.ok();
                    }
                    return Err(error);
                }
            };
            checkpoint.last_request_key = Some(turn.request_key.clone());
            // What the model wrote is kept, cut to a readable length: a run that ends without a proposal
            // must be able to say what it wrote instead.
            if !turn.text.trim().is_empty() {
                self.emit(HarnessEvent::ModelText { text: truncate_chars(turn.text.trim(), 600) });
                checkpoint.last_words = truncate_chars(turn.text.trim(), 300);
            }
            if turn.tool_calls.is_empty() {
                // Prose is not a proposal. Say so; a model whose last call failed gets one more chance,
                // with the error named, because a small model often falls silent after an error.
                if checkpoint.loop_state.nudge_after_text(&turn.text) {
                    self.checkpoint_propose(&checkpoint, "after_model_text").await?;
                    continue;
                }
                let summary = if checkpoint.last_words.is_empty() { "the model wrote no proposal".to_owned() } else { format!("the model wrote no proposal; its last words: {}", checkpoint.last_words) };
                self.report_propose_terminal("failed", &summary, "no_proposal").await.ok();
                self.emit(HarnessEvent::Finished { outcome: "no_proposal".into() });
                bail!("the model wrote no proposal");
            }
            // What a small model wrote is made into what the endpoint accepts before it goes into the
            // history: the name of an offered tool, and arguments that are one object.
            let mut tool_calls = turn.tool_calls;
            for call in &mut tool_calls {
                // A small model writes the name without its prefix or in another letter case; it means the
                // tool the worker offered. Anything that is not an offered tool stays as written and is refused.
                if let Some(offered_name) = canonical_offered_tool_name(&call.name, &offered_now) {
                    call.name = offered_name.to_owned();
                }
                call.arguments = object_arguments(&call.arguments);
            }
            checkpoint.loop_state.append_assistant_calls(
                (!turn.text.is_empty()).then_some(turn.text.as_str()),
                tool_calls.iter().map(|call| json!({ "id": call.id, "type": "function", "function": { "name": call.name, "arguments": call.arguments.to_string() } })).collect(),
            );
            for call in tool_calls {
                let tool_started = std::time::Instant::now();
                let allowed = propose_mcp_tool_allowed(&call.name) && offered_now.contains(&call.name);
                let mut terminal_submission = None;
                let mut stopped_for_no_progress = None;
                let content = if allowed && call.name == "mcp__request_proposal_input" && !checkpoint.challenged {
                    checkpoint.challenged = true;
                    let request = context["messages"].as_array().into_iter().flatten().find_map(|m| m["text"].as_str()).unwrap_or("");
                    let reminder = format!(
                        "Before you ask: the request in the conversation is: \"{}\". If it names something to build or change, that is enough: write the proposal now (allocate_requirement_ids, then one call to submit_proposal). Call request_proposal_input again only if you cannot write even one requirement from it.",
                        truncate_chars(request, 400)
                    );
                    self.journal_tool_call(&call.name, &call.id, &call.arguments, Err(&reminder), tool_started);
                    self.emit(HarnessEvent::ProposeTool { round, name: call.name.clone(), call_id: call.id.clone(), arguments: call.arguments.clone(), ok: false, error: Some(reminder.clone()) });
                    json!({ "error": reminder }).to_string()
                } else if !allowed {
                    let error = format!("tool {} does not exist or is outside what a proposal run may call; the tools you can call are: {}", call.name, offered_now.join(", "));
                    self.journal_tool_call(&call.name, &call.id, &call.arguments, Err(&error), tool_started);
                    self.emit(HarnessEvent::ProposeTool { round, name: call.name.clone(), call_id: call.id.clone(), arguments: call.arguments.clone(), ok: false, error: Some(error.clone()) });
                    json!({ "error": error }).to_string()
                } else {
                    let spec = &specs[&call.name];
                    match prepare_explore_arguments(spec, &call.arguments) {
                        Err(hint) => {
                            self.journal_tool_call(&call.name, &call.id, &call.arguments, Err(&hint), tool_started);
                            self.emit(HarnessEvent::ProposeTool { round, name: call.name.clone(), call_id: call.id.clone(), arguments: call.arguments.clone(), ok: false, error: Some(hint.clone()) });
                            json!({ "error": hint }).to_string()
                        }
                        Ok(mut arguments) => {
                            // The worker owns every identifier: whatever the model sent for them is replaced.
                            if let Value::Object(map) = &mut arguments {
                                map.insert("repo_id".into(), json!(self.config.repository_id));
                                if matches!(call.name.as_str(), "mcp__submit_proposal" | "mcp__request_proposal_input") {
                                    map.insert("session_id".into(), json!(session_id));
                                    map.insert("agent_run_id".into(), json!(self.config.agent_run_id));
                                    let key = if call.name == "mcp__submit_proposal" { "proposal" } else { "input" };
                                    map.insert("client_event_id".into(), json!(format!("{key}:{}", self.config.agent_run_id)));
                                }
                                if call.name == "mcp__submit_proposal" {
                                    if !self.config.repository_change_id.is_empty() {
                                        map.insert("repository_change_id".into(), json!(self.config.repository_change_id));
                                    }
                                    map.insert("agent_task_id".into(), json!(self.config.agent_task_id));
                                }
                            }
                            let result = self.mcp.call(&call.name, arguments.clone()).await;
                            let failure_text = result.as_ref().err().map(ToString::to_string);
                            self.journal_tool_call(&call.name, &call.id, &arguments, match (&result, failure_text.as_deref()) { (Ok(value), _) => Ok(value), (Err(_), error) => Err(error.unwrap_or("tool failed")) }, tool_started);
                            self.emit(HarnessEvent::ProposeTool { round, name: call.name.clone(), call_id: call.id.clone(), arguments: arguments.clone(), ok: result.is_ok(), error: result.as_ref().err().map(|error| truncate_chars(&error.to_string(), 500)) });
                            match result {
                                Err(error) => json!({ "error": error.to_string() }).to_string(),
                                Ok(value) => {
                                    let structured = value["structuredContent"].clone();
                                    if call.name == "mcp__submit_proposal" {
                                        let outcome = structured["outcome"].as_str().unwrap_or("").to_owned();
                                        let attempt = structured["attempt"].as_i64().unwrap_or(0);
                                        let problems = structured["problems"].as_array().cloned().unwrap_or_default();
                                        let merge_request_id = structured["merge_request_id"].as_str().map(str::to_owned);
                                        self.emit(HarnessEvent::ProposeSubmission { outcome: outcome.clone(), attempt, problems: problems.clone(), merge_request_id: merge_request_id.clone() });
                                        match outcome.as_str() {
                                            // `updated`: a review follow-up's revision landed on the proposal's own merge request.
                                            "created" | "updated" => {
                                                checkpoint.published_proposal = Some(structured.clone());
                                                terminal_submission = Some(published_proposal_outcome(&structured));
                                            }
                                            // The platform has ended the run itself; there is nothing more to report.
                                            "proposal_invalid" => terminal_submission = Some("proposal_invalid"),
                                            _ => {}
                                        }
                                        truncate_chars(&structured.to_string(), PROPOSE_MAX_TOOL_OUTPUT_CHARS)
                                    } else if call.name == "mcp__request_proposal_input" {
                                        let questions: Vec<String> = arguments["questions"].as_array().into_iter().flatten().filter_map(|q| q.as_str().map(str::to_owned)).collect();
                                        self.emit(HarnessEvent::ProposeInputRequested { questions });
                                        self.emit(HarnessEvent::Finished { outcome: "needs_input".into() });
                                        return Ok(());
                                    } else if structured.is_object() {
                                        stopped_for_no_progress = checkpoint.no_progress.observe("propose", &call.name, &arguments, &structured)
                                            .map(|fingerprint| (fingerprint, checkpoint.no_progress.repeats));
                                        // A file page larger than the default is the deployment's choice (`skills.file_page_chars`): the cut
                                        // below must not clip the JSON of a page that was allowed.
                                        let page_chars = self.config.skills.as_ref().and_then(|profile| profile.file_page_chars).unwrap_or(agent_controller_core::DEFAULT_FILE_PAGE_CHARS);
                                        truncate_chars(&super::explore::render_explore_result(&call.name, &arguments, &value, page_chars), PROPOSE_MAX_TOOL_OUTPUT_CHARS.max(page_chars.saturating_mul(2).saturating_add(1024)))
                                    } else {
                                        truncate_chars(&value.to_string(), PROPOSE_MAX_TOOL_OUTPUT_CHARS)
                                    }
                                }
                            }
                        }
                    }
                };
                checkpoint.loop_state.append_tool_result(&call.id, &call.name, content);
                if matches!(terminal_submission, Some("proposal_created" | "proposal_updated")) {
                    self.checkpoint_propose(&checkpoint, "after_tool_result").await?;
                    let outcome = terminal_submission.expect("matched terminal publication");
                    let summary = if outcome == "proposal_updated" {
                        "the proposal revision was published on its existing merge request"
                    } else {
                        "the proposal was written and its draft merge request opened"
                    };
                    self.report_propose_terminal("completed", summary, outcome).await?;
                    self.emit(HarnessEvent::Finished { outcome: outcome.into() });
                    return Ok(());
                }
                if let Some((fingerprint, repeated_calls)) = stopped_for_no_progress {
                    self.emit(HarnessEvent::NoProgress { stage: "propose".into(), tool: call.name, fingerprint, repeated_calls });
                    self.checkpoint_propose(&checkpoint, "proposal_no_progress").await?;
                    self.report_propose_terminal("failed", "proposal stopped after repeated read-only observations", "no_progress").await?;
                    self.emit(HarnessEvent::Finished { outcome: "no_progress".into() });
                    return Ok(());
                }
                if terminal_submission == Some("proposal_invalid") {
                    self.emit(HarnessEvent::Finished { outcome: "proposal_invalid".into() });
                    return Ok(());
                }
            }
            self.checkpoint_propose(&checkpoint, "after_tool_result").await?;
        }
        self.report_propose_terminal("failed", &format!("no proposal was written within {round_limit} rounds"), "no_proposal").await.ok();
        self.emit(HarnessEvent::Finished { outcome: "no_proposal".into() });
        bail!("no proposal was written within {round_limit} rounds")
    }
}

#[cfg(test)]
mod tests {
    use super::super::explore::tests::serve;
    use super::*;
    use std::{net::SocketAddr, path::PathBuf, sync::Arc, sync::Mutex};

    type Calls = Arc<Mutex<Vec<(String, Value)>>>;

    fn context() -> Value {
        json!({
            "session_id": "session-9", "task_id": "task-1", "instruction": "Write the proposal for the model display",
            "intent_sha": "intent-v1", "spec_sha": "spec-v1",
            "resume_checkpoint": null,
            "published_proposal": null,
            "messages": [{"sequence": 1, "actor_subject": "human", "text": "Show the model under an answer"}],
        })
    }

    fn tool(name: &str, properties: Value, required: &[&str]) -> Value {
        json!({"name": name, "description": format!("The {name} tool. It does things."), "inputSchema": {"type": "object", "properties": properties, "required": required}})
    }

    /// A platform stand-in: the propose tools, plus write tools the worker must never reach.
    /// `submissions` is what `submit_proposal` answers, one per call.
    async fn platform(submissions: Vec<Value>) -> (SocketAddr, Calls) {
        platform_impl(submissions, false).await
    }

    async fn platform_with_usage_ack_loss(submissions: Vec<Value>) -> (SocketAddr, Calls) {
        platform_impl(submissions, true).await
    }

    async fn platform_impl(submissions: Vec<Value>, lose_first_usage_ack: bool) -> (SocketAddr, Calls) {
        let (address, calls, _) = platform_impl_with_resume(submissions, lose_first_usage_ack, None).await;
        (address, calls)
    }

    async fn platform_with_budget_denial(submissions: Vec<Value>) -> (SocketAddr, Calls, Arc<Mutex<Option<Value>>>) {
        platform_impl_with_resume(submissions, false, Some(2)).await
    }

    async fn platform_impl_with_resume(submissions: Vec<Value>, lose_first_usage_ack: bool, deny_admission_number: Option<usize>) -> (SocketAddr, Calls, Arc<Mutex<Option<Value>>>) {
        let calls: Calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let submissions = Arc::new(submissions);
        let saved_checkpoint: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let resume_checkpoint = saved_checkpoint.clone();
        let address = serve(move |path, body| {
            // The run's own record: its journal is on when a test says so (2.3).
            if path.ends_with("/agent-runs/run-1") {
                let on = test_lock(&seen).iter().any(|(name, value)| name == "test_journal_enabled" && value == &json!(true));
                return ("application/json", vec![], json!({"journal_enabled": on}).to_string());
            }
            if path.ends_with("/journal-state") {
                test_lock(&seen).push(("journal_state".into(), body));
                return ("application/json", vec![], json!({"journal_incomplete": false}).to_string());
            }
            if let Some((_, seq)) = path.split_once("/journal/") {
                let seq = seq.parse::<i64>().unwrap_or(0);
                // The server's rule for a run that is over (`agent_run_journal::put_entry`, proven there against the real server): an entry is
                // taken only up to the cursor the run announced. This stand-in only lets the worker meet that rule.
                let refused = {
                    let seen = test_lock(&seen);
                    seen.iter().any(|(name, _)| name == "test_run_over")
                        && !seen.iter().filter(|(name, _)| name == "journal_state").any(|(_, state)| state["cursor"].as_i64().is_some_and(|cursor| seq <= cursor))
                };
                if refused {
                    return ("application/json", vec![("X-Test-Status", "409 Conflict".to_owned())], "the run is over; it writes no more journal beyond its cursor".to_owned());
                }
                test_lock(&seen).push(("journal_entry".into(), json!({"seq": seq, "entry": body})));
                return ("application/json", vec![], json!({"recorded": true}).to_string());
            }
            if path.ends_with("/model-requests/admit") {
                let admission_number = {
                    let mut calls = test_lock(&seen);
                    calls.push(("admit_model_request".into(), body.clone()));
                    calls.iter().filter(|(name, _)| name == "admit_model_request").count()
                };
                return ("application/json", vec![], json!({"request_id":"request-1", "request_key":body.get("request_key"), "send_to_model":deny_admission_number != Some(admission_number), "request_state":"reserved", "reserved_tokens":100, "max_output_tokens":64}).to_string());
            }
            let id = body["id"].clone();
            let method = body["method"].as_str().unwrap_or("");
            let result = match method {
                "initialize" => json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
                "tools/list" => json!({"tools": [
                    tool("get_file_content", json!({"repo_id": {"type": "string"}, "path": {"type": "string"}}), &["repo_id", "path"]),
                    tool("allocate_requirement_ids", json!({"repo_id": {"type": "string"}, "system_id": {"type": "string"}, "prefix": {"type": "string"}, "count": {"type": "integer"}}), &["prefix"]),
                    tool("submit_proposal", json!({"repo_id": {"type": "string"}, "session_id": {"type": "string"}, "agent_run_id": {"type": "string"}, "client_event_id": {"type": "string"}, "repository_change_id": {"type": "string"}, "agent_task_id": {"type": "string"}, "slug": {"type": "string"}, "title": {"type": "string"}, "intent": {"type": "string"}, "proposal": {"type": "string"}, "design": {"type": "string"}, "tasks": {"type": "string"}, "specs": {"type": "array"}, "repair": {"type": "object"}}), &["repo_id", "session_id", "agent_run_id", "client_event_id"]),
                    tool("request_proposal_input", json!({"repo_id": {"type": "string"}, "session_id": {"type": "string"}, "agent_run_id": {"type": "string"}, "client_event_id": {"type": "string"}, "questions": {"type": "array"}}), &["repo_id", "session_id", "agent_run_id", "client_event_id", "questions"]),
                    tool("get_proposal_context", json!({"repo_id": {"type": "string"}, "agent_run_id": {"type": "string"}}), &["repo_id", "agent_run_id"]),
                    tool("create_checkpoint", json!({"repo_id": {"type": "string"}, "run_id": {"type": "string"}, "task_id": {"type": "string"}, "schema_version": {"type": "integer"}, "manifest": {"type": "object"}, "artifacts": {"type": "array"}}), &["repo_id", "run_id", "task_id", "schema_version", "manifest"]),
                    tool("propose_file_change", json!({"repo_id": {"type": "string"}}), &["repo_id"]),
                    tool("open_merge_request", json!({"repo_id": {"type": "string"}}), &["repo_id"]),
                    tool("transition_agent_run", json!({"repo_id": {"type": "string"}}), &["repo_id"]),
                    tool("record_agent_run_usage", json!({"repo_id": {"type": "string"}, "run_id": {"type": "string"}, "request_key": {"type": "string"}, "origin": {"type": "string"}, "deployment_catalog_entity_id": {"type": "string"}, "input_tokens": {"type": "integer"}, "output_tokens": {"type": "integer"}, "request_outcome": {"type": "string", "enum": ["success", "transient_failure", "permanent_failure", "unknown"]}}), &["repo_id", "run_id", "request_key", "origin", "request_outcome"]),
                ]}),
                "tools/call" => {
                    let name = body["params"]["name"].as_str().unwrap_or("").to_owned();
                    let arguments = body["params"]["arguments"].clone();
                    let submitted = {
                        let mut seen = seen.lock().unwrap();
                        seen.push((name.clone(), arguments.clone()));
                        seen.iter().filter(|(n, _)| n == "submit_proposal").count()
                    };
                    if name == "record_agent_run_usage" && test_lock(&seen).iter().any(|(n, _)| n == "test_usage_report_fails") {
                        return ("application/json", vec![("Mcp-Session-Id", "test-session".to_owned())], "the platform could not write the usage".to_owned());
                    }
                    if name == "record_agent_run_usage" && lose_first_usage_ack && test_lock(&seen).iter().filter(|(n, _)| n == "record_agent_run_usage").count() == 1 {
                        return ("application/json", vec![("Mcp-Session-Id", "test-session".to_owned())], "not a JSON-RPC acknowledgement after usage was durably recorded".to_owned());
                    }
                    match name.as_str() {
                        "get_proposal_context" => {
                            let mut context = context();
                            if let Some((_, target)) = test_lock(&seen).iter().find(|(name, _)| name == "test_revision_context") {
                                context["proposal_slug"] = json!("show-model");
                                context["revision_target"] = target.clone();
                            }
                            if let Some(checkpoint) = test_lock(&resume_checkpoint).clone() {
                                context["resume_checkpoint"] = checkpoint;
                            }
                            json!({"structuredContent": context})
                        },
                        "create_checkpoint" => {
                            *test_lock(&resume_checkpoint) = Some(json!({"manifest": arguments["manifest"], "artifacts": arguments["artifacts"]}));
                            json!({"structuredContent": {"id": format!("checkpoint-{submitted}")}})
                        },
                        // A file named `big-*` is a long read of an immutable source: the kind of result the masking replaces.
                        "get_file_content" if arguments["path"].as_str().is_some_and(|path| path.starts_with("big-")) => json!({"structuredContent": {
                            "path": arguments["path"], "source_sha": "a".repeat(40), "content": "a line of the file\n".repeat(150),
                            "start_line": 1, "end_line": 150, "total_lines": 150, "truncated": false,
                        }}),
                        // A file named `huge-*` is longer than the cut a propose tool result gets (6000 characters).
                        "get_file_content" if arguments["path"].as_str().is_some_and(|path| path.starts_with("huge-")) => json!({"structuredContent": {
                            "path": arguments["path"], "source_sha": "a".repeat(40), "content": "a line of the file\n".repeat(400),
                            "start_line": 1, "end_line": 400, "total_lines": 400, "truncated": false,
                        }}),
                        "get_file_content" => json!({"structuredContent": {"path": "seed.txt", "content": "seed"}}),
                        "allocate_requirement_ids" => json!({"structuredContent": {"ids": ["REQ-TST-001"]}}),
                        "submit_proposal" => {
                            let answer = submissions.get(submitted - 1).or_else(|| submissions.last()).cloned().unwrap_or(json!({"outcome": "created"}));
                            // The platform ends a propose run inside the call that is answered `proposal_invalid`.
                            if answer["outcome"] == "proposal_invalid" && test_lock(&seen).iter().any(|(n, _)| n == "test_platform_ends_the_run") {
                                test_lock(&seen).push(("test_run_over".into(), json!(true)));
                            }
                            json!({"structuredContent": answer})
                        }
                        "request_proposal_input" => json!({"structuredContent": {"event_id": "e-1", "run_outcome": "needs_input"}}),
                        "record_agent_run_usage" => json!({"structuredContent": {"created": false}}),
                        _ => json!({"structuredContent": {}}),
                    }
                }
                _ => json!({}),
            };
            let reply = if method == "notifications/initialized" { String::new() } else { json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string() };
            ("application/json", vec![("Mcp-Session-Id", "test-session".to_owned())], reply)
        })
        .await;
        (address, calls, saved_checkpoint)
    }

    /// A scripted model: request N gets `turns[N]` (a tool call, or a final text). When `usage` is
    /// given every reply reports it, the way an endpoint that counts tokens does.
    async fn scripted_model(turns: Vec<Result<&'static str, (&'static str, Value)>>, usage: Option<(u64, u64)>) -> (SocketAddr, Arc<Mutex<Vec<Value>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let record = requests.clone();
        let turns = Arc::new(turns);
        let address = serve(move |_path, body| {
            let index = {
                let mut requests = record.lock().unwrap();
                requests.push(body);
                requests.len() - 1
            };
            let turn = turns.get(index).or_else(|| turns.last()).unwrap();
            let delta = match turn {
                Ok(text) => json!({"choices": [{"delta": {"content": text}}]}),
                Err((name, arguments)) => json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("call_{index}"), "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
            };
            let usage_chunk = usage.map(|(input, output)| format!("data: {}\n\n", json!({"choices": [], "usage": {"prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output}}))).unwrap_or_default();
            ("text/event-stream", vec![], format!("data: {delta}\n\n{usage_chunk}data: [DONE]\n\n"))
        })
        .await;
        (address, requests)
    }

    async fn scripted_model_with_usage(turns: Vec<Result<&'static str, (&'static str, Value)>>, usage: Vec<Option<(u64, u64)>>, platform_calls: Option<Calls>) -> (SocketAddr, Arc<Mutex<Vec<Value>>>) {
        let usage = usage.into_iter().map(|counters| counters.map(|(input, output)| json!({"prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output}))).collect();
        scripted_model_with_usage_payloads(turns, usage, platform_calls).await
    }

    async fn scripted_model_with_usage_payloads(turns: Vec<Result<&'static str, (&'static str, Value)>>, usage: Vec<Option<Value>>, platform_calls: Option<Calls>) -> (SocketAddr, Arc<Mutex<Vec<Value>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let record = requests.clone();
        let turns = Arc::new(turns);
        let usage = Arc::new(usage);
        let address = serve(move |_path, mut body| {
            let index = {
                if let Some(calls) = &platform_calls
                    && let Some(fields) = body.as_object_mut() {
                        fields.insert("_usage_reports_before_request".into(), json!(test_lock(calls).iter().filter(|(name, _)| name == "record_agent_run_usage").count()));
                        fields.insert("_admissions_before_request".into(), json!(test_lock(calls).iter().filter(|(name, _)| name == "admit_model_request").count()));
                    }
                let mut requests = test_lock(&record);
                requests.push(body);
                requests.len() - 1
            };
            let Some(turn) = turns.get(index).or_else(|| turns.last()) else {
                return ("text/event-stream", vec![], "data: [DONE]\n\n".to_owned());
            };
            let delta = match turn {
                Ok(text) => json!({"choices": [{"delta": {"content": text}}]}),
                Err((name, arguments)) => json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("call_{index}"), "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
            };
            let usage_chunk = usage.get(index).and_then(Option::as_ref).map(|usage| format!("data: {}\n\n", json!({"choices": [], "usage": usage}))).unwrap_or_default();
            ("text/event-stream", vec![], format!("data: {delta}\n\n{usage_chunk}data: [DONE]\n\n"))
        }).await;
        (address, requests)
    }

    fn config(model: SocketAddr, mcp: SocketAddr) -> WorkerConfig {
        WorkerConfig {
            mode: WorkerMode::Propose,
            repository_id: "repo-1".into(),
            agent_run_id: "run-1".into(),
            agent_task_id: "task-1".into(),
            repository_change_id: "rc-1".into(),
            platform_url: format!("http://{mcp}"),
            platform_token: "grant".into(),
            repository_url: String::new(),
            base_ref: "master".into(),
            publish_base_ref: "master".into(),
            review_fix: None,
            workspace: PathBuf::from("/nonexistent/propose-never-touches-the-disk"),
            model_url: format!("http://{model}"),
            model_id: "test-model".into(),
            model_api_key: "k".into(),
            model_tool_call_mode: ModelToolCallMode::Standard, gateway_mode: GatewayMode::Direct, model_request_timeout: std::time::Duration::from_secs(180),
            max_model_rounds: 32, max_tool_calls: 256,
            task_prompt: "Write the proposal".into(),
            check_command: Vec::new(),
            compile_check_command: Vec::new(),
            proof_stages: Vec::new(), evidence_test_command: Vec::new(), validation_image: None,
            allowed_commands: Vec::new(),
            max_command_seconds: 60,
            command_hard_cap_seconds: 3600,
            tls_insecure: false,
            skills: None,
            stage_skillsets: Vec::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None,
        }
    }

    async fn run(config: WorkerConfig) -> (anyhow::Result<()>, Vec<Value>) {
        let mut worker = Worker::new(config).unwrap();
        let sink = Arc::new(Mutex::new(Vec::new()));
        worker.sink = Some(sink.clone());
        let result = worker.run().await;
        let events = sink.lock().unwrap().clone();
        (result, events)
    }

    fn names(calls: &Calls) -> Vec<String> {
        calls.lock().unwrap().iter().map(|(name, _)| name.clone()).collect()
    }

    fn arguments_of(calls: &Calls, tool: &str) -> Vec<Value> {
        calls.lock().unwrap().iter().filter(|(name, _)| name == tool).map(|(_, args)| args.clone()).collect()
    }

    fn a_submission() -> Value {
        json!({"slug": "show-model", "title": "Show the model", "intent": "i", "proposal": "p", "design": "d", "tasks": "t", "specs": [{"capability": "model-display", "content": "c"}]})
    }

    fn terminal(calls: &Calls) -> Option<Value> {
        arguments_of(calls, "transition_agent_run").into_iter().rev().find(|args| args["status"] != "running")
    }

    #[tokio::test]
    async fn a_proposal_provider_failure_is_reported_for_the_existing_retry_chain() {
        for status in ["408 Request Timeout", "429 Too Many Requests", "503 Service Unavailable", "401 Unauthorized", "400 Bad Request"] {
            let (mcp, calls) = platform(vec![]).await;
            let model = serve(move |_, _| (
                "application/json",
                vec![("X-Test-Status", status.to_owned()), ("Retry-After", "120".into())],
                json!({"error": {"message": "provider could not answer"}}).to_string(),
            )).await;
            let (result, _) = run(config(model, mcp)).await;
            assert!(result.is_err(), "{status}");
            let report = terminal(&calls).expect("the worker must report its model failure");
            assert_eq!(report["status"], "failed", "{status}: {report}");
            if status.starts_with("4") && !status.starts_with("408") && !status.starts_with("429") {
                assert_eq!(report["outcome"], "model_endpoint_failed");
                assert!(report.get("failure").is_none(), "permanent request/auth errors are not retried");
            } else {
                assert_eq!(report["outcome"], "failed", "{status}: {report}");
                assert_eq!(report["failure"]["class"], "provider_unavailable", "{status}: {report}");
                assert_eq!(report["failure"]["data"]["retry_after_seconds"], 120);
            }
            assert_eq!(arguments_of(&calls, "transition_agent_run").iter().filter(|value| value["status"] == "failed").count(), 1);
        }
    }

    #[tokio::test]
    async fn a_proposal_model_connection_failure_is_retryable() {
        let (mcp, calls) = platform(vec![]).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let (result, _) = run(config(address, mcp)).await;
        assert!(result.is_err());
        let report = terminal(&calls).expect("the connection failure must be reported");
        assert_eq!(report["outcome"], "failed", "{report}");
        assert_eq!(report["failure"]["class"], "provider_unavailable", "{report}");
    }

    #[tokio::test]
    async fn a_proposal_run_reads_then_submits_and_the_worker_owns_every_identifier_and_ends_the_run_once() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-7"})]).await;
        let mut submission = a_submission();
        // What a small model types for identifiers it must not choose.
        submission["repo_id"] = json!("not-the-repo");
        submission["session_id"] = json!("not-the-session");
        submission["agent_run_id"] = json!("not-the-run");
        submission["client_event_id"] = json!("chosen-by-the-model");
        let (model, requests) = scripted_model(
            vec![
                Err(("mcp__get_file_content", json!({"repo_id": "wrong", "path": "seed.txt"}))),
                Err(("mcp__allocate_requirement_ids", json!({"prefix": "TST", "count": 1}))),
                Err(("mcp__submit_proposal", submission)),
            ],
            Some((120, 30)),
        )
        .await;
        let (result, events) = run(config(model, mcp)).await;
        result.unwrap();
        // The conversation is read first, from the run's own task, and the model saw its messages.
        let order = names(&calls);
        let position = |tool: &str| order.iter().position(|n| n == tool).unwrap_or_else(|| panic!("{tool} in {order:?}"));
        assert!(position("get_proposal_context") < position("get_file_content"), "{order:?}");
        let user = requests.lock().unwrap()[0]["messages"][1]["content"].as_str().unwrap().to_owned();
        assert!(user.contains("message:1 human: Show the model under an answer") && user.contains("Write the proposal for the model display"), "{user}");
        assert_eq!(requests.lock().unwrap()[0]["tool_choice"], "required", "the native propose loop cannot accept a prose-only turn");
        // The identifiers are the worker's, whatever the model sent.
        let submitted = &arguments_of(&calls, "submit_proposal")[0];
        assert_eq!((submitted["repo_id"].as_str(), submitted["session_id"].as_str(), submitted["agent_run_id"].as_str(), submitted["client_event_id"].as_str()), (Some("repo-1"), Some("session-9"), Some("run-1"), Some("proposal:run-1")), "{submitted}");
        assert_eq!((submitted["repository_change_id"].as_str(), submitted["agent_task_id"].as_str()), (Some("rc-1"), Some("task-1")));
        assert_eq!(arguments_of(&calls, "get_file_content")[0]["repo_id"], "repo-1");
        // The run ends once, as completed, with the tokens the endpoint reported.
        let end = terminal(&calls).expect("the worker reports the outcome");
        assert_eq!((end["status"].as_str(), end["outcome"].as_str()), (Some("completed"), Some("proposal_created")));
        assert_eq!((end["input_tokens"].as_i64(), end["output_tokens"].as_i64(), end["usage_source"].as_str()), (Some(360), Some(90), Some("model-endpoint")), "three rounds of 120 and 30: {end}");
        assert!(events.iter().any(|e| e["event"] == "propose_submission" && e["outcome"] == "created" && e["merge_request_id"] == "mr-7"));
    }

    #[tokio::test]
    async fn a_proposal_stops_after_repeating_the_same_read_only_observation() {
        let (mcp, calls) = platform(vec![]).await;
        let read = Err(("mcp__get_file_content", json!({"repo_id": "repo-1", "path": "seed.txt"})));
        let (model, requests) = scripted_model(vec![read.clone(), read.clone(), read], Some((10, 2))).await;
        let (result, events) = run(config(model, mcp)).await;

        assert!(result.is_ok(), "no-progress is a terminal worker outcome: {result:?}");
        assert_eq!(requests.lock().unwrap().len(), 3, "worker must stop before a fourth model POST");
        assert!(events.iter().any(|event| event["event"] == "no_progress" && event["stage"] == "propose"));
        assert_eq!(terminal(&calls).expect("terminal run report")["outcome"], "no_progress");
    }

    fn offered_names(request: &Value) -> Vec<String> {
        let mut names: Vec<String> = request["tools"].as_array().into_iter().flatten().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect();
        names.sort();
        names
    }

    /// `n` reads of different files: a model that only reads and does not repeat itself, so the no-progress stop never fires.
    fn only_reads(n: usize) -> Vec<Result<&'static str, (&'static str, Value)>> {
        (0..n).map(|i| Err(("mcp__get_file_content", json!({"repo_id": "repo-1", "path": format!("file-{i}.txt")})))).collect()
    }

    /// REQ-HTE-002. The loop here is the real `run_propose` against a scripted model: the request of round
    /// `limit − k + 1` offers only the tools that end the run, the first such request carries one message
    /// saying so, and the rounds before it are untouched.
    #[tokio::test]
    async fn the_last_rounds_of_a_run_that_only_reads_keep_the_tool_list_and_announce_the_deadline() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-1"})]).await;
        let mut turns = only_reads(17);
        turns.push(Err(("mcp__submit_proposal", a_submission())));
        let (model, requests) = scripted_model(turns, None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 18, "17 reads, then the submission in round 18");
        let full = offered_names(&requests[0]);
        assert!(full.contains(&"mcp__get_file_content".to_owned()), "{full:?}");
        for (index, request) in requests.iter().enumerate().take(17) {
            assert_eq!(offered_names(request), full, "round {} is before the deadline", index + 1);
        }
        assert_eq!(offered_names(&requests[17]), full, "round 18 = limit 20 − k 3 + 1 keeps the tool list of the rounds before it (the provider's prefix cache)");
        let said = |request: &Value| request["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user" && m["content"].as_str().is_some_and(|c| c.contains("The rounds are ending"))).count();
        assert_eq!((said(&requests[16]), said(&requests[17])), (0, 1), "the message arrives with the first narrowed request");
        assert_eq!(arguments_of(&calls, "get_file_content").len(), 17);
    }

    /// A model that goes on reading inside the deadline is refused: the narrowed list is what it may call, not only what it sees.
    #[tokio::test]
    async fn a_read_asked_for_inside_the_write_deadline_never_reaches_the_platform() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, requests) = scripted_model(only_reads(25), None).await;
        let (result, events) = run(config(model, mcp)).await;

        assert!(result.is_err(), "the run ends without a proposal");
        assert_eq!(requests.lock().unwrap().len(), 20);
        assert_eq!(arguments_of(&calls, "get_file_content").len(), 17, "rounds 18 to 20 asked for a read and got a refusal");
        assert_eq!(events.iter().filter(|e| e["event"] == "propose_tool" && e["ok"] == false).count(), 3);
        assert_eq!(terminal(&calls).expect("terminal run report")["outcome"], "no_proposal");
    }

    /// k is the deployment's setting (`skills.write_deadline_rounds`), not a constant of the build.
    #[tokio::test]
    async fn the_deadline_length_is_the_deployments_setting() {
        let (mcp, _) = platform(vec![]).await;
        let (model, requests) = scripted_model(only_reads(25), None).await;
        let mut config = config(model, mcp);
        config.skills = super::super::skills::parse_skills_profile(r#"{"max_chars":4000,"form":"native","write_deadline_rounds":5}"#).unwrap();
        let _ = run(config).await;

        let requests = requests.lock().unwrap();
        assert!(offered_names(&requests[14]).contains(&"mcp__get_file_content".to_owned()), "round 15 is before the deadline of 5");
        assert_eq!(offered_names(&requests[15]), offered_names(&requests[14]), "round 16 = 20 − 5 + 1 keeps the tool list; what changes is what a call may be");
        let said = |request: &Value| request["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user" && m["content"].as_str().is_some_and(|c| c.contains("The rounds are ending"))).count();
        assert_eq!((said(&requests[14]), said(&requests[15])), (0, 1), "and the message about the deadline arrives with round 16");
    }

    /// A model that writes its tool calls as JSON in its text gets no `tool_choice`; the deadline must not add one.
    #[tokio::test]
    async fn the_deadline_in_json_content_mode_adds_no_tool_choice_and_keeps_the_tools() {
        let (mcp, _) = platform(vec![]).await;
        let (model, requests) = scripted_model(only_reads(25), None).await;
        let mut config = config(model, mcp);
        config.model_tool_call_mode = ModelToolCallMode::OllamaJsonContent;
        let _ = run(config).await;

        let requests = requests.lock().unwrap();
        assert!(requests.iter().all(|request| request.get("tool_choice").is_none()), "json content mode never sends tool_choice");
        assert_eq!(offered_names(&requests[17]), offered_names(&requests[16]), "the tool list of round 18 is the one of round 17");
    }

    /// D2 through the real propose loop: a page the deployment asks for is shown whole (the 6000-character cut of a tool result does not clip
    /// its JSON), and without the setting the same read stays at the default page.
    #[tokio::test]
    async fn a_file_page_larger_than_the_default_reaches_the_propose_model_whole() {
        let page_seen = |file_page_chars: Option<usize>| async move {
            let (mcp, _) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
            let (model, requests) = scripted_model(vec![Err(("mcp__get_file_content", json!({"path": "huge-0.txt"}))), Err(("mcp__submit_proposal", a_submission()))], None).await;
            let mut config = config(model, mcp);
            let page = file_page_chars.map(|chars| format!(r#","file_page_chars":{chars}"#)).unwrap_or_default();
            config.skills = super::super::skills::parse_skills_profile(&format!(r#"{{"max_chars":4000,"form":"native"{page}}}"#)).unwrap();
            run(config).await.0.unwrap();
            let last = test_lock(&requests).last().unwrap().clone();
            let read = tool_results(&last).into_iter().next().unwrap();
            serde_json::from_str::<Value>(&read).unwrap_or_else(|error| panic!("the page is not valid JSON ({error}): {read}"))
        };
        let default = page_seen(None).await;
        assert_eq!((default["truncated"].clone(), default["end_line"].as_u64()), (json!(true), Some(161)), "{default}");
        let large = page_seen(Some(16 * 1024)).await;
        assert_eq!((large["truncated"].clone(), large["end_line"].as_u64()), (json!(false), Some(400)), "{}", large["end_line"]);
    }

    /// `n` reads of different long files, then the submission: a model that reads a lot and then writes.
    fn reads_then_submits(n: usize) -> Vec<Result<&'static str, (&'static str, Value)>> {
        let mut turns: Vec<_> = (0..n).map(|i| Err(("mcp__get_file_content", json!({"path": format!("big-{i}.txt")})))).collect();
        turns.push(Err(("mcp__submit_proposal", a_submission())));
        turns
    }

    fn tool_results(request: &Value) -> Vec<String> {
        request["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap_or_default().to_owned()).collect()
    }

    /// REQ-HTE-001, through the real propose loop and `managed_model_turn`: the request of round 6 holds a pointer where
    /// the older file reads were, with the path, the issued lines and the `source_sha` an exact re-read needs; the
    /// checkpoint the loop saved holds every read whole. REQ-HTE-003: the journal says how many were replaced.
    #[tokio::test]
    async fn old_file_reads_are_pointers_in_the_request_and_whole_in_the_checkpoint() -> anyhow::Result<()> {
        let (mcp, calls, saved_checkpoint) = platform_impl_with_resume(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-1"})], false, None).await;
        test_lock(&calls).push(("test_journal_enabled".into(), json!(true)));
        let (model, requests) = scripted_model(reads_then_submits(5), None).await;
        let mut config = config(model, mcp);
        config.masking = Some(agent_controller_core::MaskingProfile { window_rounds: 2, min_chars: 500 });
        run(config).await.0?;

        let requests = test_lock(&requests).clone();
        assert_eq!(requests.len(), 6);
        let results = tool_results(&requests[5]);
        assert_eq!(results.len(), 5);
        for old in &results[..3] {
            let pointer: Value = serde_json::from_str(old)?;
            assert_eq!(pointer["observation_masked"], true, "{old}");
            assert_eq!(pointer["source"]["source_sha"], "a".repeat(40));
            assert_eq!((pointer["source"]["start_line"].as_u64(), pointer["source"]["end_line"].as_u64()), (Some(1), Some(150)));
            assert!(pointer["source"]["path"].as_str().is_some_and(|path| path.starts_with("big-")));
            assert_eq!(pointer["arguments"]["path"], pointer["source"]["path"], "the arguments of an exact re-read");
        }
        for recent in &results[3..] {
            assert!(recent.contains("a line of the file") && !recent.contains("observation_masked"), "the last two rounds stay whole");
        }
        assert_eq!(tool_results(&requests[2]).iter().filter(|r| r.contains("observation_masked")).count(), 0, "nothing is older than the window in round 3");

        let checkpoint = test_lock(&saved_checkpoint).clone().expect("the loop saved a checkpoint");
        let bytes = base64::engine::general_purpose::STANDARD.decode(checkpoint["artifacts"][0]["content_base64"].as_str().unwrap())?;
        let state: ProposeCheckpoint = serde_json::from_slice(&bytes)?;
        let kept: Vec<&str> = state.loop_state.messages().iter().filter(|m| m["role"] == "tool").filter_map(|m| m["content"].as_str()).collect();
        assert!(kept.len() >= 5 && kept.iter().take(5).all(|content| content.contains("a line of the file") && !content.contains("observation_masked")), "the checkpoint keeps every read whole");

        let mut entries: Vec<(i64, Value)> = test_lock(&calls).iter().filter(|(name, _)| name == "journal_entry").map(|(_, value)| (value["seq"].as_i64().unwrap_or(0), value["entry"].clone())).collect();
        entries.sort_by_key(|(seq, _)| *seq);
        let counts: Vec<(i64, i64)> = entries.iter().filter(|(_, entry)| entry["kind"] == "model_request").map(|(_, entry)| (entry["body"]["observations_masked"].as_i64().unwrap_or(-1), entry["body"]["observation_chars_saved"].as_i64().unwrap_or(-1))).collect();
        assert_eq!(counts.iter().map(|(masked, _)| *masked).collect::<Vec<_>>(), [0, 0, 0, 1, 2, 3], "the journal counts the replaced results of every request");
        assert!(counts[5].1 > 3 * 2_000, "and the characters it saved: {counts:?}");
        Ok(())
    }

    /// Without a masking field on the deployment nothing is masked (the provider's prefix cache); with one, its window decides.
    #[tokio::test]
    async fn the_window_of_the_deployment_changes_what_the_request_holds() {
        let masked_in_last_request = |window: Option<usize>| async move {
            let (mcp, _) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
            let (model, requests) = scripted_model(reads_then_submits(5), None).await;
            let mut config = config(model, mcp);
            config.masking = window.map(|window_rounds| agent_controller_core::MaskingProfile { window_rounds, min_chars: 500 });
            run(config).await.0.unwrap();
            let last = test_lock(&requests).last().unwrap().clone();
            tool_results(&last).iter().filter(|result| result.contains("observation_masked")).count()
        };
        assert_eq!((masked_in_last_request(None).await, masked_in_last_request(Some(1)).await, masked_in_last_request(Some(2)).await, masked_in_last_request(Some(5)).await), (0, 4, 3, 0));
    }

    /// Live run 2026-10-15: a review follow-up's `submit_proposal` answered `updated` (the revision
    /// landed on the same merge request), the worker did not treat it as the end, the model wrote
    /// prose, and the run failed as `no_proposal` although the revision was published.
    #[tokio::test]
    async fn a_revision_that_the_platform_answers_updated_ends_the_run_as_completed() {
        let (mcp, calls) = platform(vec![json!({"outcome": "updated", "attempt": 1, "problems": [], "merge_request_id": "mr-7"})]).await;
        let expected_base = "a".repeat(40);
        test_lock(&calls).push(("test_revision_context".into(), json!({"merge_request_id": "mr-7", "expected_base_sha": expected_base})));
        let (model, requests) = scripted_model(vec![Err(("mcp__submit_proposal", a_submission()))], Some((10, 2))).await;
        let (result, events) = run(config(model, mcp)).await;
        result.unwrap();
        let sent = test_lock(&requests)[0].to_string();
        assert!(sent.contains("mr-7") && sent.contains(&"a".repeat(40)), "the actual model POST names the selected target and expected base: {sent}");
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 1, "the model is not asked for more after the revision landed");
        let end = terminal(&calls).expect("the worker reports the outcome");
        assert_eq!((end["status"].as_str(), end["outcome"].as_str()), (Some("completed"), Some("proposal_updated")), "{end}");
        assert!(events.iter().any(|e| e["event"] == "propose_submission" && e["outcome"] == "updated"));
    }

    #[tokio::test]
    async fn a_propose_tool_result_is_durable_before_the_next_model_request() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        let (model, _) = scripted_model(
            vec![
                Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
                Err(("mcp__submit_proposal", a_submission())),
            ],
            Some((10, 2)),
        ).await;
        run(config(model, mcp)).await.0.unwrap();

        let entries = calls.lock().unwrap().clone();
        let order = entries.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>();
        let result_position = order.iter().position(|name| *name == "get_file_content").unwrap();
        let checkpoint_position = entries.iter().position(|(name, args)| name == "create_checkpoint" && args["manifest"]["next_step"] == "after_tool_result").unwrap();
        let next_request_position = order.iter().rposition(|name| *name == "admit_model_request").unwrap();
        assert!(result_position < checkpoint_position && checkpoint_position < next_request_position, "{order:?}");
        let checkpoint = &entries[checkpoint_position].1;
        assert_eq!(checkpoint["manifest"]["propose"]["round"], 1);
        assert!(checkpoint["artifacts"].as_array().unwrap().iter().any(|artifact| artifact["path"] == "propose/state.json"));
    }

    #[tokio::test]
    async fn a_cold_propose_worker_resumes_the_saved_round_and_tool_result() {
        let (mcp, calls, saved_checkpoint) = platform_with_budget_denial(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "branch": "proposal-branch", "commit": "abc123", "merge_request_id": "mr-7"})]).await;
        let (model, requests) = scripted_model(
            vec![
                Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
                Err(("mcp__submit_proposal", a_submission())),
            ],
            Some((10, 2)),
        ).await;

        let (first, _) = run(config(model, mcp)).await;
        assert!(first.is_err(), "the second request was denied after the checkpoint");
        assert_eq!(test_lock(&requests).len(), 1, "denial must happen before another outbound model request");
        let checkpoint = test_lock(&saved_checkpoint).clone().expect("tool result checkpoint");
        let encoded = checkpoint["artifacts"][0]["content_base64"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        let state: ProposeCheckpoint = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(state.loop_state.rounds(), 1);
        assert!(state.last_request_key.as_deref().is_some_and(|key| key.starts_with("run-1:")));
        assert!(state.loop_state.messages().iter().any(|message| message["role"] == "tool" && message["content"].as_str().is_some_and(|text| text.contains("seed"))));

        let mut resumed = config(model, mcp);
        resumed.agent_run_id = "run-child".into();
        resumed.platform_token = "child-grant".into();
        let (result, events) = run(resumed).await;
        result.unwrap();

        let requests = test_lock(&requests);
        assert_eq!(requests.len(), 2);
        assert!(requests[1]["messages"].as_array().unwrap().iter().any(|message| message["role"] == "tool" && message["content"].as_str().is_some_and(|text| text.contains("seed"))), "the child must continue from the saved tool result: {}", requests[1]["messages"]);
        assert!(events.iter().any(|event| event["event"] == "model_turn_started" && event["round"] == 2), "the model round budget must continue: {events:?}");
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 1);
        let published = test_lock(&saved_checkpoint).clone().unwrap();
        let published_bytes = base64::engine::general_purpose::STANDARD.decode(published["artifacts"][0]["content_base64"].as_str().unwrap()).unwrap();
        let published_state: ProposeCheckpoint = serde_json::from_slice(&published_bytes).unwrap();
        assert_eq!(published_state.published_proposal.as_ref().unwrap()["merge_request_id"], "mr-7");
    }

    #[tokio::test]
    async fn a_published_proposal_in_the_checkpoint_is_not_submitted_again() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "branch": "proposal-branch", "commit": "abc123", "merge_request_id": "mr-7"})]).await;
        let (model, requests) = scripted_model(vec![Err(("mcp__submit_proposal", a_submission()))], Some((10, 2))).await;
        run(config(model, mcp)).await.0.unwrap();

        let mut resumed = config(model, mcp);
        resumed.agent_run_id = "run-child".into();
        resumed.platform_token = "child-grant".into();
        let (result, events) = run(resumed).await;
        result.unwrap();

        assert!(events.iter().any(|event| event["event"] == "finished" && event["outcome"] == "proposal_created"));
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 1);
        assert_eq!(test_lock(&requests).len(), 1, "a child run must not make another paid model request after publication");
    }

    /// agent-images-and-run-journal 2.3 (REQ-ARJ-009): a propose run journals too, not only the coding worker -- the request that went to
    /// the model, its answer with the call, and each tool call with what it asked and what came back, in the order they happened.
    #[tokio::test]
    async fn a_propose_run_with_a_journal_records_its_rounds_and_tool_calls() -> anyhow::Result<()> {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        test_lock(&calls).push(("test_journal_enabled".into(), json!(true)));
        let (model, requests) = scripted_model(vec![
            Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
            Err(("mcp__submit_proposal", a_submission())),
        ], None).await;
        run(config(model, mcp)).await.0?;

        let mut entries: Vec<(i64, Value)> = test_lock(&calls).iter().filter(|(name, _)| name == "journal_entry").map(|(_, value)| (value["seq"].as_i64().unwrap_or(0), value["entry"].clone())).collect();
        entries.sort_by_key(|(seq, _)| *seq);
        let kinds: Vec<(&str, i64)> = entries.iter().map(|(_, entry)| (entry["kind"].as_str().unwrap_or(""), entry["round"].as_i64().unwrap_or(0))).collect();
        assert_eq!(kinds, [("model_request", 1), ("model_response", 1), ("tool_call", 1), ("model_request", 2), ("model_response", 2), ("tool_call", 2)], "{entries:#?}");
        let sent = test_lock(&requests).clone();
        assert_eq!(entries[0].1["body"]["messages"], sent[0]["messages"], "the journal holds the messages the endpoint received");
        assert_eq!(entries[3].1["body"]["messages"], sent[1]["messages"]);
        assert_eq!(entries[0].1["body"]["origin"], "propose");
        let (first, second) = (&entries[2].1["body"], &entries[5].1["body"]);
        assert_eq!((first["name"].as_str(), first["ok"].as_bool()), (Some("mcp__get_file_content"), Some(true)));
        assert!(first["result"].to_string().contains("seed"), "{first}");
        assert_eq!(second["name"], "mcp__submit_proposal");
        assert_eq!(second["arguments"]["slug"], a_submission()["slug"], "the arguments the call was made with");
        Ok(())
    }

    /// The tail of a run the platform ended inside `submit_proposal` (`proposal_invalid`, stand run b7780376 lost seq 78): the platform's answer
    /// to the call is the last thing the run did, and it reaches the journal -- every `seq` the worker issued is there, and no gap is reported.
    #[tokio::test]
    async fn the_answer_that_ended_the_run_reaches_the_journal_and_no_gap_is_reported() -> anyhow::Result<()> {
        let (mcp, calls) = platform(vec![json!({"outcome": "proposal_invalid", "attempt": 2, "problems": [{"code": "source_not_seen"}]})]).await;
        test_lock(&calls).push(("test_journal_enabled".into(), json!(true)));
        test_lock(&calls).push(("test_platform_ends_the_run".into(), json!(true)));
        let (model, _) = scripted_model(vec![
            Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
            Err(("mcp__submit_proposal", a_submission())),
        ], None).await;
        run(config(model, mcp)).await.0?;

        let mut entries: Vec<(i64, Value)> = test_lock(&calls).iter().filter(|(name, _)| name == "journal_entry").map(|(_, value)| (value["seq"].as_i64().unwrap_or(0), value["entry"].clone())).collect();
        entries.sort_by_key(|(seq, _)| *seq);
        assert_eq!(entries.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), (1..=6).collect::<Vec<_>>(), "every entry the worker issued is there: {entries:#?}");
        let last = &entries[5].1["body"];
        assert_eq!((last["name"].as_str(), last["ok"].as_bool()), (Some("mcp__submit_proposal"), Some(true)));
        assert!(last["result"].to_string().contains("proposal_invalid"), "the answer of the platform is the tail: {last}");
        let states: Vec<Value> = test_lock(&calls).iter().filter(|(name, _)| name == "journal_state").map(|(_, value)| value.clone()).collect();
        assert_eq!(states, [json!({"cursor": 6})], "the worker announced the last seq it issued, and reported no gap");
        Ok(())
    }

    #[tokio::test]
    async fn every_propose_response_is_recorded_before_the_next_request_and_terminal_sums_them() -> anyhow::Result<()> {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        let (model, requests) = scripted_model_with_usage(
            vec![
                Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
                Err(("mcp__allocate_requirement_ids", json!({"prefix": "REQ-TST", "count": 1}))),
                Err(("mcp__submit_proposal", a_submission())),
            ],
            vec![Some((7, 3)), Some((11, 5)), Some((13, 2))],
            Some(calls.clone()),
        ).await;
        run(config(model, mcp)).await.0?;

        let reports = arguments_of(&calls, "record_agent_run_usage");
        assert_eq!(reports.len(), 3);
        assert_eq!(reports.iter().map(|args| (args.get("input_tokens").and_then(Value::as_i64), args.get("output_tokens").and_then(Value::as_i64))).collect::<Vec<_>>(), vec![(Some(7), Some(3)), (Some(11), Some(5)), (Some(13), Some(2))]);
        assert_eq!(test_lock(&requests).iter().map(|body| body.get("_usage_reports_before_request").and_then(Value::as_u64)).collect::<Vec<_>>(), vec![Some(0), Some(1), Some(2)]);
        assert_eq!(test_lock(&requests).iter().map(|body| body.get("_admissions_before_request").and_then(Value::as_u64)).collect::<Vec<_>>(), vec![Some(1), Some(2), Some(3)]);
        assert_eq!(reports.iter().filter_map(|args| args.get("request_key").and_then(Value::as_str)).collect::<std::collections::HashSet<_>>().len(), 3);
        let end = terminal(&calls).context("terminal transition")?;
        assert_eq!((end.get("input_tokens").and_then(Value::as_i64), end.get("output_tokens").and_then(Value::as_i64)), (Some(31), Some(10)));
        Ok(())
    }

    #[tokio::test]
    async fn lost_usage_ack_retries_same_key_without_repeating_paid_request() -> anyhow::Result<()> {
        let (mcp, calls) = platform_with_usage_ack_loss(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        let (model, requests) = scripted_model_with_usage(vec![Err(("mcp__submit_proposal", a_submission()))], vec![Some((7, 3))], None).await;
        run(config(model, mcp)).await.0?;
        let reports = arguments_of(&calls, "record_agent_run_usage");
        assert_eq!(reports.len(), 2);
        assert_eq!(reports.first(), reports.get(1));
        assert_eq!(test_lock(&requests).len(), 1);
        Ok(())
    }

    /// Ops task `d481e3a3`: the model answered and the platform could not write what the answer used. The run ends with a reason that names the
    /// platform's failure, never the model endpoint's, and its failure class is not the provider's.
    #[tokio::test]
    async fn a_failed_usage_report_is_not_reported_as_a_failed_model_endpoint() {
        let (mcp, calls) = platform(vec![]).await;
        test_lock(&calls).push(("test_usage_report_fails".into(), json!(true)));
        let (model, requests) = scripted_model_with_usage(vec![Err(("mcp__submit_proposal", a_submission()))], vec![Some((7, 3))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        let error = result.expect_err("a run whose usage cannot be recorded does not go on");
        assert!(format!("{error:#}").contains("persist model response usage"), "{error:#}");
        assert_eq!(test_lock(&requests).len(), 1, "the paid request was made once");
        let report = terminal(&calls).expect("the worker must report why it stopped");
        assert_eq!(report["status"], "failed", "{report}");
        assert_eq!(report["outcome"], "usage_record_failed", "{report}");
        let summary = report["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("usage") && !summary.contains("endpoint failed"), "{report}");
        assert!(report.get("failure").is_none(), "the provider's failure class is not put on a platform failure: {report}");
    }

    #[tokio::test]
    async fn partial_usage_is_unknown_while_terminal_totals_sum_known_responses() -> anyhow::Result<()> {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        let (model, requests) = scripted_model_with_usage_payloads(
            vec![
                Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
                Err(("mcp__allocate_requirement_ids", json!({"prefix": "REQ-TST", "count": 1}))),
                Err(("mcp__submit_proposal", a_submission())),
            ],
            vec![
                Some(json!({"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10})),
                Some(json!({"prompt_tokens": 11, "total_tokens": 16})),
                Some(json!({"prompt_tokens": 13, "completion_tokens": 2, "total_tokens": 15})),
            ],
            Some(calls.clone()),
        ).await;
        run(config(model, mcp)).await.0?;
        let reports = arguments_of(&calls, "record_agent_run_usage");
        assert_eq!(reports.len(), 3);
        let unknown = reports.get(1).context("second response report")?;
        assert!(unknown.get("input_tokens").is_none() && unknown.get("output_tokens").is_none());
        let end = terminal(&calls).context("terminal transition")?;
        assert_eq!((end.get("input_tokens").and_then(Value::as_i64), end.get("output_tokens").and_then(Value::as_i64)), (Some(20), Some(5)));
        let requests = test_lock(&requests);
        assert_eq!(requests.iter().map(|body| body.get("_usage_reports_before_request").and_then(Value::as_u64)).collect::<Vec<_>>(), vec![Some(0), Some(1), Some(2)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_model_that_reports_no_tokens_leaves_them_unknown_and_not_zero() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        let (model, _) = scripted_model(vec![Err(("mcp__submit_proposal", a_submission()))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        let unknown = arguments_of(&calls, "record_agent_run_usage");
        assert_eq!(unknown.len(), 1);
        assert!(unknown.first().is_some_and(|report| report.get("input_tokens").is_none() && report.get("output_tokens").is_none()));
        let end = terminal(&calls).unwrap();
        assert!(end.get("input_tokens").is_none() && end.get("output_tokens").is_none() && end.get("usage_source").is_none(), "unknown usage is absent, never 0: {end}");
    }

    /// The trap of task 3.1: the worker must not be handed the general set of write tools.
    #[tokio::test]
    async fn the_model_is_offered_only_reading_and_submitting_and_a_write_it_asks_for_anyway_never_reaches_the_platform() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": []})]).await;
        let (model, requests) = scripted_model(
            vec![
                Err(("mcp__propose_file_change", json!({"repo_id": "r", "new_branch": "x", "files": []}))),
                Err(("mcp__open_merge_request", json!({"repo_id": "r"}))),
                Err(("mcp__submit_proposal", a_submission())),
            ],
            None,
        )
        .await;
        let (result, events) = run(config(model, mcp)).await;
        result.unwrap();
        let offered: Vec<String> = requests.lock().unwrap()[0]["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_owned()).collect();
        assert!(offered.iter().all(|name| propose_mcp_tool_allowed(name)), "{offered:?}");
        assert!(!offered.iter().any(|n| n.contains("propose_file_change") || n.contains("open_merge_request") || n.contains("transition") || n.contains("get_proposal_context")), "{offered:?}");
        // Identifiers the worker owns are not even shown to the model.
        let submit = requests.lock().unwrap()[0]["tools"].as_array().unwrap().iter().find(|t| t["function"]["name"] == "mcp__submit_proposal").cloned().unwrap();
        let shown: Vec<&str> = submit["function"]["parameters"]["properties"].as_object().unwrap().keys().map(String::as_str).collect();
        assert!(shown.contains(&"tasks") && shown.contains(&"specs") && shown.contains(&"repair") && !shown.contains(&"session_id") && !shown.contains(&"agent_run_id") && !shown.contains(&"client_event_id"), "{shown:?}");
        let alloc = requests.lock().unwrap()[0]["tools"].as_array().unwrap().iter().find(|t| t["function"]["name"] == "mcp__allocate_requirement_ids").cloned().unwrap();
        assert!(alloc["function"]["parameters"]["properties"].get("system_id").is_none(), "the model never picks a System");
        assert!(!names(&calls).iter().any(|n| n == "propose_file_change" || n == "open_merge_request"), "{:?}", names(&calls));
        assert_eq!(events.iter().filter(|e| e["event"] == "propose_tool" && e["ok"] == false).count(), 2, "both refusals are in the trace");
    }

    #[tokio::test]
    async fn a_result_the_platform_sends_back_for_repair_reaches_the_model_and_the_repaired_one_ends_the_run() {
        let problems = json!([{"code": "source_not_seen", "subject": "Модель видна", "detail": "file seed.txt was not returned by any read tool of this run: read it first"}]);
        let missing_sources = json!([{"kind": "file", "reference": "seed.txt", "path": "seed.txt", "source_sha": null, "range": null}]);
        let (mcp, calls) = platform(vec![json!({"outcome": "repair", "attempt": 1, "candidate_hash": "candidate-1", "problems": problems, "missing_sources": missing_sources}), json!({"outcome": "created", "attempt": 2, "problems": []})]).await;
        let (model, requests) = scripted_model(vec![
            Err(("mcp__submit_proposal", a_submission())),
            Err(("mcp__get_file_content", json!({"path": "seed.txt"}))),
            Err(("mcp__submit_proposal", json!({"repair": {"expected_candidate_hash": "candidate-1", "patches": []}}))),
        ], None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        let messages = requests.lock().unwrap();
        let second = messages[1]["messages"].to_string();
        assert!(second.contains("source_not_seen") && second.contains("seed.txt") && second.contains("candidate-1"), "the model is told what to read and which candidate to repair: {second}");
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 2);
        assert_eq!(arguments_of(&calls, "get_file_content").len(), 1, "the worker reads a missing source before repair");
        let repair = &arguments_of(&calls, "submit_proposal")[1];
        assert_eq!(repair["repair"]["expected_candidate_hash"], "candidate-1");
        assert!(["slug", "title", "intent", "proposal", "design", "tasks", "specs"].iter().all(|field| repair.get(field).is_none()), "the worker does not rewrite the full candidate: {repair}");
        assert_eq!(terminal(&calls).unwrap()["outcome"], "proposal_created");
    }

    #[tokio::test]
    async fn when_the_platform_ends_the_run_as_proposal_invalid_the_worker_stops_and_reports_nothing_more() {
        let (mcp, calls) = platform(vec![json!({"outcome": "repair", "attempt": 1, "problems": []}), json!({"outcome": "proposal_invalid", "attempt": 2, "problems": []})]).await;
        let (model, requests) = scripted_model(vec![Err(("mcp__submit_proposal", a_submission()))], None).await;
        let (result, events) = run(config(model, mcp)).await;
        result.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 2, "no third submission");
        assert!(terminal(&calls).is_none(), "the platform ended the run itself: {:?}", arguments_of(&calls, "transition_agent_run"));
        assert!(events.iter().any(|e| e["event"] == "finished" && e["outcome"] == "proposal_invalid"));
    }

    #[tokio::test]
    async fn a_model_that_asks_for_input_ends_the_work_without_a_proposal_and_without_a_second_report() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, _) = scripted_model(vec![Err(("mcp__request_proposal_input", json!({"questions": ["Only new answers, or saved ones too?"]})))], None).await;
        let (result, events) = run(config(model, mcp)).await;
        result.unwrap();
        assert_eq!(arguments_of(&calls, "request_proposal_input")[0]["session_id"], "session-9");
        assert!(arguments_of(&calls, "submit_proposal").is_empty());
        assert!(terminal(&calls).is_none(), "the platform completes the run when it records the request");
        assert!(events.iter().any(|e| e["event"] == "propose_input_requested"));
    }

    /// How a model is coached is its deployment's setting: the notes arrive with the Job as the skills
    /// profile and go into the system message of the run.
    #[tokio::test]
    async fn the_notes_of_the_deployment_reach_the_system_message_of_a_proposal_run() {
        let (mcp, _) = platform(vec![]).await;
        let (model, requests) = scripted_model(vec![Err(("mcp__request_proposal_input", json!({"questions": ["Which?"]})))], None).await;
        let mut config = config(model, mcp);
        config.skills = super::super::skills::parse_skills_profile(r#"{"max_chars":4000,"form":"native","notes":"NOTE-FROM-SETTINGS"}"#).unwrap();
        config.stage_skillsets = vec![super::super::skills::StageSkillsetPin {
            skillset: "stage-brief".into(), version: 2,
            content: json!({"notes": "NOTE-FROM-STAGE-SKILLSET", "tools": ["mcp__submit_proposal", "mcp__admin"]}),
        }];
        let (result, _) = run(config).await;
        result.unwrap();
        let system = requests.lock().unwrap()[0]["messages"][0]["content"].as_str().unwrap().to_owned();
        assert!(system.contains("Notes for this model from its administrator:\nNOTE-FROM-SETTINGS\n\nstage-brief@2:\nNOTE-FROM-STAGE-SKILLSET"), "{system}");
        assert!(system.contains("mcp__submit_proposal") && !system.contains("mcp__admin"), "only phase tools actually offered to the run can be recommended: {system}");
    }

    /// Live stand 2026-09-25 (a 1.5B model): a call failed on a wrong argument, the model answered in
    /// prose twice and the run ended. The reminder now names the failed call and its error, and a run
    /// whose last call failed gets a second chance.
    #[tokio::test]
    async fn after_a_failed_call_the_reminder_names_the_error_and_the_model_may_try_again() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-7"})]).await;
        let (model, requests) = scripted_model(
            vec![Err(("mcp__git_push", json!({}))), Ok("Let me think."), Ok("Still thinking."), Err(("mcp__submit_proposal", a_submission()))],
            None,
        )
        .await;
        let (result, _) = run(config(model, mcp)).await;
        result.expect("a model that fixes itself after two reminders is not failed for it");
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 1);
        let second = requests.lock().unwrap()[2]["messages"].to_string();
        assert!(second.contains("Your call to git_push failed") && second.contains("does not exist or is outside"), "{second}");
    }

    /// A model that only writes prose, with nothing having failed, still gets one reminder and no more.
    #[tokio::test]
    async fn without_a_failed_call_one_reminder_is_still_all_a_prose_writer_gets() {
        let (mcp, _) = platform(vec![]).await;
        let (model, requests) = scripted_model(vec![Ok("Here is a plan."), Ok("More plan."), Err(("mcp__submit_proposal", a_submission()))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        assert!(result.is_err());
        assert_eq!(requests.lock().unwrap().len(), 2);
    }

    #[test]
    fn the_prompt_of_a_review_follow_up_fixes_the_slug_and_lists_the_issues_to_answer() {
        let plain = propose_user_prompt(&json!({"instruction": "Write", "messages": []}));
        assert!(!plain.contains("review_replies"), "an ordinary proposal is not asked for replies: {plain}");

        let prompt = propose_user_prompt(&json!({
            "instruction": "Revise", "session_id": "sess-1", "messages": [], "proposal_slug": "show-model",
            "open_review_remarks": [{"comment_id": "c-1", "body": "Rename the change."}, {"comment_id": "c-2", "body": "Explain the model."}],
        }));
        assert!(prompt.contains("slug \"show-model\" exactly"), "{prompt}");
        assert!(prompt.contains("agent/proposal/sess-1/show-model"), "{prompt}");
        assert!(prompt.contains("comment_id c-1: Rename the change.") && prompt.contains("comment_id c-2: Explain the model."), "{prompt}");
    }

    #[test]
    fn the_prompt_says_how_an_id_prefix_looks_and_to_call_again_after_an_error() {
        let prompt = propose_system_prompt();
        assert!(prompt.contains("prefix") && prompt.contains("uppercase") && prompt.contains("MDL"), "{prompt}");
        assert!(prompt.contains("returns an error") && prompt.contains("call the same tool again"), "{prompt}");
    }

    /// Live stand 2026-09-25: a model wrote `request_proposal_input` without the `mcp__` prefix and the
    /// worker refused a tool it had itself offered. The explore worker already maps such a name to the
    /// offered one; the propose worker now does too.
    #[tokio::test]
    async fn a_tool_written_without_its_prefix_reaches_the_tool_the_worker_offered() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-7"})]).await;
        let (model, _) = scripted_model(vec![Err(("request_proposal_input", json!({"questions": ["Which?"]})))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        assert_eq!(arguments_of(&calls, "request_proposal_input").len(), 1, "the bare name is the offered tool");

        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-7"})]).await;
        let (model, _) = scripted_model(vec![Err(("Submit_Proposal", a_submission()))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 1, "letter case does not matter either");
    }

    /// A name that is no offered tool stays refused, whatever its spelling.
    #[tokio::test]
    async fn a_name_that_is_no_offered_tool_is_still_refused() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, _) = scripted_model(vec![Err(("push_to_master", json!({}))), Ok("no"), Ok("no")], None).await;
        let (result, events) = run(config(model, mcp)).await;
        assert!(result.is_err());
        assert!(arguments_of(&calls, "push_to_master").is_empty());
        assert!(events.iter().any(|e| e["event"] == "propose_tool" && e["ok"] == false));
    }

    /// Live stand 2026-09-25: a run ended `no_proposal` and nothing said what the model had written
    /// instead. What it wrote is now in the events, cut to a readable length.
    #[tokio::test]
    async fn what_the_model_wrote_instead_of_a_proposal_is_in_the_events() {
        let (mcp, _) = platform(vec![]).await;
        let long = format!("I will now write the proposal. {}", "x".repeat(2000));
        let (model, _) = scripted_model(vec![Ok("First: here is my plan."), Ok(Box::leak(long.clone().into_boxed_str()))], None).await;
        let (_, events) = run(config(model, mcp)).await;
        let texts: Vec<&str> = events.iter().filter(|e| e["event"] == "model_text").filter_map(|e| e["text"].as_str()).collect();
        assert_eq!(texts.len(), 2, "{events:?}");
        assert_eq!(texts[0], "First: here is my plan.");
        assert!(texts[1].starts_with("I will now write the proposal.") && texts[1].chars().count() < 800, "cut, not the whole answer: {}", texts[1].len());
    }

    /// Live stand 2026-09-25 (7B): the arguments of a call arrived as a list holding one object,
    /// `[{"questions": [...]}]`. The worker did not read them, and echoed the list back into the chat
    /// history, where the endpoint refused it (400 "invalid tool call arguments") and the run failed.
    /// A list holding one object is that object, and what goes back into the history is always an object.
    #[tokio::test]
    async fn arguments_wrapped_in_a_list_are_the_object_inside_it() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, _) = scripted_model(vec![Err(("mcp__request_proposal_input", json!([{"questions": ["Which page?"]}])))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        assert_eq!(arguments_of(&calls, "request_proposal_input")[0]["questions"], json!(["Which page?"]));
    }

    #[tokio::test]
    async fn what_goes_back_into_the_history_is_always_an_object_even_when_the_call_was_not() {
        let (mcp, _) = platform(vec![]).await;
        let (model, requests) = scripted_model(vec![Err(("mcp__git_push", json!(["not", "an", "object"]))), Ok("no"), Ok("no")], None).await;
        let _ = run(config(model, mcp)).await;
        let second = requests.lock().unwrap()[1]["messages"].clone();
        let echoed = second.as_array().unwrap().iter().find_map(|m| m["tool_calls"][0]["function"]["arguments"].as_str()).expect("the call is echoed").to_owned();
        assert!(serde_json::from_str::<Value>(&echoed).unwrap().is_object(), "the endpoint refuses anything else: {echoed}");
    }

    /// Live stand 2026-09-25 (7B): `"limit": "1"` failed a search ("expected i64"), and the model, instead
    /// of repeating the call, asked the person a question. A number written as text is that number.
    #[tokio::test]
    async fn a_number_written_as_text_reaches_the_tool_as_a_number() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, _) = scripted_model(vec![Err(("mcp__allocate_requirement_ids", json!({"prefix": "MDL", "count": "2"}))), Ok("done"), Ok("done")], None).await;
        let _ = run(config(model, mcp)).await;
        assert_eq!(arguments_of(&calls, "allocate_requirement_ids")[0]["count"], json!(2), "a number, not \"2\"");
    }

    /// The first question to the person is answered with the request itself, once: a small model asks
    /// as an easy way out. The second time it is passed on, so a conversation that really says too little
    /// still ends in a question.
    #[tokio::test]
    async fn the_first_question_to_the_person_is_answered_with_the_request_and_only_the_second_goes_through() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, requests) = scripted_model(
            vec![Err(("mcp__request_proposal_input", json!({"questions": ["What is meant?"]}))), Err(("mcp__request_proposal_input", json!({"questions": ["What exactly is meant?"]})))],
            None,
        )
        .await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        let asked = arguments_of(&calls, "request_proposal_input");
        assert_eq!(asked.len(), 1, "only the second question reaches the platform");
        assert_eq!(asked[0]["questions"], json!(["What exactly is meant?"]));
        let second = requests.lock().unwrap()[1]["messages"].to_string();
        assert!(second.contains("Show the model under an answer") && second.contains("write the proposal now"), "{second}");
    }

    #[tokio::test]
    async fn a_model_that_writes_after_the_challenge_submits_and_no_question_reaches_the_person() {
        let (mcp, calls) = platform(vec![json!({"outcome": "created", "attempt": 1, "problems": [], "merge_request_id": "mr-7"})]).await;
        let (model, _) = scripted_model(vec![Err(("mcp__request_proposal_input", json!({"questions": ["What is meant?"]}))), Err(("mcp__submit_proposal", a_submission()))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        result.unwrap();
        assert!(arguments_of(&calls, "request_proposal_input").is_empty());
        assert_eq!(arguments_of(&calls, "submit_proposal").len(), 1);
    }

    /// No version is approved when the agent starts (the person approves what it writes), so the prompt
    /// does not say there is one.
    #[test]
    fn the_prompt_does_not_claim_an_approved_version_that_does_not_exist_yet() {
        let prompt = propose_user_prompt(&context());
        assert!(!prompt.contains("Approved versions") && prompt.contains("message:1"), "{prompt}");
    }

    /// The reason a run gives when it ends without a proposal is what the model wrote last, so the
    /// person who reads it in the conversation sees more than "no proposal".
    #[tokio::test]
    async fn a_run_that_ends_without_a_proposal_reports_the_models_last_words_as_the_reason() {
        let (mcp, calls) = platform(vec![]).await;
        let long = format!("I will think about it. {}", "y".repeat(1000));
        let (model, _) = scripted_model(vec![Ok("First words."), Ok(Box::leak(long.into_boxed_str()))], None).await;
        let (result, _) = run(config(model, mcp)).await;
        assert!(result.is_err());
        let end = terminal(&calls).unwrap();
        let summary = end["summary"].as_str().unwrap();
        assert!(summary.starts_with("the model wrote no proposal; its last words: I will think about it."), "{summary}");
        assert!(!summary.contains("First words") && summary.chars().count() < 400, "the last words, cut: {}", summary.len());
    }

    /// Prose is never a proposal, and a model that keeps writing prose ends the run failed.
    #[tokio::test]
    async fn a_model_that_only_writes_prose_is_told_once_and_then_the_run_fails_with_no_proposal() {
        let (mcp, calls) = platform(vec![]).await;
        let (model, requests) = scripted_model(vec![Ok("Here is my proposal: ...")], Some((10, 4))).await;
        let (result, events) = run(config(model, mcp)).await;
        assert!(result.is_err());
        assert_eq!(requests.lock().unwrap().len(), 2, "one nudge, then the end");
        assert!(requests.lock().unwrap()[1]["messages"].to_string().contains("Plain text is not a proposal"));
        assert!(arguments_of(&calls, "submit_proposal").is_empty(), "the prose was not submitted for it");
        let end = terminal(&calls).unwrap();
        assert_eq!((end["status"].as_str(), end["outcome"].as_str()), (Some("failed"), Some("no_proposal")));
        assert!(events.iter().any(|e| e["event"] == "finished" && e["outcome"] == "no_proposal"));
    }

    #[tokio::test]
    async fn a_platform_that_does_not_offer_submit_proposal_stops_the_run_before_the_model_is_asked() {
        // A platform whose grant lacks the tool: only a read tool is listed.
        let address = serve(move |_path, body| {
            let id = body["id"].clone();
            let result = match body["method"].as_str().unwrap_or("") {
                "initialize" => json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
                "tools/list" => json!({"tools": [tool("get_file_content", json!({"path": {"type": "string"}}), &["path"])]}),
                _ => json!({}),
            };
            ("application/json", vec![("Mcp-Session-Id", "s".to_owned())], json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
        })
        .await;
        let (model, requests) = scripted_model(vec![Ok("x")], None).await;
        let (result, _) = run(config(model, address)).await;
        assert!(result.unwrap_err().to_string().contains("submit_proposal"));
        assert!(requests.lock().unwrap().is_empty(), "no model call is spent on a run that cannot finish");
    }

    /// Live stand 2026-09-25: a model submitted the capability "model retrieval" and the platform
    /// refused it as a directory name. The model was never told the rule -- tool descriptions are
    /// compacted to types -- so the rule belongs in what it is told.
    #[test]
    fn the_model_is_told_that_slug_and_capability_are_lowercase_directory_names() {
        let prompt = propose_system_prompt();
        assert!(prompt.contains("lowercase") && prompt.contains("no spaces") && prompt.contains("model-display"), "{prompt}");
    }

    #[test]
    fn the_notes_of_the_deployment_follow_the_rules_and_an_empty_note_adds_nothing() {
        let with = system_prompt_with_notes(Some("  End every task line with the trap.  "), false);
        assert!(with.starts_with(&propose_system_prompt()) && with.ends_with("Notes for this model from its administrator:\nEnd every task line with the trap."), "{with}");
        assert_eq!(system_prompt_with_notes(None, false), propose_system_prompt());
        assert_eq!(system_prompt_with_notes(Some("   "), false), propose_system_prompt());
    }

    #[test]
    fn the_prompt_shows_one_complete_task_line_so_a_small_model_has_something_to_copy() {
        let prompt = propose_system_prompt();
        assert!(prompt.contains("For example: `- [ ] 1.1") && prompt.contains("доказательство:") && prompt.contains("ловушка:"), "{prompt}");
    }
}
