//! OpenSpec reimport on push (task 9a-5, `ARCHITECTURE.md` §4.15,
//! `tasks/phase-9-specification-traceability.md`). Subscribes to
//! `RepositoryUpdated` — the same event `architecture_import`'s own
//! consumer already reacts to — and, for a push that lands on a repo's
//! real default branch, reads `openspec/specs/` at the new tip and
//! replaces that repo's spec projection (`spec::SpecStore`) with a fresh
//! parse. **This module reuses `architecture_import`'s own trigger shape
//! deliberately** (own consumer, own `group.id`, own DLQ topic — not a
//! step riding `indexer`'s per-commit loop, for the identical reason
//! `architecture_import`'s own module doc gives: this only ever cares
//! about the pushed tip's own content, never about walking the commits a
//! push introduced).
//!
//! **§9's "reimport by fact, not by monotonicity," applied literally,
//! exactly as `architecture_import` already does it.** Every
//! `RepositoryUpdated` for a repo's default branch compares
//! [`spec::SpecStore::current_source_sha`] against the pushed `new` sha
//! and reimports on *any* mismatch — no notion of "forward" or
//! "backward," so a force-push-backwards and a same-event replay both
//! fall out of the same one code path with no special-casing.
//!
//! **A branch deletion is a deliberate no-op here**, for the same reason
//! `architecture_import` documents: clearing the projection would need to
//! know whether the deleted ref *was* the default branch, and by the time
//! this handler runs, `resolve_head` can no longer answer that for a ref
//! that no longer exists.
//!
//! # Which repositories this acts on, and the scope it records
//!
//! The fact in git decides whether a repository carries specs at all: a
//! pushed tip with an `openspec/specs/` directory carries specs; one
//! without does not. **Absence is the ordinary case, not a failure** —
//! unlike `architecture_import`'s handling of a removed `architecture.yaml`
//! (which clears a prior projection, since that file is optional but
//! singular), a repository that has simply never had `openspec/specs/`
//! gets no row at all, ever: no empty projection, no recorded error. Only
//! once a repo *has* declared specs does the ordinary "parse or record an
//! error" path apply to it on every subsequent push, `openspec/specs/`
//! present or not — see [`import`]'s own comment on that boundary.
//!
//! Scope (`spec::SpecScope`, **D14**) is decided from `system_repository`
//! (task 9a-1): if the pushed repo is a `role = SPEC` member of some
//! System, the projection is [`spec::SpecScope::System`] with that
//! System's id; otherwise it is [`spec::SpecScope::Repository`] with no
//! System at all. The partial unique index in `0064` guarantees at most
//! one `SPEC` repo per System, but says nothing about one repo serving as
//! the `SPEC` repo of two *different* Systems at once — a case this
//! module does not attempt to disambiguate, since nothing in 9a's own
//! scope declares it meaningful; the first `SPEC` membership found wins.
//!
//! # Parse, then check uniqueness, then write — never partially
//!
//! Every capability directory under `openspec/specs/` is read and parsed
//! with [`spec::parse`] before anything is written. A single
//! [`spec::ParseError`] anywhere, or a [`spec::check_unique_ids`]
//! violation across the whole set, records the error
//! ([`spec::SpecStore::record_import_error`]) and stops — the previous
//! good projection, if any, is left completely untouched. Only when every
//! capability parses cleanly *and* every requirement id is unique across
//! the whole push does [`spec::SpecStore::replace_specs`] run. This is
//! exactly the path 9a-4's own DoD protects (`crates/spec/src/store.rs`'s
//! own `a_broken_reimport_records_the_error_and_leaves_the_last_good_projection_intact`
//! test); this module is what actually drives it from a real push.
//!
//! # Reading the tree
//!
//! Only the existing [`GitBackend::list_tree`]/[`GitBackend::read_blob_at_path`]
//! methods are used — no new git API. A non-directory entry directly
//! under `openspec/specs/` is skipped (including, per the 9a-2 spike, a
//! git submodule gitlink, which `list_tree` already reports as
//! `is_dir: false` — no special handling needed, that is simply the
//! correct behaviour here). A capability directory with no `spec.md`
//! inside it is skipped too, not an error — an author may have created
//! the directory before writing anything in it.
//!
//! # Task 9b-1b: `openspec/changes/<slug>/` projected in the same pass
//!
//! Reads `openspec/changes/` at the exact same tip `openspec/specs/` is
//! read at — one `RepositoryUpdated` event, one git tree, both
//! projections. **Only when the repo resolved to [`spec::SpecScope::System`]**
//! (D6/D14, `0067`'s own migration comment): `spec_change.system_id` is
//! `NOT NULL`, so a `SpecScope::Repository` repo — one that carries its
//! own `openspec/` but belongs to no System — has nowhere to hang a
//! change off of. That case is skipped silently by [`import`]; it is the
//! ordinary case, not an error (decision #2 of this task's own brief).
//!
//! **Parse everything (specs *and* changes), then write — never
//! partially.** [`parse_changes_tree`] parses every active
//! (`openspec/changes/<slug>/`) and archived
//! (`openspec/changes/archive/<YYYY-MM-DD>-<slug>/`) change directory
//! fully before [`import`] writes anything at all: a single broken
//! `proposal.md`/`tasks.md`/delta file records the import error
//! ([`record_error`]) and leaves *both* the previous good spec
//! projection and the previous good change projection completely
//! untouched, even when the specs half of the very same push parsed
//! cleanly. Only once both halves parse without error does [`import`]
//! call [`spec::SpecStore::replace_specs`] and then
//! [`spec::SpecStore::replace_changes`] — in that order, matching
//! `0067`'s own migration comment: `spec_change.repo_id` is a foreign
//! key into `spec_source (repo_id)`, so `spec_source` must exist
//! (`replace_specs` upserts it unconditionally, even with zero
//! capabilities, whenever `openspec/changes/` is present but
//! `openspec/specs/` is not) before `replace_changes` is ever called.
//!
//! **An archived change's identity is its slug, never the directory
//! basename** — [`parse_changes_tree`] calls
//! [`spec::parse_archived_dir_name`] on every entry under
//! `openspec/changes/archive/` and only that function's returned slug is
//! ever used as identity; the date-prefixed directory name itself is
//! discarded after being used to compute `archived_at` (see this
//! module's own [`ChangesReadError`] and `crates/spec::change`'s own doc
//! for why treating the basename as identity would be wrong).

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use chrono::{DateTime, Utc};
use common::{Error as CommonError, Oid, RepoId};
use git::GitBackend;
use metadata::{CatalogEntity, CatalogKind, MetadataRepository, ModelCatalogRepository, SystemRepositoryRepository, SystemRepositoryRole};
use rdkafka::consumer::{Consumer, StreamConsumer};
use spec::{Capability, ParsedChangeInput, SpecScope, SpecStore};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const SPEC_IMPORT_DLQ_TOPIC: &str = "spec-import.dlq";
/// `openspec/specs/<capability>/spec.md` — 9a-2's own confirmed real
/// shape (`@fission-ai/openspec@1.11.0`), not this module's own guess.
const SPECS_DIR_PATH: &str = "openspec/specs";
/// `openspec/changes/<slug>/` — same 9a-2 spike, task 9b-1b.
const CHANGES_DIR_PATH: &str = "openspec/changes";
/// `openspec/processes/<slug>.yaml` — versioned product-process definitions.
const PROCESSES_DIR_PATH: &str = "openspec/processes";
/// `openspec/processes/<slug>.scenarios.yaml` — the lifecycle-test scenarios of a definition (LCT-D2). Not a definition: `xtask
/// lifecycle-test` reads them, the importer never does.
const PROCESS_SCENARIOS_SUFFIX: &str = ".scenarios.yaml";

/// Platform-owned extension to an OpenSpec change. OpenSpec ignores this
/// file, while the platform uses stable repository UUIDs to create the
/// execution rows for a multi-repository change (D15). Paths are not used:
/// a repository may be renamed without changing the intended scope. The
/// parser itself lives in `spec::parse_scope_file`, shared with the proposal
/// submission and the adoption fence so all three read the file identically.
fn parse_scope_file(slug: &str, content: &str) -> Result<Vec<Uuid>, ChangesReadError> {
    spec::parse_scope_file(content)
        .map_err(|e| ChangesReadError::ParseFailed(format!("change {slug:?}, scope.yaml is invalid: {e}")))
}

/// The repositories a `scope.yaml` names, read the way the importer reads them.
#[cfg(test)]
pub(crate) fn scope_repository_ids(slug: &str, content: &str) -> Result<Vec<Uuid>, String> {
    parse_scope_file(slug, content).map_err(|error| match error { ChangesReadError::ParseFailed(message) => message, _ => "the scope file could not be read".to_owned() })
}

#[derive(Clone)]
pub struct SpecImportDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub system_repositories: Arc<dyn SystemRepositoryRepository>,
    pub metadata: Arc<dyn MetadataRepository>,
    pub model_catalog: Arc<dyn ModelCatalogRepository>,
    pub store: SpecStore,
}

pub fn spawn_consumer(brokers: &str, deps: SpecImportDeps) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_group_id(brokers, "spec-importer", deps)
}

