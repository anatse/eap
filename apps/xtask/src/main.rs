//! Forbidden-edge lint (P1-1, `ARCHITECTURE.md` §4.1): fails if `git` ever
//! gains a real dependency edge toward `auth`/`metadata`, or if
//! `storage`/`secrets` ever gain a real dependency edge toward anything
//! beyond `common`. "Real" means a normal (non-dev, non-build) dependency
//! — a crate's own test suite reaching for `test-support` doesn't create
//! the architectural coupling this guards against.
//!
//! Run via `cargo run -p xtask -- lint-deps` (see also `.github/workflows/ci.yml`).

use cargo_metadata::{DependencyKind, MetadataCommand};
use std::collections::HashSet;
use std::process::ExitCode;

fn main() -> ExitCode {
    match check_forbidden_edges() {
        Ok(()) => {
            println!("xtask lint-deps: OK — no forbidden crate-dependency edges found.");
            ExitCode::SUCCESS
        }
        Err(violations) => {
            eprintln!("xtask lint-deps: FAILED — forbidden dependency edge(s) found (ARCHITECTURE.md §4.1):");
            for v in &violations {
                eprintln!("  - {v}");
            }
            ExitCode::FAILURE
        }
    }
}

fn check_forbidden_edges() -> Result<(), Vec<String>> {
    let metadata = MetadataCommand::new().exec().expect("failed to run `cargo metadata`");
    let workspace_ids: HashSet<_> = metadata.workspace_members.iter().collect();
    let resolve = metadata.resolve.as_ref().expect("cargo metadata should include a resolve graph");

    let package_name = |id: &cargo_metadata::PackageId| -> &str {
        metadata
            .packages
            .iter()
            .find(|p| &p.id == id)
            .map(|p| p.name.as_str())
            .unwrap_or("<unknown>")
    };

    // Direct, *normal* (non-dev, non-build) workspace-local dependencies
    // of `pkg_name` — the only edges that create real architectural
    // coupling, per this lint's own doc comment.
    let real_workspace_deps = |pkg_name: &str| -> HashSet<String> {
        let Some(node) = resolve.nodes.iter().find(|n| package_name(&n.id) == pkg_name) else {
            return HashSet::new();
        };
        node.deps
            .iter()
            .filter(|dep| workspace_ids.contains(&dep.pkg))
            .filter(|dep| dep.dep_kinds.iter().any(|dk| dk.kind == DependencyKind::Normal))
            .map(|dep| package_name(&dep.pkg).to_string())
            .collect()
    };

    let mut violations = Vec::new();

    let git_deps = real_workspace_deps("git");
    for forbidden in ["auth", "metadata"] {
        if git_deps.contains(forbidden) {
            violations.push(format!("git -> {forbidden}"));
        }
    }

    for crate_name in ["storage", "secrets"] {
        for dep in real_workspace_deps(crate_name) {
            if dep != "common" {
                violations.push(format!("{crate_name} -> {dep} (only `common` is allowed)"));
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}
