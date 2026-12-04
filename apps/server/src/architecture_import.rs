//! `architecture.yaml` import on push (task 8a-5, `ARCHITECTURE.md`
//! §4.14, `tasks/architecture-model-plan.md` §2). Subscribes to
//! `RepositoryUpdated` — the same event `indexer::spawn_consumer`
//! already consumes for `commit_index`/`branch_metadata`/task-reference
//! extraction — and, for a push that lands on a repo's real default
//! branch, reads `architecture.yaml` at the new tip and replaces the
//! repo's projection (`architecture::ArchitectureStore`) with a fresh
//! parse. A separate consumer (own `group.id`, own DLQ topic), not a
//! second step riding `indexer`'s own pass: unlike commit-reference
//! extraction, this only ever cares about the file's content at the
//! pushed tip, never about walking the commits a push introduced, so
//! sharing `indexer`'s per-commit loop would buy nothing.
//!
//! **§9's "reimport by fact, not by monotonicity," applied literally.**
//! Every `RepositoryUpdated` for a bound repo's default branch compares
//! [`architecture::ArchitectureStore::current_source_sha`] against the
//! pushed `new` sha and reimports on *any* mismatch — this is what makes
//! a force-push-backwards (`1a-I5`) and a same-event replay (`1a-I4`)
//! both fall out of the same one code path with no special-casing:
//! there is no notion of "forward" or "backward" here at all, only
//! "does the stored fact match the current one."
//!
//! **A branch deletion is a deliberate no-op here**, unlike
//! `indexer::index`'s own handling of the same event shape. Clearing the
//! projection would need to know whether the deleted ref *was* the
//! default branch, and by the time this handler runs, `resolve_head`
//! can no longer answer that for a ref that no longer exists — and no
//! test in this phase's own suite (`1a-I1`..`1a-I7`) exercises "the
//! default branch itself gets deleted" (git hosting practice generally
//! disallows deleting the branch HEAD points to in the first place).
//! Handling it would be speculative; left as a real, named gap instead.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use architecture::{ArchitectureStore, ConfigDocument, NewConfigKey, NewDeploymentEndpoint, NewEnvironmentSource};
use common::{Oid, RepoId, RepoPath};
use git::GitBackend;
use metadata::MetadataRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const ARCHITECTURE_IMPORT_DLQ_TOPIC: &str = "architecture-import.dlq";
const ARCHITECTURE_FILE_PATH: &str = "architecture.yaml";
/// A real stand's own config directory is a handful of files (the
/// Qvalidate.md worked example this design is grounded in lists ~29) --
/// the same "tripwire, not a real ceiling" reasoning `parser.rs`'s own
/// resource limits document, applied to a directory walk instead of a
/// single file's own bytes.
const MAX_FILES_PER_SOURCE: usize = 500;

#[derive(Clone)]
pub struct ArchitectureImportDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub metadata: Arc<dyn MetadataRepository>,
    pub store: ArchitectureStore,
}

pub fn spawn_consumer(brokers: &str, deps: ArchitectureImportDeps) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_group_id(brokers, "architecture-importer", deps)
}

/// Split out from [`spawn_consumer`] so a test can run several
/// independent consumer instances against the same broker without them
/// stealing each other's messages — the same reason `push_mirror_indexer`/
/// `search_indexer`'s own tests take an explicit `group.id`.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer_with_group_id(brokers: &str, group_id: &str, deps: ArchitectureImportDeps) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the architecture-import consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, ARCHITECTURE_IMPORT_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let deps = deps.clone();
            async move { import(&deps, &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

async fn import(deps: &ArchitectureImportDeps, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    if !event.r#ref.starts_with("refs/heads/") {
        return HandlerOutcome::Handled; // tags and everything else never touch the projection
    }
    if is_deletion(&event.new) {
        return HandlerOutcome::Handled; // see this module's own doc: a deliberate, named gap
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);

    let is_default = match is_default_branch(deps.git_backend.as_ref(), repo_id, &event.r#ref).await {
        Ok(v) => v,
        Err(e) => return HandlerOutcome::Retry(format!("resolve_head failed for repo {repo_id}: {e}")),
    };
    if !is_default {
        return HandlerOutcome::Handled; // 1a-I6: only the real default branch's push replaces the projection
    }

    // 1a-I4: a cheap, exact short-circuit before touching git or the
    // parser at all -- if the stored fact already matches the pushed
    // one, there is nothing to do.
    match deps.store.current_source_sha(repo_id).await {
        Ok(Some(current)) if current == event.new => return HandlerOutcome::Handled,
        Ok(_) => {}
        Err(e) => return HandlerOutcome::Retry(format!("failed to read the current architecture source_sha for repo {repo_id}: {e}")),
    }

    let org_id = match deps.metadata.get_repository(repo_id).await {
        Ok(repo) => repo.org_id,
        Err(e) => return HandlerOutcome::Retry(format!("failed to resolve the org for repo {repo_id}: {e}")),
    };

    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };

    let blob = match deps.git_backend.read_blob_at_path(repo_id, new_oid.clone(), ARCHITECTURE_FILE_PATH).await {
        Ok(blob) => blob,
        Err(e) => return HandlerOutcome::Retry(format!("failed to read {ARCHITECTURE_FILE_PATH} for repo {repo_id}: {e}")),
    };

    let Some(bytes) = blob else {
        // 1a-I3: no file at all -- no projection, no error. But §9's
        // "fact, not history" cuts both ways: if a projection already
        // exists (the file was deleted or renamed away on this very
        // push), leaving it would let a stale row survive forever with
        // nothing left to ever correct it.
        return match deps.store.clear(repo_id).await {
            Ok(()) => HandlerOutcome::Handled,
            Err(e) => HandlerOutcome::Retry(format!("failed to clear a removed architecture projection for repo {repo_id}: {e}")),
        };
    };

    let content = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => return record_error(deps, repo_id, org_id, &event.new, &format!("{ARCHITECTURE_FILE_PATH} is not valid UTF-8: {e}")).await,
    };

    match architecture::parse(&content) {
        Ok(model) => {
            if let Err(e) = deps.store.replace_model(repo_id, org_id, &event.new, &model).await {
                return HandlerOutcome::Retry(format!("failed to store the architecture model for repo {repo_id}: {e}"));
            }
            // 8c-5: each declared environment's own inventory file rides
            // the same push -- an org-less repo has no project node to
            // scope an `environment` row to (`environment.org_id` is
            // `NOT NULL`), so this step is skipped entirely for one, the
            // same "policy needs an org" precedent `indexer.rs`'s own
            // task-reference extraction already established.
            if let Some(org_id) = org_id
                && let Err(e) = import_environments(deps, repo_id, org_id, new_oid, &model.environments).await
            {
                return HandlerOutcome::Retry(e);
            }
            HandlerOutcome::Handled
        }
        // §8.15/1a-I2: a broken file on push is recorded, never rejected,
        // never treated as a reason to retry -- the parse itself will
        // never succeed on the next attempt any more than this one.
        Err(parse_err) => record_error(deps, repo_id, org_id, &event.new, &parse_err.to_string()).await,
    }
}

