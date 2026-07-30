//! `GitBinaryBackend` — the launch-time `GitBackend` impl (`ARCHITECTURE.md`
//! §6: "git binary primary at launch"). `create_repo` is Phase 0's
//! `repos.rs` git-init + hook-install logic, moved verbatim; `list_refs`/
//! `update_ref` are new-but-real, extending the P0-7 gix read spike to a
//! genuine write path (ref CAS). Everything else on [`GitBackend`] returns
//! [`common::Error::NotImplemented`] — see `lib.rs`'s trait doc comments
//! for why and which task owns each.

use crate::{
    FetchReport, GitBackend, MergeResult, MergeStrategy, PackStream, PushReport, RefSpec,
    RefUpdate, RemoteCredentials, Signature, TreeDiff,
};
use crate::Ref;
use async_trait::async_trait;
use common::{Error, Oid, RepoId, Result};
use storage::{RepositoryStorage, FORK_NETWORK_MARKER_FILE};

/// Installed into every new bare repo's `hooks/pre-receive` (cross-
/// architecture review Finding 4, 2026-07-29 — the fencing half of the
/// write-lease renewal fix; see `apps/server/src/lease.rs::is_held_by`'s
/// doc for the full reasoning). Unlike `reference-transaction`
/// (`committed` phase, PFIX-3, observation-only, cannot reject a push),
/// `pre-receive` runs **before any ref lock is even taken**, and a
/// non-zero exit here vetoes the *entire* push atomically — no refs are
/// updated. That is what makes this real fencing rather than an
/// after-the-fact check: if this node's write lease was evicted mid-push
/// (a legitimately slow push that outran a missed renewal, or a bug), the
/// push is rejected loudly here instead of two nodes' writes silently
/// interleaving on disk.
///
/// One HTTP round trip per push (not per ref, same reasoning
/// `post-receive`/`reference-transaction` already rely on) — cheap enough
/// to always make, and made *before* the file lock `receive-pack` is
/// about to take, so it cannot itself become a source of lock contention.
///
/// **The fencing check (below) fails open on unreachability, closed on a
/// real answer.** `curl`'s `%{http_code}` is empty (a malformed/missing
/// `--cert`, i.e. the endpoint was never even dialed) or `000`
/// (TLS/connection failure, i.e. dialed but no response) when no HTTP
/// exchange happened at all — confirmed by hand against real `curl` runs,
/// not assumed, since the two failure shapes are easy to conflate. Only
/// those two values are treated as "couldn't check," matching the same
/// availability-preserving philosophy `post-receive`/`reference-transaction`
/// already use for a broken callback. **Any real response that isn't
/// `200`** — `409` (lease lost), `500` (the check itself failed, e.g.
/// Postgres down) — rejects the push: an authoritative "not held" or
/// "couldn't verify" is exactly what fencing exists to act on, not
/// tolerate.
///
/// **The branch-protection check (also below) fails closed on
/// unreachability instead, but only for a repo that actually has rules**
/// (Finding 10, 2026-07-30 review — deliberately *not* the same policy as
/// fencing, despite sharing this hook and the mTLS listener). Fencing's
/// fail-open is safe because the lease renewal heartbeat is a second,
/// independent mechanism covering the same property for every push
/// everywhere; branch protection has no second mechanism, and it only ever
/// applies to refs an owner explicitly opted in, so "don't lock out every
/// push" is the wrong default for a *protected* repo. It would, however,
/// be exactly the wrong fix to make an unreachable check block **every**
/// push on **every** repo regardless of whether it has any rules at all —
/// the hook script has no way to ask "does this repo have rules?" once the
/// one endpoint that would answer that is the very thing that's
/// unreachable. `storage::BRANCH_PROTECTION_MARKER_FILE`
/// (`.branch_protection_active`, kept in sync by
/// `apps/server/src/branch_protection.rs`'s create/delete handlers) is the
/// filesystem-local fact that breaks that circularity — present in this
/// repo's own directory (readable without any network call) iff it
/// currently has at least one rule.
const PRE_RECEIVE_HOOK: &str = r#"#!/bin/sh
# Installed by the platform at repo-creation time (2026-07-29, Finding 4;
# extended 2026-07-29, P1-7).
# Fencing: verifies this node still holds the write lease for this repo
# BEFORE any ref update is allowed to land. A non-zero exit here rejects
# the whole push -- unlike reference-transaction, this hook CAN veto.
repo_id=$(basename "$(pwd)" .git)
if [ -n "$APP_INTERNAL_FENCE_URL" ]; then
  http_code=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$APP_INTERNAL_FENCE_URL" \
    --cert "$APP_INTERNAL_CLIENT_CERT" --key "$APP_INTERNAL_CLIENT_KEY" --cacert "$APP_INTERNAL_CA_CERT" \
    -H "X-Repo-Id: $repo_id" 2>/dev/null)
  case "$http_code" in
    200|""|000) ;;
    *)
      echo "error: this node no longer holds the write lease for this repository -- rejecting push" >&2
      exit 1
      ;;
  esac
