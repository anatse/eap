//! `xtask lint-spi` (REQ-WSB-002): every public trait of the contract crates named in
//! `spi-contracts.yaml` has an `impl` outside `#[cfg(test)]`, or an entry in the exception
//! list that names the phase which owns the missing implementation and a reason.
//!
//! The sources are parsed with `syn` and walked along the module tree from each crate root,
//! so an `impl` under `#[cfg(test)]` (inline or in an out-of-line module file) does not
//! count, and a trait name in a comment or a string does not either. Known limits: an
//! `impl` is matched to a trait by the last segment of its path, impls produced by macros
//! are not seen.

use cargo_metadata::MetadataCommand;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

/// Table location relative to the workspace root.
const TABLE_PATH: &str = "apps/xtask/spi-contracts.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpiTable {
    contract_crates: Vec<String>,
    #[serde(default)]
    exceptions: BTreeMap<String, Exception>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Exception {
    /// Phase that owns the missing implementation, written `Ф<number>`.
    #[serde(default)]
    owner_phase: String,
    #[serde(default)]
    reason: String,
}

/// What one crate's production sources declare and implement.
#[derive(Debug, Default)]
struct CrateScan {
    /// Public traits, by name.
    traits: BTreeSet<String>,
    /// Last path segment of every trait that has a production `impl ... for`.
    implemented: BTreeSet<String>,
}