/// Split out from [`spawn_consumer`] so a test can run several
/// independent consumer instances against the same broker without them
/// stealing each other's messages — `architecture_import::spawn_consumer_with_group_id`'s
/// own reasoning, applied here.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer_with_group_id(brokers: &str, group_id: &str, deps: SpecImportDeps) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the spec-import consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, SPEC_IMPORT_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let deps = deps.clone();
            async move { import(&deps, &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

/// `pub(crate)`, not private: `main.rs`'s own 9a-5 end-to-end tests call
/// this directly (the same "plain function call, not through Kafka"
/// shape `architecture_conformance::run_and_publish`'s own HTTP-level
/// tests already use) so the real projection they assert over real HTTP
/// comes from this real import path, never a store call standing in for
/// one.
pub(crate) async fn import(deps: &SpecImportDeps, payload: &[u8]) -> HandlerOutcome {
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
        return HandlerOutcome::Handled; // only the real default branch's push replaces the projection
    }

    // A cheap, exact short-circuit before touching git or the parser at
    // all -- if the stored fact already matches the pushed one, there is
    // nothing to do. Deliberately checked *before* deciding whether
    // `openspec/specs/` exists: a repo that already has a `spec_source`
    // row for this exact sha needs no further work either way.
    match deps.store.current_source_sha(repo_id).await {
        Ok(Some(current)) if current == event.new => return HandlerOutcome::Handled,
        Ok(_) => {}
        Err(e) => return HandlerOutcome::Retry(format!("failed to read the current spec source_sha for repo {repo_id}: {e}")),
    }

    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };

    let specs_entries = match deps.git_backend.list_tree(repo_id, new_oid.clone(), SPECS_DIR_PATH).await {
        Ok(entries) => entries,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list {SPECS_DIR_PATH} for repo {repo_id}: {e}")),
    };
    let changes_entries = match deps.git_backend.list_tree(repo_id, new_oid.clone(), CHANGES_DIR_PATH).await {
        Ok(entries) => entries,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list {CHANGES_DIR_PATH} for repo {repo_id}: {e}")),
    };
    let process_entries = match deps.git_backend.list_tree(repo_id, new_oid.clone(), PROCESSES_DIR_PATH).await {
        Ok(entries) => entries,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list {PROCESSES_DIR_PATH} for repo {repo_id}: {e}")),
    };
    // This module's own documented boundary: no `openspec/specs/` and no
    // `openspec/changes/` at this tip at all is the ordinary "this repo
    // doesn't carry an openspec tree" case, not a failure -- no row, no
    // error, nothing written. This is deliberately unlike
    // `architecture_import`'s handling of a removed `architecture.yaml`
    // (which clears a *prior* projection): a repo that has never
    // declared one has nothing to clear.
    if specs_entries.is_none() && changes_entries.is_none() && process_entries.is_none() {
        return HandlerOutcome::Handled;
    }

    let (system_id, scope) = match spec_scope(deps, repo_id).await {
        Ok(v) => v,
        Err(e) => return HandlerOutcome::Retry(e),
    };

    // Task 9b-1b, D6/D14: a change is inherently System-level, so it is
    // only ever projected when this repo resolved to `SpecScope::System`
    // -- see this module's own doc.
    let project_changes = scope == SpecScope::System && changes_entries.is_some();
    if specs_entries.is_none() && !project_changes && process_entries.is_none() {
        // `openspec/changes/` exists but this repo isn't (or turned out
        // not to be) a System's SPEC member -- nothing this push carries
        // is ours to project.
        return HandlerOutcome::Handled;
    }

    let mut capabilities: Vec<Capability> = Vec::new();
    if let Some(entries) = &specs_entries {
        capabilities.reserve(entries.len());
        for entry in entries {
            if !entry.is_dir {
                continue; // a stray file (or, per the 9a-2 spike, a submodule gitlink) directly under openspec/specs/
            }
            let spec_path = format!("{SPECS_DIR_PATH}/{}/spec.md", entry.name);
            let blob = match deps.git_backend.read_blob_at_path(repo_id, new_oid.clone(), &spec_path).await {
                Ok(blob) => blob,
                Err(e) => return HandlerOutcome::Retry(format!("failed to read {spec_path:?} for repo {repo_id}: {e}")),
            };
            let Some(bytes) = blob else {
                continue; // a capability directory with no spec.md yet -- not an error
            };
            let content = match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(e) => return record_error(deps, repo_id, system_id, scope, &event.new, &format!("{spec_path:?} is not valid UTF-8: {e}")).await,
            };
            match spec::parse(&entry.name, &content) {
                Ok(capability) => capabilities.push(capability),
                // §9a-3's own "degrade, don't refuse": only genuine ambiguity
                // of identity is a `ParseError` here (a malformed/missing/
                // misplaced id is a `Finding`, still projected). A
                // `ParseError` on push is recorded, never rejected, never
                // treated as a reason to retry -- the parse itself will never
                // succeed on the next attempt any more than this one.
                Err(parse_err) => return record_error(deps, repo_id, system_id, scope, &event.new, &format!("capability {:?}: {parse_err}", entry.name)).await,
            }
        }
    }

    if let Err(duplicates) = spec::check_unique_ids(&capabilities) {
        let detail = duplicates
            .iter()
            .map(|d| {
                let claimants: Vec<String> = d.claimants.iter().map(|(cap, req)| format!("{cap:?}/{req:?}")).collect();
                format!("{} claimed by {}", d.id, claimants.join(", "))
            })
            .collect::<Vec<_>>()
            .join("; ");
        return record_error(deps, repo_id, system_id, scope, &event.new, &format!("duplicate requirement id(s): {detail}")).await;
    }

    // Parse every change fully before writing anything -- this module's
    // own doc ("parse everything, then write"). A `ChangesReadError::
    // ParseFailed` here records the same import error the capability
    // loop above does and stops, leaving both the spec projection *and*
    // the change projection exactly as they were -- `replace_specs`
    // below has not run yet.
    let (parsed_changes, corrections): (Vec<ParsedChangeInput>, HashMap<String, serde_json::Value>) = if project_changes {
        let entries = changes_entries.expect("project_changes is only true when changes_entries.is_some()");
        match parse_changes_tree(deps, repo_id, &new_oid, entries, &event.new).await {
            Ok(v) => v,
            Err(ChangesReadError::Retry(e)) => return HandlerOutcome::Retry(e),
            Err(ChangesReadError::ParseFailed(e)) => return record_error(deps, repo_id, system_id, scope, &event.new, &e).await,
        }
    } else {
        (Vec::new(), HashMap::new())
    };

    let parsed_processes = match process_entries {
        Some(entries) => match parse_processes_tree(deps, repo_id, &new_oid, entries).await {
            Ok(processes) => processes,
            Err(ChangesReadError::Retry(e)) => return HandlerOutcome::Retry(e),
            Err(ChangesReadError::ParseFailed(e)) => return record_error(deps, repo_id, system_id, scope, &event.new, &e).await,
        },
        None => Vec::new(),
    };

    if let Err(e) = deps.store.replace_specs(repo_id, system_id, scope, &event.new, &capabilities).await {
        return HandlerOutcome::Retry(format!("failed to store the spec projection for repo {repo_id}: {e}"));
    }

    if project_changes {
        // `system_id` is `Some` here by construction: `project_changes`
        // is only true when `scope == SpecScope::System`, and
        // `spec_scope` (this module) never returns that scope without a
        // `system_id` alongside it (D14).
        let Some(system_id) = system_id else {
            return HandlerOutcome::Poison(format!("SpecScope::System resolved with no system_id for repo {repo_id} -- spec_scope's own invariant broke"));
        };
        if let Err(e) = deps.store.replace_changes_with_corrections(repo_id, system_id, &parsed_changes, &corrections).await {
            return HandlerOutcome::Retry(format!("failed to store the change projection for repo {repo_id}: {e}"));
        }
    }

    if let Err(e) = deps.store.replace_process_definitions(repo_id, &event.new, &parsed_processes).await {
        return HandlerOutcome::Retry(format!("failed to store the product-process projection for repo {repo_id}: {e}"));
    }

    tracing::info!(
        %repo_id,
        source_sha = %event.new,
        capabilities = capabilities.len(),
        changes = parsed_changes.len(),
        processes = parsed_processes.len(),
        "openspec tree imported"
    );
    HandlerOutcome::Handled
}