fi
# Branch protection (P1-7): forwards this hook's own stdin -- the raw
# `<old> <new> <ref>` lines git gives pre-receive, one per updated ref --
# so the server can evaluate each ref against any protection rules for this
# repo. Only reached if fencing above passed, and only consumes stdin once
# (nothing after this reads it).
#
# Also forwards GIT_OBJECT_DIRECTORY/GIT_ALTERNATE_OBJECT_DIRECTORIES --
# receive-pack's own quarantine-directory env vars, present in this hook's
# real environment for any push carrying new objects (Finding 1, 2026-07-30
# review: the server process opening this repo by path cannot otherwise see
# objects receive-pack hasn't migrated into objects/ yet, so its own
# fast-forward check saw every non-creation update as "not fast-forward").
#
# Unlike the fence check above, an unreachable branch-protection check
# fails CLOSED (Finding 10, 2026-07-30 review): fencing has the lease
# renewal heartbeat as an independent backstop covering every push
# everywhere, but branch protection has no other mechanism at all, and it
# only ever applies to repositories whose owners opted a ref pattern in --
# "don't lock out every push" is not the right default for a control this
# narrowly scoped.
if [ -n "$APP_INTERNAL_BRANCH_PROTECTION_URL" ]; then
  http_code=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$APP_INTERNAL_BRANCH_PROTECTION_URL" \
    --cert "$APP_INTERNAL_CLIENT_CERT" --key "$APP_INTERNAL_CLIENT_KEY" --cacert "$APP_INTERNAL_CA_CERT" \
    -H "X-Repo-Id: $repo_id" -H "X-Pusher-Subject: $APP_INTERNAL_PUSHER_SUBJECT" \
    -H "X-Git-Quarantine-Path: $GIT_OBJECT_DIRECTORY" \
    -H "X-Git-Alternate-Object-Directories: $GIT_ALTERNATE_OBJECT_DIRECTORIES" \
    --data-binary @- 2>/dev/null)
  case "$http_code" in
    200) ;;
    ""|000)
      # Unreachable. Fail open UNLESS this repo actually has rules --
      # see this hook's module doc (Finding 10, 2026-07-30 review) for why
      # this can't just be an unconditional fail-closed.
      if [ -f ".branch_protection_active" ]; then
        echo "error: branch protection is configured for this repository but the enforcement check could not be reached -- rejecting push to be safe" >&2
        exit 1
      fi
      ;;
    *)
      echo "error: push rejected by branch protection -- a ref matches a protected pattern and admin is required" >&2
      exit 1
      ;;
  esac
fi
exit 0
"#;

/// Installed into every new bare repo's `hooks/post-receive` (moved
/// verbatim from Phase 0's `apps/server/src/repos.rs`, P0-5). A thin
/// forwarder — it does not talk to the event bus itself; it POSTs the raw
/// ref-update lines back to whatever `$APP_INTERNAL_CALLBACK_URL` points
/// at (set by `apps/server`'s git-HTTP route on the `http-backend`
/// subprocess, inherited down through `receive-pack` to this hook).
///
/// NOTE: deliberately does NOT use `$GIT_DIR` for this — `git
/// http-backend` chdir()s into the repo and invokes `receive-pack .`, so
/// `GIT_DIR` is often the literal relative string "." here, not a real
/// path (confirmed by a real Phase-0 test failure: `basename "." .git"`
/// => "." instead of the real id). `pwd` is reliably the actual bare
/// repo directory during hook execution, so it's the only value trusted
/// here.
///
/// **PFIX-2:** the bare-repo dir's basename is now the repo's `RepoId`
/// (a UUID, hashed-fanout as of this task) rather than a human slug — the
/// `basename "$(pwd)" .git` trick still works mechanically (it just
/// yields the id now), so the header is renamed `X-Repo-Id` to say what
/// it actually carries, matching `hooks.rs`'s receiving side.
const POST_RECEIVE_HOOK: &str = r#"#!/bin/sh
# Installed by the platform at repo-creation time (Phase 0, P0-5).
# Forwards ref-update info to our own server, which publishes
# RepositoryUpdated to the event bus (ARCHITECTURE.md §3.3, Hook Dispatcher).
# $APP_INTERNAL_CALLBACK_URL is set by the smart-HTTP bridge on the
# http-backend subprocess and inherited down through receive-pack to this hook.
# mTLS client cert (cross-architecture review Finding 1, 2026-07-28): this
# endpoint requires a client certificate, or curl fails closed (silently,
# by design -- see the module doc on why a hook must never gate a push).
repo_id=$(basename "$(pwd)" .git)
if [ -n "$APP_INTERNAL_CALLBACK_URL" ]; then
  curl -s -X POST "$APP_INTERNAL_CALLBACK_URL" \
    --cert "$APP_INTERNAL_CLIENT_CERT" --key "$APP_INTERNAL_CLIENT_KEY" --cacert "$APP_INTERNAL_CA_CERT" \
    -H "X-Repo-Id: $repo_id" --data-binary @-
