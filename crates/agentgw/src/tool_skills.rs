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

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSkill {
    pub tool: String,
    /// The first sentence of the tool's own description.
    pub summary: String,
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
    ToolSkill {
        tool: info.name.clone(),
        summary: first_sentence(info.description.as_deref().unwrap_or("")),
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

    #[test]
    fn the_stand_search_tools_get_a_usable_card() {
        let registry = AgentGateway::registered_tool_names();
        let cards = skills_for(&registry, &["semantic_search_specifications".to_owned()], &["repo_id".to_owned()]);
        assert_eq!(cards[0].required, vec!["query"]);
        assert!(!cards[0].summary.is_empty());
    }
}
