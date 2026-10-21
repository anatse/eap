//! Model-facing tool skills for the managed worker (`agent-tool-skills`,
//! REQ-ATS-002..004).
//!
//! The platform generates the cards (`get_tool_skills`, from its tool registry);
//! the deployment's profile (`AGENT_WORKER_SKILLS`, design.md §5) decides how
//! much of them this model gets and in what form. The worker names no tool
//! itself: it describes exactly the tools it is offering the model.

use super::*;

/// How the model is shown a tool.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum SkillsForm {
    /// Description, arguments and a ready-to-copy call object, for a model that
    /// writes tool calls as JSON in its text.
    JsonCall,
    /// Description and arguments only, for a model with native tool calling.
    Native,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkillsProfile {
    pub max_chars: usize,
    pub form: SkillsForm,
    /// Tools to describe, in this order. Absent: every tool the worker offers.
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    /// The administrator's notes for this model (`model-skill-binding`).
    #[serde(default)]
    pub notes: Option<String>,
    /// How many of the last `propose` rounds offer only the tools that end a proposal.
    #[serde(default)]
    pub write_deadline_rounds: Option<usize>,
    /// Characters of a file one read shows the model (`skills.file_page_chars`). Absent: the harness default.
    #[serde(default)]
    pub file_page_chars: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StageSkillsetPin {
    pub skillset: String,
    pub version: u32,
    #[serde(default)]
    pub content: serde_json::Value,
}

pub fn parse_stage_skillsets(raw: &str) -> Result<Vec<StageSkillsetPin>> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let pins: Vec<StageSkillsetPin> = serde_json::from_str(raw).context("AGENT_WORKER_STAGE_SKILLSETS is not a pinned skillset list")?;
    if pins.iter().any(|pin| pin.skillset.trim().is_empty() || pin.version == 0) {
        bail!("AGENT_WORKER_STAGE_SKILLSETS contains an invalid skillset pin");
    }
    Ok(pins)
}

pub fn stage_skillset_notes(pins: &[StageSkillsetPin]) -> Vec<String> {
    pins.iter().filter_map(|pin| {
        pin.content.get("notes").and_then(serde_json::Value::as_str)
            .map(str::trim).filter(|notes| !notes.is_empty())
            .map(|notes| format!("{}@{}:\n{}", pin.skillset, pin.version, notes))
    }).collect()
}

pub fn combined_notes(deployment_notes: Option<&str>, pins: &[StageSkillsetPin]) -> Option<String> {
    let mut sections = deployment_notes.map(str::trim).filter(|notes| !notes.is_empty()).map(str::to_owned).into_iter().collect::<Vec<_>>();
    sections.extend(stage_skillset_notes(pins));
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

pub fn stage_skillsets_section(pins: &[StageSkillsetPin], offered: &[String]) -> Option<String> {
    let notes = stage_skillset_notes(pins);
    let tools = stage_skillset_tools(pins, offered);
    if notes.is_empty() && tools.is_empty() { return None; }
    let mut parts = Vec::new();
    if !tools.is_empty() {
        parts.push(format!("Skillset tools already available in this run: {}.", tools.join(", ")));
    }
    if !notes.is_empty() {
        parts.push(format!("Notes from the selected stage skillsets:\n{}", notes.join("\n\n")));
    }
    Some(parts.join("\n\n"))
}

pub fn stage_skillset_tools(pins: &[StageSkillsetPin], offered: &[String]) -> Vec<String> {
    let mut tools = Vec::new();
    for name in pins.iter().flat_map(|pin| pin.content.get("tools").and_then(serde_json::Value::as_array).into_iter().flatten())
        .filter_map(serde_json::Value::as_str).filter(|name| offered.iter().any(|tool| tool == name))
    {
        if !tools.iter().any(|tool| tool == name) { tools.push(name.to_owned()); }
    }
    tools
}

/// Empty means "this deployment declares no skills". Anything else must parse:
/// a profile that is silently ignored is a profile applied only on paper.
pub fn parse_skills_profile(raw: &str) -> Result<Option<SkillsProfile>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let profile: SkillsProfile = serde_json::from_str(raw).context("AGENT_WORKER_SKILLS is not a valid skills profile")?;
    if profile.max_chars == 0 {
        bail!("AGENT_WORKER_SKILLS max_chars must be greater than 0");
    }
    if let Some(rounds) = profile.write_deadline_rounds
        && !(1..agent_controller_core::propose::MAX_ROUNDS).contains(&rounds)
    {
        bail!("AGENT_WORKER_SKILLS write_deadline_rounds must be between 1 and {}", agent_controller_core::propose::MAX_ROUNDS - 1);
    }
    if let Some(chars) = profile.file_page_chars
        && !agent_controller_core::FILE_PAGE_CHARS_RANGE.contains(&chars)
    {
        bail!(
            "AGENT_WORKER_SKILLS file_page_chars must be between {} and {}",
            agent_controller_core::FILE_PAGE_CHARS_RANGE.start(),
            agent_controller_core::FILE_PAGE_CHARS_RANGE.end()
        );
    }
    Ok(Some(profile))
}