/// One environment at a time, each independently: read its own
/// declared inventory file, hash it (`config_digest` — provenance only,
/// never the content itself, plan §10.1/`S-3`), and either replace its
/// `deployment_unit` rows (`2-E2`), clear them if the file has
/// disappeared (`2-E5`), or record a parse error and leave the previous
/// rows untouched (`2-E6`) — the same three-way "fact, not history"
/// split `import`'s own `architecture.yaml` handling already uses,
/// applied once per environment instead of once per repo.
///
/// **Task 8e-8's own dispatch**: the pre-8e "one file, one dialect, same
/// repo" shape — everything [`single_builtin_source`] accepts — keeps
/// using exactly the code path below it always did, unchanged, byte for
/// byte. Anything else (real multi-source, a non-`builtin` dialect, a
/// cross-repo source) runs [`import_multi_source_environment`], the real
/// layered pipeline (`tasks/architecture-model-8e-correction.md` §3:
/// decode → overlay → extract → resolve → normalize → store). The two
/// paths are kept genuinely separate rather than forced into one: a
/// `builtin`-dialect file's own `services: [...]` shape already carries
/// structured element/address/version/reference facts directly — there
/// is nothing for `dialect.rs`/`rules.rs` to decode or extract, so
/// unifying the two would only add risk to the already-correct, already-
/// tested legacy path for zero real benefit.
async fn import_environments(deps: &ArchitectureImportDeps, repo_id: RepoId, org_id: Uuid, commit_oid: Oid, environments: &[architecture::Environment]) -> Result<(), String> {
    for env in environments {
        let environment_id = deps
            .store
            .ensure_environment(org_id, &env.name)
            .await
            .map_err(|e| format!("failed to ensure environment {:?} for repo {repo_id}: {e}", env.name))?;

        let binding_ref = format!("{repo_id}:{commit_oid}:architecture.yaml");
        deps.store
            .replace_deployment_binding(environment_id, repo_id, env.deployment.as_ref(), &binding_ref)
            .await
            .map_err(|e| format!("failed to store deployment binding for environment {:?}, repo {repo_id}: {e}", env.name))?;

        let source = match single_builtin_source(env) {
            Ok(s) => s,
            Err(_) => {
                import_multi_source_environment(deps, repo_id, org_id, commit_oid.clone(), environment_id, env).await?;
                continue;
            }
        };

        let blob = deps
            .git_backend
            .read_blob_at_path(repo_id, commit_oid.clone(), &source.path)
            .await
            .map_err(|e| format!("failed to read inventory {:?} for repo {repo_id}: {e}", source.path))?;

        let Some(bytes) = blob else {
            deps.store
                .clear_deployment_units(repo_id, environment_id)
                .await
                .map_err(|e| format!("failed to clear deployment units for environment {:?}, repo {repo_id}: {e}", env.name))?;
            continue;
        };

        let content = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                deps.store
                    .record_environment_import_error(environment_id, &format!("{:?} is not valid UTF-8: {e}", source.path))
                    .await
                    .map_err(|e| format!("failed to record an inventory import error for environment {:?}, repo {repo_id}: {e}", env.name))?;
                continue;
            }
        };

        // `sha2` 0.11's own digest output doesn't implement `LowerHex`
        // the way 0.10's did -- hex-encoded by hand, the same posture
        // `main.rs`'s own equivalent call site already takes.
        let digest = {
            let mut hasher = Sha256::new();
            hasher.update(content.as_bytes());
            hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        match architecture::parse_inventory(&content) {
            Ok(entries) => {
                let inventory_ref = format!("{repo_id}:{commit_oid}:{}", source.path);
                deps.store
                    .replace_deployment_units(repo_id, environment_id, &entries, &inventory_ref, &digest)
                    .await
                    .map_err(|e| format!("failed to store deployment units for environment {:?}, repo {repo_id}: {e}", env.name))?;
            }
            Err(parse_err) => {
                deps.store
                    .record_environment_import_error(environment_id, &parse_err.to_string())
                    .await
                    .map_err(|e| format!("failed to record an inventory import error for environment {:?}, repo {repo_id}: {e}", env.name))?;
            }
        }
    }
    Ok(())
}

/// The only source shape this importer can read today: exactly one
/// source, in the same repo, at the same commit, in the `builtin`
/// dialect `8c`'s own `parse_inventory` speaks — i.e. exactly what
/// `inventory_path: X` (or a hand-written one-source equivalent)
/// desugars to. Anything else names itself in the returned message
/// rather than being guessed at.
fn single_builtin_source(env: &architecture::Environment) -> Result<&architecture::EnvironmentSource, String> {
    match env.sources.as_slice() {
        [source] if source.dialect == "builtin" && source.repo.is_none() && source.git_ref.is_none() => Ok(source),
        _ => Err(format!("environment {:?} does not use the single-file builtin inventory shape", env.name)),
    }
}

