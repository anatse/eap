//! `architecture/conformance` — the core work function (task 8d-4c,
//! plan §4/§8.3/§8.19/§8.20/§10.5/§11.5). Given one `(repo_id, sha)`,
//! runs L2+L3 sverka (`crates/architecture`'s own pure functions, `8d-1`/
//! `8d-2`) against real data and publishes a real check run — modeled
//! directly on `verify_trigger.rs`'s own precedent: a plain function
//! called by a background trigger (the push consumer, `8d-4d`, and the
//! scheduled sweep, `8d-4e`, neither built yet), no `Claims`, no HTTP,
//! calling `CheckRunRepository::upsert_check_run` straight — the same
//! asymmetry `verify_trigger.rs`'s own doc names deliberately: unlike
//! `check_runs.rs::report_check_run`, this never publishes
//! `CheckRunCompleted` via the outbox.
//!
//! **Model resolution always reads `architecture.yaml` fresh at `sha`,
//! never [`architecture::ArchitectureStore::get_model`].** That method
//! only ever reflects the *default branch's* last successful import
//! (`architecture_import.rs` only imports on a default-branch push) —
//! using it here would check an MR's own moved code against the model's
//! *old* layout even when the same MR updates both together, exactly
//! the trap plan §8.19/§A3 names. Reading fresh is uniformly correct for
//! every caller (push, sweep, MR alike); the cost is one extra blob read
//! per check, the same read `architecture_import.rs` already pays on
//! every default-branch push. There is no second, "stored-path" branch
//! here to keep in sync with this one. `get_model` is still read once,
//! for [`Self::model_modified`]'s own comparison — see that doc.
//!
//! **The blocking setting decides the published `conclusion`, never a
//! fixed value** (`architecture::ArchitectureStore::is_blocking`, plan
//! §11.5). `merge_gate::aggregate_check_state` has no "required checks"
//! concept — *any* `CheckRun` whose `conclusion != Success` flips the
//! whole gate to `Failing`, so publishing the plan's own casual word
//! "neutral" (`CheckConclusion::Neutral`) would block every merge
//! regardless of the blocking setting. This module therefore only ever
//! publishes [`CheckConclusion::Success`] or [`CheckConclusion::Failure`]
//! — never `Neutral` — with `Failure` reserved for "blocking is on *and*
//! a real L2/L3 finding exists" (`3-C1`/`3-C2`/`3-C3`/`3-C7`).
//!
//! **`model_modified` is always computed and always included in
//! `details`, findings or not** (`S-13`, plan §10.5: "правка модели
//! видна явно"). Compares only `elements`/`relations` between the fresh
//! read and the stored projection — deliberately **not** `environments`,
//! which `ArchitectureStore::get_model`'s own doc already admits it
//! never round-trips (`replace_model` never persists `environments:`
//! anywhere); comparing that field would read every repo that *declares*
//! any environment as "modified" on every single check, a false
//! positive with nothing to do with this MR's own diff.
//!
//! **Visibility filtering (`3-C8`, plan §A8/§8.10) is deliberately not
//! this module's job.** There is no caller/`Claims` at publish time —
//! this runs from a background trigger, not an HTTP handler. Findings
//! are written into `details` unfiltered; whichever future route serves
//! a check run's own `details` back to a human is where per-caller
//! redaction belongs (`8d-4f`'s own scope, matching `architecture_api.rs`'s
//! existing `binding_is_visible` precedent).
//!
//! **A malformed `architecture.yaml` at `sha` (parse error, or not valid
//! UTF-8) never blocks a merge either**, the same §8.20 "an unconfigured
//! check must not punish the author" reasoning extended to "a currently
//! broken config file must not either" — recorded as an `error` in
//! `details` with `conclusion = Success`, not a fixed `Neutral` that
//! would block via `merge_gate` regardless of the blocking setting.
//!
//! **Real callers: `architecture_conformance_trigger` (`8d-4d`, push) and
//! a future scheduled sweep (`8d-4e`, not built yet).** Both call
//! [`run_and_publish`] directly with their own resolved `(repo_id, sha)`.

use architecture::{ArchitectureStore, ConfigReference, L2Target, SymbolOccurrence};
use common::{Oid, RepoId, Result};
use git::GitBackend;
use intelligence::CodeIntelIndex;
use metadata::{CheckConclusion, CheckRun, CheckRunRepository, CheckStatus, MetadataRepository};
use std::sync::Arc;

/// Same context name plan §4/§8.3 uses throughout — one real check-run
/// row per `(repo_id, sha)`, never a second competing context.
pub const CONFORMANCE_CHECK_CONTEXT: &str = "architecture/conformance";
const ARCHITECTURE_FILE_PATH: &str = "architecture.yaml";

#[derive(Clone)]
pub struct ConformanceDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub metadata: Arc<dyn MetadataRepository>,
    pub architecture: Arc<ArchitectureStore>,
    pub code_intel: Arc<CodeIntelIndex>,
    pub check_runs: Arc<dyn CheckRunRepository>,
}

