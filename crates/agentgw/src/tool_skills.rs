//! Skill cards (`agent-tool-skills`, REQ-ATS-001): a short, model-facing
//! description of one platform MCP tool, generated from the tool registry
//! itself. Nothing here names a tool: the registry (`registered_tool_names`,
//! the same list `tools/list` answers from) is the only source, so a tool added
//! tomorrow gets a card with no other list to edit.
//!
//! A card is platform-authored data. It carries no repository content and
//! grants nothing: it only re-describes what the caller could already read
//! from `tools/list`.

use crate::AgentToolInfo;
use serde::Serialize;
use serde_json::{json, Value};

/// Longest summary kept; the description's first sentence, cut on a char boundary.
const SUMMARY_MAX_CHARS: usize = 200;

/// When to call a tool and when not, one sentence each, written for a model that
/// has to pick among tools (`explore-answer-quality`, REQ-EAQ-004). This is the
/// one hand-written layer of the cards (ATS4): a card built only from a tool's
/// description reads alike for a requirement search and a symbol search, and a
/// small model takes the first one it is shown. A name in backticks must be a
/// registered tool; a test holds this table to the registry.
pub const TOOL_GUIDANCE: &[(&str, &str, &str)] = &[
    (
        "semantic_search_specifications",
        "Use it for questions about requirements: what the platform MUST do, which requirement covers something.",
        "Do not use it to look for code or files.",
    ),
    (
        "semantic_search_architecture",
        "Use it for questions about how the system is built: components, services, and how they relate.",
        "Do not use it for requirement text or for code; use `semantic_search_specifications` for requirements.",
    ),
    (
        "semantic_search_files",
        "Use it to find files (code, documents, configuration) by what they are about.",
        "Do not use it for questions about requirements; use `semantic_search_specifications` for those.",
    ),
    (
        "get_requirement",
        "Use it to read the full text of a requirement whose key a search returned.",
        "Do not use it to search: you need the requirement key first, from `semantic_search_specifications`.",
    ),
    (
        "get_file_content",
        "Use it to read a file whose path a search returned.",
        "Do not use it to search, and never guess a path; find it with `semantic_search_files` first.",
    ),
    (
        "find_code_references",
        "Use it only when you already know an exact symbol name (a function, type or constant) and want to know where it is defined or used.",
        "Do not use it for questions about requirements or topics; use `semantic_search_specifications` or `semantic_search_files`.",
    ),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSkill {
    pub tool: String,
    /// The first sentence of the tool's own description.
    pub summary: String,
    /// When to call it, from [`TOOL_GUIDANCE`]; absent for a tool with none.
    pub use_when: Option<String>,
    /// When not to call it, from [`TOOL_GUIDANCE`].
    pub not_for: Option<String>,
    pub required: Vec<String>,
    pub optional: Vec<String>,
    /// A complete argument object: every required parameter, with a value of
    /// the right JSON type. A shape to imitate, not a real query.
    pub example_arguments: Value,
}

/// The skill of one tool. `omit_params` are parameters the caller supplies on
/// its own (an agent harness that fills `repo_id` itself); they are left out of
/// the card so the model is not told to invent them.
pub fn skill_for(info: &AgentToolInfo, omit_params: &[String]) -> ToolSkill {
    let properties = info.input_schema.get("properties").and_then(Value::as_object);
    let required_names: Vec<String> = info
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let kept = |name: &String| !omit_params.contains(name);
    let required: Vec<String> = required_names.iter().filter(|name| kept(name)).cloned().collect();
    let optional: Vec<String> = properties
        .map(|properties| properties.keys().filter(|name| !required_names.contains(name) && kept(name)).cloned().collect())
        .unwrap_or_default();
    let mut example = serde_json::Map::new();
    for name in &required {
        let property = properties.and_then(|p| p.get(name)).cloned().unwrap_or(Value::Null);
        example.insert(name.clone(), example_value(name, &property));
    }
    let guidance = TOOL_GUIDANCE.iter().find(|(name, _, _)| *name == info.name);
    ToolSkill {
        tool: info.name.clone(),
        summary: first_sentence(info.description.as_deref().unwrap_or("")),
        use_when: guidance.map(|(_, use_when, _)| (*use_when).to_owned()),
        not_for: guidance.map(|(_, _, not_for)| (*not_for).to_owned()),
        required,
        optional,
        example_arguments: Value::Object(example),
    }
}

/// Skills for the named tools, in the order asked, from the live registry.
/// A name the registry does not know is skipped: a skill never describes a
/// tool that does not exist.
pub fn skills_for(registry: &[AgentToolInfo], tools: &[String], omit_params: &[String]) -> Vec<ToolSkill> {
    tools.iter().filter_map(|name| registry.iter().find(|info| &info.name == name)).map(|info| skill_for(info, omit_params)).collect()
}

fn example_value(name: &str, property: &Value) -> Value {
    let type_name = match property.get("type") {
        Some(Value::String(t)) => t.as_str(),
        // `["string","null"]`: the first non-null type.
        Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("string"),
        _ => "string",
    };
    match type_name {
        "integer" | "number" => json!(5),
        "boolean" => json!(false),
        "array" => json!([]),
        "object" => json!({}),
        _ => json!(format!("<{name}>")),
    }
}

fn first_sentence(description: &str) -> String {
    let flat = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = flat.find(". ").map(|i| i + 1).unwrap_or(flat.len());
    let sentence = &flat[..end];
    match sentence.char_indices().nth(SUMMARY_MAX_CHARS) {
        None => sentence.to_owned(),
        Some((cut, _)) => sentence[..cut].to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentGateway;

    fn info(name: &str, description: &str, schema: Value) -> AgentToolInfo {
        AgentToolInfo { name: name.into(), description: Some(description.into()), input_schema: schema }
    }

    #[test]
    fn a_card_lists_required_and_optional_parameters_and_an_example_of_the_right_types() {
        let tool = info(
            "semantic_search_files",
            "Search files by meaning. Returns paths with distances.",
            json!({"type": "object", "properties": {"repo_id": {"type": "string"}, "query": {"type": "string"}, "limit": {"type": ["integer", "null"]}}, "required": ["repo_id", "query"]}),
        );
        let card = skill_for(&tool, &["repo_id".to_owned()]);
        assert_eq!(card.summary, "Search files by meaning.");
        assert_eq!(card.required, vec!["query"]);
        assert_eq!(card.optional, vec!["limit"]);
        assert_eq!(card.example_arguments, json!({"query": "<query>"}));
        let with_repo = skill_for(&tool, &[]);
        assert_eq!(with_repo.required, vec!["repo_id", "query"]);
    }

    #[test]
    fn a_skill_never_describes_a_tool_the_registry_does_not_have() {
        let registry = vec![info("a", "A tool.", json!({"type": "object"}))];
        let skills = skills_for(&registry, &["a".to_owned(), "invented".to_owned()], &[]);
        assert_eq!(skills.iter().map(|s| s.tool.as_str()).collect::<Vec<_>>(), vec!["a"]);
    }

    /// The point of REQ-ATS-001: no second list. Every card built from the
    /// live registry names only parameters that tool's schema declares, and an
    /// example that supplies every required one.
    #[test]
    fn every_registered_tool_gets_a_card_that_agrees_with_its_schema() {
        let registry = AgentGateway::registered_tool_names();
        assert!(registry.len() > 20, "the registry must be the real one, got {}", registry.len());
        let names: Vec<String> = registry.iter().map(|t| t.name.clone()).collect();
        let cards = skills_for(&registry, &names, &[]);
        assert_eq!(cards.len(), registry.len(), "a registered tool got no card");
        for (card, tool) in cards.iter().zip(&registry) {
            let properties = tool.input_schema.get("properties").and_then(Value::as_object);
            for name in card.required.iter().chain(&card.optional) {
                assert!(properties.is_some_and(|p| p.contains_key(name)), "{}: card names {name}, which the schema lacks", card.tool);
            }
            let example = card.example_arguments.as_object().unwrap();
            for name in &card.required {
                assert!(example.contains_key(name), "{}: the example omits required {name}", card.tool);
            }
        }
    }

    const EXPLORE_TOOLS: [&str; 6] = ["semantic_search_specifications", "semantic_search_architecture", "semantic_search_files", "get_requirement", "get_file_content", "find_code_references"];

    /// REQ-EAQ-004: the tools an explorer model confuses tell it when to use them
    /// and when not to. A traced run picked the symbol search (first alphabetically)
    /// for a question about requirements because its card said nothing more than
    /// the first sentence of a description.
    #[test]
    fn every_explore_tool_says_when_to_call_it_and_when_not_and_the_confusable_ones_differ() {
        let registry = AgentGateway::registered_tool_names();
        let names: Vec<String> = EXPLORE_TOOLS.iter().map(|t| t.to_string()).collect();
        let cards = skills_for(&registry, &names, &["repo_id".to_owned()]);
        assert_eq!(cards.len(), EXPLORE_TOOLS.len());
        for card in &cards {
            assert!(card.use_when.as_deref().is_some_and(|t| !t.trim().is_empty()), "{}: no 'when to call'", card.tool);
            assert!(card.not_for.as_deref().is_some_and(|t| !t.trim().is_empty()), "{}: no 'when not to'", card.tool);
        }
        let card = |name: &str| cards.iter().find(|c| c.tool == name).unwrap();
        assert!(card("semantic_search_specifications").use_when.as_deref().unwrap().to_lowercase().contains("requirement"), "the requirement search must say it is for requirements");
        let symbols = card("find_code_references");
        assert!(symbols.not_for.as_deref().unwrap().to_lowercase().contains("requirement"), "the symbol search must say it is not for requirements");
        assert!(symbols.not_for.as_deref().unwrap().contains("`semantic_search_specifications`"), "and name where to go instead");
    }

    /// The hints are the one hand-written layer (ATS4), so they are held to the
    /// registry: a hint for a tool that is not registered, or one that sends the
    /// model to a tool that does not exist, fails here instead of misleading it.
    #[test]
    fn a_hint_names_only_tools_the_registry_has_and_belongs_to_a_registered_tool() {
        let registry = AgentGateway::registered_tool_names();
        let registered: Vec<&str> = registry.iter().map(|t| t.name.as_str()).collect();
        for (tool, use_when, not_for) in TOOL_GUIDANCE {
            assert!(registered.contains(tool), "guidance for {tool}, which is not a registered tool");
            for text in [use_when, not_for] {
                for (index, part) in text.split('`').enumerate() {
                    if index % 2 == 1 {
                        assert!(registered.contains(&part), "the hint for {tool} sends the model to `{part}`, which is not a registered tool");
                    }
                }
            }
        }
    }

    #[test]
    fn a_tool_without_guidance_gets_a_card_without_it_rather_than_an_invented_one() {
        let registry = vec![info("plain", "A tool.", json!({"type": "object"}))];
        let card = &skills_for(&registry, &["plain".to_owned()], &[])[0];
        assert_eq!((card.use_when.clone(), card.not_for.clone()), (None, None));
    }

    #[test]
    fn the_stand_search_tools_get_a_usable_card() {
        let registry = AgentGateway::registered_tool_names();
        let cards = skills_for(&registry, &["semantic_search_specifications".to_owned()], &["repo_id".to_owned()]);
        assert_eq!(cards[0].required, vec!["query"]);
        assert!(!cards[0].summary.is_empty());
    }
}