/// The real layered pipeline (task 8e-8): resolve each declared
/// source's own repo/ref, walk its directory for real files, decode
/// each through its own dialect (`8e-3`), overlay every layer into one
/// effective-value map (`8e-4`), extract endpoint/reference/version
/// facts through the environment's own declarative rules (`8e-5`),
/// resolve any `${...}`/`{{ lookup(...) }}` reference against that same
/// effective-value map (`8e-6`), and only then run
/// `crate::normalize_address` — the single point every address exits
/// through, per plan §10.1, now reached at the *end* of a longer
/// pipeline instead of at inventory-parse time.
///
/// **Per-source error isolation** (this row's own DoD): a source whose
/// repo/ref can't be resolved, or whose directory can't be listed,
/// records its own `environment_source.last_import_error` and is
/// skipped — every other source in the same environment still
/// contributes. A single *file* that fails to decode is dropped
/// silently within its own source (`dialect.rs`'s own documented
/// posture); an extracted value that can't be resolved is dropped
/// silently too (`resolve.rs`'s own "skip, don't guess").
///
/// **Backward compatibility with `deployment_unit`/`deployment_reference`,
/// which `l2.rs`/`l3.rs` still read**: reshaping the conformance engine
/// itself to read the new `deployment_endpoint`/`config_key` tables is
/// out of this row's own scope (`tasks/architecture-model-8e-correction.md`
/// §5.2, not yet a staged task). Until it lands, this function also
/// synthesizes `InventoryEntry` rows from the same resolved, normalized
/// facts and writes them through the existing, already-tested
/// `replace_deployment_units` — a multi-source environment's own
/// conformance checking keeps working today, not only once `l2.rs` is
/// reshaped.
async fn import_multi_source_environment(
    deps: &ArchitectureImportDeps,
    repo_id: RepoId,
    org_id: Uuid,
    commit_oid: Oid,
    environment_id: Uuid,
    env: &architecture::Environment,
) -> Result<(), String> {
    let mut new_sources = Vec::with_capacity(env.sources.len());
    let mut layers: Vec<Vec<ConfigDocument>> = Vec::with_capacity(env.sources.len());
    let mut source_errors: Vec<(usize, String)> = Vec::new();

    for (layer_index, source) in env.sources.iter().enumerate() {
        let location = resolve_source_location(deps, repo_id, &commit_oid, org_id, source).await;
        let (target_repo_id, target_oid) = match location {
            Ok(v) => v,
            Err(message) => {
                source_errors.push((layer_index, message));
                new_sources.push(new_environment_source(source, layer_index, None, "unresolved", "unresolved"));
                layers.push(Vec::new());
                continue;
            }
        };

        let file_paths = match list_source_files(deps.git_backend.as_ref(), target_repo_id, &target_oid, &source.path).await {
            Ok(paths) => paths,
            Err(message) => {
                source_errors.push((layer_index, message));
                new_sources.push(new_environment_source(source, layer_index, Some(target_repo_id), &target_oid.to_string(), "unresolved"));
                layers.push(Vec::new());
                continue;
            }
        };

        let mut docs = Vec::with_capacity(file_paths.len());
        let mut content_digests: Vec<String> = Vec::with_capacity(file_paths.len());
        for path in &file_paths {
            let blob = deps.git_backend.read_blob_at_path(target_repo_id, target_oid.clone(), path).await;
            let Ok(Some(bytes)) = blob else {
                continue;
            };
            content_digests.push(hex_sha256(&bytes));
            match architecture::decode_dialect(path, &source.dialect, &bytes) {
                Ok(doc) => docs.push(doc),
                Err(e) => {
                    tracing::warn!(repo_id = %target_repo_id, path = %path, dialect = %source.dialect, error = %e, "a config file failed to decode; skipped, not failing the whole source");
                }
            }
        }
        content_digests.sort();
        let source_digest = hex_sha256(content_digests.join("\n").as_bytes());
        let source_ref = format!("{target_repo_id}:{target_oid}:{}", source.path);

        new_sources.push(new_environment_source(source, layer_index, Some(target_repo_id), &source_ref, &source_digest));
        layers.push(docs);
    }

    let source_ids = deps
        .store
        .replace_environment_sources(environment_id, repo_id, &new_sources)
        .await
        .map_err(|e| format!("failed to store environment sources for environment {:?}, repo {repo_id}: {e}", env.name))?;

    for (layer_index, message) in source_errors {
        if let Some(&source_id) = source_ids.get(layer_index) {
            deps.store
                .record_environment_source_import_error(source_id, &message)
                .await
                .map_err(|e| format!("failed to record a source import error for environment {:?}, repo {repo_id}: {e}", env.name))?;
        }
    }

    let effective_values = architecture::overlay(&layers, &architecture::OverlayPolicy::default());

    let rules_file = match &env.rules {
        None => architecture::RulesFile::default(),
        Some(rules_path) => match deps.git_backend.read_blob_at_path(repo_id, commit_oid.clone(), rules_path).await {
            Ok(Some(bytes)) => match String::from_utf8(bytes) {
                Ok(content) => match architecture::parse_rules(&content) {
                    Ok(rules) => rules,
                    Err(e) => {
                        deps.store
                            .record_environment_import_error(environment_id, &format!("{rules_path:?}: {e}"))
                            .await
                            .map_err(|e| format!("failed to record a rules parse error for environment {:?}, repo {repo_id}: {e}", env.name))?;
                        architecture::RulesFile::default()
                    }
                },
                Err(_) => architecture::RulesFile::default(),
            },
            _ => architecture::RulesFile::default(),
        },
    };

    let extracted = architecture::extract_rules(&rules_file.extract, &effective_values);

    let mut new_endpoints = Vec::new();
    for endpoint in &extracted.endpoints {
        let Ok(resolved) = architecture::resolve(&endpoint.address_raw, &effective_values, &rules_file.resolve) else { continue };
        let Some(raw) = resolved.as_str() else { continue };
        let Some(address) = architecture::normalize_address(raw) else { continue };
        new_endpoints.push(NewDeploymentEndpoint { element: endpoint.element.clone(), name: endpoint.endpoint.clone(), address, source_id: None });
    }
    deps.store
        .replace_deployment_endpoints(repo_id, environment_id, &new_endpoints)
        .await
        .map_err(|e| format!("failed to store deployment endpoints for environment {:?}, repo {repo_id}: {e}", env.name))?;

    let mut new_config_keys = Vec::with_capacity(effective_values.len());
    for value in &effective_values {
        let Some(&source_id) = source_ids.get(value.layer_index) else { continue };
        new_config_keys.push(NewConfigKey {
            source_id,
            element: None,
            key: value.key.clone(),
            value_digest: hex_sha256(serde_json::to_string(&value.value).unwrap_or_default().as_bytes()),
            layer_index: value.layer_index as i32,
        });
    }
    deps.store
        .insert_config_keys(repo_id, environment_id, &new_config_keys)
        .await
        .map_err(|e| format!("failed to store config keys for environment {:?}, repo {repo_id}: {e}", env.name))?;

    // Backward-compat write for `l2.rs`/`l3.rs` -- see this function's
    // own doc for why.
    let mut by_element: std::collections::BTreeMap<String, architecture::InventoryEntry> = std::collections::BTreeMap::new();
    for endpoint in &new_endpoints {
        let entry = by_element.entry(endpoint.element.clone()).or_insert_with(|| architecture::InventoryEntry { element: endpoint.element.clone(), address: None, version: None, references: vec![] });
        if endpoint.name == "primary" || entry.address.is_none() {
            entry.address = Some(endpoint.address.clone());
        }
    }
    for reference in &extracted.references {
        let Ok(resolved) = architecture::resolve(&reference.address_raw, &effective_values, &rules_file.resolve) else { continue };
        let Some(raw) = resolved.as_str() else { continue };
        let Some(address) = architecture::normalize_address(raw) else { continue };
        by_element
            .entry(reference.element.clone())
            .or_insert_with(|| architecture::InventoryEntry { element: reference.element.clone(), address: None, version: None, references: vec![] })
            .references
            .push(address);
    }
    for version in &extracted.versions {
        let Ok(resolved) = architecture::resolve(&version.version, &effective_values, &rules_file.resolve) else { continue };
        let Some(raw) = resolved.as_str() else { continue };
        by_element.entry(version.element.clone()).or_insert_with(|| architecture::InventoryEntry { element: version.element.clone(), address: None, version: None, references: vec![] }).version = Some(raw.to_string());
    }

    let entries: Vec<architecture::InventoryEntry> = by_element.into_values().collect();
    let combined_ref = format!("{repo_id}:{commit_oid}:multi-source[{}]", env.sources.len());
    let combined_digest = hex_sha256(new_sources.iter().map(|s| s.content_digest.as_str()).collect::<Vec<_>>().join("\n").as_bytes());
    deps.store
        .replace_deployment_units(repo_id, environment_id, &entries, &combined_ref, &combined_digest)
        .await
        .map_err(|e| format!("failed to store deployment units for environment {:?}, repo {repo_id}: {e}", env.name))?;

    Ok(())
}

