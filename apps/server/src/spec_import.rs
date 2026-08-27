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

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use common::{Oid, RepoId};
use git::GitBackend;
use metadata::{SystemRepositoryRepository, SystemRepositoryRole};
use rdkafka::consumer::{Consumer, StreamConsumer};
use spec::{Capability, SpecScope, SpecStore};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const SPEC_IMPORT_DLQ_TOPIC: &str = "spec-import.dlq";
/// `openspec/specs/<capability>/spec.md` — 9a-2's own confirmed real
/// shape (`@fission-ai/openspec@1.11.0`), not this module's own guess.
const SPECS_DIR_PATH: &str = "openspec/specs";

#[derive(Clone)]
pub struct SpecImportDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub system_repositories: Arc<dyn SystemRepositoryRepository>,
    pub store: SpecStore,
}

pub fn spawn_consumer(brokers: &str, deps: SpecImportDeps) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_group_id(brokers, "spec-importer", deps)
}

/// Split out from [`spawn_consumer`] so a test can run several
/// independent consumer instances against the same broker without them
/// stealing each other's messages — `architecture_import::spawn_consumer_with_group_id`'s
/// own reasoning, applied here.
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

    let entries = match deps.git_backend.list_tree(repo_id, new_oid.clone(), SPECS_DIR_PATH).await {
        Ok(entries) => entries,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list {SPECS_DIR_PATH} for repo {repo_id}: {e}")),
    };
    // This module's own documented boundary: no `openspec/specs/`
    // directory at all is the ordinary "this repo doesn't carry specs"
    // case, not a failure -- no row, no error, nothing written. This is
    // deliberately unlike `architecture_import`'s handling of a removed
    // `architecture.yaml` (which clears a *prior* projection): a repo
    // that has never declared one has nothing to clear.
    let Some(entries) = entries else {
        return HandlerOutcome::Handled;
    };

    let (system_id, scope) = match spec_scope(deps, repo_id).await {
        Ok(v) => v,
        Err(e) => return HandlerOutcome::Retry(e),
    };

    let mut capabilities: Vec<Capability> = Vec::with_capacity(entries.len());
    for entry in &entries {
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

    match deps.store.replace_specs(repo_id, system_id, scope, &event.new, &capabilities).await {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to store the spec projection for repo {repo_id}: {e}")),
    }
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
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to record a spec import error for repo {repo_id}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::OrgId;
    use metadata::PostgresSystemRepositoryRepository;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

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
    async fn setup() -> (SpecImportDeps, RepoId, std::path::PathBuf, std::path::PathBuf) {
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
        let store = SpecStore::new(pool);

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        let deps = SpecImportDeps { git_backend, system_repositories, store };
        (deps, repo_id, bare_path, w)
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
        let (deps, repo_id, bare_path, work) = setup().await;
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

    #[tokio::test]
    async fn a_repository_with_no_openspec_specs_directory_produces_no_projection_and_no_error() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("README.md", Some("no specs here"))], "no openspec tree").await;

        let outcome = import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(deps.store.get_specs(repo_id).await.unwrap().is_none(), "absence of openspec/specs/ must not create any row at all");
    }

    #[tokio::test]
    async fn a_push_carrying_a_duplicate_requirement_id_across_two_capabilities_records_the_error_and_keeps_the_last_good_projection() {
        let (deps, repo_id, bare_path, work) = setup().await;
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
        let (deps, repo_id, bare_path, work) = setup().await;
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
        let (deps, repo_id, bare_path, work) = setup().await;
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
        let (deps, repo_id, bare_path, work) = setup().await;
        let main_sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "c1").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &main_sha)).await, HandlerOutcome::Handled));

        let feature_sha = commit_and_push_files(&work, &bare_path, "feature", &[("openspec/specs/billing/spec.md", Some(BILLING_SPEC))], "on a branch").await;
        let outcome = import(&deps, &event(repo_id, "refs/heads/feature", &"0".repeat(40), &feature_sha)).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.source_sha, main_sha, "a push to a non-default branch must never move the projection's own source_sha");
        assert_eq!(stored.capabilities.len(), 1, "the default branch's own projection must be untouched by a non-default push");
    }

    #[tokio::test]
    async fn deleting_a_branch_is_a_no_op() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push_files(&work, &bare_path, "main", &[("openspec/specs/release/spec.md", Some(RELEASE_SPEC))], "c1").await;
        assert!(matches!(import(&deps, &event(repo_id, "refs/heads/main", &"0".repeat(40), &sha)).await, HandlerOutcome::Handled));

        let outcome = import(&deps, &event(repo_id, "refs/heads/feature", &sha, &"0".repeat(40))).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let stored = deps.store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.capabilities.len(), 1, "a branch deletion must never touch the default branch's own projection");
    }
}