/// Reads and validates every `openspec/processes/<slug>.yaml` file at one Git
/// commit before any projection is changed.
async fn parse_processes_tree(
    deps: &SpecImportDeps,
    repo_id: RepoId,
    oid: &Oid,
    entries: Vec<git::TreeEntry>,
) -> Result<Vec<spec::ParsedProductProcess>, ChangesReadError> {
    let mut processes = Vec::new();
    for entry in entries {
        if entry.is_dir || !entry.name.ends_with(".yaml") || entry.name.ends_with(PROCESS_SCENARIOS_SUFFIX) {
            continue;
        }
        let Some(slug) = entry.name.strip_suffix(".yaml") else { continue };
        if !spec::is_valid_slug(slug) {
            return Err(ChangesReadError::ParseFailed(format!("product-process file {:?} has an invalid slug", entry.name)));
        }
        let path = format!("{PROCESSES_DIR_PATH}/{}", entry.name);
        let content = read_blob_text(deps, repo_id, oid, &path).await?.ok_or_else(|| ChangesReadError::ParseFailed(format!("product-process file {path:?} disappeared from the Git tree")))?;
        let parsed = spec::parse_product_process(slug, &content)
            .map_err(|e| ChangesReadError::ParseFailed(format!("product-process {slug:?}, {path:?}: {e}")))?;
        processes.push(parsed);
    }
    validate_process_catalog_bindings(deps, repo_id, &processes).await?;
    Ok(processes)
}

/// Resolves versioned agent and skill-set references against the repository's
/// existing organization-scoped catalog before replacing any projection.
async fn validate_process_catalog_bindings(
    deps: &SpecImportDeps,
    repo_id: RepoId,
    processes: &[spec::ParsedProductProcess],
) -> Result<(), ChangesReadError> {
    let has_bindings = processes.iter().any(|process| {
        process.definition.stages.iter().any(|stage| {
            stage.agent.is_some()
                || !stage.before_skills.is_empty() || !stage.after_skills.is_empty()
        })
    });
    if !has_bindings {
        return Ok(());
    }

    let repository = deps.metadata.get_repository(repo_id).await.map_err(|error| {
        ChangesReadError::Retry(format!("failed to resolve repository catalog scope for {repo_id}: {error}"))
    })?;
    let Some(org_id) = repository.org_id else {
        return Err(ChangesReadError::ParseFailed(format!(
            "product-process bindings in repository {repo_id} require an organization-scoped agent catalog"
        )));
    };
    let profiles = deps.model_catalog.list(Some(org_id), Some(CatalogKind::Profile)).await.map_err(|error| {
        ChangesReadError::Retry(format!("failed to read agent profiles for repository {repo_id}: {error}"))
    })?;
    let skillsets = deps.model_catalog.list(Some(org_id), Some(CatalogKind::Skillset)).await.map_err(|error| {
        ChangesReadError::Retry(format!("failed to read skill sets for repository {repo_id}: {error}"))
    })?;
    let all_skillsets = deps.model_catalog.list(None, Some(CatalogKind::Skillset)).await.map_err(|error| {
        ChangesReadError::Retry(format!("failed to read skill-set scope for repository {repo_id}: {error}"))
    })?;

    for process in processes {
        for stage in &process.definition.stages {
            if let Some(agent) = &stage.agent {
                let profile = profiles.iter().find(|entity| entity.slug == agent.profile_id).ok_or_else(|| {
                    ChangesReadError::ParseFailed(format!(
                        "product-process {:?} stage {:?} references unknown profile {:?}",
                        process.definition.slug, stage.id, agent.profile_id
                    ))
                })?;
                if let Some(version) = agent.profile_version {
                    require_catalog_version(
                        deps,
                        profile,
                        version as i32,
                        "profile",
                        &process.definition.slug,
                        &stage.id,
                    )
                    .await?;
                }
                for binding in &agent.skillsets {
                    let Some(skillset) = skillsets.iter().find(|entity| entity.slug == binding.skillset) else {
                        let foreign = all_skillsets.iter().any(|entity| entity.slug == binding.skillset && entity.org_id != org_id);
                        let reason = if foreign { "belongs to another organization" } else { "is unknown" };
                        return Err(ChangesReadError::ParseFailed(format!(
                            "product-process {:?} stage {:?} references skill set {:?} that {reason}",
                            process.definition.slug, stage.id, binding.skillset
                        )));
                    };
                    require_catalog_version(
                        deps,
                        skillset,
                        binding.version as i32,
                        "skill set",
                        &process.definition.slug,
                        &stage.id,
                    ).await?;
                }
            }
            for binding in stage.before_skills.iter().chain(&stage.after_skills) {
                let skillset = skillsets.iter().find(|entity| entity.slug == binding.skillset).ok_or_else(|| {
                    ChangesReadError::ParseFailed(format!(
                        "product-process {:?} stage {:?} references unknown skill set {:?}",
                        process.definition.slug, stage.id, binding.skillset
                    ))
                })?;
                require_catalog_version(
                    deps,
                    skillset,
                    binding.version as i32,
                    "skill set",
                    &process.definition.slug,
                    &stage.id,
                )
                .await?;
            }
        }
    }
    Ok(())
}

async fn require_catalog_version(
    deps: &SpecImportDeps,
    entity: &CatalogEntity,
    version: i32,
    kind: &str,
    process_slug: &str,
    stage_id: &str,
) -> Result<(), ChangesReadError> {
    match deps.model_catalog.get_version(entity.id, version).await {
        Ok(_) => Ok(()),
        Err(CommonError::NotFound(_)) => Err(ChangesReadError::ParseFailed(format!(
            "product-process {process_slug:?} stage {stage_id:?} references unknown {kind} {:?} version {version}",
            entity.slug
        ))),
        Err(error) => Err(ChangesReadError::Retry(format!(
            "failed to resolve {kind} {:?} version {version} for product-process {process_slug:?} stage {stage_id:?}: {error}",
            entity.slug
        ))),
    }
}

/// [`parse_changes_tree`]'s own failure shape — separates a transient
/// git-read failure (worth a [`HandlerOutcome::Retry`]) from unparseable
/// change content (worth [`record_error`], the same "parse everything,
/// then write" discipline [`import`]'s own capability loop already
/// follows).
pub(crate) enum ChangesReadError {
    Retry(String),
    ParseFailed(String),
}

/// Reads and parses every `openspec/changes/<slug>/` (and its archived
/// counterpart under `openspec/changes/archive/<YYYY-MM-DD>-<slug>/`) at
/// `oid`, returning the complete set or the first failure encountered.
/// **Nothing is written to [`spec::SpecStore`] from here** — [`import`]
/// only calls [`spec::SpecStore::replace_changes`] once every change in
/// the push parsed cleanly.
/// The projected changes and, beside them, the correction each one declares in its own
/// `change.yaml` keyed by slug (REQ-SDEL-002). Two values because the correction is an optional,
/// separately stored projection of the same file, not a part of the change's parsed form.
pub(crate) async fn parse_changes_tree(
    deps: &SpecImportDeps,
    repo_id: RepoId,
    oid: &Oid,
    top_entries: Vec<git::TreeEntry>,
    source_sha: &str,
) -> Result<(Vec<ParsedChangeInput>, HashMap<String, serde_json::Value>), ChangesReadError> {
    // (slug, directory path, archived_at) -- the identity is always the
    // slug (this module's own doc), never a directory basename.
    let mut change_dirs: Vec<(String, String, Option<DateTime<Utc>>)> = Vec::new();

    for entry in &top_entries {
        if !entry.is_dir {
            continue; // a stray file directly under openspec/changes/ -- same "skip, don't error" precedent as the specs half
        }
        if entry.name == "archive" {
            let archive_path = format!("{CHANGES_DIR_PATH}/archive");
            let archived_entries = deps
                .git_backend
                .list_tree(repo_id, oid.clone(), &archive_path)
                .await
                .map_err(|e| ChangesReadError::Retry(format!("failed to list {archive_path:?} for repo {repo_id}: {e}")))?
                .unwrap_or_default();
            for archived in archived_entries {
                if !archived.is_dir {
                    continue;
                }
                let Some((date, slug)) = spec::parse_archived_dir_name(&archived.name) else {
                    continue; // not the tool's own <YYYY-MM-DD>-<slug> shape -- not a change directory
                };
                let archived_at = date.and_hms_opt(0, 0, 0).expect("midnight always exists").and_utc();
                change_dirs.push((slug, format!("{archive_path}/{}", archived.name), Some(archived_at)));
            }
            continue;
        }
        if !spec::is_valid_slug(&entry.name) {
            continue; // an unsafe/reserved directory name directly under openspec/changes/
        }
        change_dirs.push((entry.name.clone(), format!("{CHANGES_DIR_PATH}/{}", entry.name), None));
    }

    // A guard against a hand-crafted tree where an active and an
    // archived directory resolve to the same slug -- `spec_change`'s own
    // `UNIQUE (system_id, slug)` would reject the second `INSERT` anyway,
    // but as a hard database error (a `Retry`), not the clean recorded
    // `parse_error` every other identity ambiguity in this crate gets
    // (D5's own `check_unique_ids` precedent for requirement ids).
    let mut seen_slugs = std::collections::HashSet::with_capacity(change_dirs.len());
    for (slug, _, _) in &change_dirs {
        if !seen_slugs.insert(slug.clone()) {
            return Err(ChangesReadError::ParseFailed(format!("duplicate change slug {slug:?} (an active and an archived directory both resolve to it)")));
        }
    }

    let mut changes = Vec::with_capacity(change_dirs.len());
    let mut corrections = HashMap::new();
    for (slug, dir_path, archived_at) in change_dirs {
        let (change, correction) = read_one_change(deps, repo_id, oid, &slug, &dir_path, archived_at, source_sha).await?;
        if let Some(correction) = correction {
            corrections.insert(slug, correction);
        }
        changes.push(change);
    }
    Ok((changes, corrections))
}