fn new_environment_source(source: &architecture::EnvironmentSource, layer_index: usize, repo_id: Option<RepoId>, source_ref: &str, content_digest: &str) -> NewEnvironmentSource {
    NewEnvironmentSource {
        repo_id,
        git_ref: source.git_ref.clone(),
        path: source.path.clone(),
        overlay: source.overlay.clone(),
        dialect: source.dialect.clone(),
        layer_index: layer_index as i32,
        source_ref: source_ref.to_string(),
        content_digest: content_digest.to_string(),
    }
}

/// Resolves a source's own `repo`/`ref` (§8.14: `None` defaults to "this
/// repo, this commit" when the source is local, or "this repo's own
/// current default branch" when `repo` names a different repository) —
/// the repo-name lookup itself reuses the existing name→`RepoId`-within-
/// `org_id` resolution `architecture_api.rs::binding_is_visible` already
/// uses, not a second mechanism.
async fn resolve_source_location(deps: &ArchitectureImportDeps, declaring_repo_id: RepoId, declaring_commit_oid: &Oid, org_id: Uuid, source: &architecture::EnvironmentSource) -> Result<(RepoId, Oid), String> {
    let target_repo_id = match &source.repo {
        None => declaring_repo_id,
        Some(name) => {
            let path = RepoPath::new(name).map_err(|e| format!("source repo name {name:?} is not a valid repo path: {e}"))?;
            deps.metadata.resolve_path(path, Some(org_id)).await.map_err(|e| format!("failed to resolve source repo {name:?}: {e}"))?
        }
    };

    let target_oid = match &source.git_ref {
        Some(git_ref) => resolve_ref_to_oid(deps.git_backend.as_ref(), target_repo_id, git_ref).await?,
        None if target_repo_id == declaring_repo_id => declaring_commit_oid.clone(),
        None => {
            let branch = deps
                .git_backend
                .resolve_head(target_repo_id)
                .await
                .map_err(|e| format!("failed to resolve the default branch for repo {target_repo_id}: {e}"))?
                .ok_or_else(|| format!("repo {target_repo_id} has no commits yet"))?;
            resolve_ref_to_oid(deps.git_backend.as_ref(), target_repo_id, &branch).await?
        }
    };

    Ok((target_repo_id, target_oid))
}

pub(crate) async fn resolve_ref_to_oid(git_backend: &dyn GitBackend, repo_id: RepoId, rref: &str) -> Result<Oid, String> {
    let refs = git_backend.list_refs(repo_id).await.map_err(|e| format!("failed to list refs for repo {repo_id}: {e}"))?;
    for candidate in [format!("refs/heads/{rref}"), format!("refs/tags/{rref}"), rref.to_string()] {
        if let Some(r) = refs.iter().find(|r| r.name == candidate) {
            return Ok(r.target.clone());
        }
    }
    Oid::new(rref.to_string()).map_err(|_| format!("{rref:?} is not a known ref in repo {repo_id}"))
}

/// A source's own `path` (`8e-2`'s `EnvironmentSource.path`), resolved:
/// most stands declare a whole directory (the real product's own
/// "block"/"sector" convention this design is grounded in), but a real
/// source can just as validly name one specific file directly — a
/// repo's own `docker-compose.yml` sitting at the repo root alongside
/// hundreds of unrelated files, say, where declaring the *whole repo*
/// as the source would sweep in everything else too. Tries `path` as a
/// directory first (`list_files_recursive`); if `list_tree` says it
/// isn't one, falls back to treating `path` itself as a single file,
/// real content or not. Neither existing is the ordinary "no files
/// declared here" case, not an error — the same "absence is normal"
/// contract every `GitBackend` read method already documents.
async fn list_source_files(git_backend: &dyn GitBackend, repo_id: RepoId, commit_oid: &Oid, path: &str) -> Result<Vec<String>, String> {
    let is_dir = git_backend.list_tree(repo_id, commit_oid.clone(), path).await.map_err(|e| format!("failed to list {path:?} in repo {repo_id}: {e}"))?.is_some();
    if is_dir {
        let mut out = Vec::new();
        list_files_recursive(git_backend, repo_id, commit_oid, path, &mut out).await?;
        return Ok(out);
    }
    match git_backend.read_blob_at_path(repo_id, commit_oid.clone(), path).await.map_err(|e| format!("failed to read {path:?} in repo {repo_id}: {e}"))? {
        Some(_) => Ok(vec![path.to_string()]),
        None => Ok(Vec::new()),
    }
}

