//! A golden regression test of the whole MCP tool surface. The test asks the real router
//! (`AgentGateway::tool_router()`, the list `tools/list` answers from) for every tool and
//! compares name, description, input schema, output schema and annotations with
//! `golden/tool_surface.json`. Agents are written against this surface: a renamed tool, an
//! edited description or a changed schema is a change of the contract, and it must show up in
//! a diff of the golden file, not slip through a refactoring.
//!
//! After a deliberate change: `UPDATE_TOOL_GOLDEN=1 cargo test -p agentgw tool_surface`, then
//! read the diff of the golden file.

use super::*;

const GOLDEN: &str = include_str!("golden/tool_surface.json");

/// The same value with every object's keys in sorted order, so the file does not depend on
/// the iteration order of whatever produced it.
fn canonical(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: std::collections::BTreeMap<String, serde_json::Value> = map.into_iter().map(|(k, v)| (k, canonical(v))).collect();
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

fn surface() -> String {
    let mut tools: Vec<serde_json::Value> = AgentGateway::tool_router().list_all().iter().map(|t| serde_json::to_value(t).unwrap()).collect();
    tools.sort_by_key(|t| t["name"].as_str().unwrap().to_string());
    assert!(tools.len() > 100, "only {} tools are registered", tools.len());
    serde_json::to_string_pretty(&canonical(serde_json::Value::Array(tools))).unwrap() + "\n"
}

#[test]
fn the_tool_surface_is_the_one_the_golden_file_records() {
    let actual = surface();
    if std::env::var("UPDATE_TOOL_GOLDEN").is_ok() {
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/src/golden/tool_surface.json"), &actual).unwrap();
        return;
    }
    if actual != GOLDEN {
        let names = |text: &str| -> std::collections::BTreeSet<String> {
            serde_json::from_str::<Vec<serde_json::Value>>(text).map(|v| v.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        let (was, now) = (names(GOLDEN), names(&actual));
        let changed: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(GOLDEN)
            .unwrap_or_default()
            .iter()
            .filter_map(|old| {
                let name = old["name"].as_str()?;
                let new: serde_json::Value = serde_json::from_str::<Vec<serde_json::Value>>(&actual).ok()?.into_iter().find(|t| t["name"] == name)?;
                (new != *old).then(|| name.to_string())
            })
            .collect();
        panic!(
            "the MCP tool surface no longer matches golden/tool_surface.json.\nremoved: {:?}\nadded: {:?}\nchanged (description or schema): {:?}\nIf this is deliberate: UPDATE_TOOL_GOLDEN=1 cargo test -p agentgw tool_surface",
            was.difference(&now).collect::<Vec<_>>(),
            now.difference(&was).collect::<Vec<_>>(),
            changed
        );
    }
}

#[test]
fn the_tool_surface_does_not_depend_on_the_order_it_is_listed_in() {
    assert_eq!(surface(), surface());
}

/// The model of a `propose` run is shown the compact form of this surface (`compact_tool`: a type per
/// parameter). `repair` is `Option<struct>`, which the router declares as `anyOf: [{$ref}, {type: null}]`
/// with no `type` of its own; the compact form once turned that into a string, the model sent the repair
/// as a string, and the platform refused it (`expected struct ProposalRepairParam`).
#[test]
fn the_compact_submit_proposal_tool_declares_repair_as_an_object() {
    let info = AgentGateway::registered_tool_names().into_iter().find(|t| t.name == "submit_proposal").expect("submit_proposal is registered");
    let compact = agent_controller_core::propose::compact_tool("submit_proposal", info.description.as_deref(), &info.input_schema, &["repo_id"]);
    let properties = &compact["function"]["parameters"]["properties"];
    assert_eq!(properties["repair"]["type"], "object", "{properties}");
    assert_eq!(properties["specs"]["type"], "array", "{properties}");
    assert_eq!(properties["review_replies"]["type"], "array", "{properties}");
    assert_eq!(properties["slug"]["type"], "string", "{properties}");
}

/// `body` of the catalog write tools is a `serde_json::Value`, which the router declares as the bare
/// schema `true`. An MCP client has no type to build from, sends the body as a JSON string, and the
/// platform refuses it (`expected struct DeploymentBody`). The body of these tools is always an object.
#[test]
fn the_catalog_write_tools_declare_body_as_an_object() {
    for tool in ["create_model_catalog_entity", "update_model_catalog_entity"] {
        let info = AgentGateway::registered_tool_names().into_iter().find(|t| t.name == tool).unwrap_or_else(|| panic!("{tool} is registered"));
        let body = &info.input_schema["properties"]["body"];
        assert_eq!(body["type"], "object", "{tool}: body is declared as {body}");
    }
}

/// MCP clients (OpenCode among them) refuse the whole `tools/list` answer when one tool's `outputSchema` has no `"type": "object"`:
/// `Invalid result for tools/list ... outputSchema.type expected "object"`. A tool that returns a bare `serde_json::Value` gets a
/// schema without a type, so it must return `ObjectOutput` instead.
#[test]
fn every_tool_declares_an_object_output_schema() {
    let bad: Vec<String> = AgentGateway::tool_router().list_all().iter()
        .filter(|tool| tool.output_schema.as_ref().is_some_and(|schema| schema.get("type").and_then(serde_json::Value::as_str) != Some("object")))
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(bad.is_empty(), "these tools declare an output schema that is not an object: {bad:?}");
}