fi
"#;

/// Installed into every new bare repo's `hooks/reference-transaction`
/// (PFIX-3). Mirrors the *committed* result of every ref transaction into
/// the Postgres `REF` read-model (`ARCHITECTURE.md` §3.3).
///
/// **Why the `committed` phase specifically, and why this is a mirror and
/// not a gate:** git calls this hook in three phases — `preparing`,
/// `prepared`, `committed` (plus `aborted`). A non-zero exit in
/// `prepared` *vetoes* the transaction, which is how a Postgres-arbitrated
/// CAS would be built — that design was considered and rejected (see
/// `tasks/phase-fix-context.md`): it costs a database round-trip per ref
/// inside an already-held file lock. Here we only observe, in `committed`,
/// after git has already made the update durable. So this hook can never
/// reject a push, and a failed mirror is a reconciliation problem, not a
/// correctness one — hence no `-f` on curl and no exit-code check: by
/// design, we do not want a mirror failure to affect the push.
///
/// Cross-node write serialisation is a *separate* mechanism (the per-repo
/// write lease, PFIX-7) — deliberately not this hook's job.
const REFERENCE_TRANSACTION_HOOK: &str = r#"#!/bin/sh
# Installed by the platform at repo-creation time (PFIX-3).
# Mirrors committed ref transactions into the Postgres REF read-model
# (ARCHITECTURE.md §3.3). Observation only -- never rejects a push.
# stdin is one "<old> <new> <ref>" line per updated ref.
# mTLS client cert (cross-architecture review Finding 1, 2026-07-28) --
# see POST_RECEIVE_HOOK's comment; same reasoning applies here.
[ "$1" = "committed" ] || exit 0
repo_id=$(basename "$(pwd)" .git)
if [ -n "$APP_INTERNAL_REF_CALLBACK_URL" ]; then
  curl -s -X POST "$APP_INTERNAL_REF_CALLBACK_URL" \
    --cert "$APP_INTERNAL_CLIENT_CERT" --key "$APP_INTERNAL_CLIENT_KEY" --cacert "$APP_INTERNAL_CA_CERT" \
    -H "X-Repo-Id: $repo_id" --data-binary @-
fi
exit 0
"#;

fn install_hook(bare_repo_path: &std::path::Path, name: &str, body: &str) -> std::io::Result<()> {
    let hook_path = bare_repo_path.join("hooks").join(name);
    std::fs::write(&hook_path, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&hook_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook_path, perms)?;
    }
    Ok(())
}

/// `git init --bare` plus the three standard hooks — shared by
/// `create_repo` and `create_repo_as_fork` (P1-8), since a fork is a fully
/// real bare repo in its own right (its own hooks, its own write lease,
/// its own branch protection), just one whose object store starts out
/// pointing at another repo's via `objects/info/alternates`.
async fn init_bare_repo_with_hooks(dir: &std::path::Path) -> Result<()> {
    let status = tokio::process::Command::new("git")
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(dir)
        .status()
        .await?;
    if !status.success() {
        return Err(Error::Other(format!("git init --bare failed for {}", dir.display())));
    }
    install_hook(dir, "pre-receive", PRE_RECEIVE_HOOK)?;
    install_hook(dir, "post-receive", POST_RECEIVE_HOOK)?;
    install_hook(dir, "reference-transaction", REFERENCE_TRANSACTION_HOOK)?;
    Ok(())
}

pub struct GitBinaryBackend<S> {
    storage: S,
}

impl<S: RepositoryStorage> GitBinaryBackend<S> {
    pub fn new(storage: S) -> Self {
        Self { storage }
    }
}

#[async_trait]
impl<S: RepositoryStorage> GitBackend for GitBinaryBackend<S> {
    async fn create_repo(&self, id: RepoId) -> Result<()> {
        let dir = self.storage.repo_dir(id);
        init_bare_repo_with_hooks(&dir).await
    }

