//! context-fabric REQ-CFB-001: what the compile-on-request endpoint does with what the platform already reads.
//!
//! The gateway reads an adopted task's material once, in the body `build_multi_context_pack` writes (the
//! task, its dependencies, the files it names, the approved change text). This module turns that body into
//! the input of `context_select::select` and words the search query, so that the selection is the one the
//! manifest records and nothing is read twice or differently.

use serde_json::Value;
use uuid::Uuid;

use crate::context_select::{ChangeFileInput, DependencyInput, ScopeFileInput, SelectionInput, TaskInput};

/// How many characters of the task's text go into the search query.
const QUERY_CHARS: usize = 1_000;

/// The task, its dependencies, the edit scope and the change files of one task of the body.
/// `None` when the body has no such task or it has no source commit.
pub fn selection_input(body: &Value, task_id: Uuid) -> Option<SelectionInput> {
    let repositories = body.pointer("/authoritative/repositories")?.as_array()?;
    let (repository, task) = repositories.iter().find_map(|repository| {
        let task = repository["tasks"].as_array()?.iter().find(|task| task["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()) == Some(task_id))?;
        Some((repository, task))
    })?;
    let repository_id = uuid_of(&repository["repository"]["id"])?;
    let source_sha = repository["repository"]["source_sha"].as_str().filter(|sha| !sha.is_empty())?.to_owned();
    let task_input = TaskInput {
        id: task_id,
        repository_id,
        source_sha,
        title: task["title"].as_str().unwrap_or_default().to_owned(),
        description: task["description"].as_str().unwrap_or_default().to_owned(),
        has_change: !task["spec_change_task"].is_null(),
    };
    let dependencies = task["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|dependency| {
            Some(DependencyInput {
                task_id: uuid_of(&dependency["task_id"])?,
                repository_id,
                title: dependency["title"].as_str().unwrap_or_default().to_owned(),
                status: dependency["status"].as_str().unwrap_or_default().to_owned(),
                merge_commit: dependency["merge_commit"].as_str().map(str::to_owned),
            })
        })
        .collect();
    // `edit_scope` is read in the anchor repository, the one of the task.
    let edit_scope = body["authoritative"]["edit_scope"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|file| file["reason"] != "area_directory")
        .map(|file| {
            let content = file["content"].as_str().filter(|_| file["found"] == true).map(str::to_owned);
            ScopeFileInput {
                repository_id,
                source_sha: file["source_sha"].as_str().unwrap_or_default().to_owned(),
                path: file["path"].as_str().unwrap_or_default().to_owned(),
                via: file["via"].as_str().unwrap_or("source").to_owned(),
                unavailable_reason: content.is_none().then(|| file["reason"].as_str().unwrap_or("not_found").to_owned()),
                content,
            }
        })
        .collect();
    let change = &body["authoritative"]["change"];
    let change_files = if change["available"] == true {
        let change_repository = uuid_of(&change["repository_id"]).unwrap_or(repository_id);
        let change_sha = change["source_sha"].as_str().unwrap_or_default();
        change["files"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| ChangeFileInput {
                repository_id: change_repository,
                source_sha: change_sha.to_owned(),
                path: file["path"].as_str().unwrap_or_default().to_owned(),
                content: file["content"].as_str().map(str::to_owned),
            })
            .collect()
    } else {
        Vec::new()
    };
    let change_unavailable = (change["available"] != true).then(|| change["reason"].as_str().unwrap_or("the change text is not available").to_owned());
    Some(SelectionInput { task: task_input, edit_scope, dependencies, change_files, change_unavailable })
}

/// The search query of a task: its title and its description, cut at a fixed length.
pub fn query_text(task: &TaskInput) -> String {
    format!("{}\n{}", task.title, task.description).trim().chars().take(QUERY_CHARS).collect()
}

fn uuid_of(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|text| Uuid::parse_str(text).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn body() -> Value {
        json!({
            "authoritative": {
                "repositories": [{
                    "repository": { "id": id(1), "source_sha": "abc" },
                    "tasks": [
                        { "id": id(10), "title": "Other", "description": "not this one", "dependencies": [] },
                        { "id": id(11), "title": "Mine", "description": "do it", "spec_change_task": { "text": "do it" }, "dependencies": [
                            { "task_id": id(12), "title": "Before", "status": "done", "merge_commit": "def" },
                            { "task_id": "not-a-uuid", "title": "Broken" },
                        ] },
                    ],
                }],
                "edit_scope": [
                    { "path": "a.rs", "via": "source", "found": true, "source_sha": "abc", "content": "fn a() {}" },
                    { "path": "gone.rs", "via": "symbol:x", "found": false, "source_sha": "abc", "reason": "path_scope", "content": "STALE-TEXT-OF-A-FILE-OUT-OF-SCOPE" },
                ],
                "change": { "available": true, "repository_id": id(1), "source_sha": "abc", "files": [
                    { "path": "openspec/changes/c/proposal.md", "content": "# P" },
                    { "path": "openspec/changes/c/design.md", "content": null },
                ] },
            }
        })
    }

    #[test]
    fn the_input_holds_the_task_asked_for_and_nothing_of_the_other_tasks() {
        let input = selection_input(&body(), id(11)).unwrap();
        assert_eq!((input.task.title.as_str(), input.task.description.as_str()), ("Mine", "do it"));
        assert_eq!(input.task.source_sha, "abc");
        assert_eq!(input.dependencies.len(), 1, "a dependency without a readable id is not invented");
        assert_eq!(input.dependencies[0].merge_commit.as_deref(), Some("def"));
    }

    #[test]
    fn a_scope_file_the_platform_could_not_read_carries_its_reason_and_no_content() {
        let input = selection_input(&body(), id(11)).unwrap();
        let gone = input.edit_scope.iter().find(|file| file.path == "gone.rs").unwrap();
        assert!(gone.content.is_none(), "a file the platform reported as not found shows no text");
        assert_eq!(gone.unavailable_reason.as_deref(), Some("path_scope"));
        let read = input.edit_scope.iter().find(|file| file.path == "a.rs").unwrap();
        assert_eq!((read.content.as_deref(), read.unavailable_reason.as_deref()), (Some("fn a() {}"), None));
    }

    #[test]
    fn an_unavailable_change_gives_no_change_files_and_an_unknown_task_gives_no_input() {
        let mut unavailable = body();
        unavailable["authoritative"]["change"] = json!({ "available": false, "reason": "the change was not found", "files": [{ "path": "openspec/changes/c/proposal.md", "content": "# P" }] });
        assert!(selection_input(&unavailable, id(11)).unwrap().change_files.is_empty());
        assert_eq!(selection_input(&unavailable, id(11)).unwrap().change_unavailable.as_deref(), Some("the change was not found"), "the reason the platform gave is carried on");
        assert_eq!(selection_input(&body(), id(11)).unwrap().change_unavailable, None);
        assert!(selection_input(&body(), id(99)).is_none());
        assert!(selection_input(&json!({ "schema_version": 1 }), id(11)).is_none());
    }

    #[test]
    fn the_query_is_the_title_then_the_description_cut_at_the_limit() {
        let input = selection_input(&body(), id(11)).unwrap();
        assert_eq!(query_text(&input.task), "Mine\ndo it");
        let mut long = input.task.clone();
        long.description = "w".repeat(5_000);
        assert_eq!(query_text(&long).chars().count(), 1_000, "the limit is a number of the contract, not whatever the constant is");
    }

    #[test]
    fn a_task_has_a_change_behind_it_when_the_pack_holds_its_spec_change_task() {
        assert!(selection_input(&body(), id(11)).unwrap().task.has_change);
        let mut ad_hoc = body();
        ad_hoc["authoritative"]["repositories"][0]["tasks"][1].as_object_mut().unwrap().remove("spec_change_task");
        assert!(!selection_input(&ad_hoc, id(11)).unwrap().task.has_change);
    }
}