/// Runs L2+L3 conformance for `repo_id` at `sha` and publishes the
/// result as a real `architecture/conformance` check run against
/// `(repo_id, sha)`. Returns the published [`CheckRun`]. See this
/// module's own doc for the model-resolution, conclusion-semantics, and
/// visibility decisions this makes.
pub async fn run_and_publish(deps: &ConformanceDeps, repo_id: RepoId, sha: &Oid) -> Result<CheckRun> {
    let repo = deps.metadata.get_repository(repo_id).await?;
    let repo_path = repo.path.as_str().to_string();

    let model_bytes = deps.git_backend.read_blob_at_path(repo_id, sha.clone(), ARCHITECTURE_FILE_PATH).await?;
    let model = match &model_bytes {
        // No file at this sha at all -- an honest empty model, not an
        // error; the same "absence is a fact" posture `architecture::parse`
        // itself already takes for an empty *file*.
        None => architecture::Model::default(),
        Some(bytes) => match std::str::from_utf8(bytes) {
            Err(e) => {
                let details = serde_json::json!({ "error": format!("{ARCHITECTURE_FILE_PATH} is not valid UTF-8: {e}") });
                return publish(deps, repo_id, sha, CheckConclusion::Success, details).await;
            }
            Ok(content) => match architecture::parse(content) {
                Err(parse_err) => {
                    let details = serde_json::json!({ "error": format!("{ARCHITECTURE_FILE_PATH}: {parse_err}") });
                    return publish(deps, repo_id, sha, CheckConclusion::Success, details).await;
                }
                Ok(m) => m,
            },
        },
    };

    // `S-13`/§10.5 -- see this module's own doc for why only
    // elements/relations are compared, never `environments`.
    let stored = deps.architecture.get_model(repo_id).await?;
    let model_modified = match &stored {
        Some(stored) => model.elements != stored.model.elements || model.relations != stored.model.relations,
        None => !model.elements.is_empty() || !model.relations.is_empty(),
    };

    let occurrences = deps.code_intel.list_occurrences_for_commit(repo_id, sha.as_str()).await?;
    let l3_input: Option<Vec<SymbolOccurrence>> = if occurrences.is_empty() {
        None
    } else {
        Some(occurrences.into_iter().map(|o| SymbolOccurrence { symbol: o.symbol, is_definition: o.is_definition, path: o.relative_path }).collect())
    };
    let l3_report = architecture::evaluate_l3(&model, &repo_path, l3_input.as_deref());
    let (l3_status, l3_findings) = match l3_report {
        architecture::L3Report::IndexMissing => ("index_missing", Vec::new()),
        architecture::L3Report::Findings(findings) => ("ok", findings),
    };

    let deployment_units = deps.architecture.get_deployment_units(repo_id).await?;
    let deployment_references = deps.architecture.get_deployment_references(repo_id).await?;
    let mut l2_findings = Vec::new();
    // Task 8e-1: per-environment status, the `l3_status` sibling this was
    // missing -- an environment with no deployment data imported at all
    // reports `"sources_missing"` (never manufacturing a `DeadRelation`
    // per declared relation), distinct from `"ok"` (data exists, these
    // are its real findings, possibly none).
    let mut l2_environment_status: std::collections::BTreeMap<String, &'static str> = std::collections::BTreeMap::new();
    for env in &model.environments {
        let targets: Vec<L2Target> = deployment_units
            .iter()
            .filter(|u| u.environment == env.name)
            .filter_map(|u| u.address.clone().map(|address| L2Target { element: u.element.clone(), address }))
            .collect();
        let references: Vec<ConfigReference> = deployment_references
            .iter()
            .filter(|(_, environment, _)| environment == &env.name)
            .map(|(from_element, _, address)| ConfigReference { from_element: from_element.clone(), address: address.clone() })
            .collect();
        match architecture::evaluate_l2(&model, &env.name, &targets, &references) {
            architecture::L2Report::SourcesMissing => {
                l2_environment_status.insert(env.name.clone(), "sources_missing");
            }
            architecture::L2Report::Findings(findings) => {
                l2_environment_status.insert(env.name.clone(), "ok");
                l2_findings.extend(findings);
            }
        }
    }

    // Task 8f-1/8f-2: key-set identity, source-granularity (`config_key`
    // has no per-file column, see `0054`'s own migration comment) --
    // read fresh from Postgres at check time, the same "stored fact,
    // not re-derived from git" posture `deployment_units`/
    // `deployment_references` above already take.
    let config_key_summary = deps.architecture.get_config_key_summary(repo_id).await?;
    let mut identity_findings = Vec::new();
    // `8f-3`: which real repo each source path label lives in, resolved
    // once per distinct `RepoId` -- the redaction-time counterpart to
    // `element_repos` below, keyed by a source's own `path` (the same
    // string an identity finding's own `declared_in`/`absent_from`/
    // `present_in`/`no_longer_declared_in`/`files` fields carry) instead
    // of an element name. A source whose own target repo never resolved
    // (only possible on a recorded per-source import error, `8e-8`) is
    // treated as living in *this* repo -- the safe, real fallback: no
    // production row reaches this branch (a failed source contributes no
    // `config_key` rows at all), and this repo's own visibility is what
    // every other section here already assumes the caller has.
    let mut repo_name_cache: std::collections::HashMap<RepoId, String> = std::collections::HashMap::new();
    let mut source_repos: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for env in &model.environments {
        let mut by_layer: std::collections::BTreeMap<i32, (String, std::collections::BTreeSet<String>)> = std::collections::BTreeMap::new();
        for (env_name, source_path, layer_index, key, source_repo_id) in &config_key_summary {
            if env_name != &env.name {
                continue;
            }
            by_layer.entry(*layer_index).or_insert_with(|| (source_path.clone(), std::collections::BTreeSet::new())).1.insert(key.clone());

            if !source_repos.contains_key(source_path) {
                let source_repo_id = source_repo_id.map(RepoId::new).unwrap_or(repo_id);
                let name = match repo_name_cache.get(&source_repo_id) {
                    Some(name) => name.clone(),
                    None => {
                        let name = deps.metadata.get_repository(source_repo_id).await?.path.as_str().to_string();
                        repo_name_cache.insert(source_repo_id, name.clone());
                        name
                    }
                };
                source_repos.insert(source_path.clone(), vec![name]);
            }
        }
        // Every layer is compared against the same single placeholder
        // `path` -- source-granularity means there is exactly one
        // "corresponding file" per environment (see `identity.rs`'s own
        // doc on `LayerKeys.path`), not the finer per-file matching this
        // module's own eventual git-backed data could support.
        let layer_keys: Vec<architecture::LayerKeys> = by_layer
            .into_iter()
            .map(|(layer_index, (source_path, keys))| architecture::LayerKeys { source_ref: source_path, layer_index: layer_index as usize, path: "sources".to_string(), keys })
            .collect();
        identity_findings.extend(architecture::compare_layers(&env.name, &layer_keys));
    }

    let blocking = deps.architecture.is_blocking(repo_id).await?;
    let blocking_kinds = deps.architecture.blocking_kinds(repo_id).await?;
    // `None` (no row, or a row that never opted into per-kind blocking)
    // means every kind blocks -- the exact pre-`8f-2` behavior, proven
    // by a test on a pre-migration-shaped row (`blocking_kinds` itself
    // is a fresh column, so every row that predates this migration is
    // already in this state).
    let kind_blocks = |kind: &str| -> bool { blocking_kinds.as_ref().is_none_or(|kinds| kinds.iter().any(|k| k == kind)) };
    let has_blocking_findings =
        blocking && ((kind_blocks("l3") && !l3_findings.is_empty()) || (kind_blocks("l2") && !l2_findings.is_empty()) || (kind_blocks("identity") && !identity_findings.is_empty()));
    let conclusion = if has_blocking_findings { CheckConclusion::Failure } else { CheckConclusion::Success };

    // `3-C8`/plan §A8: every element name any finding below names, mapped
    // to its own binding repos -- captured from *this exact* model (never
    // `get_model`, same reasoning as everywhere else in this function),
    // so a redaction step reading this back later applies the right
    // visibility rule even for an MR-branch check whose model differs
    // from the stored default-branch one. `org_id` travels alongside it:
    // `architecture_api.rs::binding_is_visible`'s own required scope for
    // resolving a binding's own repo *name* to a real `RepoId`.
    let element_repos = element_repos_referenced_by(&l3_findings, &l2_findings, &model);

    let details = serde_json::json!({
        "model_modified": model_modified,
        "blocking": blocking,
        "org_id": repo.org_id,
        "element_repos": element_repos,
        // `8f-3`'s own sibling to `element_repos` above -- a source
        // path label (an identity finding's own `declared_in`/
        // `absent_from`/`present_in`/`no_longer_declared_in`/`files`)
        // mapped to the real repo it lives in, for `redact_details_for_caller`.
        "source_repos": source_repos,
        "l3": { "status": l3_status, "findings": l3_findings },
        "l2": { "environments": l2_environment_status, "findings": l2_findings },
        // `8f-2` (§5.3's own honesty requirement): this compares
        // layer-vs-layer as committed to git, never a stand against the
        // real built distribution artifact after templating -- a
        // genuinely narrower claim than the real product's own
        // `checkIdentityParamsFail`, stated here rather than left to be
        // discovered at a demo.
        "identity": { "scope": "layer-vs-layer as committed to git, not the built distribution after templating", "findings": identity_findings },
    });
    publish(deps, repo_id, sha, conclusion, details).await
}

