//! `xtask lint-deps` (`ARCHITECTURE.md` section 4.1, REQ-WSB-001): checks every normal
//! (non-dev, non-build) workspace dependency reported by `cargo metadata` against the
//! table in `crate-deps.yaml`. The rules are data, not code: a new boundary is a new
//! row in the table.
//!
//! A crate that is absent from the table is not restricted. Every crate the table
//! names must be a workspace member, so a misspelt name fails the check instead of
//! silently turning a rule into a no-op.

use cargo_metadata::{DependencyKind, MetadataCommand};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

/// Table location relative to the workspace root.
const TABLE_PATH: &str = "apps/xtask/crate-deps.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DepTable {
    crates: BTreeMap<String, CrateRule>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CrateRule {
    /// The crate must not depend on any of these.
    #[serde(default)]
    forbid: Vec<String>,
    /// The crate may depend on no workspace crate except these.
    #[serde(default)]
    only: Option<Vec<String>>,
}

/// Normal workspace dependencies: crate name to the workspace crates it depends on.
pub(crate) struct WorkspaceEdges {
    members: BTreeSet<String>,
    edges: BTreeMap<String, BTreeSet<String>>,
}

pub(crate) fn run() -> ExitCode {
    match check(None, None) {
        Ok(()) => {
            println!("xtask lint-deps: OK — no forbidden crate-dependency edges found.");
            ExitCode::SUCCESS
        }
        Err(violations) => {
            eprintln!("xtask lint-deps: FAILED — {TABLE_PATH} is not satisfied (ARCHITECTURE.md §4.1):");
            for v in &violations {
                eprintln!("  - {v}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Reads the workspace (the one at `manifest`, or the one around the current directory)
/// and checks it against the table (`table`, or `TABLE_PATH` under the workspace root).
pub(crate) fn check(manifest: Option<&Path>, table: Option<&Path>) -> Result<(), Vec<String>> {
    let mut command = MetadataCommand::new();
    if let Some(manifest) = manifest {
        command.manifest_path(manifest);
        // `cargo metadata` is a child process and inherits the working directory; other xtask
        // tests move it into directories they delete, so run it from the manifest's own folder.
        if let Some(dir) = manifest.parent() {
            command.current_dir(dir);
        }
    }
    let metadata = command.exec().map_err(|e| vec![format!("cargo metadata failed: {e}")])?;
    let table_path = match table {
        Some(path) => path.to_path_buf(),
        None => metadata.workspace_root.join(TABLE_PATH).into_std_path_buf(),
    };
    let table = load_table(&table_path).map_err(|e| vec![e])?;
    let edges = workspace_edges(&metadata).map_err(|e| vec![e])?;
    let violations = violations(&table, &edges);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

pub(crate) fn load_table(path: &Path) -> Result<DepTable, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_yaml::from_str(&text).map_err(|e| format!("{} is not a valid dependency table: {e}", path.display()))
}

fn workspace_edges(metadata: &cargo_metadata::Metadata) -> Result<WorkspaceEdges, String> {
    let resolve = metadata.resolve.as_ref().ok_or("cargo metadata returned no resolve graph")?;
    let name_of = |id: &cargo_metadata::PackageId| -> String {
        metadata.packages.iter().find(|p| &p.id == id).map_or_else(|| "<unknown>".to_owned(), |p| p.name.to_string())
    };
    let workspace_ids: BTreeSet<_> = metadata.workspace_members.iter().collect();
    let mut members = BTreeSet::new();
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for node in &resolve.nodes {
        if !workspace_ids.contains(&node.id) {
            continue;
        }
        let name = name_of(&node.id);
        members.insert(name.clone());
        let deps = edges.entry(name).or_default();
        for dep in &node.deps {
            // Only normal edges create architectural coupling: a crate's own test suite
            // reaching for `test-support` is not what this lint guards against.
            if workspace_ids.contains(&dep.pkg) && dep.dep_kinds.iter().any(|k| k.kind == DependencyKind::Normal) {
                deps.insert(name_of(&dep.pkg));
            }
        }
    }
    Ok(WorkspaceEdges { members, edges })
}

/// Pure check of the table against the edges; one message per violation.
pub(crate) fn violations(table: &DepTable, graph: &WorkspaceEdges) -> Vec<String> {
    let mut out = Vec::new();
    for (name, rule) in &table.crates {
        let named = std::iter::once(name).chain(rule.forbid.iter()).chain(rule.only.iter().flatten());
        for n in named {
            if !graph.members.contains(n) {
                out.push(format!("the table names `{n}`, which is not a workspace crate"));
            }
        }
        let Some(deps) = graph.edges.get(name) else { continue };
        for forbidden in &rule.forbid {
            if deps.contains(forbidden) {
                out.push(format!("{name} -> {forbidden}"));
            }
        }
        if let Some(only) = &rule.only {
            for dep in deps.iter().filter(|d| !only.contains(d)) {
                let allowed = only.iter().map(|o| format!("`{o}`")).collect::<Vec<_>>().join(", ");
                out.push(format!("{name} -> {dep} (only {allowed} allowed)"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn real_table() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("crate-deps.yaml")
    }

    /// A throwaway workspace with the crates the real table names. `extra` adds lines to a
    /// crate's `Cargo.toml` (a dependency section), the way a real edit would.
    fn workspace(extra: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let crates = ["common", "git", "auth", "metadata", "storage", "secrets", "server", "agent-controller", "agentgw", "model-gateway", "model-core", "adapter-contracts", "rig-runtime"];
        let members = crates.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
        fs::write(dir.path().join("Cargo.toml"), format!("[workspace]\nmembers = [{members}]\nresolver = \"2\"\n")).unwrap();
        for name in crates {
            let root = dir.path().join(name);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/lib.rs"), "").unwrap();
            let more: String = extra.iter().filter(|(c, _)| *c == name).map(|(_, t)| format!("{t}\n")).collect();
            fs::write(root.join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n{more}")).unwrap();
        }
        dir
    }

    fn check_in(dir: &tempfile::TempDir, table: &Path) -> Result<(), Vec<String>> {
        check(Some(&dir.path().join("Cargo.toml")), Some(table))
    }

    #[test]
    fn the_table_keeps_the_rules_the_lint_had_before_it_was_data() {
        let table = load_table(&real_table()).unwrap();
        let git = &table.crates["git"];
        assert!(git.forbid.contains(&"auth".to_owned()) && git.forbid.contains(&"metadata".to_owned()));
        for name in ["storage", "secrets"] {
            assert_eq!(table.crates[name].only.as_deref(), Some(&["common".to_owned()][..]), "{name}");
        }
    }

    #[test]
    fn the_real_workspace_satisfies_the_real_table() {
        // The manifest is named explicitly: other xtask tests change the process working
        // directory, so a lookup from the current directory races with them.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        assert_eq!(check(Some(&manifest), None), Ok(()));
    }

    #[test]
    fn a_forbidden_edge_in_a_real_manifest_fails_and_names_both_crates() {
        let dir = workspace(&[("git", "[dependencies]\nauth = { path = \"../auth\" }")]);
        let err = check_in(&dir, &real_table()).unwrap_err();
        assert_eq!(err, vec!["git -> auth".to_owned()]);
    }

    #[test]
    fn the_gateway_may_not_depend_on_the_server_the_controller_or_the_agent_gateway() {
        for forbidden in ["server", "agent-controller", "agentgw"] {
            let dir = workspace(&[("model-gateway", &format!("[dependencies]\n{forbidden} = {{ path = \"../{forbidden}\" }}"))]);
            let err = check_in(&dir, &real_table()).unwrap_err();
            assert_eq!(err, vec![format!("model-gateway -> {forbidden}")]);
        }
    }

    #[test]
    fn the_model_core_depends_on_nothing_of_the_platform_but_common() {
        for forbidden in ["server", "agent-controller", "agentgw", "model-gateway", "metadata"] {
            let dir = workspace(&[("model-core", &format!("[dependencies]\n{forbidden} = {{ path = \"../{forbidden}\" }}"))]);
            let err = check_in(&dir, &real_table()).unwrap_err();
            assert_eq!(err, vec![format!("model-core -> {forbidden} (only `common` allowed)")]);
        }
    }

    #[test]
    fn a_dev_dependency_of_the_model_core_on_metadata_is_not_a_violation() {
        let dir = workspace(&[("model-core", "[dev-dependencies]\nmetadata = { path = \"../metadata\" }")]);
        assert_eq!(check_in(&dir, &real_table()), Ok(()));
    }

    #[test]
    fn a_crate_outside_its_only_list_fails() {
        let dir = workspace(&[("storage", "[dependencies]\nmetadata = { path = \"../metadata\" }")]);
        let err = check_in(&dir, &real_table()).unwrap_err();
        assert_eq!(err, vec!["storage -> metadata (only `common` allowed)".to_owned()]);
    }

    #[test]
    fn a_dev_dependency_is_not_a_violation() {
        let dir = workspace(&[("git", "[dev-dependencies]\nauth = { path = \"../auth\" }")]);
        assert_eq!(check_in(&dir, &real_table()), Ok(()));
    }

    #[test]
    fn a_dependency_the_table_allows_passes() {
        let dir = workspace(&[("storage", "[dependencies]\ncommon = { path = \"../common\" }")]);
        assert_eq!(check_in(&dir, &real_table()), Ok(()));
    }

    #[test]
    fn a_table_naming_an_unknown_crate_is_an_error() {
        let dir = workspace(&[]);
        let table = dir.path().join("table.yaml");
        fs::write(&table, "crates:\n  gitt:\n    forbid: [auth]\n").unwrap();
        let err = check_in(&dir, &table).unwrap_err();
        assert_eq!(err, vec!["the table names `gitt`, which is not a workspace crate".to_owned()]);
    }

    #[test]
    fn an_unknown_field_in_the_table_is_refused() {
        let dir = workspace(&[]);
        let table = dir.path().join("table.yaml");
        fs::write(&table, "crates:\n  git:\n    forbidden: [auth]\n").unwrap();
        let err = check_in(&dir, &table).unwrap_err();
        assert!(err[0].contains("not a valid dependency table"), "{err:?}");
    }
}