/// One level of `GitBackend::list_tree` at a time, recursively, into a
/// flat list of file paths (repo-relative, `dir_path`-prefixed) —
/// `list_tree` is deliberately one level deep only (a file-browser UI's
/// own need); a config source's own directory can nest several levels
/// (a real, worked example in this design's own grounding documentation
/// nests five deep), so this is real, necessary glue, not a convenience
/// wrapper. `Ok` with no entries (rather than an error) when `dir_path`
/// doesn't exist — the same "absence is a normal case" contract every
/// `GitBackend` read method already documents; a source declaring a
/// path this repo doesn't have is not, by itself, malformed.
fn list_files_recursive<'a>(git_backend: &'a dyn GitBackend, repo_id: RepoId, commit_oid: &'a Oid, dir_path: &'a str, out: &'a mut Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        let Some(entries) = git_backend.list_tree(repo_id, commit_oid.clone(), dir_path).await.map_err(|e| format!("failed to list {dir_path:?} in repo {repo_id}: {e}"))? else {
            return Ok(());
        };
        for entry in entries {
            let full_path = if dir_path.is_empty() { entry.name.clone() } else { format!("{dir_path}/{}", entry.name) };
            if entry.is_dir {
                list_files_recursive(git_backend, repo_id, commit_oid, &full_path, out).await?;
            } else {
                out.push(full_path);
                if out.len() > MAX_FILES_PER_SOURCE {
                    return Err(format!("source has more than {MAX_FILES_PER_SOURCE} files"));
                }
            }
        }
        Ok(())
    })
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
}