/// Every element name any L3/L2 finding below references (`from`/`to`/
/// `element` — never `OrphanedPath`'s own `path`, which names a file in
/// the repo already being checked, not another element), mapped to that
/// element's own declared binding repos. A caller-side redaction step
/// (task `8d-4f`) reads this back to decide, per finding, whether every
/// element it names is one the caller may actually see — the same
/// binding-level visibility rule `architecture_api.rs::binding_is_visible`
/// already enforces for the plain model read, applied here instead of a
/// second, silently-diverging implementation.
fn element_repos_referenced_by(l3_findings: &[architecture::Finding], l2_findings: &[architecture::L2Finding], model: &architecture::Model) -> std::collections::BTreeMap<String, Vec<String>> {
    use architecture::{FindingKind, L2FindingKind};
    let mut names: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for finding in l3_findings {
        match &finding.kind {
            FindingKind::UndeclaredRelation { from, to } | FindingKind::DeadRelation { from, to } => {
                names.insert(from);
                names.insert(to);
            }
            FindingKind::OrphanedElement { element } => {
                names.insert(element);
            }
            FindingKind::OrphanedPath { .. } => {}
        }
    }
    for finding in l2_findings {
        match &finding.kind {
            L2FindingKind::UndeclaredRelation { from, to, .. } | L2FindingKind::DeadRelation { from, to, .. } => {
                names.insert(from);
                names.insert(to);
            }
        }
    }
    names
        .into_iter()
        .filter_map(|name| model.elements.iter().find(|e| e.name == name).map(|e| (name.to_string(), e.bindings.iter().map(|b| b.repo.clone()).collect())))
        .collect()
}