/// `read_blob_at_path` plus the UTF-8 decode every text file in a change
/// directory needs — `Ok(None)` when the file doesn't exist (normal: a
/// change directory missing `proposal.md`/`tasks.md` is not an error,
/// this module's own doc), [`ChangesReadError::ParseFailed`] when it
/// exists but isn't valid UTF-8.
async fn read_blob_text(deps: &SpecImportDeps, repo_id: RepoId, oid: &Oid, path: &str) -> Result<Option<String>, ChangesReadError> {
    let bytes = deps
        .git_backend
        .read_blob_at_path(repo_id, oid.clone(), path)
        .await
        .map_err(|e| ChangesReadError::Retry(format!("failed to read {path:?} for repo {repo_id}: {e}")))?;
    match bytes {
        Some(b) => String::from_utf8(b).map(Some).map_err(|e| ChangesReadError::ParseFailed(format!("{path:?} is not valid UTF-8: {e}"))),
        None => Ok(None),
    }
}

/// One `openspec/changes/<slug>/` (or its archived counterpart at
/// `dir_path`) — `proposal.md` and `tasks.md` are each optional (a
/// change directory missing either is projected with what it does have,
/// this module's own doc); every `specs/<capability>/spec.md` under it
/// is a delta file, reusing [`spec::parse_delta_file`] exactly as
/// `crates/spec::change`'s own doc describes.
#[allow(clippy::too_many_arguments)] // 7 params, one below clippy's own default threshold; a params-struct here would just move the same count into a second type this function's own single caller would still have to fill in by hand.
async fn read_one_change(
    deps: &SpecImportDeps,
    repo_id: RepoId,
    oid: &Oid,
    slug: &str,
    dir_path: &str,
    archived_at: Option<DateTime<Utc>>,
    source_sha: &str,
) -> Result<(ParsedChangeInput, Option<serde_json::Value>), ChangesReadError> {
    let proposal_path = format!("{dir_path}/proposal.md");
    let proposal = match read_blob_text(deps, repo_id, oid, &proposal_path).await? {
        Some(content) => Some(spec::parse_proposal(&content).map_err(|e| ChangesReadError::ParseFailed(format!("change {slug:?}, {proposal_path:?}: {e}")))?),
        None => None,
    };

    let tasks_path = format!("{dir_path}/tasks.md");
    let tasks = match read_blob_text(deps, repo_id, oid, &tasks_path).await? {
        Some(content) => spec::parse_tasks(&content).map_err(|e| ChangesReadError::ParseFailed(format!("change {slug:?}, {tasks_path:?}: {e}")))?,
        None => Vec::new(),
    };

    let scope_path = format!("{dir_path}/scope.yaml");
    let repository_ids = match read_blob_text(deps, repo_id, oid, &scope_path).await? {
        Some(content) => parse_scope_file(slug, &content)?,
        None => Vec::new(),
    };

    // D-01 (REQ-SDEL-001): the declared classification; an absent file is
    // `functional` (the historical default), a malformed one fails the import
    // like any other unreadable platform-owned artifact.
    let change_class_path = format!("{dir_path}/change.yaml");
    let mut correction: Option<serde_json::Value> = None;
    let change_class = match read_blob_text(deps, repo_id, oid, &change_class_path).await? {
        Some(content) => {
            let parsed = spec::parse_change_class_file(&content)
                .map_err(|e| ChangesReadError::ParseFailed(format!("change {slug:?}, {change_class_path:?}: {e}")))?;
            // REQ-SDEL-002/003: the correction -- the stable requirements it corrects and the five
            // artifacts it owes -- rides the same versioned file as the classification. The
            // projection stores it so a reader (and the change trace) gets it without a git walk;
            // validation still reads it from git.
            correction = parsed.correction.as_ref().map(|artifacts|{
                serde_json::json!({
                    "requirements": parsed.requirements.iter().map(|reference| serde_json::json!({
                        "id": reference.id,
                        "relation": reference.relation,
                    })).collect::<Vec<_>>(),
                    "observed": artifacts.observed,
                    "expected": artifacts.expected,
                    "reproduction": artifacts.reproduction,
                    "scope": artifacts.scope,
                    "verification": artifacts.verification,
                })
            });
            parsed.change_class
        }
        None => None,
    };

    let specs_dir_path = format!("{dir_path}/specs");
    let mut deltas = Vec::new();
    let capability_entries = deps
        .git_backend
        .list_tree(repo_id, oid.clone(), &specs_dir_path)
        .await
        .map_err(|e| ChangesReadError::Retry(format!("failed to list {specs_dir_path:?} for repo {repo_id}: {e}")))?;
    if let Some(capability_entries) = capability_entries {
        for capability in capability_entries {
            if !capability.is_dir {
                continue;
            }
            let delta_path = format!("{specs_dir_path}/{}/spec.md", capability.name);
            let Some(content) = read_blob_text(deps, repo_id, oid, &delta_path).await? else {
                continue; // a capability directory with no spec.md yet -- not an error, same precedent as the specs half
            };
            // Findings (a misplaced/missing/malformed id inside a delta)
            // are collected but not persisted here -- `spec_change_delta`
            // has no column for them yet; see `crates/spec::change`'s own
            // doc.
            let (mut file_deltas, _findings) =
                spec::parse_delta_file(&capability.name, &content).map_err(|e| ChangesReadError::ParseFailed(format!("change {slug:?}, delta {delta_path:?}: {e}")))?;
            deltas.append(&mut file_deltas);
        }
    }

    Ok((ParsedChangeInput {
        slug: slug.to_string(),
        title: proposal.as_ref().and_then(|p| p.title.clone()),
        proposal: proposal.map(|p| p.raw),
        created_from_sha: source_sha.to_string(),
        archived_at,
        repository_ids,
        change_class,
        deltas,
        tasks,
    }, correction))
}

/// Imports only the change authorized by a merged proposal; the branch catalog is read-only.
pub(crate) async fn import_line_proposal(
    state: &crate::state::AppState,
    repo_id: RepoId,
    target_ref: &str,
    slug: &str,
    merge_oid: &Oid,
) -> Result<Uuid, common::Error> {
    if !spec::is_valid_slug(slug) {
        return Err(common::Error::InvalidInput("invalid merged proposal slug".into()));
    }
    let deps = SpecImportDeps {
        git_backend: state.git_backend.clone(),
        system_repositories: state.system_repositories.clone(),
        metadata: state.metadata.clone(),
        model_catalog: state.model_catalog.clone(),
        store: state.spec.as_ref().clone(),
    };
    let (system_id, _) = spec_scope(&deps, repo_id).await.map_err(common::Error::Other)?;
    let system_id = system_id.ok_or_else(|| common::Error::Conflict("proposal repository is not a System SPEC repository".into()))?;
    let directory = format!("{CHANGES_DIR_PATH}/{slug}");
    let (change, correction) = read_one_change(
        &deps, repo_id, merge_oid, slug, &directory, None, merge_oid.as_str(),
    )
    .await
    .map_err(|error| match error {
        ChangesReadError::Retry(detail) => common::Error::Unavailable(detail),
        ChangesReadError::ParseFailed(detail) => common::Error::Conflict(detail),
    })?;
    if change.proposal.is_none() {
        return Err(common::Error::Conflict("merged proposal has no proposal.md".into()));
    }
    let members = deps.system_repositories.list_for_system(common::OrgId::new(system_id)).await?;
    if change.repository_ids.is_empty()
        || change.repository_ids.iter().any(|repo| !members.iter().any(|member| member.repo_id.as_uuid() == *repo))
    {
        return Err(common::Error::Conflict("merged proposal scope must name repositories of its System".into()));
    }
    let corrections = correction.into_iter().map(|value| (slug.to_owned(), value)).collect();
    deps.store.import_line_proposal(repo_id, system_id, target_ref, &change, &corrections).await?;
    Ok(system_id)
}

/// **D14**: `SpecScope::System` (with that System's id) when `repo_id` is
/// a `role = SPEC` member of some System in `system_repository` (9a-1);
/// `SpecScope::Repository` (no System) otherwise. The partial unique
/// index in `0064` guarantees at most one `SPEC` repo *per System* --
/// this reads the reverse direction (`list_for_repo`) and takes the
/// first `SPEC` membership found, since nothing in 9a's own scope
/// requires disambiguating a repo that were somehow the `SPEC` repo of
/// two Systems at once.
async fn spec_scope(deps: &SpecImportDeps, repo_id: RepoId) -> Result<(Option<Uuid>, SpecScope), String> {
    let memberships = deps.system_repositories.list_for_repo(repo_id).await.map_err(|e| format!("failed to look up system_repository for repo {repo_id}: {e}"))?;
    match memberships.into_iter().find(|m| m.role == SystemRepositoryRole::Spec) {
        Some(membership) => Ok((Some(membership.system_id.as_uuid()), SpecScope::System)),
        None => Ok((None, SpecScope::Repository)),
    }
}