/// One card as `get_tool_skills` returns it.
#[derive(Clone, Debug, Deserialize)]
pub struct SkillCard {
    pub tool: String,
    pub summary: String,
    /// When to call the tool and when not, written by the platform; absent for a
    /// tool it has written none for.
    #[serde(default)]
    pub use_when: Option<String>,
    #[serde(default)]
    pub not_for: Option<String>,
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub optional: Vec<String>,
    #[serde(default)]
    pub example_arguments: Value,
}

#[derive(Debug, Eq, PartialEq)]
pub struct RenderedSkills {
    pub text: String,
    /// Model-facing names (`mcp__…`) that fit.
    pub included: Vec<String>,
    /// Those that did not fit under `max_chars`; named so a cut is never silent.
    pub omitted: Vec<String>,
    /// Characters the administrator's notes took (0 when there are none).
    pub notes_chars: usize,
}

fn model_name(tool: &str) -> String {
    format!("mcp__{tool}")
}

fn card_line(card: &SkillCard, form: SkillsForm) -> String {
    let name = model_name(&card.tool);
    let mut arguments: Vec<String> = card.required.iter().map(|p| format!("{p} (required)")).collect();
    arguments.extend(card.optional.iter().map(|p| format!("{p} (optional)")));
    let arguments = if arguments.is_empty() { "none".to_owned() } else { arguments.join(", ") };
    let guidance: String = [card.use_when.as_deref(), card.not_for.as_deref()].into_iter().flatten().map(|text| format!(" {}", text.trim())).collect();
    let mut line = format!("- {name}: {}.{guidance} Arguments: {arguments}.", card.summary.trim_end_matches('.'));
    if form == SkillsForm::JsonCall {
        // Built by hand: a JSON map would sort `arguments` before `name`,
        // and the model imitates the order it is shown.
        line.push_str(&format!(r#" Call: {{"name":"{name}","arguments":{}}}"#, card.example_arguments));
    }
    line
}

/// The text for the system message, cut at `max_chars` between cards.
pub fn render_skills(cards: &[SkillCard], profile: &SkillsProfile) -> RenderedSkills {
    let header = match profile.form {
        SkillsForm::JsonCall => "Tools you can call. To call one, reply with only one JSON object and nothing else, shaped like its Call example:",
        SkillsForm::Native => "Tools you can call:",
    };
    // The notes were written for this model, so they are reserved first: a tight
    // budget costs cards, never the notes (`model-skill-binding` MB2).
    let notes = notes_block(profile);
    // The block plus the line break before it comes off the cards' budget.
    let reserved = notes.as_deref().map_or(0, |block| block.chars().count() + 1);
    let card_budget = profile.max_chars.saturating_sub(reserved);
    let mut text = header.to_owned();
    let mut included = Vec::new();
    let mut omitted = Vec::new();
    for card in cards {
        let line = card_line(card, profile.form);
        // Once one card does not fit, the rest are dropped too: the profile's
        // order is the priority order.
        if omitted.is_empty() && text.chars().count() + 1 + line.chars().count() <= card_budget {
            text.push('\n');
            text.push_str(&line);
            included.push(model_name(&card.tool));
        } else {
            omitted.push(model_name(&card.tool));
        }
    }
    if let Some(block) = notes {
        text.push('\n');
        text.push_str(&block);
    }
    let notes_chars = profile.notes.as_deref().map(str::trim).filter(|notes| !notes.is_empty()).map_or(0, |notes| notes.chars().count());
    RenderedSkills { text, included, omitted, notes_chars }
}

/// The notes as they go into the system message, or `None` when the profile has
/// none (or only blank ones).
fn notes_block(profile: &SkillsProfile) -> Option<String> {
    let notes = profile.notes.as_deref()?.trim();
    (!notes.is_empty()).then(|| format!("Notes from the administrator for this model:\n{notes}"))
}

/// What a deployment's notes alone add to the system message: used when the
/// platform could not produce the cards, since the notes need no platform call.
fn notes_only(profile: &SkillsProfile) -> Option<String> {
    notes_block(profile)
}

impl Worker {
    /// The skills section for this deployment's model, or `None` when the
    /// deployment declares none or the platform could not produce cards. Asking
    /// only for `offered` tools keeps a card from teaching the model to call
    /// something this run does not have. Failure never stops the run: the model
    /// still has the tool definitions themselves.
    pub(super) async fn skills_section(&mut self, offered: &[String]) -> Option<String> {
        let profile = self.config.skills.clone();
        if profile.is_none() {
            return stage_skillsets_section(&self.config.stage_skillsets, offered);
        }
        let profile = profile?;
        let wanted: Vec<String> = match &profile.tools {
            Some(chosen) => chosen.iter().filter(|name| offered.contains(name)).cloned().collect(),
            None => offered.to_vec(),
        };
        let bare: Vec<&str> = wanted.iter().map(|name| name.strip_prefix("mcp__").unwrap_or(name)).collect();
        let fetched = self
            .mcp
            .call(
                "mcp__get_tool_skills",
                json!({ "repo_id": self.config.repository_id, "tools": bare, "omit_params": ["repo_id"] }),
            )
            .await;
        let cards: Vec<SkillCard> = match fetched {
            Ok(result) => match serde_json::from_value(result["structuredContent"]["skills"].clone()) {
                Ok(cards) => cards,
                Err(error) => {
                    self.emit(HarnessEvent::SkillsUnavailable { error: format!("unreadable skills: {error}") });
                    return notes_only(&profile);
                }
            },
            Err(error) => {
                self.emit(HarnessEvent::SkillsUnavailable { error: error.to_string() });
                return notes_only(&profile);
            }
        };
        let rendered = render_skills(&cards, &profile);
        self.emit(HarnessEvent::SkillsInjected {
            tools: rendered.included.clone(),
            omitted: rendered.omitted.clone(),
            chars: rendered.text.chars().count(),
            notes_chars: rendered.notes_chars,
        });
        let stage = stage_skillsets_section(&self.config.stage_skillsets, offered)
            .map(|section| format!("\n\n{section}"))
            .unwrap_or_default();
        Some(format!("{}{stage}", rendered.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(tool: &str) -> SkillCard {
        SkillCard { tool: tool.into(), summary: format!("Does {tool}."), use_when: None, not_for: None, required: vec!["query".into()], optional: vec!["limit".into()], example_arguments: json!({"query": "<query>"}) }
    }

    #[test]
    fn stage_skillset_notes_keep_yaml_order_and_tools_stay_inside_the_offered_set() {
        let pins = parse_stage_skillsets(r#"[
            {"skillset":"first","version":1,"content":{"notes":"first notes","tools":["mcp__safe","mcp__admin"]}},
            {"skillset":"second","version":3,"content":{"notes":"second notes"}}
        ]"#).unwrap();
        let text = stage_skillsets_section(&pins, &["mcp__safe".into()]).unwrap();
        assert!(text.find("first notes").unwrap() < text.find("second notes").unwrap(), "{text}");
        assert!(text.contains("mcp__safe") && !text.contains("mcp__admin"), "{text}");
        assert!(parse_stage_skillsets(r#"[{"skillset":"first","version":0}]"#).is_err());
    }

    /// REQ-EAQ-004: the model reads when to call a tool and when not, from the
    /// card the platform wrote; a card without guidance reads exactly as before.
    /// The Job environment carries the whole profile, so a worker that rejected
    /// `notes` would fail every run of a deployment that has them.
    fn profile_with_notes(max_chars: usize, notes: Option<&str>) -> SkillsProfile {
        SkillsProfile { max_chars, form: SkillsForm::Native, tools: None, notes: notes.map(str::to_owned), write_deadline_rounds: None, file_page_chars: None }
    }

    /// REQ-MSB-002: the notes come after the cards, are marked as the
    /// administrator's for this model, and are never what a tight budget cuts.
    #[test]
    fn notes_follow_the_cards_and_a_tight_budget_cuts_cards_not_notes() {
        let cards = [card("a"), card("b"), card("c")];
        let notes = "For requirements use the requirement search.";
        let roomy = render_skills(&cards, &profile_with_notes(4000, Some(notes)));
        assert!(roomy.text.ends_with(notes), "{}", roomy.text);
        assert!(roomy.text.find("- mcp__c:").unwrap() < roomy.text.find(notes).unwrap(), "the notes are after the last card");
        assert!(roomy.text.contains("Notes from the administrator for this model"), "{}", roomy.text);
        assert_eq!((roomy.included.len(), roomy.omitted.len()), (3, 0));
        assert_eq!(roomy.notes_chars, notes.chars().count());

        let one_card = render_skills(&cards, &profile_with_notes(4000, None)).text.lines().take(2).map(|l| l.chars().count() + 1).sum::<usize>();
        let tight = render_skills(&cards, &profile_with_notes(one_card + notes.chars().count() + 60, Some(notes)));
        assert!(tight.text.contains(notes), "the notes survive a tight budget: {}", tight.text);
        assert!(!tight.omitted.is_empty(), "the cards are what gives way: {tight:?}");
        assert!(tight.text.chars().count() <= one_card + notes.chars().count() + 60, "and the whole stays inside the budget");
    }

    #[test]
    fn without_notes_the_rendered_skills_are_exactly_what_they_were() {
        let cards = [card("a"), card("b")];
        let before = render_skills(&cards, &profile_with_notes(4000, None));
        assert_eq!(before.notes_chars, 0);
        assert!(!before.text.contains("Notes from the administrator"), "{}", before.text);
        assert_eq!(before.text, "Tools you can call:\n- mcp__a: Does a. Arguments: query (required), limit (optional).\n- mcp__b: Does b. Arguments: query (required), limit (optional).");
    }

    #[test]
    fn a_profile_with_notes_parses_in_the_worker_and_one_without_still_does() {
        let with = parse_skills_profile(r#"{"max_chars":4000,"form":"json-call","tools":null,"notes":"Use the requirement search for requirements."}"#).unwrap().unwrap();
        assert_eq!(with.notes.as_deref(), Some("Use the requirement search for requirements."));
        assert_eq!(parse_skills_profile(r#"{"max_chars":4000,"form":"native"}"#).unwrap().unwrap().notes, None);
        assert!(parse_skills_profile(r#"{"max_chars":4000,"form":"native","nots":"typo"}"#).is_err());
    }

    #[test]
    fn a_card_shows_when_to_call_the_tool_and_when_not_and_one_without_guidance_is_unchanged() {
        let mut guided = card("semantic_search_specifications");
        guided.use_when = Some("Use it for questions about requirements.".into());
        guided.not_for = Some("Do not use it to look for code.".into());
        let line = card_line(&guided, SkillsForm::JsonCall);
        assert!(line.contains("Use it for questions about requirements."), "{line}");
        assert!(line.contains("Do not use it to look for code."), "{line}");
        assert!(line.find("Use it for questions").unwrap() < line.find("Arguments:").unwrap(), "the guidance comes before the arguments: {line}");
        let plain = card_line(&card("x"), SkillsForm::JsonCall);
        assert!(!plain.contains("Use it") && !plain.contains("Do not"), "{plain}");
        assert_eq!(plain, r#"- mcp__x: Does x. Arguments: query (required), limit (optional). Call: {"name":"mcp__x","arguments":{"query":"<query>"}}"#);
    }

    #[test]
    fn the_file_page_size_is_read_from_the_job_environment_and_a_value_outside_its_bounds_is_refused() {
        let parsed = parse_skills_profile(r#"{"max_chars":4000,"form":"native","file_page_chars":12288}"#).unwrap().unwrap();
        assert_eq!(parsed.file_page_chars, Some(12_288));
        assert_eq!(parse_skills_profile(r#"{"max_chars":4000,"form":"native"}"#).unwrap().unwrap().file_page_chars, None);
        for refused in ["0", "511", "65537"] {
            let error = parse_skills_profile(&format!(r#"{{"max_chars":4000,"form":"native","file_page_chars":{refused}}}"#)).unwrap_err();
            assert!(format!("{error:#}").contains("file_page_chars must be between 512 and 65536"), "{error:#}");
        }
    }

    fn profile(form: SkillsForm, max_chars: usize) -> SkillsProfile {
        SkillsProfile { max_chars, form, tools: None, notes: None, write_deadline_rounds: None, file_page_chars: None }
    }

    #[test]
    fn a_profile_parses_and_a_missing_one_means_no_skills() {
        assert_eq!(parse_skills_profile("").unwrap(), None);
        assert_eq!(parse_skills_profile("  ").unwrap(), None);
        let parsed = parse_skills_profile(r#"{"max_chars":4000,"form":"json-call","tools":["mcp__a"]}"#).unwrap().unwrap();
        assert_eq!(parsed, SkillsProfile { max_chars: 4000, form: SkillsForm::JsonCall, tools: Some(vec!["mcp__a".into()]), notes: None, write_deadline_rounds: None, file_page_chars: None });
    }

    #[test]
    fn a_profile_that_would_be_applied_only_on_paper_is_refused() {
        assert!(parse_skills_profile(r#"{"max_chars":4000,"form":"pretty"}"#).is_err(), "unknown form");
        assert!(parse_skills_profile(r#"{"max_chars":0,"form":"native"}"#).is_err(), "zero budget");
        assert!(parse_skills_profile(r#"{"max_chars":10,"form":"native","toosl":[]}"#).is_err(), "a misspelled field must not be ignored");
        assert!(parse_skills_profile("not json").is_err());
    }

    #[test]
    fn json_call_form_shows_a_ready_call_and_native_form_does_not() {
        let cards = [card("semantic_search_files")];
        let json_call = render_skills(&cards, &profile(SkillsForm::JsonCall, 4000));
        assert!(json_call.text.contains(r#"Call: {"name":"mcp__semantic_search_files","arguments":{"query":"<query>"}}"#), "{}", json_call.text);
        assert!(json_call.text.contains("query (required), limit (optional)"));
        let native = render_skills(&cards, &profile(SkillsForm::Native, 4000));
        assert!(!native.text.contains("Call:"), "{}", native.text);
        assert_eq!(native.included, vec!["mcp__semantic_search_files"]);
    }

    #[test]
    fn the_budget_cuts_between_cards_and_names_what_was_dropped() {
        let cards = [card("a"), card("b"), card("c")];
        let one = render_skills(&cards[..1], &profile(SkillsForm::Native, 4000));
        let cut = render_skills(&cards, &profile(SkillsForm::Native, one.text.chars().count() + 5));
        assert_eq!(cut.included, vec!["mcp__a"]);
        assert_eq!(cut.omitted, vec!["mcp__b", "mcp__c"]);
        assert!(cut.text.chars().count() <= one.text.chars().count() + 5);
    }

    #[test]
    fn once_a_card_does_not_fit_the_lower_priority_ones_are_dropped_even_if_small() {
        let mut big = card("b");
        big.summary = "x".repeat(500);
        let cards = [card("a"), big, card("c")];
        let cut = render_skills(&cards, &profile(SkillsForm::Native, 400));
        assert_eq!(cut.included, vec!["mcp__a"]);
        assert_eq!(cut.omitted, vec!["mcp__b", "mcp__c"], "profile order is priority order");
    }
}