async fn record_error(deps: &ArchitectureImportDeps, repo_id: RepoId, org_id: Option<Uuid>, source_sha: &str, message: &str) -> HandlerOutcome {
    match deps.store.record_import_error(repo_id, org_id, source_sha, message).await {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to record an architecture import error for repo {repo_id}: {e}")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    const VALID_ONE_ELEMENT: &str = "elements:\n  - name: Alpha\n    kind: component\n";
    const VALID_TWO_ELEMENTS: &str = "elements:\n  - name: Alpha\n    kind: component\n  - name: Beta\n    kind: component\n";
    // `kind: not_a_real_kind` isn't a variant of `ElementKind` -- fails to
    // deserialize, a real `ParseError::Syntax`, not a hand-rolled fixture
    // pretending to be one.
    const BROKEN: &str = "elements:\n  - name: Alpha\n    kind: not_a_real_kind\n";

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A real bare repo (`GitBinaryBackend`) and a real Postgres pool --
    /// same shared-setup shape `indexer::tests::setup` already
    /// established for the sibling `RepositoryUpdated` consumer. Returns
    /// the deps plus the bare repo's path and a fresh work tree, so each
    /// test drives its own commits/pushes (the exact content and branch
    /// topology differ per test here, unlike `indexer`'s tests, which
    /// all share one fixed two-commit history).
    async fn setup() -> (ArchitectureImportDeps, RepoId, std::path::PathBuf, std::path::PathBuf) {
        let repo_root = tempfile::tempdir().unwrap();
        let root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root);
        let storage = LocalFilesystemRepositoryStorage::new(&root_path);
        let git_backend: Arc<dyn GitBackend> = Arc::new(git::GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(&root_path)));
        let repo_id = RepoId::generate();
        git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = storage.repo_dir(repo_id);

        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(bare_path.to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();
        let metadata_repo: Arc<dyn MetadataRepository> = Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let store = ArchitectureStore::new(pool);

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        let deps = ArchitectureImportDeps { git_backend, metadata: metadata_repo, store };
        (deps, repo_id, bare_path, w)
    }

    /// Writes `content` to `architecture.yaml` (or removes the file
    /// entirely when `content` is `None`), commits, and pushes `branch`
    /// to the bare repo -- returns the new commit sha.
    async fn commit_and_push(work: &std::path::Path, bare_path: &std::path::Path, branch: &str, content: Option<&str>, message: &str) -> String {
        let file = work.join("architecture.yaml");
        match content {
            Some(c) => std::fs::write(&file, c).unwrap(),
            None => {
                if file.exists() {
                    std::fs::remove_file(&file).unwrap();
                }
            }
        }
        run_git(&["add", "-A"], work).await;
        run_git(&["commit", "-m", message, "--allow-empty"], work).await;
        run_git(&["push", bare_path.to_str().unwrap(), &format!("HEAD:refs/heads/{branch}")], work).await;
        rev_parse(work, "HEAD").await
    }

    /// [`setup`]'s org-scoped sibling — task `8c-5`'s own tests need a
    /// real `org_id` on the repo (`environment.org_id` is `NOT NULL`,
    /// and `import`'s own inventory step skips entirely for an org-less
    /// repo). `repository.org_id` carries no FK to `organization` at the
    /// DB level (confirmed by reading `db/changelogs/0002-repoid-uuid-
    /// and-org-scoping.sql`, not assumed), so a real `organization` row
    /// isn't needed just to satisfy referential integrity here.
    async fn setup_with_org() -> (ArchitectureImportDeps, RepoId, std::path::PathBuf, std::path::PathBuf, Uuid) {
        let (deps, repo_id, bare_path, work) = setup().await;
        let org_id = Uuid::new_v4();
        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("UPDATE repository SET org_id = $1 WHERE id = $2").bind(org_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        (deps, repo_id, bare_path, work, org_id)
    }

    /// [`commit_and_push`]'s general sibling — writes (or removes)
    /// several files in one commit, needed once a test has to push both
    /// `architecture.yaml` and a declared inventory file together
    /// (task `8c-5`'s own tests).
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

    async fn arch_source_row(pool: &sqlx::PgPool, repo_id: RepoId) -> Option<(String, Option<String>, Option<String>)> {
        sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT source_sha, last_good_sha, parse_error FROM arch_source WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(pool)
        .await
        .unwrap()
    }

    /// `(element, address, deployed_version, version_source, environment_name)`.
    async fn deployment_units(pool: &sqlx::PgPool, repo_id: RepoId) -> Vec<(String, Option<String>, Option<String>, Option<String>, String)> {
        sqlx::query_as(
            "SELECT e.name, d.address, d.deployed_version, d.version_source, env.name \
             FROM deployment_unit d \
             JOIN arch_element e ON e.id = d.element_id \
             JOIN environment env ON env.id = d.environment_id \
             WHERE e.repo_id = $1 ORDER BY e.name",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(pool)
        .await
        .unwrap()
    }

    async fn environment_import_error(pool: &sqlx::PgPool, org_id: Uuid, name: &str) -> Option<String> {
        sqlx::query_scalar("SELECT last_import_error FROM environment WHERE org_id = $1 AND name = $2").bind(org_id).bind(name).fetch_one(pool).await.unwrap()
    }

    async fn element_names(pool: &sqlx::PgPool, repo_id: RepoId) -> Vec<String> {
        let mut names: Vec<String> = sqlx::query_scalar("SELECT name FROM arch_element WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_all(pool)
            .await
            .unwrap();
        names.sort();
        names
    }

    #[tokio::test]
    async fn pushing_a_valid_architecture_yaml_builds_a_projection_with_the_pushed_source_sha() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, last_good_sha, parse_error) = arch_source_row(&pool, repo_id).await.expect("arch_source row should exist");
        assert_eq!(source_sha, sha);
        assert_eq!(last_good_sha, Some(sha));
        assert!(parse_error.is_none());
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()]);
    }

    #[tokio::test]
    async fn pushing_a_broken_architecture_yaml_keeps_the_previous_projection_and_records_the_parse_error() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let good_sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "good").await;
        let good_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: good_sha.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&good_event).unwrap()).await, HandlerOutcome::Handled));

        let broken_sha = commit_and_push(&work, &bare_path, "main", Some(BROKEN), "broken").await;
        let broken_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: good_sha.clone(), new: broken_sha.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&broken_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "a broken file on push must not be rejected, got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, last_good_sha, parse_error) = arch_source_row(&pool, repo_id).await.expect("arch_source row should exist");
        assert_eq!(source_sha, broken_sha, "the attempted sha is always recorded, good or bad");
        assert_eq!(last_good_sha, Some(good_sha), "the last *good* sha must not move on a failed import");
        assert!(parse_error.is_some(), "the parse failure must be recorded");
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "the previous valid projection must survive a broken push untouched");
    }

    #[tokio::test]
    async fn a_repository_with_no_architecture_yaml_produces_no_projection_and_no_error() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", None, "no architecture.yaml here").await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        assert!(arch_source_row(&pool, repo_id).await.is_none(), "absence of the file must not create any row at all");
    }

    #[tokio::test]
    async fn re_pushing_the_same_commit_is_an_idempotent_no_op() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let payload = serde_json::to_vec(&event).unwrap();

        import(&deps, &payload).await;
        import(&deps, &payload).await;
        import(&deps, &payload).await;

        let pool = test_support::ephemeral_db_pool().await;
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "processing the identical event three times must not triplicate rows");
    }

    #[tokio::test]
    async fn force_pushing_the_branch_backwards_reimports_from_the_new_tip() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let c1 = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;
        let c1_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: c1.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&c1_event).unwrap()).await, HandlerOutcome::Handled));

        let c2 = commit_and_push(&work, &bare_path, "main", Some(VALID_TWO_ELEMENTS), "c2").await;
        let c2_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: c1.clone(), new: c2.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&c2_event).unwrap()).await, HandlerOutcome::Handled));

        let pool = test_support::ephemeral_db_pool().await;
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string(), "Beta".to_string()]);

        // Force the real branch back to c1, then deliver the event a real
        // pre-receive hook would produce for that push: old = c2, new = c1.
        run_git(&["push", "--force", bare_path.to_str().unwrap(), &format!("{c1}:refs/heads/main")], &work).await;
        let rollback_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: c2, new: c1.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&rollback_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let (source_sha, ..) = arch_source_row(&pool, repo_id).await.unwrap();
        assert_eq!(source_sha, c1, "the projection must reflect the new (rolled-back) tip, not stay stuck on the sha that used to be current");
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "reimport must reflect c1's own content, not a stale merge of both");
    }

    #[tokio::test]
    async fn a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let main_sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;
        let main_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: main_sha.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&main_event).unwrap()).await, HandlerOutcome::Handled));

        let feature_sha = commit_and_push(&work, &bare_path, "feature", Some(VALID_TWO_ELEMENTS), "on a branch").await;
        let feature_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/feature".to_string(), old: "0".repeat(40), new: feature_sha };
        let outcome = import(&deps, &serde_json::to_vec(&feature_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, ..) = arch_source_row(&pool, repo_id).await.unwrap();
        assert_eq!(source_sha, main_sha, "a push to a non-default branch must never move the projection's own source_sha");
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "the default branch's own projection must be untouched by a non-default push");
    }

    #[tokio::test]
    async fn a_first_ever_import_that_fails_to_parse_leaves_a_declared_but_unparsed_state_not_an_empty_model() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", Some(BROKEN), "broken from the start").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, last_good_sha, parse_error) =
            arch_source_row(&pool, repo_id).await.expect("a first-ever failed import must still leave a row -- 'declared but broken' is a real state, distinct from 'never declared'");
        assert_eq!(source_sha, sha);
        assert!(last_good_sha.is_none(), "there has never been a successful import for this repo");
        assert!(parse_error.is_some());
        assert!(element_names(&pool, repo_id).await.is_empty(), "a broken first import must leave no elements, not an empty model presented as though it were intentional");
    }

    const WITH_PROD_ENV: &str = "elements:\n  - name: Billing\n    kind: component\nenvironments:\n  - name: prod\n    inventory_path: deploy/prod.yaml\n";
    const PROD_INVENTORY_V1: &str = "services:\n  - element: Billing\n    address: \"postgres://svc:pass@billing-db:5432\"\n    version: \"1.4.2\"\n";
    const PROD_INVENTORY_V2: &str = "services:\n  - element: Billing\n    address: \"postgres://billing-db:5432\"\n    version: \"1.4.3\"\n";
    const PROD_INVENTORY_BROKEN: &str = "services:\n  - {element: Billing, address: \"a:1\", region: us-east-1}\n";

    /// `2-E2`: reading a real inventory file on push sets
    /// `version_source` to `inventory` and stores the normalized
    /// address (credentials stripped, plan §10.1) plus the declared
    /// version.
    #[tokio::test]
    async fn reading_the_version_from_a_real_inventory_file_sets_version_source_inventory() {
        let (deps, repo_id, bare_path, work, _org_id) = setup_with_org().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(WITH_PROD_ENV)), ("deploy/prod.yaml", Some(PROD_INVENTORY_V1))], "declare prod").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let units = deployment_units(&pool, repo_id).await;
        assert_eq!(units.len(), 1, "{units:?}");
        let (element, address, version, source, environment) = &units[0];
        assert_eq!(element, "Billing");
        assert_eq!(address.as_deref(), Some("postgres://billing-db:5432"), "credentials must be stripped before storage, plan §10.1");
        assert_eq!(version.as_deref(), Some("1.4.2"));
        assert_eq!(source.as_deref(), Some("inventory"));
        assert_eq!(environment, "prod");
    }

    /// `2-E5`: an inventory file that disappears from the repo must not
    /// leave the stand showing a version that's no longer declared
    /// anywhere.
    #[tokio::test]
    async fn an_inventory_file_that_disappeared_from_the_repo_does_not_silently_keep_the_last_known_version() {
        let (deps, repo_id, bare_path, work, _org_id) = setup_with_org().await;
        let sha1 = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(WITH_PROD_ENV)), ("deploy/prod.yaml", Some(PROD_INVENTORY_V1))], "declare prod").await;
        let event1 = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha1.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&event1).unwrap()).await, HandlerOutcome::Handled));

        let pool = test_support::ephemeral_db_pool().await;
        assert_eq!(deployment_units(&pool, repo_id).await.len(), 1, "sanity: the deployment unit must exist before the file disappears");

        // `architecture.yaml` still declares the `prod` environment (and
        // therefore still expects `deploy/prod.yaml` to exist) -- only
        // the inventory file itself is removed.
        let sha2 = commit_and_push_files(&work, &bare_path, "main", &[("deploy/prod.yaml", None)], "remove prod inventory").await;
        let event2 = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: sha1, new: sha2 };
        let outcome = import(&deps, &serde_json::to_vec(&event2).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(deployment_units(&pool, repo_id).await.is_empty(), "a disappeared inventory file must clear the stand's own deployment units, not leave the last-known version showing");
    }

    /// `2-E6`: a broken inventory file records its own error and leaves
    /// the previous deployment units for that environment untouched —
    /// the same §8.15/`1a-I2` discipline for a different file.
    #[tokio::test]
    async fn an_unparseable_inventory_leaves_the_previous_deployment_units_and_records_the_error() {
        let (deps, repo_id, bare_path, work, org_id) = setup_with_org().await;
        let sha1 = commit_and_push_files(&work, &bare_path, "main", &[("architecture.yaml", Some(WITH_PROD_ENV)), ("deploy/prod.yaml", Some(PROD_INVENTORY_V1))], "declare prod").await;
        let event1 = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha1.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&event1).unwrap()).await, HandlerOutcome::Handled));

        let sha2 = commit_and_push_files(&work, &bare_path, "main", &[("deploy/prod.yaml", Some(PROD_INVENTORY_BROKEN))], "break prod inventory").await;
        let event2 = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: sha1, new: sha2.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&event2).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "a broken inventory file on push must not be rejected, got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let units = deployment_units(&pool, repo_id).await;
        assert_eq!(units.len(), 1, "the previous good deployment unit must survive a broken inventory push untouched: {units:?}");
        assert_eq!(units[0].2.as_deref(), Some("1.4.2"), "the version must still be the last *good* one");

        let error = environment_import_error(&pool, org_id, "prod").await;
        assert!(error.is_some(), "the inventory parse failure must be recorded");

        // A later successful import must clear the recorded error and
        // pick up the new facts, matching `PROD_INVENTORY_V2`'s own
        // 1.4.3 -- proves the error isn't a permanent, one-way flag.
        let sha3 = commit_and_push_files(&work, &bare_path, "main", &[("deploy/prod.yaml", Some(PROD_INVENTORY_V2))], "fix prod inventory").await;
        let event3 = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: sha2, new: sha3 };
        assert!(matches!(import(&deps, &serde_json::to_vec(&event3).unwrap()).await, HandlerOutcome::Handled));
        assert!(environment_import_error(&pool, org_id, "prod").await.is_none());
        let units_after = deployment_units(&pool, repo_id).await;
        assert_eq!(units_after[0].2.as_deref(), Some("1.4.3"));
    }

    // ------------------------------------------------------------------
    // 8e-8: the real multi-source pipeline (decode -> overlay -> extract
    // -> resolve -> normalize -> store).
    // ------------------------------------------------------------------

    const MULTI_SOURCE_ARCH: &str = "\
elements:
  - name: billing
    kind: component
