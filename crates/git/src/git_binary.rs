Warning: truncated output (original token count: 76572)
Total output lines: 5691

//! `GitBinaryBackend` — the launch-time `GitBackend` impl (`ARCHITECTURE.md`
//! §6: "git binary primary at launch"). `create_repo` is Phase 0's
//! `repos.rs` git-init + hook-install logic, moved verbatim; `list_refs`/
//! `update_ref` are new-but-real, extending the P0-7 gix read spike to a
//! genuine write path (ref CAS). Everything else on [`GitBackend`] returns
//! [`common::Error::NotImplemented`] — see `lib.rs`'s trait doc comments
//! for why and which task owns each.

use crate::{
    BlameLine, ChangeKind, CommitInfo, DiffBudget, DiffHunk, DiffLine, DiffLineKind, FetchReport, FileChange, FileMode, FileOp, GitBackend, GrepHit, GrepLimits,
    MergeResult, MergeStrategy, PackStream, PathChange, PushReport, RebaseOutcome, RefSpec, RefUpdate, RemoteCredentials,
    Signature, TreeDiff, TreeEntry,
};
use crate::Ref;
use async_trait::async_trait;
use common::{Error, Oid, RepoId, Result};
use storage::{RepositoryStorage, FORK_NETWORK_MARKER_FILE, REPLICATION_CONFIG_FILE};

/// `git`'s own well-known empty-tree object id — the hash of a tree with
/// zero entries, content-addressed so it's identical in every git
/// repository ever created, and every real git implementation (canonical
/// `git`, `gitoxide`) special-cases it as always resolvable without ever
/// having to be written to a repo's own object database (confirmed live:
/// `git cat-file -t <this oid>` in a completely fresh `git init --bare`
/// returns `tree`, not "not found" — see this module's own test).
/// `NF-35`'s code-search indexer diffs a brand-new branch's first push
/// against this instead of writing a bespoke recursive tree walker:
/// `diff_tree` against the empty tree reports every file in the new tree
/// as `Added`, exactly the file set a from-scratch index needs, using the
/// exact same call this module already makes for every later push.
pub const EMPTY_TREE_OID: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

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
# Installed by the platform. This hook fences the write, evaluates branch
# protection, and, when configured, confirms the incoming objects and refs on
# enough independent repository copies before the primary receive-pack commits.
repo_id=$(basename "$(pwd)" .git)
hook_input=$(mktemp)
hook_targets=$(mktemp)
trap 'rm -f "$hook_input" "$hook_targets"' EXIT
cat >"$hook_input"

if [ -n "$APP_INTERNAL_FENCE_URL" ]; then
  http_code=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$APP_INTERNAL_FENCE_URL" \
    --cert "$APP_INTERNAL_CLIENT_CERT" --key "$APP_INTERNAL_CLIENT_KEY" --cacert "$APP_INTERNAL_CA_CERT" \
    -H "X-Repo-Id: $repo_id" 2>/dev/null)
  case "$http_code" in
    200|""|000) ;;
    *) echo "error: write lease is no longer held for this repository" >&2; exit 1 ;;
  esac
fi

if [ -n "$APP_INTERNAL_BRANCH_PROTECTION_URL" ]; then
  http_code=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$APP_INTERNAL_BRANCH_PROTECTION_URL" \
    --cert "$APP_INTERNAL_CLIENT_CERT" --key "$APP_INTERNAL_CLIENT_KEY" --cacert "$APP_INTERNAL_CA_CERT" \
    -H "X-Repo-Id: $repo_id" -H "X-Pusher-Subject: $APP_INTERNAL_PUSHER_SUBJECT" \
    -H "X-Git-Quarantine-Path: $GIT_OBJECT_DIRECTORY" \
    -H "X-Git-Alternate-Object-Directories: $GIT_ALTERNATE_OBJECT_DIRECTORIES" \
    --data-binary @"$hook_input" 2>/dev/null)
  case "$http_code" in
    200) ;;
    ""|000)
      if [ -f ".branch_protection_active" ]; then
        echo "error: branch protection check was unreachable" >&2
        exit 1
      fi
      ;;
    *) echo "error: push rejected by branch protection" >&2; exit 1 ;;
  esac
fi

