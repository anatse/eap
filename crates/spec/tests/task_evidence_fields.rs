//! scenario-evidence-contract 1.1 (REQ-SEC-002, SEC-D2): the optional `paths`, `filter` and `list` of a test task in
//! `.platform/tasks.yaml`.
//!
//! Every case reads a fixture FILE, commits it as `.platform/tasks.yaml` of a throwaway git repository and parses the
//! blob read back from that commit with `git show` -- the same bytes the server reads through its git backend
//! (`agentgw::declared_task_checks_at`, `parse_validation_task_graph`), never a structure built in the test.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use spec::{TestNameFormat, parse_repository_task_graph};

const TASKS_PATH: &str = ".platform/tasks.yaml";

fn fixture(name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    Ok(fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/evidence-fields").join(name))?)
}

fn git(repository: &Path, args: &[&str]) -> Result<Vec<u8>, Box<dyn Error>> {
    let output = Command::new("git").arg("-C").arg(repository).args(args).output()?;
    if !output.status.success() {
        return Err(format!("git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(output.stdout)
}

/// The fixture as `.platform/tasks.yaml` at the head commit of a new repository, read back from that commit.
fn committed_task_graph(fixture_name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let repository = tempfile::tempdir()?;
    let path = repository.path().join(TASKS_PATH);
    fs::create_dir_all(path.parent().ok_or("no parent")?)?;
    fs::write(&path, fixture(fixture_name)?)?;
    git(repository.path(), &["init", "--quiet"])?;
    git(repository.path(), &["config", "user.name", "Evidence fields fixture"])?;
    git(repository.path(), &["config", "user.email", "evidence-fields@example.invalid"])?;
    git(repository.path(), &["add", TASKS_PATH])?;
    git(repository.path(), &["commit", "--quiet", "-m", "fixture: task graph"])?;
    let sha = String::from_utf8(git(repository.path(), &["rev-parse", "HEAD"])?)?.trim().to_owned();
    git(repository.path(), &["show", &format!("{sha}:{TASKS_PATH}")])
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn a_test_task_declares_its_paths_its_list_command_and_its_filter() -> Result<(), Box<dyn Error>> {
    let graph = parse_repository_task_graph(&committed_task_graph("tasks.yaml")?)?;
    let task = |id: &str| graph.tasks.iter().find(|task| task.id == id).ok_or(format!("no task {id}"));

    let controller = task("controller")?;
    assert_eq!(controller.paths, strings(&["apps/agent-controller/**", "crates/agent-protocol/**"]));
    assert_eq!(controller.list, strings(&["cargo", "test", "--locked", "-p", "agent-controller", "--", "--list"]));
    let filter = controller.filter.as_ref().ok_or("controller has no filter")?;
    assert_eq!(filter.argv, strings(&["cargo", "test", "--locked", "-p", "agent-controller", "--", "--exact", "{test}"]));
    assert_eq!(filter.name, TestNameFormat::Identifier);

    let web = task("web")?;
    assert_eq!(web.paths, strings(&["web/**"]));
    assert!(web.list.is_empty(), "a task that names no list command has none");
    let filter = web.filter.as_ref().ok_or("web has no filter")?;
    assert_eq!(filter.argv.last().map(String::as_str), Some("--grep={test}"), "the placeholder may sit inside an argument");
    assert_eq!(filter.name, TestNameFormat::Text);

    let plain = task("plain")?;
    assert!(plain.paths.is_empty() && plain.list.is_empty() && plain.filter.is_none(), "all three stay optional");
    Ok(())
}

#[test]
fn an_unknown_task_field_is_refused() -> Result<(), Box<dyn Error>> {
    let error = parse_repository_task_graph(&committed_task_graph("unknown-field.yaml")?)
        .expect_err("a misspelt or unknown task field must not be silently ignored");
    assert!(error.contains("no_such_field"), "the error names the field: {error}");
    Ok(())
}

#[test]
fn a_filter_without_the_test_placeholder_is_refused() -> Result<(), Box<dyn Error>> {
    let error = parse_repository_task_graph(&committed_task_graph("filter-without-placeholder.yaml")?)
        .expect_err("a filter that cannot name the test would run every test");
    assert!(error.contains("controller") && error.contains("{test}"), "the error names the task and the placeholder: {error}");
    Ok(())
}

#[test]
fn a_filter_with_an_unknown_name_format_is_refused() -> Result<(), Box<dyn Error>> {
    let error = parse_repository_task_graph(&committed_task_graph("filter-unknown-name.yaml")?)
        .expect_err("the name format is identifier or text");
    assert!(error.contains("regex"), "the error names the format: {error}");
    Ok(())
}