async fn record_error(deps: &SpecImportDeps, repo_id: RepoId, system_id: Option<Uuid>, scope: SpecScope, source_sha: &str, message: &str) -> HandlerOutcome {
    match deps.store.record_import_error(repo_id, system_id, scope, source_sha, message).await {
        Ok(()) => {
            tracing::warn!(%repo_id, source_sha, parse_error = message, "openspec tree rejected; previous projection kept");
            HandlerOutcome::Handled
        }
        Err(e) => HandlerOutcome::Retry(format!("failed to record a spec import error for repo {repo_id}: {e}")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use common::OrgId;
    use metadata::{ModelCatalogRepository, OrganizationRepository, PostgresOrganizationRepository, PostgresSystemRepositoryRepository};
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    #[test]
    fn scope_file_accepts_only_repo_id_entries() {
        let repo_id = Uuid::new_v4();
        let valid = format!("repositories:\n  - repo_id: {repo_id}\n");
        match parse_scope_file("valid", &valid) {
            Ok(ids) => assert_eq!(ids, vec![repo_id]),
            Err(_) => panic!("repo_id scope entry must be accepted"),
        }

        let legacy_id = format!("repositories:\n  - id: {repo_id}\n");
        match parse_scope_file("legacy-id", &legacy_id) {
            Ok(_) => panic!("legacy id scope entry must be rejected"),
            Err(ChangesReadError::ParseFailed(message)) => {
                assert!(message.contains("scope.yaml is invalid"));
            }
            Err(ChangesReadError::Retry(_)) => panic!("scope syntax errors are not retryable"),
        }

        let legacy_role = format!("repositories:\n  - repo_id: {repo_id}\n    role: implementation\n");
        match parse_scope_file("legacy-role", &legacy_role) {
            Ok(_) => panic!("role must not be accepted in a scope entry"),
            Err(ChangesReadError::ParseFailed(message)) => {
                assert!(message.contains("scope.yaml is invalid"));
            }
            Err(ChangesReadError::Retry(_)) => panic!("scope syntax errors are not retryable"),
        }
    }

    #[test]
    fn checked_in_change_scope_files_match_the_platform_schema() {
        let changes_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../openspec/changes");
        for entry in std::fs::read_dir(&changes_dir).expect("checked-in changes directory must exist") {
            let entry = entry.expect("change directory entry must be readable");
            if !entry.file_type().expect("change entry type must be readable").is_dir() {
                continue;
            }
            let scope_path = entry.path().join("scope.yaml");
            if !scope_path.is_file() {
                continue;
            }
            let slug = entry.file_name().to_string_lossy().into_owned();
            let content = std::fs::read_to_string(&scope_path)
                .unwrap_or_else(|error| panic!("{} must be readable: {error}", scope_path.display()));
            assert!(
                parse_scope_file(&slug, &content).is_ok(),
                "{} must match the platform scope schema",
                scope_path.display()
            );
        }
    }

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A real bare repo (`GitBinaryBackend`) and a real Postgres pool --
    /// `architecture_import::tests::setup`'s own shape.
    async fn setup() -> (SpecImportDeps, RepoId, std::path::PathBuf, std::path::PathBuf, sqlx::PgPool) {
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
        let system_repositories: Arc<dyn SystemRepositoryRepository> = Arc::new(PostgresSystemRepositoryRepository::new(pool.clone()));
        let metadata: Arc<dyn MetadataRepository> = Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let model_catalog: Arc<dyn ModelCatalogRepository> = Arc::new(metadata::PostgresModelCatalogRepository::new(pool.clone()));
        let store = SpecStore::new(pool.clone());

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        let deps = SpecImportDeps { git_backend, system_repositories, metadata, model_catalog, store };
        (deps, repo_id, bare_path, w, pool)
    }

    /// Writes each `(path, content)` file (or removes it entirely when
    /// `content` is `None`), commits, and pushes `branch` to the bare
    /// repo -- returns the new commit sha. `architecture_import::tests::
    /// commit_and_push_files`'s own shape.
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

    fn event(repo_id: RepoId, r#ref: &str, old: &str, new: &str) -> Vec<u8> {
        serde_json::to_vec(&RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: r#ref.to_string(), old: old.to_string(), new: new.to_string() }).unwrap()
    }

    const RELEASE_SPEC: &str = "# Release Management\n\n## Purpose\nGovern how changes reach production.\n\n## Requirements\n\n### Requirement: Releases are tagged\n<!-- id: REQ-REL-001 -->\nEvery release MUST carry an immutable tag.\n\n#### Scenario: A release is cut\n- **WHEN** a release is cut\n- **THEN** a tag is created\n";
    const BILLING_SPEC: &str = "# Billing\n\n## Requirements\n\n### Requirement: Charges are idempotent\n<!-- id: REQ-BIL-001 -->\nA retried charge MUST NOT double-bill.\n";
    /// Claims the *same* requirement id as [`RELEASE_SPEC`] -- the real
    /// D5 ambiguity `check_unique_ids` exists to reject.
    const BILLING_SPEC_DUPLICATE_ID: &str = "# Billing\n\n## Requirements\n\n### Requirement: Charges are idempotent\n<!-- id: REQ-REL-001 -->\nA retried charge MUST NOT double-bill.\n";

    #[tokio::test]
    async fn pushing_a_real_openspec_tree_builds_a_projection_with_the_pushed_source_sha() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "add release spec").await;

        let outcome = import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let stored = deps.store.get_specs(repo_id).await.unwrap().expect("a spec_source row should exist");
        assert_eq!(stored.source_sha, sha);
        assert_eq!(stored.last_good_sha, Some(sha));
        assert!(stored.parse_error.is_none());
        assert_eq!(stored.scope, SpecScope::Repository, "no system_repository row -- must fall back to Repository scope");
        assert!(stored.system_id.is_none());
        assert_eq!(stored.capabilities.len(), 1);
        assert_eq!(stored.capabilities[0].id, "release");
        assert_eq!(stored.capabilities[0].requirements[0].id.as_str(), "REQ-REL-001");
    }

    /// lifecycle-test LCT-D2: the scenarios of a process sit beside its definition in `openspec/processes/`, and the importer must read
    /// the directory as the definitions only. The file goes through a real push, not a string handed to the parser.
    #[tokio::test]
    async fn a_scenarios_file_beside_the_definition_is_not_imported_as_a_definition() {
        const PROCESS: &str = include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");
        const SCENARIOS: &str = "scenarios:\n  - name: the agent says it succeeded\n    transition: task_plan_to_coding\n    commits: [c1]\n    evidence: []\n    expect: blocked\n";
        let (deps, repo_id, bare_path, work, pool) = setup().await;
        let process_doc = crate::tests::seed_agent_catalog_for_process(&deps.model_catalog, &pool, repo_id, PROCESS).await;
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(process_doc.as_str())), ("openspec/processes/ai-product-lifecycle.scenarios.yaml", Some(SCENARIOS))],
            "add product process with its scenarios",
        )
        .await;

        let outcome = import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let projected = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(projected.iter().map(|definition| definition.slug.as_str()).collect::<Vec<_>>(), ["ai-product-lifecycle"], "only the definition is projected");
    }

    #[tokio::test]
    async fn pushing_the_checked_in_product_process_projects_the_real_document() {
        const PROCESS: &str = include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");
        let (deps, repo_id, bare_path, work, pool) = setup().await;
        // The document pins an agent profile; the importer resolves it in the catalog of the repository's organization.
        let process_doc = crate::tests::seed_agent_catalog_for_process(&deps.model_catalog, &pool, repo_id, PROCESS).await;
        let process = process_doc.as_str();
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(process))],
            "add product process",
        )
        .await;

        let outcome = import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let projected = deps.store.get_process_definitions(repo_id).await.unwrap();
        let document = projected.first().expect("the actual Git document must be projected");
        assert_eq!(document.schema_version, 2, "the checked-in document is schema 2, with its agent binding");
        assert_eq!(document.source_sha, sha);
        assert_eq!(document.slug, "ai-product-lifecycle");
        assert_eq!(document.document["stages"].as_array().unwrap().len(), 9);
    }

    #[tokio::test]
    async fn git_import_resolves_versioned_agent_bindings_in_the_repository_catalog() {
        const PROCESS: &str = include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");
        let (deps, repo_id, bare_path, work, pool) = setup().await;
        let org_id = OrgId::generate();
        PostgresOrganizationRepository::new(pool.clone())
            .create_organization(
                org_id,
                None,
                "Product Process Test",
                common::OrgSlug::new(format!("product_process_{}", Uuid::new_v4().simple())).unwrap(),
            )
            .await
            .unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1")
            .bind(repo_id.as_uuid())
            .bind(org_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();

        // A profile names an image of the catalog (D17); the registry check belongs to the image routes' own tests.
        let suffix = Uuid::new_v4().simple().to_string();
        deps.model_catalog
            .create(org_id.as_uuid(), CatalogKind::Registry, &format!("discovery-reg-{suffix}"), &serde_json::json!({"display_name": "R", "url": "http://127.0.0.1:9", "discovery": {}, "enabled": true}), "test")
            .await
            .unwrap();
        deps.model_catalog
            .create(
                org_id.as_uuid(),
                CatalogKind::Image,
                &format!("discovery-image-{suffix}"),
                &serde_json::json!({"display_name": "I", "registry": format!("discovery-reg-{suffix}"), "reference": format!("127.0.0.1:9/agents/agent@sha256:{}", "ab".repeat(32)), "roles": ["explore"], "stack_tags": [], "tags": []}),
                "test",
            )
            .await
            .unwrap();
        let profile_body = serde_json::json!({
            "ready": true,
            "capabilities": [],
            "allowed_tools": [],
            "isolation": "standard",
            "image": format!("discovery-image-{suffix}"),
            "service_account": "agent",
            "cpu_limit": "1",
            "memory_limit": "1Gi",
            "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256
        });
        let profile = deps.model_catalog.create(org_id.as_uuid(), CatalogKind::Profile, "discovery-worker", &profile_body, "test").await.unwrap();
        deps.model_catalog.new_version(profile.id, 1, &profile_body, "test").await.unwrap();
        let skillset_body = serde_json::json!({"display_name": "Discovery brief", "notes": "Summarize evidence."});
        let brief = deps.model_catalog.create(org_id.as_uuid(), CatalogKind::Skillset, "discovery-brief", &skillset_body, "test").await.unwrap();
        deps.model_catalog.new_version(brief.id, 1, &skillset_body, "test").await.unwrap();
        deps.model_catalog.create(org_id.as_uuid(), CatalogKind::Skillset, "verify-discovery", &skillset_body, "test").await.unwrap();

        let mut legacy_definition: spec::ProductProcessDefinition = serde_yaml::from_str(PROCESS).unwrap();
        legacy_definition.schema_version = 1;
        legacy_definition.execution_mode = spec::ProductProcessExecutionMode::Observation;
        for stage in &mut legacy_definition.stages {
            stage.agent = None;
            stage.before_skills.clear();
            stage.after_skills.clear();
        }
        let legacy_document = serde_yaml::to_string(&legacy_definition).unwrap();
        let legacy_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(&legacy_document))],
            "publish legacy observation process",
        ).await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &legacy_sha)).await,
            HandlerOutcome::Handled
        ));
        let change = deps.store.ensure_operations_change(repo_id).await.unwrap();
        let (legacy, created) = deps.store.start_product_process_execution(
            repo_id, change.id, "ai-product-lifecycle", "legacy-before-v2", "test",
        ).await.unwrap();
        assert!(created);
        let dispatch_counts_sql = "SELECT (SELECT count(*) FROM agent_run WHERE repo_id = $1), (SELECT count(*) FROM managed_job_intent WHERE repo_id = $1), (SELECT count(*) FROM outbox WHERE repo_id = $1 AND topic = 'task-status-changed')";
        let dispatch_before: (i64, i64, i64) = sqlx::query_as(dispatch_counts_sql)
            .bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();

        let mut controller_definition = legacy_definition.clone();
        controller_definition.schema_version = 2;
        controller_definition.execution_mode = spec::ProductProcessExecutionMode::ControllerDriven;
        let entry_stage_id = controller_definition.entry_stage.clone();
        let entry = controller_definition.stages.iter_mut().find(|stage| stage.id == entry_stage_id).unwrap();
        entry.agent = Some(spec::ProductProcessAgentBinding {
            profile_id: "discovery-worker".into(),
            profile_version: Some(1),
            backend: spec::ProductProcessExecutionBackend::KubernetesJob,
            skillsets: vec![spec::ProductProcessSkillsetBinding { skillset: "discovery-brief".into(), version: 1 }],
        });
        entry.before_skills = vec![spec::ProductProcessSkillsetBinding { skillset: "discovery-brief".into(), version: 1 }];
        entry.after_skills = vec![spec::ProductProcessSkillsetBinding { skillset: "verify-discovery".into(), version: 1 }];
        let controller_document = serde_yaml::to_string(&controller_definition).unwrap();
        let mut current_profile_definition = controller_definition.clone();
        let entry_stage_id = current_profile_definition.entry_stage.clone();
        current_profile_definition.stages.iter_mut().find(|stage| stage.id == entry_stage_id).unwrap()
            .agent.as_mut().unwrap().profile_version = None;
        let current_profile_document = serde_yaml::to_string(&current_profile_definition).unwrap();
        let current_profile_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(&current_profile_document))],
            "publish process with a current profile reference",
        ).await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &legacy_sha, &current_profile_sha)).await,
            HandlerOutcome::Handled
        ));
        let current_projection = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(current_projection[0].document["stages"][0]["agent"]["profile_id"], "discovery-worker", "parse_error={:?}", deps.store.get_specs(repo_id).await.unwrap().unwrap().parse_error);
        assert!(current_projection[0].document["stages"][0]["agent"].get("profile_version").is_none(),
            "Git without profile_version must stay an unpinned current-profile reference");

        let valid_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(&controller_document))],
            "publish controller-driven process",
        )
        .await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &legacy_sha, &valid_sha)).await,
            HandlerOutcome::Handled
        ));
        let projected = deps.store.get_process_definitions(repo_id).await.unwrap();
        let document = &projected[0];
        assert_eq!(document.schema_version, 2);
        assert_eq!(document.source_sha, valid_sha);
        assert_eq!(document.document["execution_mode"], "controller_driven");
        assert_eq!(document.document["stages"][0]["role"], "reader");
        assert_eq!(document.document["stages"][0]["agent"]["profile_version"], 1);
        assert_eq!(document.document["stages"][0]["agent"]["skillsets"][0]["skillset"], "discovery-brief");
        assert_eq!(document.document["stages"][0]["agent"]["skillsets"][0]["version"], 1);
        assert_eq!(document.document["stages"][0]["before_skills"][0]["skillset"], "discovery-brief");
        assert_eq!(document.document["stages"][0]["after_skills"][0]["skillset"], "verify-discovery");
        let pinned = deps.store.list_product_process_executions(repo_id, change.id).await.unwrap();
        assert_eq!(pinned[0].id, legacy.id);
        assert_eq!(pinned[0].definition_sha, legacy_sha);
        assert_eq!(pinned[0].execution_mode, spec::ProductProcessExecutionMode::Observation);
        let dispatch_after: (i64, i64, i64) = sqlx::query_as(dispatch_counts_sql)
            .bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(dispatch_after, dispatch_before, "publishing schema v2 must not dispatch historical v1 executions");

        let unknown_profile = current_profile_document.replace("profile_id: discovery-worker", "profile_id: missing-worker");
        let unknown_profile_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(&unknown_profile))],
            "reject an unknown process profile",
        )
        .await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &valid_sha, &unknown_profile_sha)).await,
            HandlerOutcome::Handled
        ));
        let retained = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(retained[0].source_sha, valid_sha, "an invalid profile must preserve the last good projection");
        let source = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert!(source.parse_error.unwrap().contains("unknown profile"));

        let unknown_skill = controller_document.replace("skillset: discovery-brief", "skillset: missing-skillset");
        let unknown_skill_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(&unknown_skill))],
            "reject an unknown process skill set",
        )
        .await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &unknown_profile_sha, &unknown_skill_sha)).await,
            HandlerOutcome::Handled
        ));
        let retained = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(retained[0].source_sha, valid_sha, "an invalid skill set must preserve the last good projection");
        let source = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        let error = source.parse_error.unwrap();
        assert!(error.contains("missing-skillset") && error.contains("unknown"), "unexpected importer error: {error}");

        let another_org = common::OrgId::generate();
        PostgresOrganizationRepository::new(pool.clone()).create_organization(
            another_org, None, "Foreign Skillset Test",
            common::OrgSlug::new(format!("foreign_skillset_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        let foreign_body = serde_json::json!({"display_name":"Foreign brief","notes":"foreign"});
        let foreign_skillset = deps.model_catalog.create(another_org.as_uuid(), CatalogKind::Skillset, "foreign-brief", &foreign_body, "test").await.unwrap();
        deps.model_catalog.new_version(foreign_skillset.id, 1, &foreign_body, "test").await.unwrap();
        let foreign_skill = controller_document.replace("skillset: discovery-brief", "skillset: foreign-brief");
        let foreign_skill_sha = commit_and_push_files(
            &work, &bare_path, "main", &[("openspec/processes/ai-product-lifecycle.yaml", Some(&foreign_skill))],
            "reject a foreign organization skill set",
        ).await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &unknown_skill_sha, &foreign_skill_sha)).await,
            HandlerOutcome::Handled
        ));
        let retained = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(retained[0].source_sha, valid_sha, "a foreign skill set must preserve the last good projection");
        let source = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert!(source.parse_error.unwrap().contains("belongs to another organization"));

        let unknown_version = controller_document.replace("profile_version: 1", "profile_version: 99");
        let unknown_version_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(&unknown_version))],
            "reject an unpublished profile version",
        ).await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &foreign_skill_sha, &unknown_version_sha)).await,
            HandlerOutcome::Handled
        ));
        let retained = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(retained[0].source_sha, valid_sha, "an unpublished catalog version must preserve the last good projection");
        let source = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert!(source.parse_error.unwrap().contains("version 99"));

        let mut unknown_skill_version_definition: spec::ProductProcessDefinition = serde_yaml::from_str(&controller_document).unwrap();
        unknown_skill_version_definition.stages.iter_mut().find(|stage| stage.id == unknown_skill_version_definition.entry_stage).unwrap()
            .agent.as_mut().unwrap().skillsets[0].version = 99;
        let unknown_skill_version = serde_yaml::to_string(&unknown_skill_version_definition).unwrap();
        let unknown_skill_version_sha = commit_and_push_files(
            &work, &bare_path, "main", &[("openspec/processes/ai-product-lifecycle.yaml", Some(&unknown_skill_version))],
            "reject an unpublished main-phase skill set version",
        ).await;
        assert!(matches!(
            import(&deps, &event(repo_id, "refs/heads/main", &unknown_version_sha, &unknown_skill_version_sha)).await,
            HandlerOutcome::Handled
        ));
        let retained = deps.store.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(retained[0].source_sha, valid_sha, "an unpublished main-phase skill set version must preserve the last good projection");
        let source = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        let error = source.parse_error.unwrap();
        assert!(error.contains("skill set") && error.contains("version 99"), "{error}");
    }

    #[tokio::test]
    async fn invalid_real_process_variants_record_errors_and_keep_last_good_projection() {
        const PROCESS: &str = include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");
        let (deps, repo_id, bare_path, work, pool) = setup().await;
        let process_doc = crate::tests::seed_agent_catalog_for_process(&deps.model_catalog, &pool, repo_id, PROCESS).await;
        let process = process_doc.as_str();
        let good_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/processes/ai-product-lifecycle.yaml", Some(process))],
            "add product process",
        )
        .await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &good_sha)).await, HandlerOutcome::Handled));

        let variants = [
            process.replacen("role: reader", "role: unknown_role", 1),
            process.replacen("gate: specification_approved", "gate: unknown_gate", 1),
            process.replacen(
                "id: hypothesis_to_specification\n    from: hypothesis\n    to: specification\n    kind: forward\n    condition: always",
                "id: hypothesis_to_specification\n    from: hypothesis\n    to: problem\n    kind: forward\n    condition: always",
                1,
            ),
            process.replacen(
                "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
                "id: task_plan_to_coding\n    from: task_plan\n    to: acceptance\n    kind: forward\n    condition: always",
                1,
            ),
        ];
        let mut previous_sha = good_sha.clone();
        for (index, invalid) in variants.iter().enumerate() {
            let broken_sha = commit_and_push_files(
                &work,
                &bare_path,
                "main",
                &[("openspec/processes/ai-product-lifecycle.yaml", Some(invalid))],
                &format!("invalid product process {index}"),
            )
            .await;
            assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &previous_sha, &broken_sha)).await, HandlerOutcome::Handled));

            let stored = deps.store.get_process_definitions(repo_id).await.unwrap();
            assert_eq!(stored.len(), 1, "invalid import must keep the prior definition");
            assert_eq!(stored[0].source_sha, good_sha, "invalid import must not move the published projection");
            let source = deps.store.get_specs(repo_id).await.unwrap().unwrap();
            assert_eq!(source.source_sha, broken_sha);
            assert!(source.parse_error.is_some(), "invalid variant {index} must record its parse error");
            previous_sha = broken_sha;
        }
    }

    /// Collects what `tracing` events a test emits on its own thread, so a
    /// log assertion reads the real `import` output, not a copy of its format.
    #[derive(Clone, Default)]
    struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
        type Writer = LogBuffer;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn capture_logs() -> (LogBuffer, tracing::subscriber::DefaultGuard) {
        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt().with_writer(buffer.clone()).with_ansi(false).with_max_level(tracing::Level::INFO).finish();
        (buffer, tracing::subscriber::set_default(subscriber))
    }

    fn logged(buffer: &LogBuffer) -> String {
        String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap()
    }

    #[tokio::test]
    async fn a_rejected_openspec_tree_logs_its_parse_error() {
        const PROCESS: &str = include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");
        let (deps, repo_id, bare_path, work, pool) = setup().await;
        let process_doc = crate::tests::seed_agent_catalog_for_process(&deps.model_catalog, &pool, repo_id, PROCESS).await;
        let broken = process_doc.replacen("role: reader", "role: unknown_role", 1);
        let broken_sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/processes/ai-product-lifecycle.yaml", Some(&broken))], "invalid product process").await;

        let (buffer, _guard) = capture_logs();
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &broken_sha)).await, HandlerOutcome::Handled));

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap().parse_error.expect("the error is recorded");
        let log = logged(&buffer);
        assert!(log.contains("WARN"), "a rejected import logs at warn: {log}");
        assert!(log.contains(&repo_id.to_string()), "the log names the repo: {log}");
        assert!(log.contains(&broken_sha), "the log names the pushed sha: {log}");
        assert!(log.contains("unknown_role") || log.contains(stored.lines().next().unwrap()), "the log carries the parse error text: {log}");
    }

    #[tokio::test]
    async fn an_accepted_openspec_tree_logs_its_source_sha_and_counts() {
        const PROCESS: &str = include_str!("../../../openspec/processes/ai-product-lifecycle.yaml");
        let (deps, repo_id, bare_path, work, pool) = setup().await;
        let process_doc = crate::tests::seed_agent_catalog_for_process(&deps.model_catalog, &pool, repo_id, PROCESS).await;
        let good_sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/processes/ai-product-lifecycle.yaml", Some(&process_doc))], "add product process").await;

        let (buffer, _guard) = capture_logs();
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &good_sha)).await, HandlerOutcome::Handled));

        let log = logged(&buffer);
        assert!(log.contains("INFO"), "an accepted import logs at info: {log}");
        assert!(log.contains(&repo_id.to_string()) && log.contains(&good_sha), "the log names repo and sha: {log}");
        assert!(log.contains("processes=1"), "the log carries the process count: {log}");
    }

    #[tokio::test]
    async fn skipped_pushes_stay_silent() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("README.md", Some("no openspec here\n"))], "no openspec").await;

        let (buffer, _guard) = capture_logs();
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await, HandlerOutcome::Handled));
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/feature", &"0".repeat(40), &sha)).await, HandlerOutcome::Handled));
        assert_eq!(logged(&buffer), "", "no openspec tree and non-default branch log nothing");
    }

    #[tokio::test]
    async fn a_repository_with_no_openspec_specs_directory_produces_no_projection_and_no_error() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("README.md", Some("no specs here"))], "no openspec tree").await;

        let outcome = import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(deps.store.get_specs(repo_id).await.unwrap().is_none(), "absence of openspec/specs/ must not create any row at all");
    }

    #[tokio::test]
    async fn a_push_carrying_a_duplicate_requirement_id_across_two_capabilities_records_the_error_and_keeps_the_last_good_projection() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let good_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC)), ("openspec/specs/billing/spec.md", Some(BILLING_SPEC))],
            "two clean capabilities",
        )
        .await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &good_sha)).await, HandlerOutcome::Handled));

        let broken_sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/billing/spec.md", Some(BILLING_SPEC_DUPLICATE_ID))], "billing now claims REQ-REL-001 too").await;
        let outcome = import(&deps, &event(repo_id, "refs/heads/main", &good_sha, &broken_sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "a broken push must not be rejected, got {outcome:?}");

        let stored = deps.store.get_specs(repo_id).await.unwrap().expect("row must still exist");
        assert_eq!(stored.source_sha, broken_sha, "the attempted sha is always recorded, good or bad");
        assert_eq!(stored.last_good_sha, Some(good_sha), "the last *good* sha must not move on a failed import");
        assert!(stored.parse_error.is_some(), "the duplicate-id ambiguity must be recorded");
        assert!(stored.parse_error.as_ref().unwrap().contains("REQ-REL-001"), "{:?}", stored.parse_error);
        assert_eq!(stored.capabilities.len(), 2, "the previous good projection must survive a broken push untouched");
    }

    #[tokio::test]
    async fn a_spec_repository_bound_as_the_spec_role_of_a_system_is_projected_with_system_scope() {
        let pool = test_support::ephemeral_db_pool().await;
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let system_id = OrgId::generate();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id.as_uuid())
            .bind(format!("system-{system_id}"))
            .bind(system_id.as_uuid().simple().to_string())
            .execute(&pool)
            .await
            .unwrap();
        deps.system_repositories.add(system_id, repo_id, SystemRepositoryRole::Spec).await.unwrap();

        let sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "add release spec").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await, HandlerOutcome::Handled));

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.scope, SpecScope::System);
        assert_eq!(stored.system_id, Some(system_id.as_uuid()));
    }

    #[tokio::test]
    async fn re_pushing_the_same_commit_is_an_idempotent_no_op() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "add release spec").await;
        let payload = event(repo_id, "refs/heads/main", &"0".repeat(40), &sha);

        import(&deps, &payload).await;
        import(&deps, &payload).await;
        import(&deps, &payload).await;

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.capabilities.len(), 1, "processing the identical event three times must not triplicate rows");
    }

    #[tokio::test]
    async fn a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let main_sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "c1").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &main_sha)).await, HandlerOutcome::Handled));

        let feature_sha = commit_and_push_files(&work, &bare_path, "feature", &[("openspec/specs/billing/spec.md", Some(BILLING_SPEC))], "on a branch").await;
        let outcome = import(&deps, &event(repo_id, "refs/heads/feature", &"0".repeat(40), &feature_sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.source_sha, main_sha, "a push to a non-default branch must never move the projection's own source_sha");
        assert_eq!(stored.capabilities.len(), 1, "the default branch's own projection must be untouched by a non-default push");
    }

    /// User-reported (2026-09-10): "tasks in the spec were visible, then
    /// disappeared" after an agent adopted tasks and started implementing
    /// them. Reproduces the exact shape: a change's `tasks.md` is pushed
    /// and its tasks are visible, then a *second, unrelated* push lands on
    /// the SPEC repository's own default branch (the shape a real agent's
    /// implementation commit takes when this repository is its own whole
    /// System, per this platform's own convention) -- proving whether the
    /// wholesale `replace_changes` every push triggers (`import`'s own
    /// doc: every default-branch push re-reads *all* of
    /// `openspec/changes/` at the new tip, not just what the diff touched)
    /// silently drops an untouched change's tasks, or correctly re-parses
    /// and keeps them.
    #[tokio::test]
    async fn an_unrelated_push_to_the_spec_repos_default_branch_does_not_drop_an_untouched_changes_tasks() {
        let pool = test_support::ephemeral_db_pool().await;
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let system_id = OrgId::generate();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id.as_uuid())
            .bind(format!("system-{system_id}"))
            .bind(system_id.as_uuid().simple().to_string())
            .execute(&pool)
            .await
            .unwrap();
        deps.system_repositories.add(system_id, repo_id, SystemRepositoryRole::Spec).await.unwrap();

        let proposal = "# Reproduce the vanishing task\n\n## Why\nUser-reported repro.\n";
        let tasks = "## 1. Implementation\n\n- [ ] 1.1 Do the thing\n- [ ] 1.2 Test the thing\n";
        let first_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[("openspec/changes/repro-tasks-disappear/proposal.md", Some(proposal)), ("openspec/changes/repro-tasks-disappear/tasks.md", Some(tasks))],
            "open the change with its tasks",
        )
        .await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &first_sha)).await, HandlerOutcome::Handled));

        let before = deps.store.get_change(system_id.as_uuid(), "repro-tasks-disappear").await.unwrap().expect("the change must exist after its first push");
        assert_eq!(before.tasks.len(), 2, "both tasks.md lines must be visible right after the push that added them, got {:?}", before.tasks);

        // The unrelated second push -- nothing under openspec/changes/ in
        // its own diff, the shape a real agent's own implementation commit
        // takes when this repository is its own whole System (implementing
        // task 1.1 touches application code, not the change's own tasks.md).
        let second_sha = commit_and_push_files(&work, &bare_path, "main", &[("src/unrelated.rs", Some("// implementing task 1.1\n"))], "implement task 1.1").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &first_sha, &second_sha)).await, HandlerOutcome::Handled));

        let after = deps.store.get_change(system_id.as_uuid(), "repro-tasks-disappear").await.unwrap().expect("the change must still exist after an unrelated push");
        assert_eq!(after.tasks.len(), 2, "an unrelated push must not drop an untouched change's own tasks -- got {:?}", after.tasks);
        assert_eq!(after.tasks, before.tasks, "the tasks themselves must be unchanged by an unrelated push, not just non-empty");
    }

    /// REQ-SDEL-002/003, task 2.2: an implementation correction goes through the same real import
    /// every change does. It keeps the stable requirement ids it corrects and the five artifacts it
    /// owes; a repeated import of the same tree keeps them; archiving the change -- the directory
    /// moving under `archive/<date>-<slug>` and the import running again -- keeps them too, with the
    /// commit they were read from and the normative requirement text untouched.
    #[tokio::test]
    async fn a_real_implementation_correction_keeps_its_refs_and_evidence_through_reimport_and_archive() {
        const CHANGE_YAML: &str = "change_class: implementation_correction\nrequirements:\n  - id: REQ-REL-001\n    relation: corrects\ncorrection:\n  observed: \"тег перезаписывается при повторной выкатке\"\n  expected: \"тег остаётся неизменным\"\n  reproduction: \"выкатить дважды и сравнить тег\"\n  scope: \"crates/release\"\n  verification: \"red→green unit test\"\n";
        const PROPOSAL: &str = "# Тег не перезаписывается\n\n## Why\nПовторная выкатка меняет уже выставленный тег.\n";
        const TASKS: &str = "## 1. Implementation\n\n- [ ] 1.1 Держать тег неизменным (REQ-REL-001)\n";
        let pool = test_support::ephemeral_db_pool().await;
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let system_id = OrgId::generate();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id.as_uuid())
            .bind(format!("system-{system_id}"))
            .bind(system_id.as_uuid().simple().to_string())
            .execute(&pool)
            .await
            .unwrap();
        deps.system_repositories.add(system_id, repo_id, SystemRepositoryRole::Spec).await.unwrap();

        let active = "openspec/changes/keep-the-release-tag";
        let sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[
                ("openspec/specs/release/spec.md", Some(RELEASE_SPEC)),
                (&format!("{active}/change.yaml"), Some(CHANGE_YAML)),
                (&format!("{active}/proposal.md"), Some(PROPOSAL)),
                (&format!("{active}/tasks.md"), Some(TASKS)),
            ],
            "open an implementation correction",
        )
        .await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await, HandlerOutcome::Handled));

        let read = || async { deps.store.get_change(system_id.as_uuid(), "keep-the-release-tag").await.unwrap().expect("the correction must be projected") };
        let correction = |change: &spec::StoredChange| change.correction.clone().unwrap_or_else(|| panic!("{:?} carries no correction", change.slug));
        let first = read().await;
        let projected = correction(&first);
        assert_eq!(projected["requirements"], serde_json::json!([{"id": "REQ-REL-001", "relation": "corrects"}]), "the stable requirement the correction names must be projected");
        assert_eq!(projected["observed"], serde_json::json!("тег перезаписывается при повторной выкатке"));
        assert_eq!(projected["verification"], serde_json::json!("red→green unit test"));
        assert_eq!(first.change_class, "implementation_correction");
        assert_eq!(first.created_from_sha, sha);

        // Reimport: the very same tree reaches the importer again through a new default-branch
        // commit (an unrelated file), and the correction is neither duplicated nor dropped.
        let reimport_sha = commit_and_push_files(&work, &bare_path, "main", &[("src/unrelated.rs", Some("// unrelated\n"))], "unrelated push").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &sha, &reimport_sha)).await, HandlerOutcome::Handled));
        assert_eq!(correction(&read().await), projected, "a repeated import must keep the same correction, not a second copy");

        // Archive: the change directory moves under `archive/<date>-<slug>`, exactly the shape the
        // platform's own archival produces, and the import runs again on that commit.
        let archived = "openspec/changes/archive/2026-12-13-keep-the-release-tag";
        let archive_sha = commit_and_push_files(
            &work,
            &bare_path,
            "main",
            &[
                (&format!("{active}/change.yaml"), None),
                (&format!("{active}/proposal.md"), None),
                (&format!("{active}/tasks.md"), None),
                (&format!("{archived}/change.yaml"), Some(CHANGE_YAML)),
                (&format!("{archived}/proposal.md"), Some(PROPOSAL)),
                (&format!("{archived}/tasks.md"), Some(TASKS)),
            ],
            "archive the correction",
        )
        .await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &reimport_sha, &archive_sha)).await, HandlerOutcome::Handled));

        let archived_change = read().await;
        assert!(archived_change.archived_at.is_some(), "the archived directory must be projected as archived");
        assert_eq!(correction(&archived_change), projected, "archival is a lifecycle fact, not a content edit: refs and evidence survive it");
        assert_eq!(archived_change.created_from_sha, archive_sha, "the trace must name the commit the archived artifacts were actually read from");

        // REQ-SDEL-003: the normative requirement the correction points at is not rewritten by any
        // of this -- the correction amends no normative text, so the spec still says what it said.
        let specs = deps.store.get_specs(repo_id).await.unwrap().expect("the spec projection must exist");
        let release = specs.capabilities.iter().flat_map(|capability| capability.requirements.iter()).find(|requirement| matches!(&requirement.id, spec::RequirementId::Stable(key) if key == "REQ-REL-001")).expect("REQ-REL-001 must still be projected");
        assert!(release.text.contains("Every release MUST carry an immutable tag."), "the normative text must be unchanged, got {:?}", release.text);
    }

    #[tokio::test]
    async fn deleting_a_branch_is_a_no_op() {
        let (deps, repo_id, bare_path, work, _pool) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "c1").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await, HandlerOutcome::Handled));

        let outcome = import(&deps, &event(repo_id, "refs/heads/feature", &sha, &"0".repeat(40))).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.capabilities.len(), 1, "a branch deletion must never touch the default branch's own projection");
    }
}