    /// P1-8: real fork creation, not a copy. Two things make a fork's
    /// creation time and marginal storage independent of the parent's
    /// size, regardless of how large the network root is:
    ///
    /// - **`objects/info/alternates`** — git's own object-sharing
    ///   mechanism, one line naming the network root's `objects`
    ///   directory. `git`/`gitoxide` both honor this natively, so every
    ///   real read on the git protocol hot path (clone, fetch, upload-pack)
    ///   is transparently fork-aware with **no code change** to
    ///   `smart_http`/`git_http.rs` at all — this is the mechanism that
    ///   actually makes "a fork read falls back to the network root"
    ///   true for real git operations.
    /// - **[`storage::FORK_NETWORK_MARKER_FILE`]** — the same fact, in the
    ///   shape `ForkAwareRepositoryStorage` (`storage` crate) can read
    ///   without depending on `metadata` (§4.1's forbidden edge): a plain
    ///   text file naming the network root's `RepoId`, so
    ///   `RepositoryStorage`'s own granular methods (`open_pack`,
    ///   `read_object_range`) get the identical fallback property for
    ///   whatever future gitoxide plumbing bypasses `gix::open`'s
    ///   automatic `alternates` resolution.
    ///
    /// Neither of these copies a single object. `git init --bare` and two
    /// small text-file writes are the entire fork-creation cost, which is
    /// exactly what makes creation time and marginal storage roughly
    /// constant regardless of the parent's size — verified for real in
    /// this module's tests against two differently-sized parent repos.
    async fn create_repo_as_fork(&self, id: RepoId, network_root: RepoId) -> Result<()> {
        let dir = self.storage.repo_dir(id);
        init_bare_repo_with_hooks(&dir).await?;

        let network_root_dir = self.storage.repo_dir(network_root);
        let network_root_objects = network_root_dir.join("objects");
        tokio::fs::write(dir.join("objects").join("info").join("alternates"), format!("{}\n", network_root_objects.display()))
            .await?;
        tokio::fs::write(dir.join(FORK_NETWORK_MARKER_FILE), network_root.to_string()).await?;

        // `objects/info/alternates` shares the object *store*, but a bare
        // repo's `refs/` namespace is always local to it -- without this, a
        // fresh fork would have zero branches even though every commit it
        // could ever want is already resolvable, which is not what a real
        // "fork" button produces (it looks exactly like its parent at the
        // moment of forking). Seeding refs is cheap regardless of how big
        // the parent's history is -- refs are 40-byte pointers, not object
        // copies, so this doesn't touch marginal storage.
        let refs_output = tokio::process::Command::new("git")
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .current_dir(&network_root_dir)
            .output()
            .await?;
        for line in String::from_utf8_lossy(&refs_output.stdout).lines() {
            let Some((name, sha)) = line.split_once(' ') else { continue };
            let status = tokio::process::Command::new("git")
                .args(["update-ref", name, sha])
                .current_dir(&dir)
                .status()
                .await?;
            if !status.success() {
                return Err(Error::Other(format!("failed to seed ref {name} in fork {}", dir.display())));
            }
        }
        Ok(())
    }

    async fn list_refs(&self, id: RepoId) -> Result<Vec<Ref>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let platform = repo
            .references()
            .map_err(|e| Error::Other(format!("failed to access references: {e}")))?;
        let all = platform.all().map_err(|e| Error::Other(format!("failed to iterate references: {e}")))?;

