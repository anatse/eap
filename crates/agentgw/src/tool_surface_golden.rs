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