# A configured quorum is a total-copy count, including this active copy.
# The quarantine is copied before receive-pack migrates it into the active
# repository, so a successful response is a real write acknowledgement.
if [ -f "$PWD/.platform-replication" ]; then
  required=$(sed -n '1p' "$PWD/.platform-replication")
  sed -n '2,$p' "$PWD/.platform-replication" >"$hook_targets"
  confirmed=1
  while IFS= read -r target; do
    [ -n "$target" ] || continue
    [ "$target" = "$PWD" ] && continue
    [ -d "$target" ] || continue
    if ! mkdir -p "$target/objects"; then
      continue
    fi
    copy_failed=0
    for object_entry in "$PWD/objects"/*; do
      [ -e "$object_entry" ] || continue
      case "$(basename "$object_entry")" in
        tmp_objdir-*) continue ;;
      esac
      cp -a -n "$object_entry" "$target/objects/" 2>/dev/null || copy_failed=1
    done
    if [ "$copy_failed" -ne 0 ]; then
      continue
    fi
    quarantine_dir="${GIT_OBJECT_DIRECTORY:-$GIT_QUARANTINE_PATH}"
    if [ -n "$quarantine_dir" ] && [ -d "$quarantine_dir" ] \
      && ! cp -a -n "$quarantine_dir/." "$target/objects/" 2>/dev/null; then
      echo "quorum quarantine object copy failed: $quarantine_dir -> $target/objects" >&2
      continue
    fi
    refs_ok=1
    while read -r old new ref; do
      case "$new" in
        0000000000000000000000000000000000000000)
          env -u GIT_OBJECT_DIRECTORY -u GIT_QUARANTINE_PATH -u GIT_ALTERNATE_OBJECT_DIRECTORIES git --git-dir="$target" update-ref -d "$ref" >/dev/null 2>&1 || refs_ok=0
          ;;
        *)
          env -u GIT_OBJECT_DIRECTORY -u GIT_QUARANTINE_PATH -u GIT_ALTERNATE_OBJECT_DIRECTORIES git --git-dir="$target" update-ref "$ref" "$new" >/dev/null 2>&1 || refs_ok=0
          ;;
      esac
    done <"$hook_input"
    [ "$refs_ok" -eq 1 ] && confirmed=$((confirmed + 1))
  done <"$hook_targets"
  if [ "$confirmed" -lt "$required" ]; then
    echo "error: git object quorum unavailable: confirmed $confirmed of $required copies" >&2
    exit 1
  fi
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

fn strip_url_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    if scheme == "ssh" && !userinfo.contains(':') {
        return url.to_string();
    }
    format!("{scheme}://{host}{}", &rest[authority_end..])
}

fn sanitized_git_text(text: &str, remote_url: &str, credentials: &RemoteCredentials) -> String {
    let mut sanitized = text.replace(remote_url, &strip_url_userinfo(remote_url));
    for secret in [&credentials.username, &credentials.password_or_token].into_iter().flatten() {
        if !secret.is_empty() {
            sanitized = sanitized.replace(secret, "[redacted]");
        }
    }
    sanitized
}

fn sanitized_git_error(text: &str, remote_url: &str, credentials: &RemoteCredentials) -> String {
    let safe = sanitized_git_text(text, remote_url, credentials);
    let lower = safe.to_ascii_lowercase();
    if lower.contains("could not read username") || lower.contains("could not read password") || lower.contains("terminal prompts disabled") {
        "credentials required: remote requires authentication".to_owned()
    } else {
        safe
    }
}

fn is_ssh_remote(url: &str) -> bool {
    url.starts_with("ssh://") || (!url.contains("://") && url.split_once('@').is_some_and(|(_, host)| host.contains(':')))
}

fn configure_remote_auth(command: &mut tokio::process::Command, credentials: &RemoteCredentials, remote_url: &str) -> Result<Option<tempfile::TempDir>> {
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("GIT_SSH")
        .env_remove("GIT_SSH_COMMAND")
        .env_remove("GIT_TRACE")
        .env_remove("GIT_TRACE_CURL")
        .env_remove("GIT_CURL_VERBOSE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    if is_ssh_remote(remote_url) {
        let (Some(private_key), Some(known_hosts)) = (&credentials.ssh_private_key, &credentials.known_hosts) else {
            return Err(Error::InvalidInput("SSH mirror credentials required: private key and known_hosts must be configured".into()));
        };
        if private_key.is_empty() || known_hosts.trim().is_empty() {
            return Err(Error::InvalidInput("SSH mirror credentials required: private key and known_hosts must be configured".into()));
        }
        if credentials.username.is_some() || credentials.password_or_token.is_some() {
            return Err(Error::InvalidInput("SSH remotes require an SSH private key, not HTTPS credentials".into()));
        }
        let directory = tempfile::Builder::new().prefix("mirror-ssh-").tempdir().map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
        let key_path = directory.path().join("identity");
        let known_hosts_path = directory.path().join("known_hosts");
        std::fs::write(&key_path, private_key).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
        std::fs::write(&known_hosts_path, known_hosts).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&key_path, &known_hosts_path] {
                let mut permissions = std::fs::metadata(path).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?.permissions();
                permissions.set_mode(0o600);
                std::fs::set_permissions(path, permissions).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
            }
        }
        let quote_path = |path: &std::path::Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
        let ssh_command = format!(
            "ssh -F /dev/null -i {} -o IdentitiesOnly=yes -o IdentityAgent=none -o PreferredAuthentications=publickey -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile={} -o GlobalKnownHostsFile=/dev/null",
            quote_path(&key_path),
            quote_path(&known_hosts_path)
        );
        command.env("GIT_SSH_COMMAND", ssh_command).env("GIT_SSH_VARIANT", "ssh");
        return Ok(Some(directory));
    }
    if credentials.ssh_private_key.is_some() || credentials.known_hosts.is_some() {
        return Err(Error::InvalidInput("SSH credentials can only be used with an SSH remote".into()));
    }
    let (Some(username), Some(password)) = (&credentials.username, &credentials.password_or_token) else {
        if credentials.username.is_some() || credentials.password_or_token.is_some() {
            return Err(Error::InvalidInput("remote credentials require both username and password/token".into()));
        }
        return Ok(None);
    };

    let directory = tempfile::Builder::new().prefix("mirror-askpass-").tempdir().map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
    let username_path = directory.path().join("username");
    let password_path = directory.path().join("password");
    let askpass_path = directory.path().join("askpass.sh");
    std::fs::write(&username_path, username).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
    std::fs::write(&password_path, password).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
    std::fs::write(
        &askpass_path,
        "#!/bin/sh\ncase \"$1\" in\n  *sername*) cat \"$MIRROR_ASKPASS_USERNAME_FILE\" ;;\n  *assword*) cat \"$MIRROR_ASKPASS_PASSWORD_FILE\" ;;\n  *) exit 1 ;;\nesac\n",
    )
    .map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in [(&username_path, 0o600), (&password_path, 0o600), (&askpass_path, 0o700)] {
            let mut permissions = std::fs::metadata(path).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?.permissions();
            permissions.set_mode(mode);
            std::fs::set_permissions(path, permissions).map_err(|_| Error::Other("failed to prepare Git credentials".into()))?;
        }
    }
    command
        .env("GIT_ASKPASS", &askpass_path)
        .env("MIRROR_ASKPASS_USERNAME_FILE", username_path)
        .env("MIRROR_ASKPASS_PASSWORD_FILE", password_path);
    Ok(Some(directory))
}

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
async fn init_bare_repo_with_hooks(
    dir: &std::path::Path,
    replica_dirs: &[std::path::PathBuf],
    replication_quorum: usize,
) -> Result<()> {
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
    if replica_dirs.len() > 1 {
        let mut config = format!("{replication_quorum}\n");
        for replica_dir in replica_dirs {
            let absolute = std::fs::canonicalize(replica_dir).unwrap_or_else(|_| replica_dir.clone());
            config.push_str(&absolute.to_string_lossy());
            config.push('\n');
        }
        std::fs::write(dir.join(REPLICATION_CONFIG_FILE), config)?;
    }
    enable_partial_clone(dir).await?;
    Ok(())
}

/// P4-3: turns on real git partial-clone/promisor-remote support for this
/// repo's own `upload-pack` (both real transports -- `smart_http`'s CGI
/// bridge to `git http-backend` and `ssh_transport`'s direct
/// `git upload-pack` subprocess -- read this same repo-local `config`
/// file, so setting it once here covers both for free, no transport-
/// specific wiring needed). Two keys, not one -- found by hand, not
/// assumed from git's own docs: `allowFilter` alone lets the *initial*
/// pack honor `--filter=blob:none`, but a later on-demand fetch of a
/// blob git didn't have yet (what `git sparse-checkout set <dir>` or a
/// plain `git cat-file` on a filtered-out blob triggers) asks for an
/// object by sha that was never directly advertised as a ref tip --
/// without `allowReachableSHA1InWant` too, that second request is
/// rejected ("Сервер не поддерживает запрос необъявленного объекта" /
/// "server does not allow request for unadvertised object"), and the
/// clone's own post-clone checkout step fails outright. Verified live
/// against a real bare repo before this function existed: neither key
/// set silently degrades every `--filter=...` clone to a full one
/// (`warning: filtering not recognized by server, ignoring`); both set,
/// a real sparse clone of a 3-directory fixture transferred ~65% fewer
/// bytes than a full clone. See `tasks/phase-4-context.md`'s own kickoff
/// entry for the exact numbers this function's own regression test pins.
async fn enable_partial_clone(dir: &std::path::Path) -> Result<()> {
    for (key, value) in [("uploadpack.allowFilter", "true"), ("uploadpack.allowReachableSHA1InWant", "true")] {
        let status = tokio::process::Command::new("git")
            .args(["config", "--file"])
            .arg(dir.join("config"))
            .args([key, value])
            .status()
            .await?;
        if !status.success() {
            return Err(Error::Other(format!("git config {key}={value} failed for {}", dir.display())));
        }
    }
    Ok(())
}

/// Hashes `content` into the object database and stages it into the temp
/// index at `path` with `mode` -- the shared write path for
/// [`GitBinaryBackend::write_tree_with_files`]'s `Write` and `Patch` ops
/// (a `Patch` is, once its new content is computed, staged exactly the
/// same way a `Write` with that same content would be).
async fn write_blob_at(dir: &std::path::Path, index_path: &std::path::Path, path: &str, mode: FileMode, content: &[u8]) -> Result<()> {
    let mut hash_object = tokio::process::Command::new("git")
        .args(["--git-dir", ".", "hash-object", "-w", "--stdin"])
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = hash_object.stdin.take().expect("stdin was requested as piped");
        stdin.write_all(content).await?;
        // Dropped here (end of block) -- closes the pipe so `hash-object`
        // sees EOF and returns; `wait_with_output` below would otherwise
        // block forever waiting for a stdout it can't produce until stdin
        // closes.
    }
    let hash_object_output = hash_object.wait_with_output().await?;
    if !hash_object_output.status.success() {
        return Err(Error::Other(format!("git hash-object for {path:?} failed: {}", String::from_utf8_lossy(&hash_object_output.stderr))));
    }
    let blob_oid = String::from_utf8_lossy(&hash_object_output.stdout).trim().to_string();

    let update_index = tokio::process::Command::new("git")
        .args(["--git-dir", ".", "update-index", "--add", "--cacheinfo", &format!("{},{blob_oid},{path}", mode.as_cacheinfo_str())])
        .current_dir(dir)
        .env("GIT_INDEX_FILE", index_path)
        .output()
        .await?;
    if !update_index.status.success() {
        return Err(Error::Other(format!("git update-index for {path:?} failed: {}", String::from_utf8_lossy(&update_index.stderr))));
    }
    Ok(())
}

pub struct GitBinaryBackend<S> {
    storage: S,
    git_binary: std::path::PathBuf,
}

impl<S: RepositoryStorage> GitBinaryBackend<S> {
    pub fn new(storage: S) -> Self {
        Self { storage, git_binary: "git".into() }
    }

    /// Reads what `rebase`'s per-commit replay needs: the commit's own
    /// first (and only — a merge commit is rejected) parent, used as that
    /// step's merge-base (the well-known empty-tree oid stands in for a
    /// root commit's missing parent, since there is nothing to diff
    /// against), the commit's own tree, and its author identity + message,
    /// preserved verbatim in the replayed commit.
    async fn read_commit_for_replay(&self, dir: &std::path::Path, commit: &Oid) -> Result<(Oid, Signature, String)> {
        let show = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-p", commit.as_str()])
            .current_dir(dir)
            .output()
            .await?;
        if !show.status.success() {
            return Err(Error::Other(format!("git cat-file -p {commit} failed: {}", String::from_utf8_lossy(&show.stderr))));
        }
        let body = String::from_utf8_lossy(&show.stdout);

        // The commit's own tree isn't parsed out here -- `merge_trees`
        // (this method's only caller) takes `commit` itself as "theirs",
        // and `git merge-tree` resolves a commit-ish to its tree
        // automatically, the same way it already does for `ours`/`base`.
        let mut parents: Vec<String> = Vec::new();
        let mut author_line: Option<String> = None;
        let mut header_lines = 0usize;
        for line in body.lines() {
            header_lines += 1;
            if line.is_empty() {
                break;
            }
            if let Some(rest) = line.strip_prefix("parent ") {
                parents.push(rest.to_string());
            } else if let Some(rest) = line.strip_prefix("author ") {
                author_line = Some(rest.to_string());
            }
        }
        let message = body.lines().skip(header_lines).collect::<Vec<_>>().join("\n");

        if parents.len() > 1 {
            return Err(Error::InvalidInput(format!(
                "cannot rebase-replay {commit}: it is a merge commit ({} parents) — this backend only replays linear history",
                parents.len()
            )));
        }
        let parent = match parents.first() {
            Some(p) => Oid::new(p.clone())?,
            // The well-known empty-tree object id — exists implicitly in
            // every real git repository with no need to be created, and
            // is a valid tree-ish for `git merge-tree --merge-base=`.
            None => Oid::new("4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string())?,
        };
        let author_line = author_line.ok_or_else(|| Error::Other(format!("commit {commit} had no author line in its own object")))?;
        let author = parse_author_line(&author_line)?;

        Ok((parent, author, message))
    }
}

/// Parses a git commit's raw `author `/`committer ` line
/// (`Name <email> <unix-timestamp> <tz-offset>`) into a [`Signature`].
/// Splits on the *last* `<`/`>` pair rather than the first space, since a
/// real display name can itself contain spaces (it cannot contain `<`/`>`
/// — git's own commit format forbids them there).
fn parse_author_line(line: &str) -> Result<Signature> {
    let open = line.find('<').ok_or_else(|| Error::Other(format!("malformed author/committer line: {line:?}")))?;
    let close = line.find('>').ok_or_else(|| Error::Other(format!("malformed author/committer line: {line:?}")))?;
    if close < open {
        return Err(Error::Other(format!("malformed author/committer line: {line:?}")));
    }
    Ok(Signature { name: line[..open].trim().to_string(), email: line[open + 1..close].to_string() })
}

/// Resolves `oid` to a tree, whether `oid` names a tree directly or a
/// commit (or an annotated tag pointing at either) — `diff_tree`'s
/// `from`/`to` accept both without the caller having to resolve a commit
/// to its tree first.
fn resolve_to_tree<'repo>(repo: &'repo gix::Repository, oid: &Oid) -> Result<gix::Tree<'repo>> {
    let object_id = gix::ObjectId::from_hex(oid.as_str().as_bytes()).map_err(|e| Error::InvalidInput(format!("invalid oid {oid}: {e}")))?;
    repo.find_object(object_id)
        .map_err(|e| Error::Other(format!("failed to find object {oid}: {e}")))?
        .peel_to_tree()
        .map_err(|e| Error::Other(format!("failed to resolve {oid} to a tree: {e}")))
}

/// [`GitBackend::list_files_with_sizes`]'s own real walk -- depth-first,
/// `prefix` is the path already descended into (empty at the root, so the
/// first level's own entries get bare names, matching every other path
/// this crate builds). Loads each blob's real object data once (the same
/// `entry.object()` [`read_blob_at_path`] already uses) purely to read
/// its `data.len()` -- content itself is dropped immediately, never
/// collected, so memory use stays one file at a time regardless of
/// repository size.
#[derive(Default)]
struct GrepState {
    hits: Vec<GrepHit>,
    read_bytes: u64,
    done: bool,
}

/// Depth-first, in tree order (git keeps entries sorted), so a search is repeatable.
fn grep_tree_walk(tree: &gix::Tree<'_>, prefix: &str, needle: &str, limits: &GrepLimits, state: &mut GrepState) -> Result<()> {
    for entry in tree.iter() {
        if state.done {
            return Ok(());
        }
        let entry = entry.map_err(|e| Error::Other(format!("failed to decode a tree entry under {prefix:?}: {e}")))?;
        let name = entry.filename().to_string();
        let full_path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        // Decided before the object is loaded: an excluded directory costs nothing.
        if limits.exclude_prefixes.iter().any(|excluded| full_path == *excluded || full_path.starts_with(&format!("{excluded}/"))) {
            continue;
        }
        if entry.mode().is_tree() {
            let object = entry.object().map_err(|e| Error::Other(format!("failed to load the tree at {full_path:?}: {e}")))?;
            let subtree = object.try_into_tree().map_err(|e| Error::Other(format!("object at {full_path:?} is not a real tree: {e}")))?;
            grep_tree_walk(&subtree, &full_path, needle, limits, state)?;
        } else if entry.mode().is_blob() {
            let object = entry.object().map_err(|e| Error::Other(format!("failed to load the object at {full_path:?}: {e}")))?;
            let data = &object.data;
            if data.len() as u64 > limits.max_file_bytes || looks_binary(&full_path, data) {
                continue;
            }
            state.read_bytes += data.len() as u64;
            if state.read_bytes > limits.max_total_bytes {
                state.done = true;
                return Ok(());
            }
            for (line_number, line) in data.split(|byte| *byte == b'\n').enumerate() {
                let text = String::from_utf8_lossy(line);
                if text.contains(needle) {
                    state.hits.push(GrepHit { path: full_path.clone(), line: line_number, text: text.trim_end_matches('\r').chars().take(240).collect() });
                    if state.hits.len() >= limits.max_hits {
                        state.done = true;
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct SearchState {
    read_bytes: u64,
    truncated: bool,
}

/// [`GitBackend::search_tree`]'s walk: the same order and bounds as [`grep_tree_walk`], each text file ranked
/// scanned into `scan`, which keeps a bounded number of lines per file, so memory does not grow with the
/// size of the files.
fn search_tree_walk(tree: &gix::Tree<'_>, prefix: &str, path_prefix: Option<&str>, scan: &mut crate::code_rank::Scan, limits: &GrepLimits, state: &mut SearchState) -> Result<()> {
    for entry in tree.iter() {
        if state.truncated {
            return Ok(());
        }
        let entry = entry.map_err(|e| Error::Other(format!("failed to decode a tree entry under {prefix:?}: {e}")))?;
        let name = entry.filename().to_string();
        let full_path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if limits.exclude_prefixes.iter().any(|excluded| full_path == *excluded || full_path.starts_with(&format!("{excluded}/"))) {
            continue;
        }
        // Only what is under the wanted prefix, or on the way to it, is read.
        if let Some(wanted) = path_prefix {
            let wanted = wanted.trim_matches('/');
            let under = full_path == wanted || full_path.starts_with(&format!("{wanted}/"));
            let on_the_way = wanted.starts_with(&format!("{full_path}/"));
            if !under && !on_the_way {
                continue;
            }
        }
        if entry.mode().is_tree() {
            let object = entry.object().map_err(|e| Error::Other(format!("failed to load the tree at {full_path:?}: {e}")))?;
            let subtree = object.try_into_tree().map_err(|e| Error::Other(format!("object at {full_path:?} is not a real tree: {e}")))?;
            search_tree_walk(&subtree, &full_path, path_prefix, scan, limits, state)?;
        } else if entry.mode().is_blob() {
            let object = entry.object().map_err(|e| Error::Other(format!("failed to load the object at {full_path:?}: {e}")))?;
            let data = &object.data;
            if data.len() as u64 > limits.max_file_bytes || looks_binary(&full_path, data) {
                continue;
            }
            state.read_bytes += data.len() as u64;
            if state.read_bytes > limits.max_total_bytes {
                state.truncated = true;
                return Ok(());
            }
            scan.add(&full_path, &String::from_utf8_lossy(data));
        }
    }
    Ok(())
}

fn collect_files_with_sizes(tree: &gix::Tree<'_>, prefix: &str, out: &mut Vec<(String, u64)>) -> Result<()> {
    for entry in tree.iter() {
        let entry = entry.map_err(|e| Error::Other(format!("failed to decode a tree entry under {prefix:?}: {e}")))?;
        let name = entry.filename().to_string();
        let full_path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };

        let object = entry.object().map_err(|e| Error::Other(format!("failed to load the object at {full_path:?}: {e}")))?;
        if entry.mode().is_tree() {
            let subtree = object.try_into_tree().map_err(|e| Error::Other(format!("object at {full_path:?} is not a real tree: {e}")))?;
            collect_files_with_sizes(&subtree, &full_path, out)?;
        } else if entry.mode().is_blob() {
            out.push((full_path, object.data.len() as u64));
        }
        // Anything else (a symlink, a commit/submodule entry) contributes
        // neither a size nor a language -- silently skipped, matching
        // `list_tree`'s own "only files and directories are meaningful
        // here" posture.
    }
    Ok(())
}

/// A path is treated as binary using the same heuristic `git` itself uses
/// by default (`core.autocrlf`/`.gitattributes` binary markers aside,
/// which this doesn't consult): the presence of a NUL byte anywhere in
/// the content, OR a known binary/preview-only extension regardless of
/// content. The NUL check alone misses real files -- an uncompressed,
/// mostly-ASCII PDF or a tiny PNG can be simultaneously free of NUL bytes
/// and valid UTF-8, so content-sniffing alone would call them text. Line-
/// level hunks make no sense for binary content, so `diff_tree` skips
/// generating them and marks `is_binary` instead.
fn looks_binary(path: &str, data: &[u8]) -> bool {
    has_binary_extension(path) || data.contains(&0)
}

/// Extensions that are always treated as binary/preview-only regardless
/// of what their raw bytes look like -- the same set the frontend's
/// preview registry (`web/src/lib/previewRegistry.ts`) and the server's
/// own raw-bytes `Content-Type` table (`apps/server/src/browse.rs`'s
/// `content_type_for_path`) already know how to render, kept in step so
/// a file's "binary" classification never disagrees between the diff
/// view, the blob view, and the raw-bytes route.
pub fn has_binary_extension(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" | "pdf" | "docx" | "xlsx" | "pptx")
}

/// Reads a blob's raw bytes by id — used for both sides of a text diff.
/// REQ-OPS-010: a blob's size without its bytes. `find_header` reads the
/// object header only, which is what makes the budget check cheap enough to
/// run *before* deciding to read content — the whole point of the bound.
fn blob_size(repo: &gix::Repository, id: gix::ObjectId) -> Result<u64> {
    Ok(repo
        .find_header(id)
        .map_err(|e| Error::Other(format!("failed to read the header of blob {id}: {e}")))?
        .size())
}

fn blob_data(repo: &gix::Repository, id: gix::ObjectId) -> Result<Vec<u8>> {
    Ok(repo.find_object(id).map_err(|e| Error::Other(format!("failed to find blob {id}: {e}")))?.data.clone())
}

/// Builds the `similar`-based line hunks for a text (non-binary)
/// modification/rewrite — unified-diff shape, 3 lines of context, the
/// same default `git diff` itself uses.
fn text_hunks(old_data: &[u8], new_data: &[u8]) -> Vec<DiffHunk> {
    let old_text = String::from_utf8_lossy(old_data);
    let new_text = String::from_utf8_lossy(new_data);
    let diff = similar::TextDiff::from_lines(old_text.as_ref(), new_text.as_ref());

    let mut hunks = Vec::new();
    for group in diff.grouped_ops(3) {
        let mut lines = Vec::new();
        let (mut old_start, mut new_start) = (0usize, 0usize);
        let (mut old_lines, mut new_lines) = (0usize, 0usize);
        let mut first = true;
        for op in &group {
            for change in diff.iter_changes(op) {
                if first {
                    old_start = change.old_index().unwrap_or(0);
                    new_start = change.new_index().unwrap_or(0);
                    first = false;
                }
                let kind = match change.tag() {
                    similar::ChangeTag::Equal => {
                        old_lines += 1;
                        new_lines += 1;
                        DiffLineKind::Context
                    }
                    similar::ChangeTag::Delete => {
                        old_lines += 1;
                        DiffLineKind::Removed
                    }
                    similar::ChangeTag::Insert => {
                        new_lines += 1;
                        DiffLineKind::Added
                    }
                };
                lines.push(DiffLine { kind, content: change.value().trim_end_matches('\n').to_string() });
            }
        }
        if !lines.is_empty() {
            hunks.push(DiffHunk {
                old_start: old_start as u32 + 1, // unified-diff hunk headers are 1-based
                old_lines: old_lines as u32,
                new_start: new_start as u32 + 1,
                new_lines: new_lines as u32,
                lines,
            });
        }
    }
    hunks
}

/// Converts one `gix` tree-diff change into our own [`FileChange`],
/// including line-level hunks for non-binary content changes.
/// `None` for a change whose entry is a directory, not a file -- gix's
/// own tree-diff reports a change for *every* tree entry whose oid
/// differs between the two commits, which includes an `Addition`/
/// `Deletion`/`Modification` for each intermediate directory a changed
/// file lives under (its own doc, `ChangeDetached::Addition`: "like the
/// addition of a file **or directory**"), not just the file itself.
/// `diff_tree`'s own callers (this platform's real diff viewer among
/// them) want git's familiar `--name-status` semantics -- real files
/// only -- so those directory-level entries are filtered out here
/// rather than surfaced as if `apps/` or `crates/` were themselves
/// changed blobs. Found live, 2026-08-17: a real MR whose diff spanned
/// several directories rendered each directory itself as a bogus
/// zero-content "modified file" in the new file-tree UI, one per
/// intermediate path segment.
/// `remaining` is the budget left for reading blob content (REQ-OPS-010).
/// Every branch below checks the cost *from the object header* first and
/// returns a path-only `FileChange` when it does not fit, so content that
/// exceeds the budget is never read, not read-and-discarded.
fn file_change_from_gix(repo: &gix::Repository, change: gix::object::tree::diff::ChangeDetached, remaining: &mut u64) -> Result<Option<FileChange>> {
    use gix::bstr::ByteSlice;
    use gix::object::tree::diff::ChangeDetached;

    match &change {
        ChangeDetached::Addition { entry_mode, .. } | ChangeDetached::Deletion { entry_mode, .. } | ChangeDetached::Modification { entry_mode, .. } => {
            if entry_mode.is_tree() {
                return Ok(None);
            }
        }
        // A rewrite (rename/copy) can never be a directory -- its own
        // doc: "Entries are considered rewritten if they are not
        // trees...".
        ChangeDetached::Rewrite { .. } => {}
    }

    match change {
        // A real bug lived here, found 2026-08-14 via UI-4b's own diff
        // viewer actually rendering an added file and showing "no
        // content changes" for one with real content: both branches
        // hardcoded `hunks: Vec::new()` unconditionally, even for a real
        // text file, matching only `is_binary` -- so a brand-new text
        // file's own real content never appeared in a diff at all. The
        // pre-existing `diff_tree_matches_real_git_diff_name_status_...`
        // test only ever asserted `old_oid`/`new_oid`/`kind` for these
        // two cases, never `.hunks`, which is exactly why this shipped
        // unnoticed since P2-3. Fixed the same way `Modification`
        // already handles it: `text_hunks` against an empty old/new
        // side respectively -- `similar::TextDiff` handles an empty side
        // correctly (every real line reports as a real Insert/Delete),
        // giving GitHub's own real behavior: an added file's diff shows
        // its whole content as added lines, a deleted file's shows its
        // whole content as removed lines.
        ChangeDetached::Addition { location, id, .. } => {
            let path = location.to_str_lossy().into_owned();
            let cost = blob_size(repo, id)?;
            if cost > *remaining {
                return Ok(Some(FileChange { path, kind: ChangeKind::Added, old_oid: None, new_oid: Some(Oid::new(id.to_string())?), is_binary: false, hunks: Vec::new(), truncated: true }));
            }
            *remaining -= cost;
            let data = blob_data(repo, id)?;
            let is_binary = looks_binary(&path, &data);
            let hunks = if is_binary { Vec::new() } else { text_hunks(&[], &data) };
            Ok(Some(FileChange { path, kind: ChangeKind::Added, old_oid: None, new_oid: Some(Oid::new(id.to_string())?), is_binary, hunks, truncated: false }))
        }
        ChangeDetached::Deletion { location, id, .. } => {
            let path = location.to_str_lossy().into_owned();
            let cost = blob_size(repo, id)?;
            if cost > *remaining {
                return Ok(Some(FileChange { path, kind: ChangeKind::Deleted, old_oid: Some(Oid::new(id.to_string())?), new_oid: None, is_binary: false, hunks: Vec::new(), truncated: true }));
            }
            *remaining -= cost;
            let data = blob_data(repo, id)?;
            let is_binary = looks_binary(&path, &data);
            let hunks = if is_binary { Vec::new() } else { text_hunks(&data, &[]) };
            Ok(Some(FileChange { path, kind: ChangeKind::Deleted, old_oid: Some(Oid::new(id.to_string())?), new_oid: None, is_binary, hunks, truncated: false }))
        }
        ChangeDetached::Modification { location, previous_id, id, .. } => {
            let path = location.to_str_lossy().into_owned();
            let cost = blob_size(repo, previous_id)?.saturating_add(blob_size(repo, id)?);
            if cost > *remaining {
                return Ok(Some(FileChange {
                    path,
                    kind: ChangeKind::Modified,
                    old_oid: Some(Oid::new(previous_id.to_string())?),
                    new_oid: Some(Oid::new(id.to_string())?),
                    is_binary: false,
                    hunks: Vec::new(),
                    truncated: true,
                }));
            }
            *remaining -= cost;
            let old_data = blob_data(repo, previous_id)?;
            let new_data = blob_data(repo, id)?;
            let is_binary = looks_binary(&path, &old_data) || looks_binary(&path, &new_data);
            let hunks = if is_binary { Vec::new() } else { text_hunks(&old_data, &new_data) };
            Ok(Some(FileChange {
                path,
                kind: ChangeKind::Modified,
                old_oid: Some(Oid::new(previous_id.to_string())?),
                new_oid: Some(Oid::new(id.to_string())?),
                is_binary,
                hunks,
                truncated: false,
            }))
        }
        ChangeDetached::Rewrite { source_location, source_id, id, location, diff, copy, .. } => {
            let path = location.to_str_lossy().into_owned();
            let from = source_location.to_str_lossy().into_owned();
            // `diff` is `None` exactly when source_id == id, and then there
            // is no content to read at all -- such a rewrite costs nothing
            // and must not be charged, or a pure rename would spend budget
            // that a real content diff needs.
            let cost = if source_id == id { 0 } else { blob_size(repo, source_id)?.saturating_add(blob_size(repo, id)?) };
            let similarity_percent = diff.map(|d| (d.similarity * 100.0).round() as u8).unwrap_or(100);
            if cost > *remaining {
                let kind = if copy { ChangeKind::Copied { from, similarity_percent } } else { ChangeKind::Renamed { from, similarity_percent } };
                return Ok(Some(FileChange { path, kind, old_oid: Some(Oid::new(source_id.to_string())?), new_oid: Some(Oid::new(id.to_string())?), is_binary: false, hunks: Vec::new(), truncated: true }));
            }
            *remaining -= cost;
            let old_data = blob_data(repo, source_id)?;
            let new_data = blob_data(repo, id)?;
            let is_binary = looks_binary(&from, &old_data) || looks_binary(&path, &new_data);
            let hunks = if is_binary || source_id == id { Vec::new() } else { text_hunks(&old_data, &new_data) };
            let kind = if copy { ChangeKind::Copied { from, similarity_percent } } else { ChangeKind::Renamed { from, similarity_percent } };
            Ok(Some(FileChange { path, kind, old_oid: Some(Oid::new(source_id.to_string())?), new_oid: Some(Oid::new(id.to_string())?), is_binary, hunks, truncated: false }))
        }
    }
}

/// REQ-OPS-011's own structural half of `file_change_from_gix`: the same
/// directory-entry filter (a tree-diff walk reports a change for every
/// intermediate directory whose oid differs too, not just the file itself
/// -- see `file_change_from_gix`'s own doc) and the same rename/copy
/// similarity extraction, but no `blob_size`/`blob_data` call anywhere --
/// nothing here ever touches blob content, so there is no budget
/// parameter to thread through.
fn path_change_from_gix(change: gix::object::tree::diff::ChangeDetached) -> Result<Option<PathChange>> {
    use gix::bstr::ByteSlice;
    use gix::object::tree::diff::ChangeDetached;

    match &change {
        ChangeDetached::Addition { entry_mode, .. } | ChangeDetached::Deletion { entry_mode, .. } | ChangeDetached::Modification { entry_mode, .. } => {
            if entry_mode.is_tree() {
                return Ok(None);
            }
        }
        ChangeDetached::Rewrite { .. } => {}
    }

    match change {
        ChangeDetached::Addition { location, id, .. } => {
            Ok(Some(PathChange { path: location.to_str_lossy().into_owned(), kind: ChangeKind::Added, old_oid: None, new_oid: Some(Oid::new(id.to_string())?) }))
        }
        ChangeDetached::Deletion { location, id, .. } => {
            Ok(Some(PathChange { path: location.to_str_lossy().into_owned(), kind: ChangeKind::Deleted, old_oid: Some(Oid::new(id.to_string())?), new_oid: None }))
        }
        ChangeDetached::Modification { location, previous_id, id, .. } => Ok(Some(PathChange {
            path: location.to_str_lossy().into_owned(),
            kind: ChangeKind::Modified,
            old_oid: Some(Oid::new(previous_id.to_string())?),
            new_oid: Some(Oid::new(id.to_string())?),
        })),
        ChangeDetached::Rewrite { source_location, source_id, id, location, diff, copy, .. } => {
            let path = location.to_str_lossy().into_owned();
            let from = source_location.to_str_lossy().into_owned();
            let similarity_percent = diff.map(|d| (d.similarity * 100.0).round() as u8).unwrap_or(100);
            let kind = if copy { ChangeKind::Copied { from, similarity_percent } } else { ChangeKind::Renamed { from, similarity_percent } };
            Ok(Some(PathChange { path, kind, old_oid: Some(Oid::new(source_id.to_string())?), new_oid: Some(Oid::new(id.to_string())?) }))
        }
    }
}

/// Shared body of `commit_log_page` (one tip) and `commit_graph_page`
/// (many tips) -- `gix::Repository::rev_walk` already takes a slice of
/// starting oids and merges them into one newest-first-by-commit-time
/// walk, so "many tips" is not a separate algorithm, just a longer
/// `starts` slice.
fn walk_commits_newest_first(repo: &gix::Repository, starts: Vec<gix::ObjectId>, limit: usize) -> Result<Vec<CommitInfo>> {
    let walk = repo
        .rev_walk(starts)
        .sorting(gix::revision::walk::Sorting::ByCommitTime(gix::traverse::commit::simple::CommitTimeOrder::NewestFirst));

    let mut commits = Vec::new();
    for info in walk.all().map_err(|e| Error::Other(format!("failed to start the commit walk: {e}")))?.take(limit) {
        let info = info.map_err(|e| Error::Other(format!("commit walk failed: {e}")))?;
        let commit = info.object().map_err(|e| Error::Other(format!("failed to load commit {}: {e}", info.id)))?;

        let author = commit.author().map_err(|e| Error::Other(format!("commit {} has a malformed author: {e}", info.id)))?;
        let committer = commit.committer().map_err(|e| Error::Other(format!("commit {} has a malformed committer: {e}", info.id)))?;
        let author_time = author.time().map_err(|e| Error::Other(format!("commit {} has a malformed author timestamp: {e}", info.id)))?;
        let committer_time =
            committer.time().map_err(|e| Error::Other(format!("commit {} has a malformed committer timestamp: {e}", info.id)))?;
        let message = commit.message_raw_sloppy().to_string();

        let parents: Vec<Oid> = info.parent_ids().map(|id| Oid::new(id.to_string())).collect::<Result<Vec<_>>>()?;

        commits.push(CommitInfo {
            oid: Oid::new(info.id.to_string())?,
            parents,
            author: Signature { name: author.name.to_string(), email: author.email.to_string() },
            author_time: chrono::DateTime::from_timestamp(author_time.seconds, 0)
                .ok_or_else(|| Error::Other(format!("commit {} has an out-of-range author timestamp", info.id)))?,
            committer: Signature { name: committer.name.to_string(), email: committer.email.to_string() },
            committer_time: chrono::DateTime::from_timestamp(committer_time.seconds, 0)
                .ok_or_else(|| Error::Other(format!("commit {} has an out-of-range committer timestamp", info.id)))?,
            message,
        });
    }

    Ok(commits)
}

#[async_trait]
impl<S: RepositoryStorage> GitBackend for GitBinaryBackend<S> {
    async fn create_repo(&self, id: RepoId) -> Result<()> {
        let replica_dirs = self.storage.repo_dirs(id);
        for dir in &replica_dirs {
            init_bare_repo_with_hooks(dir, &replica_dirs, self.storage.replication_quorum()).await?;
        }
        Ok(())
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
        let replica_dirs = self.storage.repo_dirs(id);
        for dir in &replica_dirs {
            init_bare_repo_with_hooks(dir, &replica_dirs, self.storage.replication_quorum()).await?;
        }
        let dir = self.storage.repo_dir(id);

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

        // NF-16: the symmetric half of the "old all-zero means create"
        // convention just below — real git's own wire protocol
        // (`<old> <new> <ref>`, the exact shape `hooks::post_receive`
        // parses) means a deletion by `new` being all-zero, and this
        // trait method had genuinely never had a real caller needing
        // that before `branches::delete_branch` — every prior caller
        // only ever created or CAS-updated a ref to a real object.
        // `Change::Update` has no concept of "delete"; writing the
        // literal all-zero sha as a ref's *target* (what this used to do
        // before this fix, found live) is not a deletion at all, just a
        // ref pointing at a nonexistent object.
        if new.as_str().chars().all(|c| c == '0') {
            // Idempotent: already gone is success, not a conflict — the
            // same reasoning the create/update path's own duplicate-
            // delivery check just below already applies to itself.
            let reference_exists = repo.find_reference(name).is_ok();
            if !reference_exists {
                return Ok(());
            }
            let old_oid = gix::ObjectId::from_hex(old.as_str().as_bytes())
                .map_err(|e| Error::InvalidInput(format!("invalid old oid {old}: {e}")))?;
            repo.edit_reference(gix::refs::transaction::RefEdit {
                change: gix::refs::transaction::Change::Delete {
                    expected: gix::refs::transaction::PreviousValue::ExistingMustMatch(gix::refs::Target::Object(old_oid)),
                    log: gix::refs::transaction::RefLog::AndReference,
                },
                name: full_name,
                deref: false,
            })
            .map_err(|e| Error::Other(format!("ref CAS delete failed for {name}: {e}")))?;
            self.storage.synchronize(id).await?;
            return Ok(());
        }

        // Idempotent: a duplicate delivery that already landed is success,
        // not a conflict (§4.3) — checked before the CAS attempt below.
        let duplicate_delivery = repo
            .find_reference(name)
            .ok()
            .and_then(|current| current.try_id().map(|current_id| current_id == new.as_str()))
            .unwrap_or(false);
        if duplicate_delivery {
            self.storage.synchronize(id).await?;
            return Ok(());
        }

        let new_oid = gix::ObjectId::from_hex(new.as_str().as_bytes())
            .map_err(|e| Error::InvalidInput(format!("invalid new oid {new}: {e}")))?;

        // The real git wire-protocol convention (`git-receive-pack`'s own
        // "old-oid all zeros means creating a new ref"), reused here
        // rather than invented: Phase 7's `propose_file_change` (agentgw)
        // is this branch's first real caller that needs to *create* a
        // ref through this trait method rather than update one that
        // already exists — every prior caller (the `REF` read-model
        // reconciler, PFIX-3/PFIX-7) only ever CAS-updates a ref it
        // already knows the current tip of.
        let expected = if old.as_str().chars().all(|c| c == '0') {
            gix::refs::transaction::PreviousValue::MustNotExist
        } else {
            let old_oid = gix::ObjectId::from_hex(old.as_str().as_bytes())
                .map_err(|e| Error::InvalidInput(format!("invalid old oid {old}: {e}")))?;
            gix::refs::transaction::PreviousValue::ExistingMustMatch(gix::refs::Target::Object(old_oid))
        };

        repo.edit_reference(gix::refs::transaction::RefEdit {
            change: gix::refs::transaction::Change::Update {
                log: gix::refs::transaction::LogChange {
                    mode: gix::refs::transaction::RefLog::AndReference,
                    force_create_reflog: false,
                    message: "platform: update_ref".into(),
                },
                expected,
                new: gix::refs::Target::Object(new_oid),
            },
            name: full_name,
            deref: false,
        })
        .map_err(|e| Error::Other(format!("ref CAS update failed for {name}: {e}")))?;

        self.storage.synchronize(id).await?;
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

    /// Implemented for P2-3. In-process via `gix` — no subprocess, matching
    /// §6's "gitoxide for everything read-shaped." `from`/`to` may each be
    /// a commit *or* a tree oid (`Object::peel_to_tree` handles both
    /// uniformly), so a caller diffing two commits doesn't need to resolve
    /// trees itself first.
    async fn diff_tree(&self, id: RepoId, from: Oid, to: Oid, budget: DiffBudget) -> Result<TreeDiff> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let from_tree = resolve_to_tree(&repo, &from)?;
        let to_tree = resolve_to_tree(&repo, &to)?;

        let changes = repo
            .diff_tree_to_tree(Some(&from_tree), Some(&to_tree), None)
            .map_err(|e| Error::Other(format!("tree diff between {from} and {to} failed: {e}")))?;

        let mut files = Vec::with_capacity(changes.len());
        let mut remaining = budget.max_content_bytes;
        let mut truncated = false;
        for change in changes {
            if let Some(file) = file_change_from_gix(&repo, change, &mut remaining)? {
                truncated |= file.truncated;
                files.push(file);
            }
        }

        Ok(TreeDiff { files, truncated })
    }

    /// REQ-OPS-011. Same tree-diff walk `diff_tree` uses, but
    /// `path_change_from_gix` below never calls `blob_size`/`blob_data` —
    /// there is no budget parameter here because there is nothing to
    /// spend one on.
    async fn diff_tree_paths(&self, id: RepoId, from: Oid, to: Oid) -> Result<Vec<PathChange>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let from_tree = resolve_to_tree(&repo, &from)?;
        let to_tree = resolve_to_tree(&repo, &to)?;

        let changes = repo
            .diff_tree_to_tree(Some(&from_tree), Some(&to_tree), None)
            .map_err(|e| Error::Other(format!("tree diff between {from} and {to} failed: {e}")))?;

        let mut paths = Vec::with_capacity(changes.len());
        for change in changes {
            if let Some(path_change) = path_change_from_gix(change)? {
                paths.push(path_change);
            }
        }

        Ok(paths)
    }

    async fn read_blob_at_path(&self, id: RepoId, commit_or_tree: Oid, path: &str) -> Result<Option<Vec<u8>>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;
        let tree = resolve_to_tree(&repo, &commit_or_tree)?;

        let entry = tree
            .lookup_entry_by_path(path)
            .map_err(|e| Error::Other(format!("tree lookup for {path:?} in {commit_or_tree} failed: {e}")))?;
        let Some(entry) = entry else { return Ok(None) };

        let object = entry.object().map_err(|e| Error::Other(format!("failed to load the object at {path:?} in {commit_or_tree}: {e}")))?;
        Ok(Some(object.data.clone()))
    }

    async fn list_tree(&self, id: RepoId, commit_or_tree: Oid, path: &str) -> Result<Option<Vec<TreeEntry>>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;
        let root_tree = resolve_to_tree(&repo, &commit_or_tree)?;

        let target_tree = if path.is_empty() {
            root_tree
        } else {
            let entry = root_tree
                .lookup_entry_by_path(path)
                .map_err(|e| Error::Other(format!("tree lookup for {path:?} in {commit_or_tree} failed: {e}")))?;
            let Some(entry) = entry else { return Ok(None) };
            if !entry.mode().is_tree() {
                return Ok(None);
            }
            let object = entry
                .object()
                .map_err(|e| Error::Other(format!("failed to load the tree at {path:?} in {commit_or_tree}: {e}")))?;
            object
                .try_into_tree()
                .map_err(|e| Error::Other(format!("object at {path:?} in {commit_or_tree} is not a real tree: {e}")))?
        };

        let mut entries = Vec::new();
        for entry in target_tree.iter() {
            let entry = entry.map_err(|e| Error::Other(format!("failed to decode a tree entry under {path:?} in {commit_or_tree}: {e}")))?;
            entries.push(TreeEntry {
                name: entry.filename().to_string(),
                oid: Oid::new(entry.oid().to_string())?,
                is_dir: entry.mode().is_tree(),
                is_submodule: entry.mode().is_commit(),
            });
        }
        Ok(Some(entries))
    }

    async fn grep_tree(&self, id: RepoId, commit_or_tree: Oid, needle: &str, limits: &GrepLimits) -> Result<Vec<GrepHit>> {
        if needle.is_empty() {
            return Err(Error::InvalidInput("grep_tree needs a non-empty needle".into()));
        }
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;
        let root_tree = resolve_to_tree(&repo, &commit_or_tree)?;
        let mut state = GrepState::default();
        grep_tree_walk(&root_tree, "", needle, limits, &mut state)?;
        Ok(state.hits)
    }

    async fn search_tree(&self, id: RepoId, commit_or_tree: Oid, words: &[String], path_prefix: Option<&str>, limits: &GrepLimits, max_files: usize) -> Result<crate::TreeSearch> {
        let terms = crate::code_rank::RankTerms::new(words);
        if terms.is_empty() {
            return Err(Error::InvalidInput("search_tree needs at least one word".into()));
        }
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;
        let root_tree = resolve_to_tree(&repo, &commit_or_tree)?;
        let mut state = SearchState::default();
        let mut scan = crate::code_rank::Scan::new(terms);
        search_tree_walk(&root_tree, "", path_prefix, &mut scan, limits, &mut state)?;
        let (files, files_matched) = scan.finish(max_files);
        Ok(crate::TreeSearch { files, files_matched, truncated: state.truncated })
    }

    async fn list_files_with_sizes(&self, id: RepoId, commit_or_tree: Oid) -> Result<Vec<(String, u64)>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;
        let root_tree = resolve_to_tree(&repo, &commit_or_tree)?;

        let mut files = Vec::new();
        collect_files_with_sizes(&root_tree, "", &mut files)?;
        Ok(files)
    }

    async fn commit_log(&self, id: RepoId, exclude: Option<Oid>, include: Oid) -> Result<Vec<CommitInfo>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let include_id = gix::ObjectId::from_hex(include.as_str().as_bytes()).map_err(|e| Error::InvalidInput(format!("invalid oid {include}: {e}")))?;
        let mut walk = repo.rev_walk([include_id]);
        if let Some(exclude) = &exclude {
            let exclude_id = gix::ObjectId::from_hex(exclude.as_str().as_bytes()).map_err(|e| Error::InvalidInput(format!("invalid oid {exclude}: {e}")))?;
            walk = walk.with_hidden([exclude_id]);
        }

        let mut commits = Vec::new();
        for info in walk.all().map_err(|e| Error::Other(format!("failed to start the commit walk from {include}: {e}")))? {
            let info = info.map_err(|e| Error::Other(format!("commit walk from {include} failed: {e}")))?;
            let commit = info.object().map_err(|e| Error::Other(format!("failed to load commit {}: {e}", info.id)))?;

            let author = commit.author().map_err(|e| Error::Other(format!("commit {} has a malformed author: {e}", info.id)))?;
            let committer = commit.committer().map_err(|e| Error::Other(format!("commit {} has a malformed committer: {e}", info.id)))?;
            let author_time = author.time().map_err(|e| Error::Other(format!("commit {} has a malformed author timestamp: {e}", info.id)))?;
            let committer_time = committer.time().map_err(|e| Error::Other(format!("commit {} has a malformed committer timestamp: {e}", info.id)))?;
            let message = commit.message_raw_sloppy().to_string();

            let parents: Vec<Oid> = info.parent_ids().map(|id| Oid::new(id.to_string())).collect::<Result<Vec<_>>>()?;

            commits.push(CommitInfo {
                oid: Oid::new(info.id.to_string())?,
                parents,
                author: Signature { name: author.name.to_string(), email: author.email.to_string() },
                author_time: chrono::DateTime::from_timestamp(author_time.seconds, 0)
                    .ok_or_else(|| Error::Other(format!("commit {} has an out-of-range author timestamp", info.id)))?,
                committer: Signature { name: committer.name.to_string(), email: committer.email.to_string() },
                committer_time: chrono::DateTime::from_timestamp(committer_time.seconds, 0)
                    .ok_or_else(|| Error::Other(format!("commit {} has an out-of-range committer timestamp", info.id)))?,
                message,
            });
        }

        Ok(commits)
    }

    async fn commit_log_page(&self, id: RepoId, start: Oid, limit: usize) -> Result<Vec<CommitInfo>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let start_id = gix::ObjectId::from_hex(start.as_str().as_bytes())
            .map_err(|e| Error::InvalidInput(format!("invalid oid {start}: {e}")))?;
        walk_commits_newest_first(&repo, vec![start_id], limit)
    }

    async fn commit_graph_page(&self, id: RepoId, tips: Vec<Oid>, limit: usize) -> Result<Vec<CommitInfo>> {
        if tips.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        let start_ids: Vec<gix::ObjectId> = tips
            .iter()
            .map(|t| gix::ObjectId::from_hex(t.as_str().as_bytes()).map_err(|e| Error::InvalidInput(format!("invalid oid {t}: {e}"))))
            .collect::<Result<Vec<_>>>()?;
        walk_commits_newest_first(&repo, start_ids, limit)
    }

    async fn blame(&self, id: RepoId, commit: Oid, path: &str) -> Result<Option<Vec<BlameLine>>> {
        let dir = self.storage.repo_dir(id);

        // Existence is checked through the already-tested `read_blob_at_path`
        // rather than by pattern-matching `git blame`'s own stderr: that
        // message is locale-dependent (confirmed for real against this
        // machine's own git — it prints in Russian, not English, under this
        // environment's locale), so parsing it to distinguish "no such path"
        // from any other failure would be fragile in a way this reuse isn't.
        if self.read_blob_at_path(id, commit.clone(), path).await?.is_none() {
            return Ok(None);
        }

        let output = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "blame", "--porcelain", commit.as_str(), "--"])
            .arg(path)
            .current_dir(&dir)
            // Deterministic, English `Err` messages if this still somehow
            // fails despite the path existing a moment ago (e.g. a real
            // internal error) -- not relied on for the None-vs-error
            // distinction itself, only for making a genuine failure's
            // message legible in a server log.
            .env("LC_ALL", "C")
            .output()
            .await?;
        if !output.status.success() {
            return Err(Error::Other(format!(
                "git blame --porcelain {commit} -- {path} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut authors: std::collections::HashMap<String, (Signature, i64, String)> = std::collections::HashMap::new();
        let mut lines = Vec::new();
        let mut cur_sha = String::new();
        let mut cur_final_lineno = 0usize;

        for line in stdout.lines() {
            if let Some(content) = line.strip_prefix('\t') {
                let (author, author_time_secs, summary) = authors.get(&cur_sha).cloned().ok_or_else(|| {
                    Error::Other(format!("git blame porcelain output referenced commit {cur_sha} before describing it"))
                })?;
                let author_time = chrono::DateTime::from_timestamp(author_time_secs, 0)
                    .ok_or_else(|| Error::Other(format!("commit {cur_sha} has an out-of-range author timestamp")))?;
                lines.push(BlameLine {
                    oid: Oid::new(cur_sha.clone())?,
                    author,
                    author_time,
                    summary,
                    line_number: cur_final_lineno,
                    content: content.to_string(),
                });
                continue;
            }

            let mut parts = line.splitn(2, ' ');
            let first = parts.next().unwrap_or("");
            let is_header = first.len() == 40 && first.bytes().all(|b| b.is_ascii_hexdigit());
            if is_header {
                let rest = parts.next().unwrap_or("");
                let final_lineno: usize = rest
                    .split_whitespace()
                    .nth(1)
                    .ok_or_else(|| Error::Other(format!("malformed git blame porcelain header line: {line:?}")))?
                    .parse()
                    .map_err(|e| Error::Other(format!("malformed final line number in {line:?}: {e}")))?;
                cur_sha = first.to_string();
                cur_final_lineno = final_lineno;
                authors.entry(cur_sha.clone()).or_insert_with(|| (Signature { name: String::new(), email: String::new() }, 0, String::new()));
            } else {
                let value = parts.next().unwrap_or("");
                let entry = authors
                    .get_mut(&cur_sha)
                    .ok_or_else(|| Error::Other(format!("git blame porcelain metadata line before any header: {line:?}")))?;
                match first {
                    "author" => entry.0.name = value.to_string(),
                    "author-mail" => entry.0.email = value.trim_matches(|c| c == '<' || c == '>').to_string(),
                    "author-time" => {
                        entry.1 = value.parse().map_err(|e| Error::Other(format!("malformed author-time in {line:?}: {e}")))?
                    }
                    "summary" => entry.2 = value.to_string(),
                    _ => {}
                }
            }
        }

        Ok(Some(lines))
    }

    async fn resolve_head(&self, id: RepoId) -> Result<Option<String>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

        // A real bug lived here, found 2026-08-14 against a genuinely
        // empty repo (created, never pushed to): `head_name()` (used
        // before this fix) calls `Head::referent_name()`, which returns
        // the symbolic HEAD's *target name* for both the `Symbolic` kind
        // (a real branch) **and** the `Unborn` kind (a freshly
        // initialized repo's HEAD nominally names `refs/heads/main`
        // before that ref has ever been created) -- so a repo with zero
        // commits reported `Some("main")` here, exactly as if `main`
        // were a real, existing branch. Every caller of this method
        // trusted that `Some` meant "this branch exists," so
        // `browse.rs::resolve_ref` went on to search `list_refs()` for a
        // ref that could never be there, fell through to parsing `"main"`
        // as a raw oid, and failed with a confusing `400: "main" is not
        // a known ref or a valid oid` -- instead of the honest `404` an
        // empty repository should produce. `Head::is_unborn()` is the
        // real distinction gix itself draws between these two cases; use
        // it instead of trusting a name alone.
        let head = repo.head().map_err(|e| Error::Other(format!("failed to resolve HEAD in {}: {e}", dir.display())))?;
        if head.is_unborn() {
            return Ok(None);
        }
        let Some(referent_name) = head.referent_name() else { return Ok(None) }; // detached HEAD

        Ok(referent_name.as_bstr().to_string().strip_prefix("refs/heads/").map(str::to_string))
    }

    /// NF-16. Shells out to the real `git symbolic-ref` rather than
    /// fighting gix's own reference-transaction API for a one-off symbolic
    /// (not object) update — the same "real `git` subprocess when a write
    /// is rare enough that gix's in-process performance edge doesn't
    /// matter" fallback this backend already uses for `blame`/
    /// `merge_trees`/`rebase`.
    async fn set_head(&self, id: RepoId, branch: &str) -> Result<()> {
        let dir = self.storage.repo_dir(id);
        let full_ref = format!("refs/heads/{branch}");
        let status = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "symbolic-ref", "HEAD", &full_ref])
            .current_dir(&dir)
            .status()
            .await?;
        if !status.success() {
            return Err(Error::Other(format!("git symbolic-ref HEAD {full_ref} failed for {}", dir.display())));
        }
        Ok(())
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

    /// Implemented for P2-0 (`ARCHITECTURE.md` §6: "launch merge on the
    /// `git` binary"). `git merge-tree --write-tree` performs a real merge
    /// (three-way content merge, rename detection, directory/file conflict
    /// handling — the same machinery `git merge` itself uses) without
    /// touching an index or working tree, which is exactly what a bare
    /// repo and a stateless server process need: no checkout, no branch,
    /// just three tree-ish inputs in and a tree object out.
    ///
    /// **Only [`MergeStrategy::Ort`] is supported.** `git merge-tree`'s
    /// modern `--write-tree` mode has no selectable legacy "recursive"
    /// strategy — `ort` (the default `git merge` strategy since git 2.34,
    /// recursive's successor) is the only algorithm this git-binary path
    /// can invoke this way. Requesting `Recursive` is a real, honest
    /// `NotImplemented`, not silently downgraded to `Ort`.
    async fn merge_trees(&self, id: RepoId, base: Oid, ours: Oid, theirs: Oid, strategy: MergeStrategy) -> Result<MergeResult> {
        if strategy != MergeStrategy::Ort {
            return Err(Error::NotImplemented(
                "GitBackend::merge_trees — only MergeStrategy::Ort is supported by the git-binary backend (`git merge-tree --write-tree` has no selectable legacy 'recursive' mode)",
            ));
        }

        let dir = self.storage.repo_dir(id);
        // `--no-messages`: the human-readable "Auto-merging"/"CONFLICT"
        // lines are locale-dependent (confirmed by hand: they come back in
        // Russian on this box under the ambient locale) and this code only
        // needs the machine-parseable tree oid + conflict path list.
        // `--name-only`: one entry per conflicted path, deduplicated
        // across its 1/2/3 merge stages — `MergeResult::conflicts` is
        // `Vec<String>` of paths, not per-stage blob detail.
        // `-z`: NUL-separated, so a path containing a tab or newline can't
        // be misparsed the way a plain-text line-oriented parse could be.
        let output = tokio::process::Command::new("git")
            .args([
                "--git-dir",
                ".",
                "merge-tree",
                "--write-tree",
                "--no-messages",
                "--name-only",
                "-z",
                &format!("--merge-base={base}"),
                ours.as_str(),
                theirs.as_str(),
            ])
            .current_dir(&dir)
            .output()
            .await?;

        // Confirmed by hand against real git 2.55: exit 0 is a clean
        // merge, exit 1 means real conflicts were found (and a real tree,
        // with conflict markers embedded, was still written and printed
        // first) -- both are legitimate outcomes of a merge attempt, not
        // errors. Any other exit (128 for a bad/missing oid, confirmed by
        // hand) is a genuine failure this call cannot recover a tree from.
        match output.status.code() {
            Some(0) | Some(1) => {}
            _ => {
                return Err(Error::Other(format!(
                    "git merge-tree between {ours} and {theirs} (base {base}) failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                )))
            }
        }

        let mut parts = output.stdout.split(|&b| b == 0);
        let tree_hex = parts.next().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
        let tree = Oid::new(tree_hex)?;

        let conflicts = parts.filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect();

        Ok(MergeResult { tree, conflicts })
    }

    /// Implemented for Phase 7, 7A, generalized for NF-23. The classic
    /// git plumbing recipe for "change files, no working tree": a fresh
    /// temp index (`git read-tree` from `base`, which accepts a commit
    /// or a tree oid -- git peels either the same way `list_tree`
    /// already relies on), then one `git hash-object -w --stdin` +
    /// `git update-index --add --cacheinfo` pair per real write (or one
    /// `git update-index --force-remove` per delete, no `hash-object`
    /// needed), staged in `ops` order against the same index, and
    /// finally one `git write-tree` for the real resulting tree (git
    /// builds whatever intermediate tree levels a nested path needs at
    /// `write-tree` time -- no manual tree recursion required). A fresh
    /// temp index per call, never reused across calls: git's index
    /// format has no notion of two unrelated tree-building operations
    /// sharing one, so a shared index would be a real race between
    /// concurrent callers.
    async fn write_tree_with_files(&self, id: RepoId, base: Oid, ops: &[FileOp]) -> Result<Oid> {
        for op in ops {
            let path = op.path();
            if path.is_empty() || path.starts_with('/') {
                return Err(Error::InvalidInput(format!("invalid tree path: {path:?}")));
            }
        }
        let dir = self.storage.repo_dir(id);

        let index_file = tempfile::NamedTempFile::new().map_err(Error::Io)?;
        let index_path = index_file.path().to_path_buf();

        let read_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "read-tree", base.as_str()])
            .current_dir(&dir)
            .env("GIT_INDEX_FILE", &index_path)
            .output()
            .await?;
        if !read_tree.status.success() {
            return Err(Error::Other(format!("git read-tree {base} failed: {}", String::from_utf8_lossy(&read_tree.stderr))));
        }

        // `FileOp::Patch`'s own "current content" -- the running batch's
        // pending value for a path already written earlier in this same
        // call, so two ops touching the same path in one call compose in
        // order instead of a `Patch` silently reading stale, pre-batch
        // content. Not populated for `Delete`: patching a path this same
        // batch already deleted is a real error, not a resurrection.
        let mut pending: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();

        for op in ops {
            match op {
                FileOp::Write { path, mode, content } => {
                    write_blob_at(&dir, &index_path, path, *mode, content).await?;
                    pending.insert(path.clone(), content.clone());
                }
                FileOp::Patch { path, mode, old_content, new_content } => {
                    let current = match pending.get(path) {
                        Some(bytes) => bytes.clone(),
                        None => self
                            .read_blob_at_path(id, base.clone(), path)
                            .await?
                            .ok_or_else(|| Error::InvalidInput(format!("{path:?}: no such file at {base} to patch")))?,
                    };
                    let current_text = String::from_utf8(current)
                        .map_err(|_| Error::InvalidInput(format!("{path:?}: not valid UTF-8, cannot be patched by old_content/new_content")))?;
                    let occurrences = current_text.matches(old_content.as_str()).count();
                    if occurrences == 0 {
                        return Err(Error::InvalidInput(format!("{path:?}: old_content not found -- the file has moved on since base_ref, or the text was never exact")));
                    }
                    if occurrences > 1 {
                        return Err(Error::InvalidInput(format!(
                            "{path:?}: old_content matches {occurrences} times, not exactly once -- give enough surrounding context to make it unique"
                        )));
                    }
                    let patched = current_text.replacen(old_content.as_str(), new_content, 1);
                    let patched_bytes = patched.into_bytes();
                    write_blob_at(&dir, &index_path, path, *mode, &patched_bytes).await?;
                    pending.insert(path.clone(), patched_bytes);
                }
                FileOp::Delete { path } => {
                    // `--force-remove` was the first thing tried here —
                    // it real-world fails outright against a bare repo
                    // ("this operation must be run in a work tree",
                    // confirmed live, not assumed): it's a worktree-
                    // aware command by design, wrong tool for this
                    // no-checkout recipe. `--index-info`'s own documented
                    // "mode 0, all-zero sha" line is the real plumbing
                    // way to remove an entry from an index with no
                    // work tree involved at all.
                    let mut update_index = tokio::process::Command::new("git")
                        .args(["--git-dir", ".", "update-index", "--index-info"])
                        .current_dir(&dir)
                        .env("GIT_INDEX_FILE", &index_path)
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .spawn()?;
                    {
                        use tokio::io::AsyncWriteExt;
                        let mut stdin = update_index.stdin.take().expect("stdin was requested as piped");
                        stdin.write_all(format!("0 {}\t{path}\n", "0".repeat(40)).as_bytes()).await?;
                    }
                    let update_index_output = update_index.wait_with_output().await?;
                    if !update_index_output.status.success() {
                        return Err(Error::Other(format!("git update-index --index-info removal for {path:?} failed: {}", String::from_utf8_lossy(&update_index_output.stderr))));
                    }
                }
            }
        }

        let write_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "write-tree"])
            .current_dir(&dir)
            .env("GIT_INDEX_FILE", &index_path)
            .output()
            .await?;
        if !write_tree.status.success() {
            return Err(Error::Other(format!("git write-tree failed: {}", String::from_utf8_lossy(&write_tree.stderr))));
        }

        Oid::new(String::from_utf8_lossy(&write_tree.stdout).trim().to_string())
    }

    /// Implemented for Phase 7, 7B. `git archive` to a real temp file,
    /// then `tar -x` from that file -- deliberately not a piped
    /// subprocess-to-subprocess stream (see the trait method's own doc
    /// for why: the exact deadlock class `smart_http.rs`'s CGI bridge
    /// already hit once, not worth risking again on a non-hot-path call).
    async fn export_worktree(&self, id: RepoId, commit: Oid, dest: &std::path::Path) -> Result<()> {
        let dir = self.storage.repo_dir(id);
        let archive_path = dest.join(".export-worktree-archive.tar");

        let archive = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "archive", "--output"])
            .arg(&archive_path)
            .arg(commit.as_str())
            .current_dir(&dir)
            .output()
            .await?;
        if !archive.status.success() {
            return Err(Error::Other(format!("git archive {commit} failed: {}", String::from_utf8_lossy(&archive.stderr))));
        }

        let tar = tokio::process::Command::new("tar").args(["-x", "-f"]).arg(&archive_path).arg("-C").arg(dest).output().await?;
        if !tar.status.success() {
            return Err(Error::Other(format!("tar extraction of {commit}'s archive failed: {}", String::from_utf8_lossy(&tar.stderr))));
        }

        tokio::fs::remove_file(&archive_path).await?;
        Ok(())
    }

    /// Implemented for P2-0. `git commit-tree` creates a real commit
    /// object from an already-existing tree and parent list without
    /// touching any ref, index, or working tree -- the caller (the merge
    /// executor, or any future direct-commit path) decides separately
    /// whether and where to point a ref at the result via `update_ref`.
    async fn create_commit(&self, id: RepoId, tree: Oid, parents: &[Oid], author: Signature, message: &str) -> Result<Oid> {
        let dir = self.storage.repo_dir(id);
        let mut args: Vec<String> = vec!["--git-dir".to_string(), ".".to_string(), "commit-tree".to_string(), tree.as_str().to_string()];
        for parent in parents {
            args.push("-p".to_string());
            args.push(parent.as_str().to_string());
        }
        args.push("-m".to_string());
        args.push(message.to_string());

        let output = tokio::process::Command::new("git")
            .args(&args)
            .current_dir(&dir)
            // `commit-tree` reads author/committer from these env vars
            // (or config/GECOS if unset) -- setting all four explicitly
            // is what makes the resulting commit's identity exactly the
            // `Signature` the caller asked for, not whatever `user.name`/
            // `user.email` happen to be configured for this bare repo (a
            // bare repo installed by `create_repo` has none set at all).
            .env("GIT_AUTHOR_NAME", &author.name)
            .env("GIT_AUTHOR_EMAIL", &author.email)
            .env("GIT_COMMITTER_NAME", &author.name)
            .env("GIT_COMMITTER_EMAIL", &author.email)
            .output()
            .await?;

        if !output.status.success() {
            return Err(Error::Other(format!(
                "git commit-tree (tree {tree}, {} parent(s)) failed: {}",
                parents.len(),
                String::from_utf8_lossy(&output.stderr)
            )));
        }

        Oid::new(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Implemented for P2-2. See the trait method's own doc for the
    /// mechanics (each replayed commit is its own `merge_trees` call,
    /// base = that commit's first parent) and the real, named scope
    /// limits (committer identity not distinguished from author; a merge
    /// commit mid-range is rejected, not resolved by guessing a parent).
    async fn rebase(&self, id: RepoId, onto: Oid, upstream: Oid, branch_tip: Oid) -> Result<RebaseOutcome> {
        let dir = self.storage.repo_dir(id);

        let range = format!("{upstream}..{branch_tip}");
        let output = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "rev-list", "--reverse", &range])
            .current_dir(&dir)
            .output()
            .await?;
        if !output.status.success() {
            return Err(Error::Other(format!("git rev-list {range} failed: {}", String::from_utf8_lossy(&output.stderr))));
        }
        let commits: Vec<Oid> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| Oid::new(l.to_string()))
            .collect::<Result<Vec<_>>>()?;

        let mut onto_tip = onto;
        let mut last_completed_tip: Option<Oid> = None;

        for commit in commits {
            let (parent, author, message) = self.read_commit_for_replay(&dir, &commit).await?;

            let merge = self.merge_trees(id, parent, onto_tip.clone(), commit.clone(), MergeStrategy::Ort).await?;
            if !merge.conflicts.is_empty() {
                retur…26572 tokens truncated…t root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let tip = seed_files_of_known_size(&backend, &storage, id, 1, 32 * 1024 * 1024).await;
        let empty_tree = Oid::new(crate::EMPTY_TREE_OID.to_string()).unwrap();

        reset_peak_rss();
        let before_paths = self_peak_rss_bytes();
        let paths = backend.diff_tree_paths(id, empty_tree.clone(), tip.clone()).await.unwrap();
        let paths_growth = self_peak_rss_bytes().saturating_sub(before_paths);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].path, "f0.txt");

        reset_peak_rss();
        let before_unlimited = self_peak_rss_bytes();
        let unlimited = backend.diff_tree(id, empty_tree, tip, DiffBudget::unlimited()).await.unwrap();
        let unlimited_growth = self_peak_rss_bytes().saturating_sub(before_unlimited);
        assert!(!unlimited.files[0].hunks.is_empty());

        assert!(
            unlimited_growth > 16 * 1024 * 1024,
            "control failed: reading a 32 MiB blob moved peak RSS by only {unlimited_growth} bytes, so this measurement cannot prove anything about diff_tree_paths"
        );
        assert!(
            paths_growth < 8 * 1024 * 1024,
            "diff_tree_paths still read blob content: peak RSS grew by {paths_growth} bytes (the control read grew it by {unlimited_growth})"
        );
    }

    /// **Correctness proof, checked against a real `git diff --name-status
    /// -M` reference oracle**, the same discipline P2-2's rebase test
    /// used: added/deleted/modified/renamed/binary, all in one commit
    /// pair, classified identically to real `git diff`.
    #[tokio::test]
    async fn diff_tree_matches_real_git_diff_name_status_across_every_change_kind() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;

        std::fs::write(w.join("a.txt"), b"line one\nline two\nline three\n").unwrap();
        std::fs::write(w.join("b.txt"), b"will be deleted\n").unwrap();
        std::fs::write(w.join("old_name.txt"), b"renamed content, unchanged\nsecond line\nthird line\nfourth line\n").unwrap();
        std::fs::write(w.join("bin.dat"), [0u8, 1, 2, 3, 0, 255]).unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::write(w.join("a.txt"), b"line one\nline TWO CHANGED\nline three\n").unwrap();
        std::fs::remove_file(w.join("b.txt")).unwrap();
        std::fs::rename(w.join("old_name.txt"), w.join("new_name.txt")).unwrap();
        std::fs::write(w.join("bin.dat"), [0u8, 9, 9, 9, 0, 255]).unwrap();
        std::fs::write(w.join("new.txt"), b"brand new file\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let diff = backend.diff_tree(id, Oid::new(c1.clone()).unwrap(), Oid::new(c2.clone()).unwrap(), DiffBudget::unlimited()).await.unwrap();

        let find = |path: &str| diff.files.iter().find(|f| f.path == path).unwrap_or_else(|| panic!("no change reported for {path}, got: {:#?}", diff.files));

        assert!(matches!(find("a.txt").kind, ChangeKind::Modified));
        assert!(!find("a.txt").is_binary);
        assert!(!find("a.txt").hunks.is_empty(), "a.txt has a real content change, should have hunks");

        assert!(matches!(find("b.txt").kind, ChangeKind::Deleted));
        assert!(find("b.txt").new_oid.is_none());

        assert!(matches!(find("new.txt").kind, ChangeKind::Added));
        assert!(find("new.txt").old_oid.is_none());

        assert!(matches!(find("bin.dat").kind, ChangeKind::Modified));
        assert!(find("bin.dat").is_binary, "a NUL byte in the content should be detected as binary");
        assert!(find("bin.dat").hunks.is_empty(), "binary changes should not get line hunks");

        let renamed = find("new_name.txt");
        match &renamed.kind {
            ChangeKind::Renamed { from, similarity_percent } => {
                assert_eq!(from, "old_name.txt");
                assert_eq!(*similarity_percent, 100, "identical content moved to a new path should be a 100% match");
            }
            other => panic!("expected new_name.txt to be a Renamed change, got {other:?}"),
        }

        // Reference oracle: real `git diff --name-status -M` on the exact
        // same two commits, over the real HTTP-cloned bare repo (not the
        // work dir directly, so this doesn't depend on the work dir's own
        // untouched-since-c2 state).
        let oracle = tokio::process::Command::new("git")
            .args(["diff", "--name-status", "-M", &c1, &c2])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let oracle_text = String::from_utf8_lossy(&oracle.stdout);
        assert!(oracle_text.lines().any(|l| l.starts_with('M') && l.ends_with("a.txt")), "oracle: {oracle_text}");
        assert!(oracle_text.lines().any(|l| l.starts_with('D') && l.ends_with("b.txt")), "oracle: {oracle_text}");
        assert!(oracle_text.lines().any(|l| l.starts_with('A') && l.ends_with("new.txt")), "oracle: {oracle_text}");
        assert!(oracle_text.lines().any(|l| l.starts_with('M') && l.ends_with("bin.dat")), "oracle: {oracle_text}");
        assert!(
            oracle_text.lines().any(|l| l.starts_with('R') && l.contains("old_name.txt") && l.ends_with("new_name.txt")),
            "oracle: {oracle_text}"
        );
        // Five real changes reported by git itself -- confirms this
        // test's own expectations aren't missing or inventing a case
        // relative to what git actually sees.
        assert_eq!(oracle_text.lines().count(), 5, "oracle: {oracle_text}");
        assert_eq!(diff.files.len(), 5, "should report exactly the same number of changes as the oracle: {:#?}", diff.files);
    }

    /// Found live, 2026-08-17: gix's own tree-diff reports a change for
    /// *every* tree entry whose oid differs, including each intermediate
    /// directory a changed file lives under, not just the file leaf
    /// itself. `file_change_from_gix` filters those out (`entry_mode.
    /// is_tree()`); this pins that a real nested-directory diff reports
    /// only the real files, never `"apps"`/`"apps/server"`-shaped
    /// directory entries -- the previous version of this test suite had
    /// no case with any subdirectory at all, which is exactly why this
    /// shipped unnoticed since P2-3.
    #[tokio::test]
    async fn diff_tree_never_reports_a_directory_itself_as_a_changed_entry() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;

        std::fs::create_dir_all(w.join("apps/server/src")).unwrap();
        std::fs::write(w.join("apps/server/src/main.rs"), b"fn main() {}\n").unwrap();
        std::fs::write(w.join("README.md"), b"root file\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        // Modify the deeply nested file (changes apps/server/src/main.rs's
        // own blob oid AND, necessarily, every ancestor tree's oid --
        // apps/server/src, apps/server, apps -- the exact shape gix's own
        // diff reports a change for unless filtered) and add a brand-new
        // file one directory level up.
        std::fs::write(w.join("apps/server/src/main.rs"), b"fn main() { println!(\"hi\"); }\n").unwrap();
        std::fs::create_dir_all(w.join("apps/xtask/src")).unwrap();
        std::fs::write(w.join("apps/xtask/src/main.rs"), b"fn main() {}\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let diff = backend.diff_tree(id, Oid::new(c1).unwrap(), Oid::new(c2).unwrap(), DiffBudget::unlimited()).await.unwrap();

        let paths: Vec<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths.len(), 2, "exactly the two real changed files, no directory-level entries: {paths:?}");
        assert!(paths.contains(&"apps/server/src/main.rs"));
        assert!(paths.contains(&"apps/xtask/src/main.rs"));
        for bogus_dir in ["apps", "apps/server", "apps/server/src", "apps/xtask", "apps/xtask/src"] {
            assert!(!paths.contains(&bogus_dir), "a directory must never appear as its own changed entry, got {paths:?}");
        }
    }

    /// The hunk content itself, checked precisely (not just "non-empty")
    /// against what changed: one line removed, one line added, in the
    /// middle of an otherwise-unchanged file, with real surrounding
    /// context lines.
    #[tokio::test]
    async fn diff_tree_hunks_report_the_exact_line_level_change() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::write(w.join("f.txt"), "one\ntwo\nTHREE-CHANGED\nfour\nfive\n").unwrap();
        run_git(&["commit", "-am", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let diff = backend.diff_tree(id, Oid::new(c1).unwrap(), Oid::new(c2).unwrap(), DiffBudget::unlimited()).await.unwrap();
        assert_eq!(diff.files.len(), 1);
        let hunks = &diff.files[0].hunks;
        assert_eq!(hunks.len(), 1, "one contiguous change should be one hunk: {hunks:?}");

        let removed: Vec<&str> = hunks[0].lines.iter().filter(|l| l.kind == DiffLineKind::Removed).map(|l| l.content.as_str()).collect();
        let added: Vec<&str> = hunks[0].lines.iter().filter(|l| l.kind == DiffLineKind::Added).map(|l| l.content.as_str()).collect();
        let context: Vec<&str> = hunks[0].lines.iter().filter(|l| l.kind == DiffLineKind::Context).map(|l| l.content.as_str()).collect();
        assert_eq!(removed, vec!["three"]);
        assert_eq!(added, vec!["THREE-CHANGED"]);
        assert!(context.contains(&"two") && context.contains(&"four"), "should carry real surrounding context: {context:?}");
    }

    /// Proves `EMPTY_TREE_OID` is real, not an assumed-safe magic
    /// constant: `diff_tree` from it to a repo's first real commit must
    /// report every file in that commit as newly `Added`, the exact
    /// mechanism `NF-35`'s cold-start indexing path depends on.
    #[tokio::test]
    async fn diff_tree_from_the_well_known_empty_tree_reports_every_file_in_a_repos_first_commit_as_added() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("a.txt"), b"hello\n").unwrap();
        std::fs::create_dir_all(w.join("src")).unwrap();
        std::fs::write(w.join("src").join("b.txt"), b"world\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "first commit, no parent"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        let diff = backend.diff_tree(id, Oid::new(EMPTY_TREE_OID.to_string()).unwrap(), Oid::new(c1).unwrap(), DiffBudget::unlimited()).await.unwrap();
        let paths: std::collections::BTreeSet<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "src/b.txt"].into_iter().collect(), "got: {:#?}", diff.files);
        assert!(diff.files.iter().all(|f| matches!(f.kind, ChangeKind::Added)), "every file in a root commit's own tree must diff as Added: {:#?}", diff.files);
    }

    /// A real bug, found 2026-08-14 via UI-4b's own diff viewer: an
    /// Added/Deleted file's `hunks` were unconditionally empty, even for
    /// a real text file, so a brand-new file's own real content never
    /// showed up in a diff at all -- GitHub's own real behavior is that
    /// an added file's whole content shows as added lines (and a
    /// deleted file's whole content as removed lines).
    #[tokio::test]
    async fn diff_tree_reports_real_hunks_for_added_and_deleted_text_files() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("gone.txt"), "will be\ndeleted\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::remove_file(w.join("gone.txt")).unwrap();
        std::fs::write(w.join("new.txt"), "brand\nnew\nfile\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let diff = backend.diff_tree(id, Oid::new(c1).unwrap(), Oid::new(c2).unwrap(), DiffBudget::unlimited()).await.unwrap();
        let find = |path: &str| diff.files.iter().find(|f| f.path == path).unwrap_or_else(|| panic!("no change for {path}, got: {:#?}", diff.files));

        let added = find("new.txt");
        assert!(matches!(added.kind, ChangeKind::Added));
        assert_eq!(added.hunks.len(), 1, "an added file should get one real hunk: {:?}", added.hunks);
        let added_lines: Vec<&str> = added.hunks[0].lines.iter().map(|l| l.content.as_str()).collect();
        assert_eq!(added_lines, vec!["brand", "new", "file"], "an added file's whole content should show as added lines");
        assert!(added.hunks[0].lines.iter().all(|l| l.kind == DiffLineKind::Added));

        let deleted = find("gone.txt");
        assert!(matches!(deleted.kind, ChangeKind::Deleted));
        assert_eq!(deleted.hunks.len(), 1, "a deleted file should get one real hunk: {:?}", deleted.hunks);
        let deleted_lines: Vec<&str> = deleted.hunks[0].lines.iter().map(|l| l.content.as_str()).collect();
        assert_eq!(deleted_lines, vec!["will be", "deleted"], "a deleted file's whole content should show as removed lines");
        assert!(deleted.hunks[0].lines.iter().all(|l| l.kind == DiffLineKind::Removed));
    }

    // ------------------------------------------------------------------
    // P2-4: import_ref
    // ------------------------------------------------------------------

    /// The core correctness proof: a commit that exists **only** in a
    /// second, independent bare repo is genuinely absent from the target's
    /// object store beforehand (a real `git cat-file -e` failure, not an
    /// assumption), and becomes genuinely present and reachable at the
    /// requested ref *inside the target's own store* afterward -- proven by
    /// running `merge_base` (a real `GitBackend` ancestry query, scoped to
    /// one `RepoId`) against the target's own pre-existing history and the
    /// newly-imported oid, which can only succeed if the object is truly
    /// resolvable there, not just nominally "imported".
    #[tokio::test]
    async fn import_ref_makes_a_foreign_commit_a_real_resolvable_object_in_the_target_store() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let target_id = repo_id();
        let source_id = repo_id();
        backend.create_repo(target_id).await.unwrap();
        backend.create_repo(source_id).await.unwrap();
        let target_dir = storage.repo_dir(target_id);
        let source_dir = storage.repo_dir(source_id);

        // A common ancestor commit, pushed to *both* repos independently --
        // like a fork sharing history with its upstream at fork time.
        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"base\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "base"], w).await;
        run_git(&["push", target_dir.to_str().unwrap(), "main"], w).await;
        run_git(&["push", source_dir.to_str().unwrap(), "main"], w).await;
        let base = rev_parse(w, "main").await;

        // A second commit, pushed *only* to the source -- the fork-unique
        // commit this test proves is invisible to the target beforehand.
        std::fs::write(w.join("f.txt"), b"fork-only change\n").unwrap();
        run_git(&["commit", "-am", "fork-only"], w).await;
        run_git(&["push", source_dir.to_str().unwrap(), "main"], w).await;
        let fork_commit = rev_parse(w, "main").await;

        // Genuinely absent from the target's own store beforehand -- not
        // assumed, checked.
        let probe_before = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &fork_commit])
            .current_dir(&target_dir)
            .status()
            .await
            .unwrap();
        assert!(!probe_before.success(), "the fork-only commit must not already be resolvable in the target's own store");

        let dest_ref = "refs/mr-source/test";
        let imported = backend.import_ref(target_id, source_id, "refs/heads/main", dest_ref).await.unwrap();
        assert_eq!(imported.as_str(), fork_commit);

        // Genuinely present afterward, checked the same honest way.
        let probe_after = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &fork_commit])
            .current_dir(&target_dir)
            .status()
            .await
            .unwrap();
        assert!(probe_after.success(), "the imported commit should now be a real object in the target's own store");

        // The strongest proof: a real GitBackend::merge_base call, scoped
        // to the target repo alone, resolving a common ancestor between the
        // target's own pre-existing tip and the freshly-imported oid --
        // only possible if the import is a real, walkable object graph
        // connection, not a bare ref pointer to a dangling commit.
        let merge_base = backend.merge_base(target_id, Oid::new(base.clone()).unwrap(), imported.clone(), None).await.unwrap();
        assert_eq!(merge_base.as_str(), base);
    }

    #[tokio::test]
    async fn import_ref_is_a_real_error_for_an_unknown_source_ref() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let target_id = repo_id();
        let source_id = repo_id();
        backend.create_repo(target_id).await.unwrap();
        backend.create_repo(source_id).await.unwrap();

        let err = backend.import_ref(target_id, source_id, "refs/heads/does-not-exist", "refs/mr-source/x").await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "got {err:?}");
    }

    // ------------------------------------------------------------------
    // P3-7: fetch_from_remote
    // ------------------------------------------------------------------

    /// The core correctness proof, mirroring `import_ref`'s own style: a
    /// commit pushed only to a real, independent "remote" bare repo is
    /// genuinely absent from the mirror's own store beforehand, and
    /// becomes genuinely present, reachable, and correctly reported in
    /// the returned `FetchReport` afterward.
    #[tokio::test]
    async fn fetch_from_remote_pulls_real_refs_and_objects_and_reports_them() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();
        let mirror_dir = storage.repo_dir(mirror_id);

        // A real, independent "upstream" -- just another bare repo, real
        // git seeing it as a genuine remote (this is exactly how a real
        // pull-mirror's upstream is any other git server, local or not).
        let upstream_dir = root.path().join("upstream.git");
        run_git(&["init", "--bare", "--initial-branch=main", "upstream.git"], root.path()).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"upstream content\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "upstream commit"], w).await;
        run_git(&["push", upstream_dir.to_str().unwrap(), "main"], w).await;
        let upstream_head = rev_parse(w, "main").await;

        let probe_before = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &upstream_head])
            .current_dir(&mirror_dir)
            .status()
            .await
            .unwrap();
        assert!(!probe_before.success(), "the upstream commit must not already be resolvable in the mirror's own store");

        let report = backend
            .fetch_from_remote(mirror_id, upstream_dir.to_str().unwrap(), RemoteCredentials::default())
            .await
            .unwrap();

        assert_eq!(report.updated_refs.len(), 1, "exactly one ref (main) should have been created: {:?}", report.updated_refs);
        let update = &report.updated_refs[0];
        assert_eq!(update.name, "refs/heads/main");
        assert_eq!(update.old.as_str(), "0".repeat(40), "a newly created ref must report the zero oid as its old value");
        assert_eq!(update.new.as_str(), upstream_head);

        let refs = backend.list_refs(mirror_id).await.unwrap();
        assert!(refs.iter().any(|r| r.name == "refs/heads/main" && r.target.as_str() == upstream_head), "the mirror's own refs must really include the fetched branch: {refs:?}");

        let content = backend.read_blob_at_path(mirror_id, Oid::new(upstream_head).unwrap(), "f.txt").await.unwrap();
        assert_eq!(content, Some(b"upstream content\n".to_vec()), "the fetched commit's real content must be resolvable in the mirror's own store");
    }

    #[tokio::test]
    async fn pull_for_a_bidirectional_mirror_preserves_a_diverged_local_commit() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();
        let mirror_dir = LocalFilesystemRepositoryStorage::new(root.path()).repo_dir(mirror_id);
        let upstream = root.path().join("upstream.git");
        run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], root.path()).await;

        let source = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], source.path()).await;
        run_git(&["config", "user.email", "mirror@example.test"], source.path()).await;
        run_git(&["config", "user.name", "Mirror Test"], source.path()).await;
        std::fs::write(source.path().join("base.txt"), b"base\n").unwrap();
        run_git(&["add", "base.txt"], source.path()).await;
        run_git(&["commit", "-m", "base"], source.path()).await;
        run_git(&["push", upstream.to_str().unwrap(), "main"], source.path()).await;

        let local = tempfile::tempdir().unwrap();
        let local_work = local.path().join("work");
        run_git(&["clone", upstream.to_str().unwrap(), local_work.to_str().unwrap()], local.path()).await;
        run_git(&["config", "user.email", "local@example.test"], &local_work).await;
        run_git(&["config", "user.name", "Local Work"], &local_work).await;
        std::fs::write(local_work.join("local.txt"), b"local commit must survive\n").unwrap();
        run_git(&["add", "local.txt"], &local_work).await;
        run_git(&["commit", "-m", "local-only"], &local_work).await;
        run_git(&["push", mirror_dir.to_str().unwrap(), "main"], &local_work).await;
        let local_head = git_stdout(&["rev-parse", "main"], &local_work).await;

        std::fs::write(source.path().join("remote.txt"), b"remote advance\n").unwrap();
        run_git(&["add", "remote.txt"], source.path()).await;
        run_git(&["commit", "-m", "remote-only"], source.path()).await;
        run_git(&["push", upstream.to_str().unwrap(), "main"], source.path()).await;

        let mirror_scope = mirror_id.to_string();
        let report = backend.fetch_from_remote_non_force(mirror_id, &mirror_scope, upstream.to_str().unwrap(), RemoteCredentials::default()).await.unwrap();
        let mirror_head = git_stdout(&["--git-dir", ".", "rev-parse", "refs/heads/main"], &mirror_dir).await;
        assert_eq!(mirror_head, local_head, "a bidirectional pull must not overwrite a local-only commit");
        assert_eq!(report.diverged_refs, vec!["refs/heads/main"]);
    }

    #[tokio::test]
    async fn fetch_from_remote_does_not_expose_credentials_in_transport_errors() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let credential = "mirror-token-must-not-appear";
        let error = backend
            .fetch_from_remote(
                mirror_id,
                &format!("http://127.0.0.1:{port}/private.git"),
                RemoteCredentials { username: Some("git".to_owned()), password_or_token: Some(credential.to_owned()), ..RemoteCredentials::default() },
            )
            .await
            .expect_err("an unavailable remote should fail");

        assert!(!error.to_string().contains(credential), "transport errors must redact credentials: {error}");
    }

    #[tokio::test]
    async fn fetch_from_private_http_remote_authenticates_with_askpass() {
        use std::sync::atomic::Ordering;

        let root = tempfile::tempdir().unwrap();
        let upstream = root.path().join("upstream.git");
        run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], root.path()).await;
        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "mirror@example.test"], work.path()).await;
        run_git(&["config", "user.name", "Mirror Test"], work.path()).await;
        std::fs::write(work.path().join("private.txt"), b"private HTTP content\n").unwrap();
        run_git(&["add", "private.txt"], work.path()).await;
        run_git(&["commit", "-m", "private source"], work.path()).await;
        run_git(&["push", upstream.to_str().unwrap(), "main"], work.path()).await;
        let (remote_url, server, authenticated) = spawn_private_git_http(root.path().to_owned()).await;

        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path().join("storage")));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();
        let missing_credentials = backend
            .fetch_from_remote(mirror_id, &remote_url, RemoteCredentials::default())
            .await
            .expect_err("the private remote must reject anonymous access");
        assert!(missing_credentials.to_string().contains("credentials required"), "private remote failures need a clear diagnosis: {missing_credentials}");

        let report = backend
            .fetch_from_remote(
                mirror_id,
                &remote_url,
                RemoteCredentials {
                    username: Some("mirror-user".to_owned()),
                    password_or_token: Some("private-token".to_owned()),
                    ..RemoteCredentials::default()
                },
            )
            .await
            .unwrap();

        assert!(authenticated.load(Ordering::SeqCst), "the server must see the valid Basic credentials");
        assert_eq!(report.updated_refs.len(), 1);
        assert!(backend.read_blob_at_path(mirror_id, report.updated_refs[0].new.clone(), "private.txt").await.unwrap().is_some());
        server.abort();
    }

    #[tokio::test]
    async fn push_to_private_http_remote_authenticates_without_putting_token_in_transport_args() {
        use std::sync::atomic::Ordering;

        let root = tempfile::tempdir().unwrap();
        let upstream = root.path().join("upstream.git");
        run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], root.path()).await;
        run_git(&["--git-dir", upstream.to_str().unwrap(), "config", "http.receivepack", "true"], root.path()).await;
        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "mirror@example.test"], work.path()).await;
        run_git(&["config", "user.name", "Mirror Test"], work.path()).await;
        std::fs::write(work.path().join("outbound.txt"), b"private outbound content\n").unwrap();
        run_git(&["add", "outbound.txt"], work.path()).await;
        run_git(&["commit", "-m", "private outbound"], work.path()).await;
        let storage_root = root.path().join("storage");
        let storage = LocalFilesystemRepositoryStorage::new(storage_root.clone());
        let source_id = repo_id();
        let backend = GitBinaryBackend::new(storage);
        backend.create_repo(source_id).await.unwrap();
        let source_dir = LocalFilesystemRepositoryStorage::new(storage_root).repo_dir(source_id);
        run_git(&["push", source_dir.to_str().unwrap(), "main"], work.path()).await;
        let (remote_url, server, authenticated) = spawn_private_git_http(root.path().to_owned()).await;
        let refspecs = [RefSpec("refs/heads/*:refs/heads/*".into())];
        let no_credentials = backend.push_to_remote(source_id, &remote_url, RemoteCredentials::default(), &refspecs).await.unwrap_err();
        assert!(no_credentials.to_string().contains("credentials required"), "private push must fail clearly without credentials: {no_credentials}");
        let result = backend.push_to_remote(
            source_id,
            &remote_url,
            RemoteCredentials { username: Some("mirror-user".into()), password_or_token: Some("private-token".into()), ..RemoteCredentials::default() },
            &refspecs,
        ).await.unwrap();
        assert!(authenticated.load(Ordering::SeqCst), "private HTTP server should see authenticated receive-pack requests");
        assert_eq!(result.updated_refs.len(), 1);
        let remote_head = git_stdout(&["--git-dir", upstream.to_str().unwrap(), "rev-parse", "refs/heads/main"], root.path()).await;
        assert_eq!(remote_head, rev_parse(work.path(), "main").await);
        server.abort();
    }

    #[tokio::test]
    async fn push_to_remote_rejects_a_non_fast_forward_without_force() {
        let root = tempfile::tempdir().unwrap();
        let remote = root.path().join("remote.git");
        run_git(&["init", "--bare", "--initial-branch=main", remote.to_str().unwrap()], root.path()).await;
        let upstream_work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], upstream_work.path()).await;
        for (key, value) in [("user.email", "mirror@example.test"), ("user.name", "Mirror Test")] { run_git(&["config", key, value], upstream_work.path()).await; }
        std::fs::write(upstream_work.path().join("base.txt"), b"base\n").unwrap();
        run_git(&["add", "base.txt"], upstream_work.path()).await;
        run_git(&["commit", "-m", "base"], upstream_work.path()).await;
        run_git(&["push", remote.to_str().unwrap(), "main"], upstream_work.path()).await;

        let source_id = repo_id();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path().join("storage")));
        backend.create_repo(source_id).await.unwrap();
        let source_work = tempfile::tempdir().unwrap();
        run_git(&["clone", remote.to_str().unwrap(), source_work.path().join("work").to_str().unwrap()], source_work.path()).await;
        let source_work = source_work.path().join("work");
        for (key, value) in [("user.email", "mirror@example.test"), ("user.name", "Mirror Test")] { run_git(&["config", key, value], &source_work).await; }
        std::fs::write(source_work.join("local.txt"), b"local commit\n").unwrap();
        run_git(&["add", "local.txt"], &source_work).await;
        run_git(&["commit", "-m", "local only"], &source_work).await;
        let source_dir = LocalFilesystemRepositoryStorage::new(root.path().join("storage")).repo_dir(source_id);
        run_git(&["push", source_dir.to_str().unwrap(), "main"], &source_work).await;
        std::fs::write(source_work.join("remote.txt"), b"remote-only advance\n").unwrap();
        run_git(&["add", "remote.txt"], &source_work).await;
        run_git(&["commit", "-m", "remote advance"], &source_work).await;
        run_git(&["push", remote.to_str().unwrap(), "main"], &source_work).await;

        let error = backend.push_to_remote(source_id, remote.to_str().unwrap(), RemoteCredentials::default(), &[RefSpec("refs/heads/*:refs/heads/*".into())]).await.unwrap_err();
        assert!(error.to_string().contains("rejected") || error.to_string().contains("non-fast-forward"), "diverged remote ref must be surfaced as a push failure: {error}");
        let remote_head = git_stdout(&["--git-dir", remote.to_str().unwrap(), "rev-parse", "refs/heads/main"], root.path()).await;
        assert_eq!(remote_head, rev_parse(&source_work, "main").await, "the rejected push must leave the remote commit intact");
    }

    #[tokio::test]
    async fn fetch_from_remote_redacts_userinfo_from_remote_url_errors() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let credential = "url-token-must-not-appear";
        let remote_url = format!("http://git:{credential}@127.0.0.1:{port}/private.git");
        let error = backend
            .fetch_from_remote(
                mirror_id,
                &remote_url,
                RemoteCredentials::default(),
            )
            .await
            .expect_err("an unavailable remote should fail");

        assert!(!error.to_string().contains(credential), "remote URL userinfo must be redacted: {error}");
    }

    #[tokio::test]
    async fn fetch_from_remote_redacts_url_userinfo_echoed_by_git() {
        let root = tempfile::tempdir().unwrap();
        let mut backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();

        let wrapper_path = root.path().join("git-wrapper.sh");
        std::fs::write(
            &wrapper_path,
            "#!/bin/sh\nfor arg in \"$@\"; do case \"$arg\" in *://*) printf 'fatal: unable to access %s\\n' \"$arg\" >&2 ;; esac; done\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&wrapper_path).unwrap().permissions();
            permissions.set_mode(0o700);
            std::fs::set_permissions(&wrapper_path, permissions).unwrap();
        }
        backend.git_binary = wrapper_path;
        let credential = "echoed-url-token-must-not-appear";
        let remote_url = format!("http://git:{credential}@example.invalid/private.git");
        let error = backend
            .fetch_from_remote(mirror_id, &remote_url, RemoteCredentials::default())
            .await
            .expect_err("the wrapper simulates git's transport failure");

        assert!(!error.to_string().contains(credential), "Git diagnostics must not echo URL credentials: {error}");
        assert!(!error.to_string().contains("git:"), "Git diagnostics must not echo URL userinfo: {error}");
    }

    #[tokio::test]
    async fn fetch_from_remote_does_not_put_credentials_in_git_process_trace() {
        let root = tempfile::tempdir().unwrap();
        let mut backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let credential = "process-trace-token-must-not-appear";
        let argv_path = root.path().join("git-argv.log");
        let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|path| path.join("git"))
            .find(|path| path.is_file())
            .expect("the test runtime has a system git binary");
        let wrapper_path = root.path().join("git-wrapper.sh");
        let quote_path = |path: &std::path::Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
        std::fs::write(
            &wrapper_path,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> {}\nexec {} \"$@\"\n", quote_path(&argv_path), quote_path(&real_git)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&wrapper_path).unwrap().permissions();
            permissions.set_mode(0o700);
            std::fs::set_permissions(&wrapper_path, permissions).unwrap();
        }
        backend.git_binary = wrapper_path;
        let result = backend
            .fetch_from_remote(
                mirror_id,
                &format!("http://127.0.0.1:{port}/private.git"),
                RemoteCredentials { username: Some("git".to_owned()), password_or_token: Some(credential.to_owned()), ..RemoteCredentials::default() },
            )
            .await;
        assert!(result.is_err(), "the unavailable remote should fail");

        let argv = std::fs::read_to_string(argv_path).unwrap();
        assert!(!argv.contains(credential), "Git process arguments must not contain credentials: {argv}");
    }

    #[tokio::test]
    async fn ssh_fetch_requires_explicit_credentials_instead_of_ambient_identity() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();

        let error = backend
            .fetch_from_remote(mirror_id, "ssh://git@example.invalid/private.git", RemoteCredentials::default())
            .await
            .expect_err("SSH remotes must not use host ambient identity");

        assert!(error.to_string().contains("credentials required"), "missing SSH credentials need a direct diagnostic: {error}");
    }

    #[tokio::test]
    async fn ssh_fetch_uses_the_configured_deploy_key_and_known_hosts_with_real_git() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path();
        let upstream = root_path.join("upstream.git");
        run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], root_path).await;

        let client_key = root_path.join("client_ed25519");
        let host_key = root_path.join("host_ed25519");
        for key_path in [&client_key, &host_key] {
            let output = tokio::process::Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f", key_path.to_str().unwrap()])
                .output()
                .await
                .expect("ssh-keygen must be installed for the real SSH mirror test");
            assert!(output.status.success(), "ssh-keygen failed: {}", String::from_utf8_lossy(&output.stderr));
        }

        let authorized_keys = root_path.join("authorized_keys");
        std::fs::copy(client_key.with_extension("pub"), &authorized_keys).unwrap();
        let user = std::env::var("USER").expect("the test process has a user name");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let host_private = host_key.to_string_lossy();
        let authorized = authorized_keys.to_string_lossy();
        let pid_file = root_path.join("sshd.pid");
        let config_path = root_path.join("sshd_config");
        std::fs::write(
            &config_path,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {host_private}\nPidFile {}\nAuthorizedKeysFile {authorized}\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication yes\nPermitRootLogin yes\nUsePAM no\nAllowUsers {user}\n",
                pid_file.display()
            ),
        )
        .unwrap();
        let sshd_binary = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|path| path.join("sshd"))
            .find(|path| path.is_file())
            .expect("sshd must be installed for the real SSH mirror test");
        let sshd_binary = std::fs::canonicalize(sshd_binary).unwrap();
        let mut sshd = tokio::process::Command::new(sshd_binary)
            .args(["-D", "-e", "-f", config_path.to_str().unwrap()])
            .kill_on_drop(true)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("sshd must be installed for the real SSH mirror test");
        let mut connected = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                connected = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        if !connected {
            let _ = sshd.kill().await;
            let output = sshd.wait_with_output().await.unwrap();
            panic!("sshd did not start listening: {}", String::from_utf8_lossy(&output.stderr));
        }

        let host_public_key = std::fs::read_to_string(host_key.with_extension("pub")).unwrap();
        let mut host_key_parts = host_public_key.split_whitespace();
        let key_type = host_key_parts.next().unwrap();
        let key_data = host_key_parts.next().unwrap();
        let known_hosts = format!("[127.0.0.1]:{port} {key_type} {key_data}\n");
        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "mirror@example.test"], work.path()).await;
        run_git(&["config", "user.name", "Mirror Test"], work.path()).await;
        std::fs::write(work.path().join("private.txt"), b"private remote content\n").unwrap();
        run_git(&["add", "private.txt"], work.path()).await;
        run_git(&["commit", "-m", "private source"], work.path()).await;
        run_git(&["push", upstream.to_str().unwrap(), "main"], work.path()).await;

        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root_path.join("storage")));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();
        let remote_url = format!("ssh://{user}@127.0.0.1:{port}{}", upstream.display());
        let rejected = backend
            .fetch_from_remote(
                mirror_id,
                &remote_url,
                RemoteCredentials {
                    ssh_private_key: Some(std::fs::read_to_string(&client_key).unwrap()),
                    known_hosts: Some(format!("[127.0.0.1]:{port} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n")),
                    ..RemoteCredentials::default()
                },
            )
            .await
            .expect_err("an untrusted host key must be rejected");
        assert!(rejected.to_string().contains("Host key verification failed"), "SSH host key verification must stay enabled: {rejected}");
        let report = backend
            .fetch_from_remote(
                mirror_id,
                &remote_url,
                RemoteCredentials {
                    ssh_private_key: Some(std::fs::read_to_string(client_key).unwrap()),
                    known_hosts: Some(known_hosts),
                    ..RemoteCredentials::default()
                },
            )
            .await
            .unwrap_or_else(|error| panic!("SSH fetch failed: {error}; sshd log: {:?}", sshd.try_wait()));

        assert_eq!(report.updated_refs.len(), 1);
        assert_eq!(report.updated_refs[0].name, "refs/heads/main");
        assert!(backend.read_blob_at_path(mirror_id, report.updated_refs[0].new.clone(), "private.txt").await.unwrap().is_some());
        let _ = sshd.kill().await;
    }

    #[test]
    fn remote_credentials_debug_redacts_values() {
        let credentials = RemoteCredentials {
            username: Some("private-user".to_owned()),
            password_or_token: Some("private-token".to_owned()),
            ssh_private_key: Some("private-key-material".to_owned()),
            known_hosts: Some("known-host-material".to_owned()),
        };
        let debug = format!("{credentials:?}");
        for secret in ["private-user", "private-token", "private-key-material", "known-host-material"] {
            assert!(!debug.contains(secret), "Debug must not expose credentials: {debug}");
        }
    }

    /// A second fetch, after the upstream advances, reports only the
    /// *changed* ref (not a stale "everything" report) with the real old
    /// and new values -- proving the before/after diff is genuine, not
    /// just "every ref that currently exists."
    #[tokio::test]
    async fn fetch_from_remote_on_an_unchanged_upstream_reports_nothing_and_a_later_advance_reports_the_real_diff() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let mirror_id = repo_id();
        backend.create_repo(mirror_id).await.unwrap();

        let upstream_dir = root.path().join("upstream2.git");
        run_git(&["init", "--bare", "--initial-branch=main", "upstream2.git"], root.path()).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"v1\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "v1"], w).await;
        run_git(&["push", upstream_dir.to_str().unwrap(), "main"], w).await;
        let v1 = rev_parse(w, "main").await;

        let first = backend.fetch_from_remote(mirror_id, upstream_dir.to_str().unwrap(), RemoteCredentials::default()).await.unwrap();
        assert_eq!(first.updated_refs.len(), 1);

        let second = backend.fetch_from_remote(mirror_id, upstream_dir.to_str().unwrap(), RemoteCredentials::default()).await.unwrap();
        assert!(second.updated_refs.is_empty(), "an unchanged upstream must report no updates, got {:?}", second.updated_refs);

        std::fs::write(w.join("f.txt"), b"v2\n").unwrap();
        run_git(&["commit", "-am", "v2"], w).await;
        run_git(&["push", upstream_dir.to_str().unwrap(), "main"], w).await;
        let v2 = rev_parse(w, "main").await;

        let third = backend.fetch_from_remote(mirror_id, upstream_dir.to_str().unwrap(), RemoteCredentials::default()).await.unwrap();
        assert_eq!(third.updated_refs.len(), 1);
        assert_eq!(third.updated_refs[0].old.as_str(), v1, "the real old value must be the previously-mirrored commit, not the zero oid");
        assert_eq!(third.updated_refs[0].new.as_str(), v2);
    }

    // ------------------------------------------------------------------
    // Phase 5, P5-3: push_to_remote -- real, found unimplemented
    // (`Err(Error::NotImplemented(...))`) while scoping this phase's own
    // git-object regional sync task, despite `MirrorDirection::Push`
    // existing in the schema since P3-T7. Mirrors `fetch_from_remote`'s
    // own test shape exactly (source's content genuinely absent from the
    // target beforehand, genuinely present and walkable afterward), just
    // with the roles reversed: this repo is the source, the "remote" is
    // a real independent bare repo standing in for a region-B platform's
    // own git endpoint.
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn push_to_remote_pushes_real_refs_and_objects_and_reports_them() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let source_id = repo_id();
        backend.create_repo(source_id).await.unwrap();

        // A real, independent "remote" -- another bare repo, exactly how
        // a real region-B platform's own git endpoint looks from here.
        let remote_dir = root.path().join("push-remote.git");
        run_git(&["init", "--bare", "--initial-branch=main", "push-remote.git"], root.path()).await;

        // Seed the *source* repo (not a separate working tree pushing
        // into it, unlike the fetch tests above) via a real push into it
        // first, then push_to_remote propagates from there onward.
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let source_dir = storage.repo_dir(source_id);
        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"source content\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "source commit"], w).await;
        run_git(&["push", source_dir.to_str().unwrap(), "main"], w).await;
        let source_head = rev_parse(w, "main").await;

        let probe_before = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &source_head])
            .current_dir(&remote_dir)
            .status()
            .await
            .unwrap();
        assert!(!probe_before.success(), "the source commit must not already be resolvable in the remote's own store");

        let report = backend
            .push_to_remote(
                source_id,
                remote_dir.to_str().unwrap(),
                RemoteCredentials::default(),
                &[RefSpec("+refs/heads/*:refs/heads/*".to_string()), RefSpec("+refs/tags/*:refs/tags/*".to_string())],
            )
            .await
            .unwrap();

        assert_eq!(report.updated_refs.len(), 1, "exactly one ref (main) should have been created on the remote: {:?}", report.updated_refs);
        let update = &report.updated_refs[0];
        assert_eq!(update.name, "refs/heads/main");
        assert_eq!(update.old.as_str(), "0".repeat(40), "a newly created remote ref must report the zero oid as its old value");
        assert_eq!(update.new.as_str(), source_head);

        let probe_after = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &source_head])
            .current_dir(&remote_dir)
            .status()
            .await
            .unwrap();
        assert!(probe_after.success(), "the pushed commit should now be a real object in the remote's own store");

        let remote_head = rev_parse(&remote_dir, "main").await;
        assert_eq!(remote_head, source_head, "the remote's own real HEAD must match what was pushed, not just report success");
    }

    /// A second push, after the source hasn't changed, reports no
    /// updates; a later real advance reports exactly the changed ref
    /// with its real old/new oids -- proving the before/after diff comes
    /// from a genuine `git ls-remote` round trip against the far side,
    /// not just "every ref this push touched."
    #[tokio::test]
    async fn push_to_remote_on_an_unchanged_source_reports_nothing_and_a_later_advance_reports_the_real_diff() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let source_id = repo_id();
        backend.create_repo(source_id).await.unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let source_dir = storage.repo_dir(source_id);

        let remote_dir = root.path().join("push-remote2.git");
        run_git(&["init", "--bare", "--initial-branch=main", "push-remote2.git"], root.path()).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"v1\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "v1"], w).await;
        run_git(&["push", source_dir.to_str().unwrap(), "main"], w).await;
        let v1 = rev_parse(w, "main").await;

        let refspecs = [RefSpec("+refs/heads/*:refs/heads/*".to_string())];
        let first = backend.push_to_remote(source_id, remote_dir.to_str().unwrap(), RemoteCredentials::default(), &refspecs).await.unwrap();
        assert_eq!(first.updated_refs.len(), 1);

        let second = backend.push_to_remote(source_id, remote_dir.to_str().unwrap(), RemoteCredentials::default(), &refspecs).await.unwrap();
        assert!(second.updated_refs.is_empty(), "an unchanged source must report no updates, got {:?}", second.updated_refs);

        std::fs::write(w.join("f.txt"), b"v2\n").unwrap();
        run_git(&["commit", "-am", "v2"], w).await;
        run_git(&["push", source_dir.to_str().unwrap(), "main"], w).await;
        let v2 = rev_parse(w, "main").await;

        let third = backend.push_to_remote(source_id, remote_dir.to_str().unwrap(), RemoteCredentials::default(), &refspecs).await.unwrap();
        assert_eq!(third.updated_refs.len(), 1);
        assert_eq!(third.updated_refs[0].old.as_str(), v1, "the real old value must be the previously-pushed commit, not the zero oid");
        assert_eq!(third.updated_refs[0].new.as_str(), v2);
    }

    // ------------------------------------------------------------------
    // P2-5: read_blob_at_path
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn read_blob_at_path_returns_the_real_content_of_a_nested_file() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::create_dir_all(w.join("docs")).unwrap();
        std::fs::write(w.join("docs").join("CODEOWNERS"), b"* @global-owner\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        let content = backend.read_blob_at_path(id, Oid::new(c1).unwrap(), "docs/CODEOWNERS").await.unwrap();
        assert_eq!(content, Some(b"* @global-owner\n".to_vec()));
    }

    #[tokio::test]
    async fn read_blob_at_path_returns_none_for_a_missing_path_not_an_error() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        let content = backend.read_blob_at_path(id, Oid::new(c1).unwrap(), "CODEOWNERS").await.unwrap();
        assert_eq!(content, None, "a repo with no CODEOWNERS file is the normal case, not an error");
    }

    // ------------------------------------------------------------------
    // UI-1a: list_tree
    // ------------------------------------------------------------------

    async fn ui1a_fixture_repo() -> (GitBinaryBackend<LocalFilesystemRepositoryStorage>, RepoId, Oid) {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("README.md"), b"# hi\n").unwrap();
        std::fs::create_dir_all(w.join("src")).unwrap();
        std::fs::write(w.join("src").join("main.rs"), b"fn main() {}\n").unwrap();
        std::fs::create_dir_all(w.join("src").join("nested")).unwrap();
        std::fs::write(w.join("src").join("nested").join("deep.rs"), b"// deep\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = Oid::new(rev_parse(w, "main").await).unwrap();

        // Keep `root`/`work` alive for the whole test by leaking their
        // tempdirs -- same pattern this module's other fixture helpers
        // that return a live `backend` bound to an on-disk repo use.
        std::mem::forget(root);
        std::mem::forget(work);
        (backend, id, c1)
    }

    // ------------------------------------------------------------------
    // grep_tree (agent-coding-iteration REQ-ACI-009)
    // ------------------------------------------------------------------

    fn limits() -> GrepLimits {
        GrepLimits { exclude_prefixes: vec!["vendor".into()], max_hits: 100, max_file_bytes: 1024, max_total_bytes: 1 << 20 }
    }

    async fn grep_fixture_repo() -> (GitBinaryBackend<LocalFilesystemRepositoryStorage>, RepoId, Oid) {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);
        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        for (path, bytes) in [
            ("src/a.rs", b"// head\npub fn needle_fn() {}\nlet x = needle_fn();\n".to_vec()),
            ("src/b.rs", b"nothing here\n".to_vec()),
            ("vendor/dep/lib.rs", b"fn needle_fn() {}\n".to_vec()),
            ("src/blob.bin", b"needle_fn\0\x01\x02".to_vec()),
            ("src/huge.rs", format!("needle_fn\n{}", "x".repeat(4096)).into_bytes()),
        ] {
            let full = w.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, bytes).unwrap();
        }
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = Oid::new(rev_parse(w, "main").await).unwrap();
        std::mem::forget(root);
        std::mem::forget(work);
        (backend, id, c1)
    }

    #[tokio::test]
    async fn grep_tree_finds_every_line_with_its_path_and_zero_based_line_number() {
        let (backend, id, c1) = grep_fixture_repo().await;
        let hits = backend.grep_tree(id, c1, "needle_fn", &limits()).await.unwrap();
        let found: Vec<_> = hits.iter().map(|h| (h.path.as_str(), h.line, h.text.as_str())).collect();
        assert_eq!(found, vec![("src/a.rs", 1, "pub fn needle_fn() {}"), ("src/a.rs", 2, "let x = needle_fn();")]);
    }

    /// Excluded prefixes, binary files and files over the size limit are not searched, even
    /// though each of them contains the needle.
    #[tokio::test]
    async fn grep_tree_skips_excluded_prefixes_binary_files_and_oversized_files() {
        let (backend, id, c1) = grep_fixture_repo().await;
        let hits = backend.grep_tree(id, c1.clone(), "needle_fn", &limits()).await.unwrap();
        assert!(hits.iter().all(|h| h.path == "src/a.rs"), "{hits:?}");
        let with_vendor = backend.grep_tree(id, c1, "needle_fn", &GrepLimits { exclude_prefixes: Vec::new(), ..limits() }).await.unwrap();
        assert!(with_vendor.iter().any(|h| h.path == "vendor/dep/lib.rs"), "the exclusion, not the search, hid vendor: {with_vendor:?}");
    }

    /// `search_tree` on a real repository: ranked files with 1-based lines, the same bounds as `grep_tree`
    /// (excluded prefixes, binary and oversized files), an optional path prefix, a cut to `max_files` that
    /// does not hide how many matched, and a byte limit that says it stopped early.
    #[tokio::test]
    async fn search_tree_ranks_the_files_of_a_commit_and_obeys_its_bounds() {
        let (backend, id, c1) = grep_fixture_repo().await;
        let words = vec!["needle_fn".to_owned()];

        let found = backend.search_tree(id, c1.clone(), &words, None, &limits(), 10).await.unwrap();
        assert_eq!(found.files.len(), 1, "vendor, the binary and the oversized file are not searched: {found:?}");
        assert_eq!(found.files[0].path, "src/a.rs");
        let lines: Vec<(usize, usize)> = found.files[0].lines.iter().map(|l| (l.line, l.words)).collect();
        assert_eq!(lines, [(2, 1), (3, 1)], "1-based, the definition first");
        assert!(!found.truncated);

        let with_vendor = backend.search_tree(id, c1.clone(), &words, None, &GrepLimits { exclude_prefixes: Vec::new(), ..limits() }, 1).await.unwrap();
        assert_eq!((with_vendor.files.len(), with_vendor.files_matched), (1, 2), "the cut to max_files does not hide how many matched: {with_vendor:?}");

        let under_vendor = backend.search_tree(id, c1.clone(), &words, Some("vendor/dep"), &GrepLimits { exclude_prefixes: Vec::new(), ..limits() }, 10).await.unwrap();
        assert_eq!(under_vendor.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["vendor/dep/lib.rs"], "only what is under the prefix is read");
        let nowhere = backend.search_tree(id, c1.clone(), &words, Some("no/such/dir"), &limits(), 10).await.unwrap();
        assert!(nowhere.files.is_empty());

        let stopped = backend.search_tree(id, c1.clone(), &words, None, &GrepLimits { max_total_bytes: 10, ..limits() }, 10).await.unwrap();
        assert!(stopped.truncated, "a walk that hit the byte limit says so");
        assert!(matches!(backend.search_tree(id, c1, &[], None, &limits(), 10).await, Err(Error::InvalidInput(_))));
    }

    #[tokio::test]
    async fn grep_tree_stops_at_max_hits_and_refuses_an_empty_needle() {
        let (backend, id, c1) = grep_fixture_repo().await;
        let capped = backend.grep_tree(id, c1.clone(), "needle_fn", &GrepLimits { max_hits: 1, ..limits() }).await.unwrap();
        assert_eq!(capped.len(), 1);
        assert!(matches!(backend.grep_tree(id, c1, "", &limits()).await, Err(Error::InvalidInput(_))));
    }

    #[tokio::test]
    async fn list_tree_at_root_lists_immediate_entries_only() {
        let (backend, id, c1) = ui1a_fixture_repo().await;

        let entries = backend.list_tree(id, c1, "").await.unwrap().expect("the root tree must resolve");
        let mut names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.is_dir, e.is_submodule)).collect();
        names.sort();
        assert_eq!(names, vec![("README.md", false, false), ("src", true, false)], "root listing must be one level deep, not recursive");
    }

    #[tokio::test]
    async fn list_tree_at_a_nested_path_lists_that_directorys_own_entries() {
        let (backend, id, c1) = ui1a_fixture_repo().await;

        let entries = backend.list_tree(id, c1.clone(), "src").await.unwrap().expect("src must resolve as a directory");
        let mut names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        names.sort();
        assert_eq!(names, vec![("main.rs", false), ("nested", true)]);

        let nested = backend.list_tree(id, c1, "src/nested").await.unwrap().expect("src/nested must resolve");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].name, "deep.rs");
        assert!(!nested[0].is_dir);
    }

    #[tokio::test]
    async fn list_tree_returns_none_for_a_path_that_does_not_exist() {
        let (backend, id, c1) = ui1a_fixture_repo().await;

        let result = backend.list_tree(id, c1, "does/not/exist").await.unwrap();
        assert_eq!(result, None, "a nonexistent path is the normal case, not an error");
    }

    /// Backlog item 2: every real file, at every depth, with its real
    /// blob size -- proven against the exact byte counts the fixture's
    /// own `std::fs::write` calls wrote, not just "some positive number."
    #[tokio::test]
    async fn list_files_with_sizes_walks_every_depth_with_real_byte_counts() {
        let (backend, id, c1) = ui1a_fixture_repo().await;

        let mut files = backend.list_files_with_sizes(id, c1).await.unwrap();
        files.sort();
        assert_eq!(
            files,
            vec![("README.md".to_string(), 5), ("src/main.rs".to_string(), 13), ("src/nested/deep.rs".to_string(), 8)],
            "must recurse into every subdirectory, with each file's own real content length"
        );
    }

    #[tokio::test]
    async fn list_tree_returns_none_when_the_path_resolves_to_a_file_not_a_directory() {
        let (backend, id, c1) = ui1a_fixture_repo().await;

        let result = backend.list_tree(id, c1, "README.md").await.unwrap();
        assert_eq!(result, None, "a file path is not a directory to list");
    }

    /// A real git submodule is a tree entry with mode `160000`: its oid is
    /// the pinned commit in the nested repository, while the object is not
    /// a blob and must never be sent through `read_blob_at_path`.
    #[tokio::test]
    async fn list_tree_preserves_a_real_submodule_as_a_pinned_gitlink() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let dependency = tempfile::tempdir().unwrap();
        let d = dependency.path();
        run_git(&["init", "--initial-branch=main"], d).await;
        run_git(&["config", "user.email", "test@example.com"], d).await;
        run_git(&["config", "user.name", "Test"], d).await;
        std::fs::write(d.join("lib.txt"), b"dependency\n").unwrap();
        run_git(&["add", "lib.txt"], d).await;
        run_git(&["commit", "-m", "dependency"], d).await;
        let pinned = rev_parse(d, "HEAD").await;

        let parent = tempfile::tempdir().unwrap();
        let p = parent.path();
        run_git(&["init", "--initial-branch=main"], p).await;
        run_git(&["config", "user.email", "test@example.com"], p).await;
        run_git(&["config", "user.name", "Test"], p).await;
        run_git(&["-c", "protocol.file.allow=always", "submodule", "add", d.to_str().unwrap(), "vendor/dependency"], p).await;
        run_git(&["commit", "-am", "add dependency submodule"], p).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], p).await;
        let parent_commit = Oid::new(rev_parse(p, "HEAD").await).unwrap();

        let entries = backend.list_tree(id, parent_commit, "").await.unwrap().expect("the root tree must resolve");
        let submodule = entries.iter().find(|entry| entry.name == "vendor").expect("vendor directory must be listed");
        assert!(submodule.is_dir);

        let entries = backend.list_tree(id, Oid::new(rev_parse(p, "HEAD").await).unwrap(), "vendor").await.unwrap().expect("vendor must resolve");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "dependency");
        assert!(!entries[0].is_dir);
        assert!(entries[0].is_submodule, "mode 160000 must survive the tree read");
        assert_eq!(entries[0].oid.to_string(), pinned, "the UI needs the exact pinned commit sha");
    }

    // ------------------------------------------------------------------
    // P2-6: commit_log, resolve_head
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn commit_log_matches_real_git_log_across_a_real_multi_commit_history() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        for i in 0..3 {
            std::fs::write(w.join("f.txt"), format!("v{i}\n")).unwrap();
            run_git(&["add", "f.txt"], w).await;
            run_git(&["commit", "-m", &format!("commit {i}")], w).await;
        }
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let tip = Oid::new(rev_parse(w, "main").await).unwrap();

        let commits = backend.commit_log(id, None, tip.clone()).await.unwrap();
        assert_eq!(commits.len(), 3, "should walk all three real commits: {commits:?}");

        // Real reference oracle: `git log`'s own output for the identical
        // range, field by field -- not just a count.
        let oracle = tokio::process::Command::new("git")
            .args(["log", "--format=%H%x01%P%x01%an%x01%ae%x01%at%x01%cn%x01%ce%x01%ct%x01%s", &tip.to_string()])
            .current_dir(w)
            .output()
            .await
            .unwrap();
        let oracle_text = String::from_utf8_lossy(&oracle.stdout);
        for line in oracle_text.lines() {
            let mut fields = line.split('\u{1}');
            let sha = fields.next().unwrap();
            let parents_str = fields.next().unwrap();
            let author_name = fields.next().unwrap();
            let author_email = fields.next().unwrap();
            let author_ts: i64 = fields.next().unwrap().parse().unwrap();
            let committer_name = fields.next().unwrap();
            let committer_email = fields.next().unwrap();
            let committer_ts: i64 = fields.next().unwrap().parse().unwrap();
            let subject = fields.next().unwrap();

            let found = commits.iter().find(|c| c.oid.as_str() == sha).unwrap_or_else(|| panic!("commit_log is missing real commit {sha}"));
            let expected_parents: Vec<&str> = if parents_str.is_empty() { vec![] } else { parents_str.split(' ').collect() };
            let actual_parents: Vec<&str> = found.parents.iter().map(|p| p.as_str()).collect();
            assert_eq!(actual_parents, expected_parents, "parents mismatch for {sha}");
            assert_eq!(found.author.name, author_name);
            assert_eq!(found.author.email, author_email);
            assert_eq!(found.author_time.timestamp(), author_ts);
            assert_eq!(found.committer.name, committer_name);
            assert_eq!(found.committer.email, committer_email);
            assert_eq!(found.committer_time.timestamp(), committer_ts);
            assert!(found.message.starts_with(subject), "message {:?} should start with the real subject {subject:?}", found.message);
        }
    }

    #[tokio::test]
    async fn commit_log_excludes_commits_reachable_from_the_exclude_oid() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = Oid::new(rev_parse(w, "main").await).unwrap();

        std::fs::write(w.join("f.txt"), b"two\n").unwrap();
        run_git(&["commit", "-am", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = Oid::new(rev_parse(w, "main").await).unwrap();

        let all = backend.commit_log(id, None, c2.clone()).await.unwrap();
        assert_eq!(all.len(), 2);

        let new_only = backend.commit_log(id, Some(c1.clone()), c2.clone()).await.unwrap();
        assert_eq!(new_only.len(), 1, "should walk only the commit past the exclude point: {new_only:?}");
        assert_eq!(new_only[0].oid, c2);
    }

    #[tokio::test]
    async fn commit_log_reports_every_parent_of_a_real_merge_commit() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("base.txt"), b"base\n").unwrap();
        run_git(&["add", "base.txt"], w).await;
        run_git(&["commit", "-m", "base"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-q", "-b", "side"], w).await;
        std::fs::write(w.join("side.txt"), b"side\n").unwrap();
        run_git(&["add", "side.txt"], w).await;
        run_git(&["commit", "-m", "side"], w).await;
        let side = rev_parse(w, "side").await;

        run_git(&["checkout", "-q", "main"], w).await;
        run_git(&["merge", "--no-ff", "-m", "merge side", "side"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let merge_sha = rev_parse(w, "main").await;

        let commits = backend.commit_log(id, None, Oid::new(merge_sha.clone()).unwrap()).await.unwrap();
        let merge_commit = commits.iter().find(|c| c.oid.as_str() == merge_sha).unwrap();
        assert_eq!(merge_commit.parents.len(), 2, "a real merge commit should report both parents: {merge_commit:?}");
        assert!(merge_commit.parents.iter().any(|p| p.as_str() == side));
    }

    #[tokio::test]
    async fn resolve_head_returns_none_for_a_freshly_created_repo_with_no_commits_yet() {
        // A real bug, not a theoretical one (found 2026-08-14 via a real
        // empty repo hitting a real, confusing 400 through the browse
        // API): `create_repo` runs `git init --bare --initial-branch=main`,
        // which makes HEAD a symbolic ref *naming* `refs/heads/main` --
        // but that ref doesn't exist as a real branch until something is
        // actually pushed. `resolve_head` must report this as `None`
        // ("no default branch yet," the same "absence is normal" contract
        // every other method on this trait already uses), not as
        // `Some("main")` -- which would claim a branch exists when it
        // doesn't, exactly what `browse.rs::resolve_ref` was trusting
        // before this fix.
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();

        let head = backend.resolve_head(id).await.unwrap();
        assert_eq!(head, None, "an unborn HEAD (no commits pushed yet) must not be reported as a real branch");
    }

    #[tokio::test]
    async fn resolve_head_returns_the_real_branch_head_points_to_once_it_actually_exists() {
        // The companion case to the unborn test above: once a real
        // commit is pushed to `main`, HEAD's own symbolic target becomes
        // a real, resolvable branch, and *now* `Some("main")` is the
        // correct answer.
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;

        let head = backend.resolve_head(id).await.unwrap();
        assert_eq!(head, Some("main".to_string()));
    }

    #[tokio::test]
    async fn resolve_head_is_unaffected_by_pushing_a_different_branch() {
        // A real, easy-to-get-wrong distinction: HEAD names the
        // *symbolic* default, not "whatever branch was pushed most
        // recently" -- pushing a second, unrelated branch must not move
        // it.
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-q", "-b", "feature"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "feature"], w).await;

        let head = backend.resolve_head(id).await.unwrap();
        assert_eq!(head, Some("main".to_string()), "pushing a second branch must not change what HEAD symbolically points to");
    }

    /// NF-16: `set_head`'s own real proof, symmetric to `resolve_head`'s
    /// own two tests above -- moves HEAD from a real, existing branch to
    /// a second real, existing branch, and confirms `resolve_head` sees
    /// exactly that change, immediately, with no push involved in the
    /// move itself.
    #[tokio::test]
    async fn set_head_moves_resolve_heads_own_answer_to_the_new_branch() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        run_git(&["checkout", "-q", "-b", "feature"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "feature"], w).await;

        assert_eq!(backend.resolve_head(id).await.unwrap(), Some("main".to_string()), "main should still be the real default before set_head");

        backend.set_head(id, "feature").await.unwrap();
        assert_eq!(backend.resolve_head(id).await.unwrap(), Some("feature".to_string()), "set_head should move HEAD, visible to resolve_head immediately");
    }

    /// NF-16's own explicit design choice: `set_head` doesn't require its
    /// target to already exist as a real ref -- the same "unborn HEAD is
    /// a real, ordinary state" contract `resolve_head` already
    /// established (`resolve_head_returns_none_for_a_freshly_created_repo_with_no_commits_yet`).
    /// Enforcing "must already exist" is `apps/server`'s own REST-layer
    /// business rule, not this trait's.
    #[tokio::test]
    async fn set_head_to_a_not_yet_existing_branch_leaves_resolve_head_reporting_unborn() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();

        backend.set_head(id, "not-yet-real").await.unwrap();
        assert_eq!(backend.resolve_head(id).await.unwrap(), None, "an unborn HEAD target must report None, the same as a freshly created repo");
    }

    // ------------------------------------------------------------------
    // UI-2a: commit_log_page, blame
    // ------------------------------------------------------------------

    /// Five real, linear commits (`c1`..`c5`, oldest to newest) touching
    /// `f.txt` — enough to exercise real pagination (page size < total
    /// history) and a real, non-trivial blame (three different commits
    /// each touching a different line of the final file).
    async fn ui2a_fixture_repo() -> (GitBinaryBackend<LocalFilesystemRepositoryStorage>, RepoId, Vec<Oid>) {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;

        let mut oids = Vec::new();
        std::fs::write(w.join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "commit 1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        oids.push(Oid::new(rev_parse(w, "main").await).unwrap());

        std::fs::write(w.join("f.txt"), b"one\ntwo\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "commit 2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        oids.push(Oid::new(rev_parse(w, "main").await).unwrap());

        for i in 3..=5 {
            std::fs::write(w.join(format!("extra{i}.txt")), format!("commit {i}\n")).unwrap();
            run_git(&["add", "-A"], w).await;
            run_git(&["commit", "-m", &format!("commit {i}")], w).await;
            run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
            oids.push(Oid::new(rev_parse(w, "main").await).unwrap());
        }

        std::mem::forget(root);
        std::mem::forget(work);
        (backend, id, oids)
    }

    #[tokio::test]
    async fn commit_log_page_returns_the_most_recent_commits_newest_first() {
        let (backend, id, oids) = ui2a_fixture_repo().await;
        let tip = oids[4].clone();

        let page = backend.commit_log_page(id, tip, 3).await.unwrap();
        let page_oids: Vec<Oid> = page.iter().map(|c| c.oid.clone()).collect();
        assert_eq!(page_oids, vec![oids[4].clone(), oids[3].clone(), oids[2].clone()], "must be newest-first, matching git log's own default order");
    }

    #[tokio::test]
    async fn commit_log_page_can_resume_from_an_earlier_commit_for_the_next_page() {
        let (backend, id, oids) = ui2a_fixture_repo().await;

        // Page 1: newest 3. Page 2: resume from the oldest commit page 1
        // returned's own parent -- the cursor-pagination shape
        // `apps/server`'s HTTP handler builds on top of this primitive.
        let page1 = backend.commit_log_page(id, oids[4].clone(), 3).await.unwrap();
        let last_of_page1 = page1.last().unwrap();
        assert_eq!(last_of_page1.parents.len(), 1);
        let page2 = backend.commit_log_page(id, last_of_page1.parents[0].clone(), 3).await.unwrap();
        let page2_oids: Vec<Oid> = page2.iter().map(|c| c.oid.clone()).collect();
        assert_eq!(page2_oids, vec![oids[1].clone(), oids[0].clone()], "page 2 must continue exactly where page 1 left off, with no gap or overlap");
    }

    #[tokio::test]
    async fn commit_log_page_never_returns_more_than_the_requested_limit() {
        let (backend, id, oids) = ui2a_fixture_repo().await;
        let page = backend.commit_log_page(id, oids[4].clone(), 2).await.unwrap();
        assert_eq!(page.len(), 2, "a limit of 2 against a 5-commit history must stop at exactly 2, not walk the rest");
    }

    /// Two branches, `main` and `feature`, diverging at a shared `c1` --
    /// the minimal fixture that actually exercises "many tips at once"
    /// rather than degenerating to a single-tip `commit_log_page` call.
    async fn diverging_branches_fixture() -> (GitBinaryBackend<LocalFilesystemRepositoryStorage>, RepoId, String, String, String) {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"c1\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::write(w.join("f.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2 on main"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        run_git(&["checkout", "-b", "feature", &c1], w).await;
        std::fs::write(w.join("f.txt"), b"c3\n").unwrap();
        run_git(&["commit", "-am", "c3 on feature"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "feature"], w).await;
        let c3 = rev_parse(w, "feature").await;

        std::mem::forget(root);
        std::mem::forget(work);
        (backend, id, c1, c2, c3)
    }

    #[tokio::test]
    async fn commit_graph_page_merges_multiple_tips_into_one_newest_first_walk() {
        let (backend, id, c1, c2, c3) = diverging_branches_fixture().await;
        let tips = vec![Oid::new(c2.clone()).unwrap(), Oid::new(c3.clone()).unwrap()];

        let page = backend.commit_graph_page(id, tips, 10).await.unwrap();
        let oids: Vec<String> = page.iter().map(|c| c.oid.as_str().to_string()).collect();

        assert_eq!(oids.len(), 3, "c1, c2, and c3 -- each real commit exactly once, not once per tip that can reach it");
        assert!(oids.contains(&c1), "the shared ancestor must appear even though it is nobody's own tip");
        assert!(oids.contains(&c2) && oids.contains(&c3), "both diverging tips must be present");
        assert_eq!(oids[0], c2, "c2 and c3 have the same parent and are pushed in that order, so c2 (committed second overall) sorts first by commit time");
        assert_eq!(*oids.last().unwrap(), c1, "the shared ancestor is the oldest commit and must sort last");
    }

    #[tokio::test]
    async fn commit_graph_page_with_no_tips_is_an_empty_result_not_an_error() {
        let (backend, id, ..) = diverging_branches_fixture().await;
        let page = backend.commit_graph_page(id, vec![], 10).await.unwrap();
        assert!(page.is_empty(), "no tips to walk from means no commits to graph, not a walk-start error");
    }

    #[tokio::test]
    async fn commit_graph_page_never_returns_more_than_the_requested_limit() {
        let (backend, id, _c1, c2, c3) = diverging_branches_fixture().await;
        let tips = vec![Oid::new(c2).unwrap(), Oid::new(c3).unwrap()];
        let page = backend.commit_graph_page(id, tips, 2).await.unwrap();
        assert_eq!(page.len(), 2, "a limit of 2 across a merged 3-commit graph must still stop at exactly 2");
    }

    #[tokio::test]
    async fn blame_attributes_each_line_to_the_real_commit_that_introduced_it() {
        let (backend, id, oids) = ui2a_fixture_repo().await;
        let tip = oids[4].clone();

        let lines = backend.blame(id, tip, "f.txt").await.unwrap().expect("f.txt exists at the tip");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].oid, oids[0], "line 1 (\"one\") was introduced by commit 1");
        assert_eq!(lines[0].line_number, 1);
        assert_eq!(lines[0].content, "one");
        assert_eq!(lines[0].author.name, "Test");
        assert_eq!(lines[0].author.email, "test@example.com");
        assert_eq!(lines[0].summary, "commit 1");
        assert_eq!(lines[1].oid, oids[1], "line 2 (\"two\") was introduced by commit 2, not commit 1");
        assert_eq!(lines[1].line_number, 2);
        assert_eq!(lines[1].content, "two");
    }

    #[tokio::test]
    async fn blame_returns_none_for_a_path_that_does_not_exist_at_that_commit() {
        let (backend, id, oids) = ui2a_fixture_repo().await;
        let result = backend.blame(id, oids[4].clone(), "does-not-exist.txt").await.unwrap();
        assert_eq!(result, None, "a nonexistent path is the normal case, not an error");
    }

    #[tokio::test]
    async fn blame_at_an_earlier_commit_only_attributes_lines_that_existed_then() {
        let (backend, id, oids) = ui2a_fixture_repo().await;

        // At commit 1, f.txt had only ever had its first line -- blaming
        // it *at that commit* (not at the tip) must reflect the file as it
        // was then, not the file's later, five-commits-later shape.
        let lines = backend.blame(id, oids[0].clone(), "f.txt").await.unwrap().expect("f.txt exists at commit 1");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].oid, oids[0]);
        assert_eq!(lines[0].content, "one");
    }
    #[tokio::test]
    async fn quorum_push_confirms_two_copies_and_failover_repairs_the_third() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let root_c = tempfile::tempdir().unwrap();
        let storage = QuorumRepositoryStorage::new(
            vec![root_a.path().to_path_buf(), root_b.path().to_path_buf(), root_c.path().to_path_buf()],
            2,
        )
        .unwrap();
        let backend = GitBinaryBackend::new(QuorumRepositoryStorage::new(
            vec![root_a.path().to_path_buf(), root_b.path().to_path_buf(), root_c.path().to_path_buf()],
            2,
        ).unwrap());
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let initial_dir = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work.path()).await;
        run_git(&["config", "user.email", "test@example.com"], work.path()).await;
        run_git(&["config", "user.name", "Test"], work.path()).await;
        std::fs::write(work.path().join("probe.txt"), "first\n").unwrap();
        run_git(&["add", "probe.txt"], work.path()).await;
        run_git(&["commit", "-m", "first"], work.path()).await;
        run_git(&["remote", "add", "origin", initial_dir.to_str().unwrap()], work.path()).await;
        run_git(&["push", "origin", "main"], work.path()).await;

        let dirs = storage.repo_dirs(id);
        let first = git_stdout(&["rev-parse", "refs/heads/main"], &dirs[1]).await;
        assert_eq!(git_stdout(&["rev-parse", "refs/heads/main"], &dirs[2]).await, first);

        tokio::fs::remove_dir_all(&dirs[0]).await.unwrap();
        std::fs::write(work.path().join("probe.txt"), "second\n").unwrap();
        run_git(&["add", "probe.txt"], work.path()).await;
        run_git(&["commit", "-m", "second"], work.path()).await;
        run_git(&["remote", "set-url", "origin", storage.repo_dir(id).to_str().unwrap()], work.path()).await;
        run_git(&["push", "origin", "main"], work.path()).await;

        let second = git_stdout(&["rev-parse", "refs/heads/main"], &dirs[1]).await;
        assert_ne!(second, first);
        assert_eq!(git_stdout(&["rev-parse", "refs/heads/main"], &dirs[2]).await, second);

        storage.synchronize(id).await.unwrap();
        assert_eq!(git_stdout(&["rev-parse", "refs/heads/main"], &dirs[0]).await, second);
    }

}