/// Task `8d-4f`, plan §A8/§8.10: redacts every finding in a real
/// `architecture/conformance` check run's own `details` that names an
/// element the caller may not read — never *which* elements exist or
/// what the model's own shape is (that's tier 1's own job, unrelated to
/// this check run), only whether a specific finding's own text is safe
/// to hand back. An element with no recorded bindings (an abstract
/// element, or one this run never touched) is vacuously visible — there
/// is nothing to redact it against, the same "absence, not overreach"
/// posture the rest of this phase already takes.
///
/// No `Claims`/caller exists at *publish* time (`run_and_publish` runs
/// from a background trigger) — this is deliberately a separate, later
/// step, called from whichever route actually serves a check run back to
/// a human (`check_runs.rs::list_check_runs`).
pub async fn redact_details_for_caller(state: &crate::state::AppState, claims: &auth::Claims, details: &serde_json::Value) -> serde_json::Value {
    let org_id: Option<uuid::Uuid> = details.get("org_id").and_then(|v| v.as_str()).and_then(|s| uuid::Uuid::parse_str(s).ok());
    let Some(element_repos) = details.get("element_repos").and_then(|v| v.as_object()) else {
        // No `element_repos` at all -- either an error/no-model publish
        // (nothing to redact) or a check run from before this field
        // existed; either way, nothing this function can act on.
        return details.clone();
    };

    // `8f-3`: `element_repos`'s own sibling for identity findings, keyed
    // by a source path label instead of an element name. Missing
    // entirely on a check run published before this field existed --
    // defaults to empty, meaning `source_visible` below is vacuously
    // true everywhere, the same "nothing to redact against" posture
    // `element_visible`'s own `None` arm already takes.
    let empty_map = serde_json::Map::new();
    let source_repos = details.get("source_repos").and_then(|v| v.as_object()).unwrap_or(&empty_map);

    let mut visible: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    for repos in element_repos.values().chain(source_repos.values()) {
        let Some(repos) = repos.as_array() else { continue };
        for repo in repos {
            let Some(repo_name) = repo.as_str() else { continue };
            if visible.contains_key(repo_name) {
                continue;
            }
            let ok = crate::architecture_api::binding_is_visible(state, claims, org_id, repo_name).await;
            visible.insert(repo_name.to_string(), ok);
        }
    }
    let element_visible = |name: &str| -> bool {
        match element_repos.get(name).and_then(|v| v.as_array()) {
            None => true, // an element this run never resolved bindings for -- nothing to redact against
            Some(repos) if repos.is_empty() => true,
            Some(repos) => repos.iter().filter_map(|r| r.as_str()).any(|r| visible.get(r).copied().unwrap_or(false)),
        }
    };
    let source_visible = |path: &str| -> bool {
        match source_repos.get(path).and_then(|v| v.as_array()) {
            None => true,
            Some(repos) if repos.is_empty() => true,
            Some(repos) => repos.iter().filter_map(|r| r.as_str()).any(|r| visible.get(r).copied().unwrap_or(false)),
        }
    };
    let finding_visible = |finding: &serde_json::Value| -> bool {
        for field in ["from", "to", "element"] {
            if let Some(name) = finding.get(field).and_then(|v| v.as_str())
                && !element_visible(name)
            {
                return false;
            }
        }
        for field in ["declared_in", "absent_from", "present_in", "no_longer_declared_in"] {
            if let Some(path) = finding.get(field).and_then(|v| v.as_str())
                && !source_visible(path)
            {
                return false;
            }
        }
        if let Some(files) = finding.get("files").and_then(|v| v.as_array())
            && files.iter().filter_map(|p| p.as_str()).any(|path| !source_visible(path))
        {
            return false;
        }
        true
    };

    let mut redacted = details.clone();
    for section in ["l3", "l2", "identity"] {
        if let Some(findings) = redacted.get_mut(section).and_then(|s| s.get_mut("findings")).and_then(|f| f.as_array_mut()) {
            findings.retain(finding_visible);
        }
    }
    redacted
}