pub(crate) fn run() -> ExitCode {
    match check(None, None) {
        Ok(()) => {
            println!("xtask lint-spi: OK — every contract trait has a production impl or an owned exception.");
            ExitCode::SUCCESS
        }
        Err(problems) => {
            eprintln!("xtask lint-spi: FAILED — {TABLE_PATH} is not satisfied (REQ-WSB-002):");
            for p in &problems {
                eprintln!("  - {p}");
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
        // `cargo metadata` inherits the working directory, which other xtask tests move into
        // directories they delete; see `lint_deps::check`.
        if let Some(dir) = manifest.parent() {
            command.current_dir(dir);
        }
    }
    command.no_deps();
    let metadata = command.exec().map_err(|e| vec![format!("cargo metadata failed: {e}")])?;
    let table_path = match table {
        Some(path) => path.to_path_buf(),
        None => metadata.workspace_root.join(TABLE_PATH).into_std_path_buf(),
    };
    let table = load_table(&table_path).map_err(|e| vec![e])?;

    let mut scans: BTreeMap<String, CrateScan> = BTreeMap::new();
    for package in metadata.workspace_packages() {
        let mut scan = CrateScan::default();
        for target in package.targets.iter().filter(|t| t.is_lib() || t.is_bin()) {
            scan_file(target.src_path.as_std_path(), &mut scan).map_err(|e| vec![format!("{}: {e}", package.name)])?;
        }
        scans.insert(package.name.to_string(), scan);
    }
    let problems = problems(&table, &scans);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

pub(crate) fn load_table(path: &Path) -> Result<SpiTable, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_yaml::from_str(&text).map_err(|e| format!("{} is not a valid contract table: {e}", path.display()))
}

/// Pure check of the table against what the crates declare and implement.
fn problems(table: &SpiTable, scans: &BTreeMap<String, CrateScan>) -> Vec<String> {
    let mut out = Vec::new();
    let implemented: BTreeSet<&String> = scans.values().flat_map(|s| s.implemented.iter()).collect();
    let mut declared: BTreeMap<&String, &String> = BTreeMap::new();
    for name in &table.contract_crates {
        match scans.get(name) {
            None => out.push(format!("the table names `{name}`, which is not a workspace crate")),
            Some(scan) => declared.extend(scan.traits.iter().map(|t| (t, name))),
        }
    }
    for (name, krate) in &declared {
        if !implemented.contains(name) && !table.exceptions.contains_key(*name) {
            out.push(format!("trait `{name}` ({krate}) has no implementation outside #[cfg(test)] and no entry in the exception list"));
        }
    }
    for (name, exception) in &table.exceptions {
        if !is_phase(&exception.owner_phase) {
            out.push(format!("exception for `{name}` names no owner phase (expected `Ф<number>`, got {:?})", exception.owner_phase));
        }
        if exception.reason.trim().is_empty() {
            out.push(format!("exception for `{name}` gives no reason"));
        }
        if !declared.contains_key(name) {
            out.push(format!("exception for `{name}`, which is not a public trait of a contract crate"));
        } else if implemented.contains(name) {
            out.push(format!("exception for `{name}`, which already has an implementation: remove the entry"));
        }
    }
    out
}

/// `Ф` followed by digits only.
fn is_phase(text: &str) -> bool {
    text.strip_prefix('Ф').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Parses a crate-root file and every module reachable from it outside `#[cfg(test)]`.
fn scan_file(path: &Path, scan: &mut CrateScan) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let file = syn::parse_file(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
    // Children of `lib.rs`, `main.rs` and `mod.rs` live next to the file; children of `foo.rs`
    // live in `foo/`.
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let module_dir = if matches!(stem, "lib" | "main" | "mod") { parent.clone() } else { parent.join(stem) };
    scan_items(&file.items, &module_dir, &parent, scan)
}

/// `path_base` is where a `#[path = ".."]` on a module declared here is resolved from: the
/// folder of the source file, or the folder of the inline module that holds the declaration.
fn scan_items(items: &[syn::Item], module_dir: &Path, path_base: &Path, scan: &mut CrateScan) -> Result<(), String> {
    for item in items {
        match item {
            syn::Item::Trait(t) if !test_only(&t.attrs) && matches!(t.vis, syn::Visibility::Public(_)) => {
                scan.traits.insert(t.ident.to_string());
            }
            syn::Item::Impl(i) if !test_only(&i.attrs) => {
                if let Some((_, path, _)) = &i.trait_
                    && let Some(last) = path.segments.last()
                {
                    scan.implemented.insert(last.ident.to_string());
                }
            }
            syn::Item::Mod(m) if !test_only(&m.attrs) => {
                let dir = module_dir.join(m.ident.to_string());
                match &m.content {
                    Some((_, inner)) => scan_items(inner, &dir, &dir, scan)?,
                    None => {
                        let file = match explicit_path(&m.attrs) {
                            Some(relative) => path_base.join(relative),
                            None => {
                                let flat = module_dir.join(format!("{}.rs", m.ident));
                                if flat.is_file() { flat } else { dir.join("mod.rs") }
                            }
                        };
                        scan_file(&file, scan)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The value of a `#[path = ".."]` attribute, if the module has one.
fn explicit_path(attrs: &[syn::Attribute]) -> Option<String> {
    attrs.iter().find_map(|a| match &a.meta {
        syn::Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
            syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. }) => Some(s.value()),
            _ => None,
        },
        _ => None,
    })
}

/// True when the attributes make the item exist only in test builds.
fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().filter(|a| a.path().is_ident("cfg")).any(|a| a.parse_args::<syn::Meta>().is_ok_and(|m| meta_is_test_only(&m)))
}

/// `test`, `all(.., test, ..)`, and `any(..)` of test-only predicates; never `not(..)`.
fn meta_is_test_only(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(p) => p.is_ident("test"),
        syn::Meta::List(list) => {
            let all = list.path.is_ident("all");
            let any = list.path.is_ident("any");
            if !all && !any {
                return false;
            }
            let Ok(children) = list.parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated) else {
                return false;
            };
            if all {
                children.iter().any(meta_is_test_only)
            } else {
                !children.is_empty() && children.iter().all(meta_is_test_only)
            }
        }
        syn::Meta::NameValue(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn real_table() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("spi-contracts.yaml")
    }

    const TABLE_EMPTY: &str = "contract_crates: [contracts]\n";

    /// A throwaway workspace: `contracts` (the contract crate) and `app` (depends on it).
    /// `files` are `(crate, path under the crate, content)`; every crate gets an empty
    /// `src/lib.rs` unless a file replaces it.
    fn workspace(files: &[(&str, &str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers = [\"contracts\", \"app\"]\nresolver = \"2\"\n").unwrap();
        for (name, dep) in [("contracts", ""), ("app", "[dependencies]\ncontracts = { path = \"../contracts\" }\n")] {
            let root = dir.path().join(name);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/lib.rs"), "").unwrap();
            fs::write(root.join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n{dep}")).unwrap();
        }
        for (krate, path, content) in files {
            let file = dir.path().join(krate).join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        dir
    }

    fn check_with(dir: &tempfile::TempDir, table: &str) -> Result<(), Vec<String>> {
        let table_path = dir.path().join("table.yaml");
        fs::write(&table_path, table).unwrap();
        check(Some(&dir.path().join("Cargo.toml")), Some(&table_path))
    }

    const NO_IMPL: &str = "no implementation outside #[cfg(test)] and no entry in the exception list";

    #[test]
    fn the_real_workspace_satisfies_the_real_table() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        assert_eq!(check(Some(&manifest), None), Ok(()));
    }

    #[test]
    fn the_real_table_owns_the_one_known_gap() {
        let table = load_table(&real_table()).unwrap();
        assert_eq!(table.contract_crates, vec!["adapter-contracts".to_owned()]);
        let e = &table.exceptions["ObservabilityAdapter"];
        assert_eq!(e.owner_phase, "Ф2");
        assert!(!e.reason.trim().is_empty());
        // AgentRuntime and ModelCallGate have their implementation and left the list; the two traits of the contract suite are test support
        // that the runtimes implement in their own tests.
        let names: Vec<&str> = table.exceptions.keys().map(String::as_str).collect();
        assert_eq!(names, ["Harness", "ModelSeen", "ObservabilityAdapter"]);
        for support in ["Harness", "ModelSeen"] {
            assert_eq!(table.exceptions[support].owner_phase, "Ф3");
        }
    }

    #[test]
    fn a_public_trait_without_an_impl_fails_and_names_it() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub trait Thing {}\n")]);
        let err = check_with(&dir, TABLE_EMPTY).unwrap_err();
        assert_eq!(err, vec![format!("trait `Thing` (contracts) has {NO_IMPL}")]);
    }

    #[test]
    fn a_trait_name_in_a_comment_or_a_string_is_not_an_impl() {
        let src = "pub trait Thing {}\n// impl Thing for Fake {}\nconst S: &str = \"impl Thing for Other {}\";\n";
        let dir = workspace(&[("contracts", "src/lib.rs", src)]);
        assert_eq!(check_with(&dir, TABLE_EMPTY).unwrap_err().len(), 1);
    }

    #[test]
    fn an_impl_in_another_crate_counts() {
        let dir = workspace(&[
            ("contracts", "src/lib.rs", "pub trait Thing {}\n"),
            ("app", "src/lib.rs", "pub struct S;\nimpl contracts::Thing for S {}\n"),
        ]);
        assert_eq!(check_with(&dir, TABLE_EMPTY), Ok(()));
    }

    #[test]
    fn an_impl_only_in_an_inline_cfg_test_module_does_not_count() {
        let src = "pub trait Thing {}\n#[cfg(test)]\nmod tests {\n    struct Double;\n    impl super::Thing for Double {}\n}\n";
        let dir = workspace(&[("contracts", "src/lib.rs", src)]);
        assert_eq!(check_with(&dir, TABLE_EMPTY).unwrap_err(), vec![format!("trait `Thing` (contracts) has {NO_IMPL}")]);
    }

    #[test]
    fn an_impl_only_in_an_out_of_line_cfg_test_module_does_not_count() {
        let dir = workspace(&[
            ("contracts", "src/lib.rs", "pub trait Thing {}\n#[cfg(test)]\nmod doubles;\n"),
            ("contracts", "src/doubles.rs", "struct Double;\nimpl super::Thing for Double {}\n"),
        ]);
        assert_eq!(check_with(&dir, TABLE_EMPTY).unwrap_err(), vec![format!("trait `Thing` (contracts) has {NO_IMPL}")]);
    }

    #[test]
    fn an_impl_in_a_production_module_file_counts() {
        let dir = workspace(&[
            ("contracts", "src/lib.rs", "pub trait Thing {}\nmod real;\n"),
            ("contracts", "src/real.rs", "struct Real;\nimpl super::Thing for Real {}\n"),
        ]);
        assert_eq!(check_with(&dir, TABLE_EMPTY), Ok(()));
    }

    #[test]
    fn a_test_only_cfg_is_told_from_one_that_also_builds_in_production() {
        // `not(test)` and `any(test, feature)` build in production, `all(test, feature)` does not.
        for (cfg, counts) in [("not(test)", true), ("any(test, feature = \"x\")", true), ("all(test, feature = \"x\")", false), ("any(test, debug_assertions)", true), ("test", false)] {
            let src = format!("pub trait Thing {{}}\n#[cfg({cfg})]\nimpl Thing for () {{}}\n");
            let dir = workspace(&[("contracts", "src/lib.rs", &src)]);
            assert_eq!(check_with(&dir, TABLE_EMPTY).is_ok(), counts, "cfg({cfg})");
        }
    }

    #[test]
    fn a_trait_that_is_not_public_is_not_a_contract() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub(crate) trait Hidden {}\ntrait Private {}\n#[cfg(test)]\npub trait Probe {}\n")]);
        assert_eq!(check_with(&dir, TABLE_EMPTY), Ok(()));
    }

    #[test]
    fn an_exception_with_an_owner_and_a_reason_passes() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub trait Thing {}\n")]);
        let table = "contract_crates: [contracts]\nexceptions:\n  Thing:\n    owner_phase: \"Ф3\"\n    reason: not wired yet\n";
        assert_eq!(check_with(&dir, table), Ok(()));
    }

    #[test]
    fn an_exception_without_an_owner_phase_is_refused() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub trait Thing {}\n")]);
        for owner in ["", "owner_phase: \"\"\n    ", "owner_phase: later\n    ", "owner_phase: \"Ф\"\n    ", "owner_phase: \"Ф3b\"\n    "] {
            let table = format!("contract_crates: [contracts]\nexceptions:\n  Thing:\n    {owner}reason: not wired yet\n");
            let err = check_with(&dir, &table).unwrap_err();
            assert_eq!(err.len(), 1, "{owner:?}: {err:?}");
            assert!(err[0].starts_with("exception for `Thing` names no owner phase"), "{owner:?}: {err:?}");
        }
    }

    #[test]
    fn an_exception_without_a_reason_is_refused() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub trait Thing {}\n")]);
        let table = "contract_crates: [contracts]\nexceptions:\n  Thing:\n    owner_phase: \"Ф3\"\n    reason: \"  \"\n";
        assert_eq!(check_with(&dir, table).unwrap_err(), vec!["exception for `Thing` gives no reason".to_owned()]);
    }

    #[test]
    fn an_exception_for_a_missing_trait_is_refused() {
        let dir = workspace(&[("contracts", "src/lib.rs", "")]);
        let table = "contract_crates: [contracts]\nexceptions:\n  Gone:\n    owner_phase: \"Ф3\"\n    reason: r\n";
        assert_eq!(check_with(&dir, table).unwrap_err(), vec!["exception for `Gone`, which is not a public trait of a contract crate".to_owned()]);
    }

    #[test]
    fn an_exception_for_an_implemented_trait_is_refused() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub trait Thing {}\nimpl Thing for () {}\n")]);
        let table = "contract_crates: [contracts]\nexceptions:\n  Thing:\n    owner_phase: \"Ф3\"\n    reason: r\n";
        let err = check_with(&dir, table).unwrap_err();
        assert_eq!(err, vec!["exception for `Thing`, which already has an implementation: remove the entry".to_owned()]);
    }

    #[test]
    fn a_table_naming_an_unknown_crate_or_field_is_an_error() {
        let dir = workspace(&[]);
        let err = check_with(&dir, "contract_crates: [contractz]\n").unwrap_err();
        assert_eq!(err, vec!["the table names `contractz`, which is not a workspace crate".to_owned()]);
        let err = check_with(&dir, "contract_crates: [contracts]\nexceptions:\n  Thing:\n    phase: x\n").unwrap_err();
        assert!(err[0].contains("not a valid contract table"), "{err:?}");
    }

    #[test]
    fn a_module_path_attribute_is_followed() {
        // The production impl sits in a file only a `#[path]` attribute can reach, and the
        // double sits in a `#[cfg(test)]` module reached the same way.
        let dir = workspace(&[
            ("contracts", "src/lib.rs", "pub trait Thing {}\npub trait Other {}\n#[path = \"elsewhere/real_impl.rs\"]\nmod y;\n#[cfg(test)]\n#[path = \"elsewhere/double.rs\"]\nmod z;\n"),
            ("contracts", "src/elsewhere/real_impl.rs", "impl super::Thing for () {}\n"),
            ("contracts", "src/elsewhere/double.rs", "impl super::Other for () {}\n"),
        ]);
        assert_eq!(check_with(&dir, TABLE_EMPTY).unwrap_err(), vec![format!("trait `Other` (contracts) has {NO_IMPL}")]);
    }

    #[test]
    fn a_module_file_that_does_not_exist_is_an_error_not_a_pass() {
        let dir = workspace(&[("contracts", "src/lib.rs", "pub trait Thing {}\nmod missing;\n")]);
        let err = check_with(&dir, TABLE_EMPTY).unwrap_err();
        assert!(err[0].contains("cannot read"), "{err:?}");
    }
}