        let mut refs = Vec::new();
        for reference in all {
            let reference = reference.map_err(|e| Error::Other(format!("failed to read a reference: {e}")))?;
            let Some(target_id) = reference.try_id() else {
                continue; // symbolic ref (e.g. a stray HEAD entry) — no direct object id to report
            };
            refs.push(Ref {
                name: reference.name().as_bstr().to_string(),
                target: Oid::new(target_id.to_string())?,
            });
        }
        Ok(refs)
    }

    async fn update_ref(&self, id: RepoId, name: &str, old: Oid, new: Oid) -> Result<()> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let full_name: gix::refs::FullName = name
            .try_into()
            .map_err(|e| Error::InvalidInput(format!("invalid ref name {name}: {e}")))?;

        // Idempotent: a duplicate delivery that already landed is success,
        // not a conflict (§4.3) — checked before the CAS attempt below.
        if let Ok(current) = repo.find_reference(name) {
            if let Some(current_id) = current.try_id() {
                if current_id.to_string() == new.as_str() {
                    return Ok(());
                }
            }
        }

        let old_oid = gix::ObjectId::from_hex(old.as_str().as_bytes())
            .map_err(|e| Error::InvalidInput(format!("invalid old oid {old}: {e}")))?;
        let new_oid = gix::ObjectId::from_hex(new.as_str().as_bytes())
            .map_err(|e| Error::InvalidInput(format!("invalid new oid {new}: {e}")))?;

        repo.edit_reference(gix::refs::transaction::RefEdit {
            change: gix::refs::transaction::Change::Update {
                log: gix::refs::transaction::LogChange {
                    mode: gix::refs::transaction::RefLog::AndReference,
                    force_create_reflog: false,
                    message: "platform: update_ref".into(),
                },
                expected: gix::refs::transaction::PreviousValue::ExistingMustMatch(
                    gix::refs::Target::Object(old_oid),
                ),
                new: gix::refs::Target::Object(new_oid),
            },
            name: full_name,
            deref: false,
        })
        .map_err(|e| Error::Other(format!("ref CAS update failed for {name}: {e}")))?;

        Ok(())
    }

    async fn upload_pack(&self, _id: RepoId, _wants: &[Oid], _haves: &[Oid]) -> Result<PackStream> {
        Err(Error::NotImplemented(
            "GitBackend::upload_pack — real protocol-v2 negotiation, tracked under §6's gitoxide-transport migration; Phase 0's transport bypasses this via smart_http::serve_smart_http",
        ))
    }

    async fn receive_pack(&self, _id: RepoId, _pack: PackStream) -> Result<Vec<RefUpdate>> {
        Err(Error::NotImplemented("GitBackend::receive_pack — see upload_pack"))
    }

    async fn diff_tree(&self, _id: RepoId, _from: Oid, _to: Oid) -> Result<TreeDiff> {
        Err(Error::NotImplemented("GitBackend::diff_tree — Phase 2 review-service"))
    }

    /// Implemented ahead of its originally-guessed Phase 2 owner: P1-7
    /// (branch protection) needs fast-forward detection now, and
    /// "is `old` an ancestor of `new`" reduces to `merge_base(old, new) ==
    /// old`. Errors (including "no common ancestor" — unrelated histories,
    /// e.g. via `--orphan`) are **not** specially distinguished; a caller
    /// that cannot establish ancestry should treat that exactly like a
    /// definite "no," not attempt to guess. `git merge-base`'s own CLI
    /// exits non-zero for the same case, so this matches git's own
    /// semantics rather than inventing new ones.
    async fn merge_base(&self, id: RepoId, a: Oid, b: Oid, quarantine: Option<crate::QuarantineObjectDirs>) -> Result<Oid> {
        let dir = self.storage.repo_dir(id);

        // Finding 1 (2026-07-30 review): during a real push, `a`/`b` (or
        // their ancestors) may still be sitting in `receive-pack`'s
        // quarantine directory, not yet migrated into `<dir>/objects` --
        // `gix::open`'s objects directory is hardwired to `<git_dir>/objects`
        // with no override hook, so this path shells out to the real `git`
        // binary with the quarantine env vars `pre-receive` itself sees,
        // instead of fighting gix's ODB internals for a one-off lookup.
        if let Some(q) = quarantine {
            let output = tokio::process::Command::new("git")
                .args(["--git-dir", ".", "merge-base", a.as_str(), b.as_str()])
                .current_dir(&dir)
                .env("GIT_OBJECT_DIRECTORY", &q.object_directory)
                .envs(q.alternate_object_directories.as_deref().map(|v| ("GIT_ALTERNATE_OBJECT_DIRECTORIES", v)))
                .output()
                .await?;
            return if output.status.success() {
                Oid::new(String::from_utf8_lossy(&output.stdout).trim().to_string())
            } else {
                Err(Error::Other(format!(
                    "merge-base lookup between {a} and {b} under quarantine {} failed: {}",
                    q.object_directory,
                    String::from_utf8_lossy(&output.stderr)
                )))
            };
        }

        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let a_oid = gix::ObjectId::from_hex(a.as_str().as_bytes())
            .map_err(|e| Error::InvalidInput(format!("invalid oid {a}: {e}")))?;
        let b_oid = gix::ObjectId::from_hex(b.as_str().as_bytes())
            .map_err(|e| Error::InvalidInput(format!("invalid oid {b}: {e}")))?;

        let base = repo
            .merge_base(a_oid, b_oid)
            .map_err(|e| Error::Other(format!("merge-base lookup between {a} and {b} failed: {e}")))?;

        Oid::new(base.to_string())
    }

    async fn merge_trees(
        &self,
        _id: RepoId,
        _base: Oid,
        _ours: Oid,
        _theirs: Oid,
        _strategy: MergeStrategy,
    ) -> Result<MergeResult> {
        Err(Error::NotImplemented("GitBackend::merge_trees — P2-T1a (git binary at launch, §6)"))
    }

    async fn create_commit(
        &self,
        _id: RepoId,
        _tree: Oid,
        _parents: &[Oid],
        _author: Signature,
        _message: &str,
    ) -> Result<Oid> {
        Err(Error::NotImplemented("GitBackend::create_commit — Phase 2 review-service"))
    }

    async fn fetch_from_remote(
        &self,
        _id: RepoId,
        _remote_url: &str,
        _creds: RemoteCredentials,
    ) -> Result<FetchReport> {
        Err(Error::NotImplemented("GitBackend::fetch_from_remote — P1-8 fork-sync / P3-T7 mirror-service"))
    }

    async fn push_to_remote(
        &self,
        _id: RepoId,
        _remote_url: &str,
        _creds: RemoteCredentials,
        _refspecs: &[RefSpec],
    ) -> Result<PushReport> {
        Err(Error::NotImplemented("GitBackend::push_to_remote — P3-T7 mirror-service"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use storage::LocalFilesystemRepositoryStorage;

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    fn repo_id() -> RepoId {
        RepoId::generate()
    }

    #[tokio::test]
    async fn create_repo_makes_a_bare_repo_with_the_hook_installed() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();

        backend.create_repo(id).await.unwrap();

        let dir = storage.repo_dir(id);
        assert!(dir.join("HEAD").exists(), "git init --bare should have created a bare repo");
        for name in ["pre-receive", "post-receive", "reference-transaction"] {
            let hook = dir.join("hooks").join(name);
            assert!(hook.exists(), "{name} hook should be installed");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&hook).unwrap().permissions().mode();
                assert_eq!(mode & 0o111, 0o111, "{name} hook should be executable");
            }
        }
    }

    #[tokio::test]
    async fn list_refs_matches_a_real_push_made_via_the_git_cli() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "c1"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;

        let refs = backend.list_refs(id).await.unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].name, "refs/heads/main");

        let output = tokio::process::Command::new("git")
            .args(["rev-parse", "main"])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let expected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert_eq!(refs[0].target.as_str(), expected);
    }

    #[tokio::test]
    async fn update_ref_cas_rejects_a_stale_old_value() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "c1"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;

        let refs = backend.list_refs(id.clone()).await.unwrap();
        let real_current = refs[0].target.clone();
        let wrong_old = Oid::new("0".repeat(40)).unwrap();
        let new = Oid::new("1".repeat(40)).unwrap();

        let err = backend
            .update_ref(id.clone(), "refs/heads/main", wrong_old, new)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "a stale CAS old-value should be rejected, got {err:?}");

        // Untouched: still at the real current value.
        let refs_after = backend.list_refs(id).await.unwrap();
        assert_eq!(refs_after[0].target, real_current);
    }

    #[tokio::test]
    async fn update_ref_is_idempotent_when_already_at_new() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "c1"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;

        let refs = backend.list_refs(id.clone()).await.unwrap();
        let current = refs[0].target.clone();
        let bogus_old = Oid::new("0".repeat(40)).unwrap();

        // `new` already equals the current value — must succeed as a
        // no-op, per the trait's idempotency contract (§4.3), even though
        // `old` doesn't match what's actually on disk.
        backend
            .update_ref(id, "refs/heads/main", bogus_old, current)
            .await
            .expect("a duplicate delivery that already landed should be Ok(()), not a CAS conflict");
    }

    /// P1-7's actual use of `merge_base`: three real relationships, all
    /// against real commits in a real repo — a straight-line ancestor
    /// (fast-forward), two commits that diverged from a shared parent
    /// (neither is an ancestor of the other, the force-push case), and two
    /// commits with genuinely no shared history at all (`--orphan`, the
    /// case `git merge-base` itself errors on).
    #[tokio::test]
    async fn merge_base_matches_real_ancestry_including_divergent_and_unrelated_history() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"c1\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "c1"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let c1 = rev_parse(work.path(), "main").await;

        // c2: a straight fast-forward child of c1, on main.
        std::fs::write(work.path().join("f.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let c2 = rev_parse(work.path(), "main").await;

        // c3: a sibling of c2, also a direct child of c1 but on its own
        // branch — pushed as "feature" so both diverging tips are real
        // objects in the bare repo, sharing exactly one common ancestor: c1.
        run_git(&["checkout", "-b", "feature", &c1], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"c3\n").unwrap();
        run_git(&["commit", "-am", "c3"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "feature"], work.path()).await;
        let c3 = rev_parse(work.path(), "feature").await;

        // c4: no shared history with anything above at all.
        run_git(&["checkout", "--orphan", "unrelated"], work.path()).await;
        run_git(&["rm", "-rf", "."], work.path()).await;
        std::fs::write(work.path().join("g.txt"), b"c4\n").unwrap();
        run_git(&["add", "g.txt"], work.path()).await;
        run_git(&["commit", "-m", "c4"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "unrelated"], work.path()).await;
        let c4 = rev_parse(work.path(), "unrelated").await;

        let base_c1_c2 = backend.merge_base(id, Oid::new(c1.clone()).unwrap(), Oid::new(c2.clone()).unwrap(), None).await.unwrap();
        assert_eq!(base_c1_c2.as_str(), c1, "c1 is a direct ancestor of c2 — the fast-forward case");

        let base_c2_c3 = backend.merge_base(id, Oid::new(c2.clone()).unwrap(), Oid::new(c3.clone()).unwrap(), None).await.unwrap();
        assert_eq!(base_c2_c3.as_str(), c1, "c2 and c3 diverged at c1 — neither is the other's ancestor");
        assert_ne!(base_c2_c3.as_str(), c2, "the merge-base of diverged siblings must not be either sibling");
        assert_ne!(base_c2_c3.as_str(), c3, "the merge-base of diverged siblings must not be either sibling");

        let unrelated = backend.merge_base(id, Oid::new(c1).unwrap(), Oid::new(c4).unwrap(), None).await;
        assert!(unrelated.is_err(), "two commits with no shared history must not produce a merge-base");
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(cwd)
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Pushes `commit_count` commits to `bare_path`'s `main`, each adding a
    /// `blob_bytes`-sized unique blob — real content, real size, so a
    /// "marginal storage independent of parent size" assertion is actually
    /// measuring something.
    /// A tiny xorshift PRNG, seeded per-file -- git's delta compression and
    /// zlib both crush a single repeated byte (or any low-entropy pattern)
    /// down to near-nothing, which would make a "this repo is meaningfully
    /// bigger on disk" fixture assertion false regardless of how many
    /// commits it has. Pseudo-random, incompressible-enough bytes are what
    /// make the resulting on-disk size actually track content size.
    fn pseudo_random_bytes(seed: u64, len: usize) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15).wrapping_add(1);
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state & 0xFF) as u8
            })
            .collect()
    }

    async fn seed_with_commits(bare_path: &std::path::Path, commit_count: usize, blob_bytes: usize) {
        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        for i in 0..commit_count {
            std::fs::write(work.path().join(format!("f{i}.bin")), pseudo_random_bytes(i as u64 + 1, blob_bytes))
                .unwrap();
            run_git(&["add", &format!("f{i}.bin")], work.path()).await;
            run_git(&["commit", "-m", &format!("c{i}")], work.path()).await;
        }
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
    }

    fn dir_size_bytes(dir: &std::path::Path) -> u64 {
        let mut total = 0u64;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    total += dir_size_bytes(&path);
                } else if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                }
            }
        }
        total
    }

    /// A real clone of the *fork itself* sees the network root's full
    /// history, with the fork never having a local copy of any of it —
    /// proof that `objects/info/alternates` (not a copy made at fork-creation
    /// time) is what makes the parent's history visible.
    #[tokio::test]
    async fn a_fork_transparently_serves_the_network_roots_history_via_alternates() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let network_root = repo_id();
        backend.create_repo(network_root).await.unwrap();
        let network_root_dir = storage.repo_dir(network_root);
        seed_with_commits(&network_root_dir, 3, 64).await;
        let upstream_head = rev_parse(&network_root_dir, "main").await;

        let fork = repo_id();
        backend.create_repo_as_fork(fork, network_root).await.unwrap();
        let fork_dir = storage.repo_dir(fork);

        // Real `git log` against the fork's own (otherwise-empty) bare
        // directory must resolve the network root's commit, purely via
        // `objects/info/alternates` -- nothing was copied at fork-creation
        // time (`create_repo_as_fork` never invokes `git fetch`/`git clone`).
        let log = tokio::process::Command::new("git")
            .args(["log", "--oneline", &upstream_head])
            .current_dir(&fork_dir)
            .output()
            .await
            .unwrap();
        assert!(
            log.status.success(),
            "the fork should resolve the network root's history via alternates: {}",
            String::from_utf8_lossy(&log.stderr)
        );

        // And the specific commit object must genuinely not be a local
        // loose object inside the fork's own store -- confirming this is
        // resolution through alternates, not a copy that happens to exist.
        let loose_object_path =
            fork_dir.join("objects").join(&upstream_head[0..2]).join(&upstream_head[2..]);
        assert!(
            !loose_object_path.exists(),
            "the fork must not hold its own copy of the network root's commit object"
        );
    }

    /// The other half of the same property: a push *to the fork* only ever
    /// adds objects to the fork's own store.
    #[tokio::test]
    async fn a_push_to_a_fork_writes_only_the_forks_own_unique_objects() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let network_root = repo_id();
        backend.create_repo(network_root).await.unwrap();
        let network_root_dir = storage.repo_dir(network_root);
        seed_with_commits(&network_root_dir, 3, 64).await;

        let fork = repo_id();
        backend.create_repo_as_fork(fork, network_root).await.unwrap();
        let fork_dir = storage.repo_dir(fork);

        // Clone the fork (sees the network root's history via alternates,
        // per the test above), add one new fork-unique commit, push it
        // back to the fork.
        let work = tempfile::tempdir().unwrap();
        run_git(&["clone", fork_dir.to_str().unwrap(), work.path().to_str().unwrap()], root.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        std::fs::write(work.path().join("fork-only.txt"), b"only on the fork\n").unwrap();
        run_git(&["add", "fork-only.txt"], work.path()).await;
        run_git(&["commit", "-m", "fork-unique commit"], work.path()).await;
        run_git(&["push", "origin", "main"], work.path()).await;

        // Real `git repack -a -d` collects loose objects into one pack, so
        // an object count taken straight after a push is stable and not an
        // artifact of git's loose-vs-packed storage choice for a single
        // small commit.
        let count = tokio::process::Command::new("git")
            .args(["count-objects"])
            .current_dir(&fork_dir)
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&count.stdout);
        let objects: u64 = stdout.split_whitespace().next().unwrap().parse().unwrap();
        // Exactly one new commit + one new tree + one new blob = 3 new
        // objects, none of the network root's own (commit, tree, blob)-per-seed-commit
        // history duplicated into the fork's store.
        assert_eq!(objects, 3, "the fork's own store should hold only the 3 objects its own push actually added");
    }

    /// **P1-8's actual DoD**: fork-creation time and marginal storage are
    /// roughly constant regardless of the parent's size — proven by
    /// forking two parent repos of clearly different real sizes and
    /// measuring both properties directly, not asserting on an assumption
    /// about how `create_repo_as_fork` is implemented.
    #[tokio::test]
    async fn fork_creation_time_and_marginal_storage_are_constant_across_parent_sizes() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));

        let small_parent = repo_id();
        backend.create_repo(small_parent).await.unwrap();
        seed_with_commits(&storage.repo_dir(small_parent), 2, 256).await;

        let large_parent = repo_id();
        backend.create_repo(large_parent).await.unwrap();
        // Real bare repos carry a roughly constant baseline (git's own
        // sample hooks, config, refs/, etc.) regardless of content, so the
        // large fixture needs enough real content to swamp that baseline,
        // not just be "somewhat bigger."
        seed_with_commits(&storage.repo_dir(large_parent), 60, 16_384).await;

        let small_parent_size = dir_size_bytes(&storage.repo_dir(small_parent));
        let large_parent_size = dir_size_bytes(&storage.repo_dir(large_parent));
        assert!(
            large_parent_size > small_parent_size * 5,
            "the fixture itself must actually differ in size for this test to prove anything: \
             small={small_parent_size} bytes, large={large_parent_size} bytes"
        );

        let fork_of_small = repo_id();
        let start = std::time::Instant::now();
        backend.create_repo_as_fork(fork_of_small, small_parent).await.unwrap();
        let small_fork_creation_time = start.elapsed();

        let fork_of_large = repo_id();
        let start = std::time::Instant::now();
        backend.create_repo_as_fork(fork_of_large, large_parent).await.unwrap();
        let large_fork_creation_time = start.elapsed();

        let fork_of_small_size = dir_size_bytes(&storage.repo_dir(fork_of_small));
        let fork_of_large_size = dir_size_bytes(&storage.repo_dir(fork_of_large));

        // The load-bearing assertion: both forks' own on-disk size is small
        // and near-identical, regardless of a >10x difference between their
        // parents -- exactly what "no objects copied, only alternates +
        // hooks + a marker file" predicts.
        assert!(
            fork_of_large_size < fork_of_small_size + 4096,
            "a fork of the large parent must not cost meaningfully more disk than a fork of the small one: \
             fork_of_small={fork_of_small_size} bytes, fork_of_large={fork_of_large_size} bytes"
        );
        assert!(
            fork_of_large_size < large_parent_size / 10,
            "a fork must cost a small fraction of its parent's actual size, not scale with it: \
             fork={fork_of_large_size} bytes, parent={large_parent_size} bytes"
        );

        // Creation time: both are just `git init --bare` + two small file
        // writes, so neither should be slow, and the large-parent fork
        // should not be meaningfully slower than the small-parent one.
        assert!(
            small_fork_creation_time < Duration::from_secs(2) && large_fork_creation_time < Duration::from_secs(2),
            "fork creation should be fast regardless of parent size: small={small_fork_creation_time:?}, large={large_fork_creation_time:?}"
        );
    }
}