/// Every write of a completed check is a new `check.completed` Evidence row (REQ-EVG-002), and the periodic sweep re-evaluates the same
/// tip every tick. A re-evaluation that reproduces the stored verdict byte for byte says nothing new, so the stored check run is returned
/// untouched; a changed conclusion or changed details is drift and is written as before.
async fn publish(deps: &ConformanceDeps, repo_id: RepoId, sha: &Oid, conclusion: CheckConclusion, details: serde_json::Value) -> Result<CheckRun> {
    if let Some(stored) = deps.check_runs.list_check_runs(repo_id, sha).await?.into_iter().find(|run| run.context == CONFORMANCE_CHECK_CONTEXT)
        && stored.status == CheckStatus::Completed
        && stored.conclusion == Some(conclusion)
        && stored.details == details
    {
        return Ok(stored);
    }
    deps.check_runs.upsert_check_run(repo_id, sha, CONFORMANCE_CHECK_CONTEXT, CheckStatus::Completed, Some(conclusion), details, None, &[]).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use metadata::PostgresCheckRunRepository;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A real bare repo (`GitBinaryBackend`) and a real Postgres pool —
    /// the same shared-setup shape `architecture_import.rs`'s own tests
    /// already established, extended with the two extra deps this
    /// module's own work function needs (`code_intel`, `check_runs`).
    /// Returns the deps, the repo id, and its own `repository.path`
    /// string — every fixture's `architecture.yaml` embeds this same
    /// string as its bindings' `repo:` field, the same string
    /// `l3::evaluate`'s own `repo` parameter must be called with, since
    /// `run_and_publish` resolves it via `MetadataRepository::get_repository`.
    async fn setup() -> (ConformanceDeps, RepoId, String, std::path::PathBuf, std::path::PathBuf) {
        let repo_root = tempfile::tempdir().unwrap();
        let root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root);
        let storage = LocalFilesystemRepositoryStorage::new(&root_path);
        let git_backend: Arc<dyn GitBackend> = Arc::new(git::GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(&root_path)));
        let repo_id = RepoId::generate();
        git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = storage.repo_dir(repo_id);

        let pool = test_support::ephemeral_db_pool().await;
        let repo_path = format!("repo-{repo_id}");
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(&repo_path)
            .bind(bare_path.to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();

        let deps = ConformanceDeps {
            git_backend,
            metadata: Arc::new(metadata::PostgresMetadataRepository::new(pool.clone())),
            architecture: Arc::new(ArchitectureStore::new(pool.clone())),
            code_intel: Arc::new(CodeIntelIndex::new(pool.clone())),
            check_runs: Arc::new(PostgresCheckRunRepository::new(pool)),
        };

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        (deps, repo_id, repo_path, bare_path, w)
    }

    /// Writes each `(path, content)` pair (or removes the file when
    /// `content` is `None`), commits, and pushes `branch` to the bare
    /// repo — returns the new commit sha. Mirrors `architecture_import.rs`'s
    /// own `commit_and_push_files`; not reused directly since that one's
    /// `mod tests` is private to its own file.
    async fn commit_and_push_files(work: &std::path::Path, bare_path: &std::path::Path, branch: &str, files: &[(&str, Option<&str>)], message: &str) -> String {
        for (path, content) in files {
            let file = work.join(path);
            match content {
                Some(c) => {
                    if let Some(parent) = file.parent() {
                        std::fs::create_dir_all(parent).unwrap();
                    }
                    std::fs::write(&file, c).unwrap();
                }
                None => {
                    if file.exists() {
                        std::fs::remove_file(&file).unwrap();
                    }
                }
            }
        }
        run_git(&["add", "-A"], work).await;
        run_git(&["commit", "-m", message, "--allow-empty"], work).await;
        run_git(&["push", bare_path.to_str().unwrap(), &format!("HEAD:refs/heads/{branch}")], work).await;
        rev_parse(work, "HEAD").await
    }

    /// A raw `code_symbol_occurrence` row, written directly rather than
    /// through a real `.scip` protobuf fixture — the same "author the
    /// row directly" shortcut `deployment_store.rs`'s own tests already
    /// take for `InventoryEntry`, since this module's own tests are
    /// about conformance evaluation, not about SCIP parsing (`8d-3`'s
    /// own suite already covers that).
    async fn insert_occurrence(pool: &sqlx::PgPool, repo_id: RepoId, sha: &str, path: &str, symbol: &str, is_definition: bool) {
        sqlx::query(
            "INSERT INTO code_symbol_occurrence \
             (repo_id, commit_sha, symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) \
             VALUES ($1, $2, $3, NULL, $4, $5, 1, 0, 1, 1)",
        )
        .bind(repo_id.as_uuid())
        .bind(sha)
        .bind(symbol)
        .bind(path)
        .bind(is_definition)
        .execute(pool)
        .await
        .unwrap();
    }

    fn two_element_model_yaml(repo_path: &str) -> String {
        format!(
            "elements:\n  \
             - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/billing/**\"\n  \
             - name: Ledger\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/ledger/**\"\n"
        )
    }

    /// `3-C1`: a real finding is visible in the published check run's
    /// own `details`, and the default (no blocking setting ever set)
    /// leaves it mergeable. The test plan's own name says "conclusion
    /// neutral" (plan §8.3's casual wording) — this asserts
    /// `CheckConclusion::Success`, not the literal `Neutral` variant, per
    /// this module's own doc: `merge_gate::aggregate_check_state` treats
    /// *any* non-`Success` conclusion as blocking, so a literal `Neutral`
    /// would contradict the very "stays mergeable" property this test is
    /// named for.
    #[tokio::test]
    async fn findings_are_published_as_a_check_run_named_architecture_conformance_and_stay_mergeable_by_default() {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(&two_element_model_yaml(&repo_path)))], "declare Billing and Ledger, no relation between them").await;
        let oid = Oid::new(sha.clone()).unwrap();

        let pool = test_support::ephemeral_db_pool().await;
        insert_occurrence(&pool, repo_id, &sha, "src/ledger/lib.rs", "sym1", true).await;
        insert_occurrence(&pool, repo_id, &sha, "src/billing/main.rs", "sym1", false).await;

        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!(check_run.context, CONFORMANCE_CHECK_CONTEXT);
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Success), "no blocking setting was ever set -- must stay mergeable despite the real finding below");

        let l3 = &check_run.details["l3"];
        assert_eq!(l3["status"], "ok");
        assert_eq!(l3["findings"].as_array().unwrap().len(), 1, "{:?}", l3["findings"]);
        assert_eq!(l3["findings"][0]["type"], "undeclared_relation");
        assert_eq!(l3["findings"][0]["from"], "Billing");
        assert_eq!(l3["findings"][0]["to"], "Ledger");
    }

    async fn conformance_evidence_rows(pool: &sqlx::PgPool, repo_id: RepoId, sha: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM evidence WHERE repo_id = $1 AND subject_ref = $2 AND predicate_type = 'check.completed' AND predicate->>'context' = $3")
            .bind(repo_id.as_uuid())
            .bind(sha)
            .bind(CONFORMANCE_CHECK_CONTEXT)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The periodic sweep re-evaluates the default branch's tip every tick. Re-confirming an unchanged verdict on an unchanged sha must
    /// not write another `check.completed` Evidence row (each one also wakes the `evidence.recorded` outbox consumers); a changed verdict
    /// still must, so drift stays on record (REQ-EVG-002).
    #[tokio::test]
    async fn re_evaluating_an_unchanged_sha_writes_evidence_once_and_a_changed_verdict_writes_again() {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(&two_element_model_yaml(&repo_path)))], "declare Billing and Ledger").await;
        let oid = Oid::new(sha.clone()).unwrap();
        let pool = test_support::ephemeral_db_pool().await;
        insert_occurrence(&pool, repo_id, &sha, "src/ledger/lib.rs", "sym1", true).await;
        insert_occurrence(&pool, repo_id, &sha, "src/billing/main.rs", "sym1", false).await;

        let first = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        let second = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        let third = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!(conformance_evidence_rows(&pool, repo_id, &sha).await, 1, "two sweeps over an unchanged sha and verdict must leave the one row the first run wrote");
        assert_eq!((second.id, third.id), (first.id, first.id), "the re-confirmation returns the stored check run");

        // The verdict changes at the same sha (an operator turns blocking on, with no push): drift is a new statement.
        deps.architecture.set_blocking(repo_id, true).await.unwrap();
        let changed = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!((first.conclusion, changed.conclusion), (Some(CheckConclusion::Success), Some(CheckConclusion::Failure)), "the fixture must really change the verdict");
        assert_eq!(conformance_evidence_rows(&pool, repo_id, &sha).await, 2, "a changed verdict is a second row");
    }

    /// `S-13`/§10.5: a check run states the model was modified in this
    /// MR *even with zero findings* — the property that's easy to get
    /// right only near real findings and silently drop otherwise.
    #[tokio::test]
    async fn a_check_run_states_that_the_model_was_modified_in_this_mr_even_when_there_are_no_findings() {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/billing/**\"\n");
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(&yaml))], "declare Billing for the first time ever").await;
        let oid = Oid::new(sha).unwrap();

        // No prior `replace_model` call at all -- `get_model` returns
        // `None`, and no SCIP index was ever uploaded for this commit
        // either -- `L3Report::IndexMissing`, zero findings, zero L2
        // findings (no environments declared). This is deliberately the
        // emptiest possible "no findings" case, so `model_modified`
        // can't be riding along with some other, more visible signal.
        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Success));
        assert_eq!(check_run.details["l3"]["findings"].as_array().unwrap().len(), 0);
        assert_eq!(check_run.details["l2"]["findings"].as_array().unwrap().len(), 0);
        assert_eq!(check_run.details["model_modified"], true, "a first-ever declared model, with zero findings, must still be flagged as modified: {:?}", check_run.details);
    }

    /// `3-C5`/`3-C6` (paired per the test plan's own words — keeping
    /// them together is what stops the first from going green for the
    /// wrong reason): plan §8.19/§A3, "the model is read from the MR's
    /// own branch." Both start from the identical stored baseline (code
    /// and model agree that `Billing` lives under `src/old/**`), then
    /// push a feature branch that moves the code to `src/new/**` —
    /// `3-C5`'s branch updates `architecture.yaml` to match in the same
    /// commit; `3-C6`'s doesn't.
    async fn setup_with_old_layout_stored() -> (ConformanceDeps, RepoId, String, std::path::PathBuf, std::path::PathBuf) {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let old_model = architecture::Model {
            elements: vec![architecture::Element {
                stable_id: None,
                name: "Billing".to_string(),
                kind: architecture::ElementKind::Component,
                parent: None,
                bindings: vec![architecture::Binding { repo: repo_path.clone(), path_glob: Some("src/old/**".to_string()) }],
            }],
            relations: vec![],
            environments: vec![],
        };
        deps.architecture.replace_model(repo_id, None, "stored-baseline-sha", &old_model).await.unwrap();
        (deps, repo_id, repo_path, bare_path, work)
    }

    #[tokio::test]
    async fn an_mr_that_moves_code_and_updates_the_model_together_is_green() {
        let (deps, repo_id, repo_path, bare_path, work) = setup_with_old_layout_stored().await;
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/new/**\"\n");
        let sha = commit_and_push_files(&work, &bare_path, "feature", &[("architecture.yaml", Some(&yaml)), ("src/new/handler.rs", Some("// moved here"))], "move Billing and update the model together").await;
        let oid = Oid::new(sha.clone()).unwrap();

        let pool = test_support::ephemeral_db_pool().await;
        insert_occurrence(&pool, repo_id, &sha, "src/new/handler.rs", "sym1", true).await;

        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!(check_run.details["l3"]["status"], "ok");
        assert_eq!(check_run.details["l3"]["findings"].as_array().unwrap().len(), 0, "the model was read from the MR's own branch, where the glob already matches the moved file: {:?}", check_run.details);
        assert_eq!(check_run.details["model_modified"], true);
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Success));
    }

    #[tokio::test]
    async fn an_mr_that_moves_code_without_updating_the_model_is_a_finding_even_though_the_default_branch_model_still_matches_the_old_layout() {
        let (deps, repo_id, repo_path, bare_path, work) = setup_with_old_layout_stored().await;
        // `architecture.yaml` on this branch is untouched -- still
        // declares `src/old/**`, unlike `3-C5`'s own branch.
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/old/**\"\n");
        let sha = commit_and_push_files(&work, &bare_path, "feature", &[("architecture.yaml", Some(&yaml)), ("src/new/handler.rs", Some("// moved here, model not updated"))], "move Billing without touching the model").await;
        let oid = Oid::new(sha.clone()).unwrap();

        let pool = test_support::ephemeral_db_pool().await;
        insert_occurrence(&pool, repo_id, &sha, "src/new/handler.rs", "sym1", true).await;

        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        let findings = check_run.details["l3"]["findings"].as_array().unwrap();
        assert!(!findings.is_empty(), "the moved file is no longer covered by any binding -- must be a real finding, not silently green because the default branch's stored model still (coincidentally) matches the old layout: {:?}", check_run.details);
        assert_eq!(check_run.details["model_modified"], false, "this branch's own architecture.yaml is byte-identical to the stored baseline -- only the code moved");
    }

    /// `3-C7`/§8.20: no SCIP index at all for this commit must never
    /// punish the author, even with blocking explicitly turned on.
    #[tokio::test]
    async fn a_repo_without_a_scip_index_stays_neutral_and_mergeable_even_with_blocking_enabled() {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/billing/**\"\n");
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(&yaml))], "declare Billing, never upload a SCIP index").await;
        let oid = Oid::new(sha).unwrap();

        deps.architecture.set_blocking(repo_id, true).await.unwrap();

        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!(check_run.details["l3"]["status"], "index_missing");
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Success), "an unconfigured SCIP index must never block, even with blocking on: {:?}", check_run.details);
    }

    // ------------------------------------------------------------------
    // 8f-2: identity findings + per-kind blocking
    // ------------------------------------------------------------------

    /// Seeds real `environment_source`/`config_key` rows directly
    /// (the same "author the row directly" shortcut `insert_occurrence`
    /// already takes for SCIP data in this file) -- two layers for
    /// `prod`, the first declaring `a`+`b`, the second only `b`, a real
    /// `MissingKey` by `identity::compare_layers`'s own rules.
    async fn seed_a_missing_key_identity_finding(deps: &ConformanceDeps, repo_id: RepoId, org_id: uuid::Uuid) {
        let env_id = deps.architecture.ensure_environment(org_id, "prod").await.unwrap();
        let source = |path: &str, layer_index: i32| architecture::NewEnvironmentSource {
            repo_id: None,
            git_ref: None,
            path: path.to_string(),
            overlay: None,
            dialect: "properties".to_string(),
            layer_index,
            source_ref: format!("repo:sha:{path}"),
            content_digest: "digest".to_string(),
        };
        let source_ids = deps.architecture.replace_environment_sources(env_id, repo_id, &[source("deploy/defaults", 0), source("deploy/prod", 1)]).await.unwrap();
        deps.architecture
            .insert_config_keys(
                repo_id,
                env_id,
                &[
                    architecture::NewConfigKey { source_id: source_ids[0], element: None, key: "a".to_string(), value_digest: "d1".to_string(), layer_index: 0 },
                    architecture::NewConfigKey { source_id: source_ids[0], element: None, key: "b".to_string(), value_digest: "d2".to_string(), layer_index: 0 },
                    architecture::NewConfigKey { source_id: source_ids[1], element: None, key: "b".to_string(), value_digest: "d2".to_string(), layer_index: 1 },
                ],
            )
            .await
            .unwrap();
    }

    fn model_with_prod_environment() -> &'static str {
        "environments:\n  - name: prod\n    inventory_path: deploy/prod.yaml\n"
    }

    #[tokio::test]
    async fn a_real_identity_finding_is_published_under_its_own_details_key() {
        let (deps, repo_id, _repo_path, bare_path, work) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(model_with_prod_environment()))], "declare prod").await;
        let oid = Oid::new(sha).unwrap();

        let org_id = uuid::Uuid::new_v4();
        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("UPDATE repository SET org_id = $1 WHERE id = $2").bind(org_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        seed_a_missing_key_identity_finding(&deps, repo_id, org_id).await;

        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        let findings = check_run.details["identity"]["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{:?}", check_run.details["identity"]);
        assert_eq!(findings[0]["type"], "missing_key");
        assert_eq!(findings[0]["key"], "a");
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Success), "no blocking setting was ever set -- must stay mergeable despite the real finding");
    }

    /// `8f-2`'s own DoD: existing rows (boolean `blocking` only, no
    /// `blocking_kinds`) behave exactly as before this column existed --
    /// every kind blocks.
    #[tokio::test]
    async fn a_pre_migration_shaped_setting_row_still_blocks_on_every_kind() {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/billing/**\"\n");
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(&yaml))], "declare Billing, no relation").await;
        let oid = Oid::new(sha.clone()).unwrap();
        let pool = test_support::ephemeral_db_pool().await;
        insert_occurrence(&pool, repo_id, &sha, "src/billing/main.rs", "sym1", false).await;
        insert_occurrence(&pool, repo_id, &sha, "other/lib.rs", "sym1", true).await;

        // `set_blocking` alone -- no `set_blocking_kinds` call -- is
        // exactly the pre-8f-2 row shape.
        deps.architecture.set_blocking(repo_id, true).await.unwrap();

        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert!(!check_run.details["l3"]["findings"].as_array().unwrap().is_empty(), "sanity: a real l3 finding must exist for this test to mean anything: {:?}", check_run.details);
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Failure), "a pre-migration boolean-only row must still block on any kind, unchanged: {:?}", check_run.details);
    }

    #[tokio::test]
    async fn blocking_kinds_narrows_which_kind_of_finding_actually_blocks_the_merge() {
        let (deps, repo_id, repo_path, bare_path, work) = setup().await;
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/billing/**\"\n{}", model_with_prod_environment());
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(&yaml))], "declare Billing and prod").await;
        let oid = Oid::new(sha.clone()).unwrap();

        let org_id = uuid::Uuid::new_v4();
        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("UPDATE repository SET org_id = $1 WHERE id = $2").bind(org_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        insert_occurrence(&pool, repo_id, &sha, "src/billing/main.rs", "sym1", false).await;
        insert_occurrence(&pool, repo_id, &sha, "other/lib.rs", "sym1", true).await;
        seed_a_missing_key_identity_finding(&deps, repo_id, org_id).await;

        deps.architecture.set_blocking(repo_id, true).await.unwrap();
        deps.architecture.set_blocking_kinds(repo_id, Some(&["l2".to_string()])).await.unwrap();

        // Real l3 and identity findings both exist, but only "l2" is a
        // blocking kind, and l2 itself has no findings here.
        let check_run = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert!(!check_run.details["l3"]["findings"].as_array().unwrap().is_empty());
        assert!(!check_run.details["identity"]["findings"].as_array().unwrap().is_empty());
        assert_eq!(check_run.conclusion, Some(CheckConclusion::Success), "l3/identity findings exist but only l2 is configured to block: {:?}", check_run.details);

        // Widening the configured kinds to include l3 must now block.
        deps.architecture.set_blocking_kinds(repo_id, Some(&["l2".to_string(), "l3".to_string()])).await.unwrap();
        let check_run2 = run_and_publish(&deps, repo_id, &oid).await.unwrap();
        assert_eq!(check_run2.conclusion, Some(CheckConclusion::Failure), "l3 is now a blocking kind and has a real finding: {:?}", check_run2.details);
    }
}