environments:
  - name: prod
    rules: deploy/rules.yaml
    sources:
      - path: deploy/defaults
        dialect: properties
      - path: deploy/prod
        dialect: properties
";

    const RULES_YAML: &str = "\
extract:
  - endpoint:
      files: \"deploy/**/*.conf\"
      key:   \"^(?P<element>[^.]+)\\\\.endpoint\\\\.(?P<endpoint>[^.]+)$\"
      value: address
";

    /// A real, layered stand: two `.conf` sources declaring the same
    /// key, a declarative rules file, and a real end-to-end pipeline run
    /// -- proves the wiring (not the algorithms, which `dialect.rs`/
    /// `layers.rs`/`rules.rs`/`resolve.rs` already prove on their own):
    /// the higher-precedence layer's own value wins (`layers.rs`'s own
    /// default), a real `deployment_endpoint` row is stored, a
    /// `deployment_unit.address` row exists for `l2.rs`/`l3.rs`'s own
    /// backward compatibility, and every `environment_source`/
    /// `config_key` row lands in the right layer order.
    #[tokio::test]
    async fn a_real_multi_source_stand_overlays_extracts_and_stores_through_the_whole_pipeline() {
        let (deps, repo_id, bare_path, work, org_id) = setup_with_org().await;
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[
                ("architecture.yaml", Some(MULTI_SOURCE_ARCH)),
                ("deploy/defaults/billing.conf", Some("billing.endpoint.http=http://billing-default:8080\n")),
                ("deploy/prod/billing.conf", Some("billing.endpoint.http=http://billing-prod:8080\n")),
                ("deploy/rules.yaml", Some(RULES_YAML)),
            ],
            "declare a layered prod stand",
        )
        .await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let endpoints = deps.store.get_deployment_endpoints(repo_id).await.unwrap();
        assert_eq!(endpoints.len(), 1, "{endpoints:?}");
        assert_eq!(endpoints[0].element, "billing");
        assert_eq!(endpoints[0].name, "http");
        assert_eq!(endpoints[0].address, "http://billing-prod:8080", "the higher-precedence (later-declared) source must win, matching layers.rs's own default");

        // Backward compat: l2.rs/l3.rs still read deployment_unit.
        let pool = test_support::ephemeral_db_pool().await;
        let units = deployment_units(&pool, repo_id).await;
        assert_eq!(units.len(), 1, "{units:?}");
        assert_eq!(units[0].1.as_deref(), Some("http://billing-prod:8080"), "deployment_unit.address must mirror the same resolved, normalized fact");

        let environment_id: Uuid = sqlx::query_scalar("SELECT id FROM environment WHERE org_id = $1 AND name = 'prod'").bind(org_id).fetch_one(&pool).await.unwrap();
        let sources = deps.store.get_environment_sources(environment_id).await.unwrap();
        assert_eq!(sources.len(), 2, "{sources:?}");
        assert_eq!(sources[0].path, "deploy/defaults");
        assert_eq!(sources[0].layer_index, 0);
        assert_eq!(sources[1].path, "deploy/prod");
        assert_eq!(sources[1].layer_index, 1);

        let keys = deps.store.get_config_keys(environment_id).await.unwrap();
        assert!(keys.iter().any(|(key, _, layer_index, _)| key == "billing.endpoint.http" && *layer_index == 1), "the winning layer's own config_key row must exist: {keys:?}");
    }

    /// A source's own `path` naming one specific file directly, not a
    /// directory -- a real, ordinary shape (e.g. a repo's own top-level
    /// `docker-compose.yml`, where declaring the whole repo as the
    /// source would sweep in every unrelated file too), not just the
    /// "block/sector directory" convention the other fixtures use.
    #[tokio::test]
    async fn a_source_naming_a_single_file_directly_is_read_without_needing_a_directory() {
        let (deps, repo_id, bare_path, work, org_id) = setup_with_org().await;
        let arch = "\
elements:
  - name: billing
    kind: component
environments:
  - name: prod
    rules: deploy/rules.yaml
    sources:
      - path: single-file.conf
        dialect: properties
";
        let rules = "extract:\n  - endpoint:\n      files: \"single-file.conf\"\n      key: \"^(?P<element>[^.]+)\\\\.endpoint\\\\.(?P<endpoint>[^.]+)$\"\n      value: address\n";
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("architecture.yaml", Some(arch)), ("single-file.conf", Some("billing.endpoint.http=http://billing-onefile:8080\n")), ("deploy/rules.yaml", Some(rules))],
            "declare a stand whose only source is a single file",
        )
        .await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let endpoints = deps.store.get_deployment_endpoints(repo_id).await.unwrap();
        assert_eq!(endpoints.len(), 1, "{endpoints:?}");
        assert_eq!(endpoints[0].address, "http://billing-onefile:8080");

        let pool = test_support::ephemeral_db_pool().await;
        let environment_id: Uuid = sqlx::query_scalar("SELECT id FROM environment WHERE org_id = $1 AND name = 'prod'").bind(org_id).fetch_one(&pool).await.unwrap();
        let sources = deps.store.get_environment_sources(environment_id).await.unwrap();
        assert_eq!(sources.len(), 1, "{sources:?}");
        assert_eq!(sources[0].path, "single-file.conf");
        assert!(sources[0].last_import_error.is_none(), "{sources:?}");
    }

    /// Per-source error isolation (this row's own DoD): a source naming
    /// a repo that doesn't exist must not stop a sibling source in the
    /// same environment from importing successfully.
    #[tokio::test]
    async fn a_source_naming_an_unresolvable_repo_is_isolated_from_its_sibling_source() {
        let (deps, repo_id, bare_path, work, org_id) = setup_with_org().await;
        let arch = "\
elements:
  - name: billing
    kind: component
environments:
  - name: prod
    rules: deploy/rules.yaml
    sources:
      - repo: nonexistent-repo-name
        path: deploy/defaults
        dialect: properties
      - path: deploy/prod
        dialect: properties
";
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("architecture.yaml", Some(arch)), ("deploy/prod/billing.conf", Some("billing.endpoint.http=http://billing-prod:8080\n")), ("deploy/rules.yaml", Some(RULES_YAML))],
            "declare a stand with one bad source",
        )
        .await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let endpoints = deps.store.get_deployment_endpoints(repo_id).await.unwrap();
        assert_eq!(endpoints.len(), 1, "the sibling source's own real data must still land: {endpoints:?}");
        assert_eq!(endpoints[0].address, "http://billing-prod:8080");

        let pool = test_support::ephemeral_db_pool().await;
        let environment_id: Uuid = sqlx::query_scalar("SELECT id FROM environment WHERE org_id = $1 AND name = 'prod'").bind(org_id).fetch_one(&pool).await.unwrap();
        let sources = deps.store.get_environment_sources(environment_id).await.unwrap();
        assert_eq!(sources.len(), 2, "{sources:?}");
        let bad = sources.iter().find(|s| s.path == "deploy/defaults").unwrap();
        assert!(bad.last_import_error.is_some(), "the unresolvable source must record its own error: {bad:?}");
        let good = sources.iter().find(|s| s.path == "deploy/prod").unwrap();
        assert!(good.last_import_error.is_none(), "a sibling source's own successful import must not be marked as failed");
    }

    /// `resolve.rs`'s own "skip, don't guess": a reference to a key that
    /// doesn't exist anywhere in the stand's own effective config must
    /// simply not appear as a fact, not be stored half-resolved or as a
    /// literal placeholder string.
    #[tokio::test]
    async fn an_unresolvable_reference_is_dropped_not_stored_as_a_literal_placeholder() {
        let (deps, repo_id, bare_path, work, _org_id) = setup_with_org().await;
        let arch = "\
elements:
  - name: billing
    kind: component
environments:
  - name: prod
    rules: deploy/rules.yaml
    sources:
      - path: deploy/prod
        dialect: properties
";
        let rules = "extract:\n  - endpoint:\n      files: \"deploy/**/*.conf\"\n      key: \"^(?P<element>[^.]+)\\\\.endpoint\\\\.(?P<endpoint>[^.]+)$\"\n      value: address\n";
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[
                ("architecture.yaml", Some(arch)),
                ("deploy/prod/billing.conf", Some("billing.endpoint.http={{ lookup('custom_vars','missing.key') }}\n")),
                ("deploy/rules.yaml", Some(rules)),
            ],
            "declare a stand with an unresolvable reference",
        )
        .await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(deps.store.get_deployment_endpoints(repo_id).await.unwrap().is_empty(), "an unresolvable reference must never become a stored fact");
    }
}
