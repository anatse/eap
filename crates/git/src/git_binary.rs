//! `GitBinaryBackend` — the launch-time `GitBackend` impl (`ARCHITECTURE.md`
//! §6: "git binary primary at launch"). `create_repo` is Phase 0's
//! `repos.rs` git-init + hook-install logic, moved verbatim; `list_refs`/
//! `update_ref` are new-but-real, extending the P0-7 gix read spike to a
//! genuine write path (ref CAS). Everything else on [`GitBackend`] returns
//! [`common::Error::NotImplemented`] — see `lib.rs`'s trait doc comments
//! for why and which task owns each.

use crate::{
    BlameLine, ChangeKind, CommitInfo, DiffBudget, DiffContentPage, DiffHunk, DiffLine, DiffLineKind, FetchReport, FileChange, FileMode, FileOp, GitBackend, GrepHit, GrepLimits,
    MergeResult, MergeStrategy, PackStream, PathChange, PushReport, RebaseOutcome, RefSpec, RefUpdate, RemoteCredentials,
    Signature, TreeDiff, TreeEntry,
};
use crate::Ref;
use async_trait::async_trait;
use common::{Error, Oid, RepoId, Result};
use storage::{RepositoryStorage, FORK_NETWORK_MARKER_FILE, REPLICATION_CONFIG_FILE};
use std::time::Duration;

const MIRROR_GIT_COMMAND_TIMEOUT: Duration = Duration::from_secs(180);

async fn run_mirror_command(command: &mut tokio::process::Command) -> Result<std::process::Output> {
    command.kill_on_drop(true);
    match tokio::time::timeout(MIRROR_GIT_COMMAND_TIMEOUT, command.output()).await {
        Ok(output) => output.map_err(Error::from),
        Err(_) => Err(Error::Other("git mirror command timed out".into())),
    }
}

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
fn file_change_from_gix(repo: &gix::Repository, change: gix::object::tree::diff::ChangeDetached, remaining: &mut u64, read_content: bool) -> Result<Option<FileChange>> {
    use gix::bstr::ByteSlice;
    use gix::object::tree::diff::ChangeDetached;

    if !read_content {
        return Ok(path_change_from_gix(change)?.map(|path_change| FileChange {
            path: path_change.path,
            kind: path_change.kind,
            old_oid: path_change.old_oid,
            new_oid: path_change.new_oid,
            is_binary: false,
            hunks: Vec::new(),
            truncated: true,
        }));
    }

    match &change {
        ChangeDetached::Addition { entry_mode, .. } | ChangeDetached::Deletion { entry_mode, .. } | ChangeDetached::Modification { entry_mode, .. } => {
            if entry_mode.is_tree() {
                return Ok(None);
            }
        }
        // A rewrite (rename/copy) is normally a file, but gix also reports a
        // whole moved directory as a Rewrite once its children are renamed.
        // The diff viewer then shows that directory as a binary file (live:
        // archiving an OpenSpec change showed `openspec/changes/<slug>` and
        // its subdirectories), so tree entries are filtered here too.
        ChangeDetached::Rewrite { entry_mode, source_entry_mode, .. } => {
            if entry_mode.is_tree() || source_entry_mode.is_tree() {
                return Ok(None);
            }
        }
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
        ChangeDetached::Rewrite { entry_mode, source_entry_mode, .. } => {
            if entry_mode.is_tree() || source_entry_mode.is_tree() {
                return Ok(None);
            }
        }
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

    async fn update_ref_with_target_guard(
        &self,
        id: RepoId,
        source: &str,
        expected_source: &Oid,
        new_source: &Oid,
        target: &str,
        expected_target: &Oid,
    ) -> Result<()> {
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;

        if source == target {
            return Err(Error::InvalidInput("source and target branches must be distinct".into()));
        }
        for name in [source, target] {
            let _: gix::refs::FullName = name
                .try_into()
                .map_err(|e| Error::InvalidInput(format!("invalid branch ref {name:?}: {e}")))?;
            if !name.starts_with("refs/heads/") {
                return Err(Error::InvalidInput(format!("expected a branch ref, got {name:?}")));
            }
        }
        if [expected_source, new_source, expected_target]
            .iter()
            .any(|oid| oid.as_str().bytes().all(|byte| byte == b'0'))
        {
            return Err(Error::InvalidInput("guarded branch update requires existing commit IDs".into()));
        }

        let mut child = tokio::process::Command::new(&self.git_binary)
            .current_dir(self.storage.repo_dir(id))
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().ok_or_else(|| Error::Other("git update-ref stdin unavailable".into()))?;
        // Verify the resolved target, but never redirect the source write
        // through a symbolic ref to a different branch.
        let transaction = format!(
            "start\nverify {target} {expected_target}\noption no-deref\nupdate {source} {new_source} {expected_source}\nprepare\ncommit\n"
        );
        stdin.write_all(transaction.as_bytes()).await?;
        drop(stdin);
        let output = child.wait_with_output().await?;
        if !output.status.success() {
            return Err(Error::Other(format!("guarded branch update failed: {}", String::from_utf8_lossy(&output.stderr).trim())));
        }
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
        diff_tree_window(self, id, from, to, budget, 0, usize::MAX).await
    }

    async fn diff_tree_page(&self, id: RepoId, from: Oid, to: Oid, budget: DiffBudget, offset: usize, limit: usize) -> Result<TreeDiff> {
        diff_tree_window(self, id, from, to, budget, offset, limit).await
    }

    async fn diff_file_page(&self, id: RepoId, from: Oid, to: Oid, path: &str, offset: usize, limit: usize) -> Result<DiffContentPage> {
        use tokio::io::AsyncReadExt;
        let limit = limit.max(4);
        if path.is_empty() || path.contains('\0') {
            return Err(Error::Other("diff path must be non-empty and contain no NUL".into()));
        }
        let mut child = tokio::process::Command::new(&self.git_binary)
            .args(["--git-dir", ".", "--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color", "--unified=3", from.as_str(), to.as_str(), "--"])
            .arg(path)
            .current_dir(self.storage.repo_dir(id))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdout = child.stdout.take().ok_or_else(|| Error::Other("git diff stdout unavailable".into()))?;
        // shortcut: each page reruns diff and skips prior bytes, upgrade to a resumable stream cursor if measured latency warrants it.
        let mut skipped = 0usize;
        let mut discard = [0u8; 8192];
        while skipped < offset {
            let chunk = discard.len().min(offset - skipped);
            let count = stdout.read(&mut discard[..chunk]).await?;
            if count == 0 {
                let output = child.wait_with_output().await?;
                if !output.status.success() {
                    return Err(Error::Other(format!("git diff failed: {}", String::from_utf8_lossy(&output.stderr))));
                }
                return Ok(DiffContentPage { content: String::new(), next_offset: None });
            }
            skipped += count;
        }
        let mut bytes = vec![0; limit.saturating_add(4)];
        let mut filled = 0;
        while filled < bytes.len() {
            let count = stdout.read(&mut bytes[filled..]).await?;
            if count == 0 { break; }
            filled += count;
        }
        bytes.truncate(filled);
        let mut page_len = filled.min(limit);
        if filled > limit && let Some(line_end) = bytes[..limit].iter().rposition(|byte| *byte == b'\n') {
            page_len = line_end + 1;
        }
        if let Err(error) = std::str::from_utf8(&bytes[..page_len]) && error.error_len().is_none() {
            page_len = error.valid_up_to();
        }
        while page_len > 0 && page_len < filled && bytes[page_len] & 0b1100_0000 == 0b1000_0000 {
            page_len -= 1;
        }
        let has_more = filled > page_len;
        drop(stdout);
        if has_more { child.kill().await?; }
        let output = child.wait_with_output().await?;
        if !has_more && !output.status.success() {
            return Err(Error::Other(format!("git diff failed: {}", String::from_utf8_lossy(&output.stderr))));
        }
        Ok(DiffContentPage {
            content: String::from_utf8_lossy(&bytes[..page_len]).into_owned(),
            next_offset: has_more.then_some(offset.saturating_add(page_len)),
        })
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

    async fn first_parent_commits_touching_path(&self, id: RepoId, start: Oid, path: &str) -> Result<Vec<Oid>> {
        let dir = self.storage.repo_dir(id);
        let output = tokio::process::Command::new(&self.git_binary)
            .args(["--git-dir", ".", "log", "--first-parent", "--format=%H", start.as_str(), "--", path])
            .current_dir(&dir)
            .output()
            .await?;
        if !output.status.success() {
            return Err(Error::Other(format!(
                "git log --first-parent {} -- {path} failed: {}",
                start.as_str(),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| Oid::new(line.to_owned()))
            .collect()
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

    async fn branch_divergence(&self, id: RepoId, base: Oid, tips: Vec<Oid>) -> Result<Vec<(i64, i64)>> {
        let dir = self.storage.repo_dir(id);
        let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;
        let base_id = gix::ObjectId::from_hex(base.as_str().as_bytes()).map_err(|e| Error::InvalidInput(format!("invalid oid {base}: {e}")))?;
        let mut counts = Vec::with_capacity(tips.len());
        for tip in tips {
            let tip_id = gix::ObjectId::from_hex(tip.as_str().as_bytes()).map_err(|e| Error::InvalidInput(format!("invalid oid {tip}: {e}")))?;
            let ahead = repo.rev_walk([tip_id]).with_hidden([base_id]).all()
                .map_err(|e| Error::Other(format!("failed to walk ahead of {tip}: {e}")))?
                .count() as i64;
            let behind = repo.rev_walk([base_id]).with_hidden([tip_id]).all()
                .map_err(|e| Error::Other(format!("failed to walk behind {tip}: {e}")))?
                .count() as i64;
            counts.push((ahead, behind));
        }
        Ok(counts)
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
                return Ok(RebaseOutcome::ConflictAt {
                    new_tip_before_conflict: last_completed_tip,
                    conflicting_commit: commit,
                    conflicts: merge.conflicts,
                });
            }

            let new_commit = self.create_commit(id, merge.tree, &[onto_tip.clone()], author, &message).await?;
            onto_tip = new_commit.clone();
            last_completed_tip = Some(new_commit);
        }

        Ok(RebaseOutcome::Completed { new_tip: onto_tip })
    }

    /// Implemented for P2-4. `git fetch <source-repo-path> <source_ref>:<dest_ref>`,
    /// run against `target_id`'s bare repo directory — a same-host,
    /// filesystem-path "remote", no working tree, no credentials (both
    /// repos are already on this same storage root). `source_ref`/
    /// `dest_ref` are full ref names (e.g. `refs/heads/main`,
    /// `refs/mr-source/<uuid>`) — this is a thin wrapper over `git fetch`'s
    /// own refspec syntax, not a branch-name-only convenience method.
    async fn import_ref(&self, target_id: RepoId, source_id: RepoId, source_ref: &str, dest_ref: &str) -> Result<Oid> {
        let target_dir = self.storage.repo_dir(target_id);
        let source_dir = self.storage.repo_dir(source_id);

        let refspec = format!("{source_ref}:{dest_ref}");
        let output = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "fetch", "--no-tags", "--", source_dir.to_str().ok_or_else(|| Error::Other("source repo path is not valid UTF-8".to_string()))?, &refspec])
            .current_dir(&target_dir)
            .output()
            .await?;
        if !output.status.success() {
            return Err(Error::Other(format!(
                "git fetch {source_dir:?} {refspec} (into {target_dir:?}) failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }

        let rev_parse = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "rev-parse", dest_ref])
            .current_dir(&target_dir)
            .output()
            .await?;
        if !rev_parse.status.success() {
            return Err(Error::Other(format!(
                "git rev-parse {dest_ref} in {target_dir:?} failed after a successful fetch: {}",
                String::from_utf8_lossy(&rev_parse.stderr)
            )));
        }
        Oid::new(String::from_utf8_lossy(&rev_parse.stdout).trim().to_string())
    }

    async fn gc(&self, id: RepoId) -> Result<()> {
        let dir = self.storage.repo_dir(id);
        let output = tokio::process::Command::new("git").args(["--git-dir", ".", "gc"]).current_dir(&dir).output().await?;
        if !output.status.success() {
            return Err(Error::Other(format!("git gc in {dir:?} failed: {}", String::from_utf8_lossy(&output.stderr))));
        }
        Ok(())
    }

    /// Real pull-mirror/fork-sync fetch (P1-8, P3-7): `git fetch` from
    /// `remote_url` directly into this repo's own branch/tag refs. Same
    /// abstraction level as [`GitBackend::update_ref`] — a raw git
    /// primitive, no hooks fired (hooks are a `receive-pack`-specific
    /// mechanism this crate must never depend on, §4.1). The caller
    /// (`apps/server::mirror_scheduler`) is expected to publish the
    /// returned [`FetchReport`]'s ref updates through the same outbox
    /// path a real push uses, if downstream systems (indexer, webhooks)
    /// should see them — this method's only job is the fetch itself.
    ///
    /// `+refs/heads/*:refs/heads/*` and `+refs/tags/*:refs/tags/*` (force
    /// updates, `--prune`): a pull-mirror's local branches/tags are meant
    /// to track the remote's exactly, including deletions — unlike a
    /// normal fetch into a developer's own clone, which never force-moves
    /// their own branches.
    async fn fetch_from_remote(&self, id: RepoId, remote_url: &str, creds: RemoteCredentials) -> Result<FetchReport> {
        let dir = self.storage.repo_dir(id);
        let url = strip_url_userinfo(remote_url);

        let before = self.list_refs(id).await?;

        let mut command = tokio::process::Command::new(&self.git_binary);
        command.args(["-c", "credential.helper=", "--git-dir", ".", "fetch", "--prune", &url, "+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"]).current_dir(&dir);
        let _auth_files = configure_remote_auth(&mut command, &creds, remote_url)?;
        let output = run_mirror_command(&mut command).await?;
        if !output.status.success() {
            return Err(Error::Other(format!(
                "git fetch {} into {dir:?} failed: {}",
                strip_url_userinfo(remote_url),
                sanitized_git_error(&String::from_utf8_lossy(&output.stderr), remote_url, &creds)
            )));
        }

        let after = self.list_refs(id).await?;
        let before_by_name: std::collections::HashMap<&str, &Oid> = before.iter().map(|r| (r.name.as_str(), &r.target)).collect();
        let zero = Oid::new("0".repeat(40)).expect("a zero oid is valid hex, matching this codebase's own ref-creation convention (apps/server::refs::tests::ZERO)");

        let updated_refs = after
            .iter()
            .filter_map(|r| match before_by_name.get(r.name.as_str()) {
                Some(old) if **old == r.target => None,
                Some(old) => Some(RefUpdate { name: r.name.clone(), old: (*old).clone(), new: r.target.clone() }),
                None => Some(RefUpdate { name: r.name.clone(), old: zero.clone(), new: r.target.clone() }),
            })
            .collect();

        Ok(FetchReport { updated_refs, diverged_refs: Vec::new() })
    }

    async fn fetch_from_remote_non_force(&self, id: RepoId, mirror_id: &str, remote_url: &str, creds: RemoteCredentials) -> Result<FetchReport> {
        let dir = self.storage.repo_dir(id);
        let url = strip_url_userinfo(remote_url);
        let before = self.list_refs(id).await?;
        let namespace = format!("refs/mirror/{mirror_id}");
        let refspecs = [
            format!("+refs/heads/*:{namespace}/heads/*"),
            format!("+refs/tags/*:{namespace}/tags/*"),
        ];
        let mut command = tokio::process::Command::new(&self.git_binary);
        command
            .args(["-c", "credential.helper=", "--git-dir", ".", "fetch", "--prune", &url, &refspecs[0], &refspecs[1]])
            .current_dir(&dir);
        let _auth_files = configure_remote_auth(&mut command, &creds, remote_url)?;
        let output = run_mirror_command(&mut command).await?;
        if !output.status.success() {
            return Err(Error::Other(format!(
                "git fetch {} into {dir:?} failed: {}",
                strip_url_userinfo(remote_url),
                sanitized_git_error(&String::from_utf8_lossy(&output.stderr), remote_url, &creds)
            )));
        }

        let fetched = self.list_refs(id).await?;
        let before_by_name: std::collections::HashMap<&str, &Oid> = before.iter().map(|reference| (reference.name.as_str(), &reference.target)).collect();
        let zero = Oid::new("0".repeat(40)).expect("zero is a valid oid");
        let mut updated_refs = Vec::new();
        let mut diverged_refs = Vec::new();
        for fetched_ref in fetched.iter().filter(|reference| reference.name.starts_with(&format!("{namespace}/heads/")) || reference.name.starts_with(&format!("{namespace}/tags/"))) {
            let target_name = if let Some(branch) = fetched_ref.name.strip_prefix(&format!("{namespace}/heads/")) {
                format!("refs/heads/{branch}")
            } else if let Some(tag) = fetched_ref.name.strip_prefix(&format!("{namespace}/tags/")) {
                format!("refs/tags/{tag}")
            } else {
                continue;
            };
            let Some(old_target) = before_by_name.get(target_name.as_str()).copied() else {
                self.update_ref(id, &target_name, zero.clone(), fetched_ref.target.clone()).await?;
                updated_refs.push(RefUpdate { name: target_name, old: zero.clone(), new: fetched_ref.target.clone() });
                continue;
            };
            if *old_target == fetched_ref.target {
                continue;
            }
            if target_name.starts_with("refs/tags/") || !is_ancestor(&self.git_binary, &dir, old_target, &fetched_ref.target).await? {
                diverged_refs.push(target_name);
                continue;
            }
            self.update_ref(id, &target_name, old_target.clone(), fetched_ref.target.clone()).await?;
            updated_refs.push(RefUpdate { name: target_name, old: old_target.clone(), new: fetched_ref.target.clone() });
        }
        diverged_refs.sort();
        Ok(FetchReport { updated_refs, diverged_refs })
    }

    /// Phase 5 (P5-3, geo-replication): the real implementation this
    /// method never had — `MirrorDirection::Push` existed in the schema
    /// since P3-T7 with nothing behind it (`mirror_scheduler.rs`'s own
    /// loop explicitly skips any non-`Pull` row, and `apps/server::mirrors`'
    /// `create_mirror` route only ever constructs `Pull`). Found live
    /// while scoping this phase's own P5-3 task, corrected here rather
    /// than left as an unimplemented placeholder a real caller could
    /// still hit.
    ///
    /// Mirrors `fetch_from_remote`'s own before/after diffing shape,
    /// just aimed at the *remote's* ref list instead of this repo's
    /// local one (`git ls-remote`, since there is no local view of the
    /// far side's refs) — same reasoning, same `RefUpdate` output shape,
    /// so callers (the mirror scheduler, and now a region's own
    /// replication driver) don't need two different result shapes for
    /// what is conceptually the same "these refs moved" report.
    async fn push_to_remote(&self, id: RepoId, remote_url: &str, creds: RemoteCredentials, refspecs: &[RefSpec]) -> Result<PushReport> {
        let dir = self.storage.repo_dir(id);
        let url = strip_url_userinfo(remote_url);

        let before = ls_remote(&self.git_binary, &url, &dir, remote_url, &creds).await?;

        let mut args = vec!["-c".to_string(), "credential.helper=".to_string(), "--git-dir".to_string(), ".".to_string(), "push".to_string(), url.clone()];
        args.extend(refspecs.iter().map(|r| r.0.clone()));

        let mut command = tokio::process::Command::new(&self.git_binary);
        command.args(&args).current_dir(&dir);
        let _auth_files = configure_remote_auth(&mut command, &creds, remote_url)?;
        let output = run_mirror_command(&mut command).await?;
        if !output.status.success() {
            return Err(Error::Other(format!("git push to {url} from {dir:?} failed: {}", sanitized_git_error(&String::from_utf8_lossy(&output.stderr), remote_url, &creds))));
        }

        let after = ls_remote(&self.git_binary, &url, &dir, remote_url, &creds).await?;
        let before_by_name: std::collections::HashMap<&str, &Oid> = before.iter().map(|(name, oid)| (name.as_str(), oid)).collect();
        let zero = Oid::new("0".repeat(40)).expect("a zero oid is valid hex, matching this codebase's own ref-creation convention (apps/server::refs::tests::ZERO)");

        let updated_refs = after
            .iter()
            .filter_map(|(name, oid)| match before_by_name.get(name.as_str()) {
                Some(old) if **old == *oid => None,
                Some(old) => Some(RefUpdate { name: name.clone(), old: (*old).clone(), new: oid.clone() }),
                None => Some(RefUpdate { name: name.clone(), old: zero.clone(), new: oid.clone() }),
            })
            .collect();

        Ok(PushReport { updated_refs })
    }
}

/// `git ls-remote --heads --tags <url>`, parsed into `(ref name, oid)`
/// pairs — the only way to see a *remote's* own current ref state (there
/// is no local copy of it, unlike this repo's own refs). Run from `dir`
/// so a relative/embedded-credential `url` resolves the same way the
/// push/fetch commands above do; `<url> <ref>`-per-line is `ls-remote`'s
/// own real, stable output format, not scraped from human-oriented text.
async fn ls_remote(
    git_binary: &std::path::Path,
    url: &str,
    dir: &std::path::Path,
    original_url: &str,
    credentials: &RemoteCredentials,
) -> Result<Vec<(String, Oid)>> {
    let mut command = tokio::process::Command::new(git_binary);
    command.args(["-c", "credential.helper=", "ls-remote", "--heads", "--tags", url]).current_dir(dir);
    let _auth_files = configure_remote_auth(&mut command, credentials, original_url)?;
    let output = run_mirror_command(&mut command).await?;
    if !output.status.success() {
        return Err(Error::Other(format!(
            "git ls-remote {} failed: {}",
            strip_url_userinfo(original_url),
            sanitized_git_error(&String::from_utf8_lossy(&output.stderr), original_url, credentials)
        )));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (sha, name) = line.split_once('\t')?;
            Some(Oid::new(sha.to_string()).map(|oid| (name.to_string(), oid)))
        })
        .collect::<Result<Vec<_>>>()
}

async fn is_ancestor(git_binary: &std::path::Path, dir: &std::path::Path, ancestor: &Oid, descendant: &Oid) -> Result<bool> {
    let output = tokio::process::Command::new(git_binary)
        .args(["--git-dir", ".", "merge-base", "--is-ancestor", ancestor.as_str(), descendant.as_str()])
        .current_dir(dir)
        .output()
        .await?;
    if output.status.success() {
        Ok(true)
    } else if output.status.code() == Some(1) {
        Ok(false)
    } else {
        Err(Error::Other(format!("git merge-base --is-ancestor failed: {}", String::from_utf8_lossy(&output.stderr))))
    }
}


async fn diff_tree_window<S: RepositoryStorage>(
    backend: &GitBinaryBackend<S>,
    id: RepoId,
    from: Oid,
    to: Oid,
    budget: DiffBudget,
    offset: usize,
    limit: usize,
) -> Result<TreeDiff> {
    let dir = backend.storage.repo_dir(id);
    let repo = gix::open(&dir).map_err(|e| Error::Other(format!("gix failed to open {}: {e}", dir.display())))?;

    let from_tree = resolve_to_tree(&repo, &from)?;
    let to_tree = resolve_to_tree(&repo, &to)?;

    let changes = repo
        .diff_tree_to_tree(Some(&from_tree), Some(&to_tree), None)
        .map_err(|e| Error::Other(format!("tree diff between {from} and {to} failed: {e}")))?;

    let end = offset.saturating_add(limit);
    let mut files = Vec::with_capacity(changes.len());
    let mut remaining = budget.max_content_bytes;
    let mut truncated = false;
    let mut index = 0usize;
    for change in changes {
        let in_window = index >= offset && index < end;
        if let Some(file) = file_change_from_gix(&repo, change, &mut remaining, in_window)? {
            truncated |= file.truncated;
            files.push(file);
            index += 1;
        }
    }

    Ok(TreeDiff { files, truncated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileMode;
    use std::time::Duration;
    use storage::{LocalFilesystemRepositoryStorage, QuorumRepositoryStorage};

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn git_stdout(args: &[&str], cwd: &std::path::Path) -> String {
        let output = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
        assert!(output.status.success(), "git {args:?} in {} failed: {}", cwd.display(), String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[tokio::test]
    async fn guarded_branch_update_rejects_stale_source_or_target() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let dir = storage.repo_dir(id);
        let tree = EMPTY_TREE_OID;
        let base = git_stdout(&["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit-tree", tree, "-m", "base"], &dir).await;
        let head = git_stdout(&["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit-tree", tree, "-p", &base, "-m", "head"], &dir).await;
        let fix = git_stdout(&["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit-tree", tree, "-p", &head, "-m", "fix"], &dir).await;
        let source = "refs/heads/source";
        let target = "refs/heads/target";
        run_git(&["update-ref", source, &head], &dir).await;
        run_git(&["update-ref", target, &base], &dir).await;
        assert_eq!(git_stdout(&["merge-base", source, target], &dir).await, base);
        run_git(&["update-ref", target, &head, &base], &dir).await;
        assert_eq!(git_stdout(&["merge-base", source, target], &dir).await, head);

        let base = Oid::new(base).unwrap();
        let head = Oid::new(head).unwrap();
        let fix = Oid::new(fix).unwrap();
        assert!(backend.update_ref_with_target_guard(id, source, &head, &fix, target, &base).await.is_err());
        assert!(backend.update_ref_with_target_guard(id, source, &base, &fix, target, &head).await.is_err());
        assert_eq!(git_stdout(&["rev-parse", source], &dir).await, head.as_str());

        backend.update_ref_with_target_guard(id, source, &head, &fix, target, &head).await.unwrap();
        assert_eq!(git_stdout(&["rev-parse", source], &dir).await, fix.as_str());
        assert_eq!(git_stdout(&["rev-parse", target], &dir).await, head.as_str());

        let alias = "refs/heads/alias";
        run_git(&["symbolic-ref", alias, target], &dir).await;
        backend.update_ref_with_target_guard(id, alias, &head, &fix, source, &fix).await.unwrap();
        assert_eq!(git_stdout(&["rev-parse", alias], &dir).await, fix.as_str());
        assert_eq!(git_stdout(&["rev-parse", target], &dir).await, head.as_str());
    }

    async fn serve_git_http_connection(
        mut stream: tokio::net::TcpStream,
        project_root: std::path::PathBuf,
        expected_authorization: String,
        authenticated: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        use std::sync::atomic::Ordering;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        let mut reader = BufReader::new(&mut stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).await.is_err() || request_line.is_empty() {
            return;
        }
        let mut authorization = None;
        let mut content_type = String::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.is_err() || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "authorization" => authorization = Some(value.trim().to_owned()),
                    "content-type" => content_type = value.trim().to_owned(),
                    "content-length" => content_length = value.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        if authorization.as_deref() != Some(expected_authorization.as_str()) {
            let _ = stream
                .write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"private-git\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            return;
        }
        authenticated.store(true, Ordering::SeqCst);
        let mut request_parts = request_line.split_whitespace();
        let method = request_parts.next().unwrap_or("GET");
        let target = request_parts.next().unwrap_or("/");
        let (path_info, query) = target.split_once('?').unwrap_or((target, ""));
        let mut body = vec![0; content_length];
        if reader.read_exact(&mut body).await.is_err() {
            return;
        }
        drop(reader);

        let mut child = match tokio::process::Command::new("git")
            .arg("http-backend")
            .env("GIT_PROJECT_ROOT", project_root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("PATH_INFO", path_info)
            .env("QUERY_STRING", query)
            .env("REQUEST_METHOD", method)
            .env("CONTENT_TYPE", content_type)
            .env("CONTENT_LENGTH", content_length.to_string())
            .env("REMOTE_USER", "mirror-user")
            .env("AUTH_TYPE", "Basic")
            .env("SERVER_PROTOCOL", "HTTP/1.1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return,
        };
        if let Some(mut stdin) = child.stdin.take()
            && stdin.write_all(&body).await.is_err()
        {
            return;
        }
        body.fill(0);
        let output = match child.wait_with_output().await {
            Ok(output) if output.status.success() => output.stdout,
            _ => {
                let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                return;
            }
        };
        let split = output.windows(4).position(|window| window == b"\r\n\r\n").map(|index| (index, 4)).or_else(|| {
            output.windows(2).position(|window| window == b"\n\n").map(|index| (index, 2))
        });
        let Some((headers_end, separator_len)) = split else {
            let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            return;
        };
        let cgi_headers = String::from_utf8_lossy(&output[..headers_end]);
        let mut status = "200 OK";
        let mut response_headers = String::new();
        for line in cgi_headers.lines() {
            if let Some((name, value)) = line.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "status" => status = value.trim(),
                    "content-length" | "connection" => {}
                    _ => response_headers.push_str(&format!("{name}: {}\r\n", value.trim())),
                }
            }
        }
        let response_body = &output[headers_end + separator_len..];
        let mut response = format!("HTTP/1.1 {status}\r\n{response_headers}Content-Length: {}\r\nConnection: close\r\n\r\n", response_body.len()).into_bytes();
        response.extend_from_slice(response_body);
        let _ = stream.write_all(&response).await;
    }

    async fn spawn_private_git_http(project_root: std::path::PathBuf) -> (String, tokio::task::JoinHandle<()>, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let expected_authorization = "Basic bWlycm9yLXVzZXI6cHJpdmF0ZS10b2tlbg==".to_owned();
        let authenticated = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let auth_state = authenticated.clone();
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_git_http_connection(stream, project_root.clone(), expected_authorization.clone(), auth_state.clone()));
            }
        });
        (format!("http://{address}/upstream.git"), server, authenticated)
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

    /// P4-3: real git partial-clone support is opt-in server-side, gated
    /// behind these exact two config keys (verified live before this
    /// function existed — see `tasks/phase-4-context.md`'s own kickoff
    /// entry) — a fresh bare repo must have both set, or `--filter=...`
    /// silently degrades to a full clone with no error at all.
    #[tokio::test]
    async fn create_repo_enables_partial_clone_support() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();

        backend.create_repo(id).await.unwrap();

        let dir = storage.repo_dir(id);
        let config = std::fs::read_to_string(dir.join("config")).unwrap();
        assert!(config.contains("allowFilter = true"), "config should have uploadpack.allowFilter set:\n{config}");
        assert!(
            config.contains("allowReachableSHA1InWant = true"),
            "config should have uploadpack.allowReachableSHA1InWant set (needed for the post-clone lazy blob fetch, not just the initial pack):\n{config}"
        );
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
    async fn branch_divergence_matches_the_full_commit_log_it_replaces() {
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
        std::fs::write(work.path().join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-qm", "one"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        run_git(&["checkout", "-qb", "feature"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"two\n").unwrap();
        run_git(&["commit", "-qam", "two"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"three\n").unwrap();
        run_git(&["commit", "-qam", "three"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "feature"], work.path()).await;
        run_git(&["checkout", "-q", "main"], work.path()).await;
        std::fs::write(work.path().join("f.txt"), b"main\n").unwrap();
        run_git(&["commit", "-qam", "main"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;

        let refs = backend.list_refs(id).await.unwrap();
        let tip = |name: &str| refs.iter().find(|r| r.name == name).unwrap().target.clone();
        let main = tip("refs/heads/main");
        let feature = tip("refs/heads/feature");
        let counts = backend.branch_divergence(id, main.clone(), vec![feature.clone()]).await.unwrap();
        let ahead = backend.commit_log(id, Some(main.clone()), feature.clone()).await.unwrap().len() as i64;
        let behind = backend.commit_log(id, Some(feature.clone()), main.clone()).await.unwrap().len() as i64;
        assert_eq!(counts, vec![(ahead, behind)]);
        assert_eq!(counts[0], (2, 1), "feature has two commits main lacks, main has one feature lacks");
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

        let refs = backend.list_refs(id).await.unwrap();
        let real_current = refs[0].target.clone();
        // A real, plausible-but-wrong sha -- deliberately *not* the
        // all-zeros sentinel (that now means "must not exist yet," a
        // different rejection reason entirely, see `update_ref`'s own
        // doc), so this test keeps exercising a genuine CAS mismatch
        // against an existing ref, not the newer "ref already exists"
        // path a zero `old` would hit instead.
        let wrong_old = Oid::new("f".repeat(40)).unwrap();
        let new = Oid::new("1".repeat(40)).unwrap();

        let err = backend
            .update_ref(id, "refs/heads/main", wrong_old, new)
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

        let refs = backend.list_refs(id).await.unwrap();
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

    /// The real git wire-protocol "all-zeros old-oid means create a new
    /// ref" convention, now supported by this trait method too (Phase 7,
    /// 7A's own real need: `propose_file_change` must create a fresh
    /// branch, never overwrite an existing one). Proven both directions:
    /// creating a genuinely new ref succeeds, and the identical call
    /// against a name that already exists is rejected rather than
    /// silently overwriting it.
    #[tokio::test]
    async fn update_ref_with_all_zero_old_creates_a_new_ref_but_refuses_to_overwrite_an_existing_one() {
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
        let commit = refs[0].target.clone();
        let zero = Oid::new("0".repeat(40)).unwrap();

        // A genuinely new ref: must succeed.
        backend.update_ref(id, "refs/heads/proposed", zero.clone(), commit.clone()).await.expect("creating a brand-new ref should succeed");
        let refs_after = backend.list_refs(id).await.unwrap();
        assert!(refs_after.iter().any(|r| r.name == "refs/heads/proposed" && r.target == commit), "the new ref should now exist and point at the requested commit");

        // A second, real commit -- the "already exists" rejection below
        // must fail for a *different* reason than the idempotency
        // short-circuit (`update_ref_is_idempotent_when_already_at_new`'s
        // own case), so `new` here deliberately differs from what's
        // already at `refs/heads/proposed`.
        std::fs::write(work.path().join("g.txt"), b"second\n").unwrap();
        run_git(&["add", "g.txt"], work.path()).await;
        run_git(&["commit", "-m", "c2"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let second_commit = backend.list_refs(id).await.unwrap().iter().find(|r| r.name == "refs/heads/main").unwrap().target.clone();

        // The same "create" call again, same ref name, a different
        // target: must be rejected, not silently overwrite whatever's
        // there -- this is the structural property `propose_file_change`
        // leans on to never clobber an existing branch, protected or not.
        let err = backend.update_ref(id, "refs/heads/proposed", zero, second_commit).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "creating a ref that already exists should be rejected, got {err:?}");
    }

    /// NF-16's own real, found-live bug: `new` all-zero used to write the
    /// literal all-zero sha as the ref's own *target* (a real `Change::
    /// Update`, since nothing distinguished this case before) rather
    /// than actually deleting it — this trait method had simply never
    /// had a real caller needing deletion before `branches::
    /// delete_branch`. Proves the real, fixed behavior: the ref is
    /// genuinely gone from `list_refs`, not left pointing at a
    /// nonexistent object; a stale `old` is CAS-rejected exactly like a
    /// stale update would be; deleting an already-gone ref is a harmless
    /// idempotent no-op, matching `update_ref`'s own established
    /// "duplicate delivery is success" contract for creates/updates.
    #[tokio::test]
    async fn update_ref_with_all_zero_new_deletes_the_ref_for_real() {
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
        run_git(&["checkout", "-q", "-b", "doomed"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "doomed"], work.path()).await;
        let stale_commit = backend.list_refs(id).await.unwrap().iter().find(|r| r.name == "refs/heads/doomed").unwrap().target.clone();

        // A genuinely different, real commit on `doomed` itself -- so the
        // "stale old" used below is a real oid this ref itself once was
        // at, not just a different branch's own unrelated tip (which
        // `main` still happens to share with `doomed`'s first commit
        // here, and would prove nothing about CAS).
        std::fs::write(work.path().join("g.txt"), b"second\n").unwrap();
        run_git(&["add", "g.txt"], work.path()).await;
        run_git(&["commit", "-m", "c2"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "doomed"], work.path()).await;
        let commit = backend.list_refs(id).await.unwrap().iter().find(|r| r.name == "refs/heads/doomed").unwrap().target.clone();
        let zero = Oid::new("0".repeat(40)).unwrap();

        // A stale `old` must be CAS-rejected, not silently accepted.
        let err = backend.update_ref(id, "refs/heads/doomed", stale_commit, zero.clone()).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "a stale old value must reject the delete, got {err:?}");
        assert!(backend.list_refs(id).await.unwrap().iter().any(|r| r.name == "refs/heads/doomed"), "the rejected delete must not have touched the ref");

        backend.update_ref(id, "refs/heads/doomed", commit, zero.clone()).await.expect("a real, CAS-matched delete should succeed");
        let refs_after = backend.list_refs(id).await.unwrap();
        assert!(
            refs_after.iter().all(|r| r.name != "refs/heads/doomed"),
            "the ref must be genuinely gone, not left pointing at the literal all-zero sha: {refs_after:?}"
        );

        // Idempotent: deleting an already-gone ref is success, not an error.
        backend.update_ref(id, "refs/heads/doomed", zero.clone(), zero).await.expect("deleting an already-deleted ref should be a harmless no-op");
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

    // ------------------------------------------------------------------
    // P2-0: merge_trees / create_commit
    // ------------------------------------------------------------------

    /// Runs `scripts/bench/generate_merge_corpus.sh` with `bare_path`
    /// (which must not already exist -- `create_repo` is deliberately
    /// *not* called first, since the script does its own `git init
    /// --bare`) as the target, so this test exercises the exact same
    /// corpus P2-1's gitoxide bench will run against, rather than a
    /// second, independently hand-rolled one in Rust that might not
    /// stress the same cases. The script self-checks the crisscross
    /// scenario's own construction (`git merge-base --all` must return
    /// exactly two) and exits non-zero if it doesn't hold.
    async fn build_merge_corpus(bare_path: &std::path::Path) {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/bench/generate_merge_corpus.sh");
        let output = tokio::process::Command::new("sh")
            .arg(&script)
            .arg(bare_path)
            .output()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", script.display()));
        assert!(
            output.status.success(),
            "generate_merge_corpus.sh failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    async fn scenario_oids(bare_path: &std::path::Path, scenario: &str) -> (Oid, Oid, Oid) {
        let base = rev_parse(bare_path, &format!("{scenario}-base")).await;
        let ours = rev_parse(bare_path, &format!("{scenario}-ours")).await;
        let theirs = rev_parse(bare_path, &format!("{scenario}-theirs")).await;
        (Oid::new(base).unwrap(), Oid::new(ours).unwrap(), Oid::new(theirs).unwrap())
    }

    #[tokio::test]
    async fn merge_trees_produces_a_clean_merge_matching_reference_git() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let bare_path = storage.repo_dir(id);
        build_merge_corpus(&bare_path).await;

        let (base, ours, theirs) = scenario_oids(&bare_path, "clean").await;

        let result = backend.merge_trees(id, base, ours.clone(), theirs.clone(), MergeStrategy::Ort).await.unwrap();
        assert!(result.conflicts.is_empty(), "disjoint-file changes must not conflict: {:?}", result.conflicts);

        // The resulting tree must actually contain both sides' additions
        // -- not just "no conflicts reported", but the real merged content.
        let ls_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "ls-tree", "--name-only", "-r", result.tree.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let names = String::from_utf8_lossy(&ls_tree.stdout);
        assert!(names.contains("shared.txt") && names.contains("ours.txt") && names.contains("theirs.txt"), "merged tree should contain all three files, got: {names}");

        // fsck-clean, the DoD's own wording -- a merge commit pointing at
        // this tree, reachable from a real ref, must pass a real fsck.
        let commit = backend
            .create_commit(id, result.tree, &[ours, theirs], Signature { name: "Test".into(), email: "test@example.com".into() }, "merge clean")
            .await
            .unwrap();
        run_git(&["update-ref", "refs/heads/clean-merged", commit.as_str()], &bare_path).await;
        run_git(&["fsck", "--full", "--strict"], &bare_path).await;
    }

    #[tokio::test]
    async fn merge_trees_reports_conflicts_without_corrupting_anything() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let bare_path = storage.repo_dir(id);
        build_merge_corpus(&bare_path).await;

        let (base, ours, theirs) = scenario_oids(&bare_path, "conflict").await;

        let result = backend.merge_trees(id, base, ours.clone(), theirs.clone(), MergeStrategy::Ort).await.unwrap();
        assert_eq!(result.conflicts, vec!["f.txt".to_string()], "both sides changed the same line of f.txt");

        // A real tree (with conflict markers embedded) is still produced
        // -- git merge-tree's own contract. Confirm it's a genuine,
        // readable tree object (`cat-file -t`/`-p`, not `update-ref` --
        // a ref must point at a commit-ish, not a bare tree, so that's
        // not a meaningful check here).
        let obj_type = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-t", result.tree.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&obj_type.stdout).trim(), "tree");
        run_git(&["cat-file", "-p", result.tree.as_str()], &bare_path).await;

        // And wrapping it in a real commit + fsck is the actually
        // meaningful "not corrupted" proof, the DoD's own wording.
        let commit = backend
            .create_commit(id, result.tree, &[ours, theirs], Signature { name: "Test".into(), email: "test@example.com".into() }, "conflicted merge, kept for inspection")
            .await
            .unwrap();
        run_git(&["update-ref", "refs/heads/conflict-merged", commit.as_str()], &bare_path).await;
        run_git(&["fsck", "--full", "--strict"], &bare_path).await;
    }

    #[tokio::test]
    async fn merge_trees_handles_a_crisscross_history_via_virtual_merge_base_consolidation() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let bare_path = storage.repo_dir(id);
        build_merge_corpus(&bare_path).await;

        let ours = Oid::new(rev_parse(&bare_path, "crisscross-ours").await).unwrap();
        let theirs = Oid::new(rev_parse(&bare_path, "crisscross-theirs").await).unwrap();

        // The realistic usage pattern: a caller doesn't hand-pick a base
        // for a crisscross history, it asks `merge_base` (which the
        // corpus script's own self-check already confirmed has *two*
        // valid candidates here) and merges against whatever comes back.
        let base = backend.merge_base(id, ours.clone(), theirs.clone(), None).await.expect("merge_base must resolve a virtual base even with two real merge-bases");

        let result = backend.merge_trees(id, base, ours, theirs, MergeStrategy::Ort).await.unwrap();
        assert!(result.conflicts.is_empty(), "the crisscross scenario's two sides touch different files, so this should merge cleanly: {:?}", result.conflicts);
    }

    #[tokio::test]
    async fn merge_trees_rejects_the_recursive_strategy_honestly() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let bare_path = storage.repo_dir(id);
        build_merge_corpus(&bare_path).await;

        let (base, ours, theirs) = scenario_oids(&bare_path, "clean").await;
        let err = backend.merge_trees(id, base, ours, theirs, MergeStrategy::Recursive).await.unwrap_err();
        assert!(matches!(err, Error::NotImplemented(_)), "Recursive must be a real, honest NotImplemented, not silently downgraded to Ort, got {err:?}");
    }

    #[tokio::test]
    async fn create_commit_produces_a_real_commit_with_the_given_signature_and_parents() {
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
        let parent1 = rev_parse(work.path(), "main").await;
        let tree = tree_of(work.path(), "main").await;

        std::fs::write(work.path().join("g.txt"), b"other\n").unwrap();
        run_git(&["checkout", "--orphan", "other"], work.path()).await;
        run_git(&["add", "g.txt"], work.path()).await;
        run_git(&["commit", "-m", "other root"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "other"], work.path()).await;
        let parent2 = rev_parse(work.path(), "other").await;

        let signature = Signature { name: "Real Author".to_string(), email: "author@example.com".to_string() };
        let commit = backend
            .create_commit(id, Oid::new(tree.clone()).unwrap(), &[Oid::new(parent1.clone()).unwrap(), Oid::new(parent2.clone()).unwrap()], signature, "a real merge-shaped commit")
            .await
            .unwrap();

        let show = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-p", commit.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&show.stdout);
        assert!(body.contains(&format!("tree {tree}")), "commit should point at the requested tree: {body}");
        assert!(body.contains(&format!("parent {parent1}")), "commit should list the first requested parent: {body}");
        assert!(body.contains(&format!("parent {parent2}")), "commit should list the second requested parent: {body}");
        // Checked as distinct `author`/`committer` lines, not a bare
        // substring match -- a substring check can't tell "only the
        // committer field was set correctly" from "both were," which is
        // exactly the class of bug a broken `GIT_AUTHOR_*` env var (while
        // `GIT_COMMITTER_*` stayed correct) would produce and a plain
        // `contains` would miss (caught by deliberately breaking just
        // `GIT_AUTHOR_NAME` and confirming this exact assertion is what
        // catches it, then reverting).
        assert!(
            body.lines().any(|l| l.starts_with("author Real Author <author@example.com>")),
            "commit's author line should carry the requested identity, not GECOS/config defaults: {body}"
        );
        assert!(
            body.lines().any(|l| l.starts_with("committer Real Author <author@example.com>")),
            "commit's committer line should carry the requested identity, not GECOS/config defaults: {body}"
        );
        assert!(body.contains("a real merge-shaped commit"), "commit message should be exactly what was requested: {body}");
    }

    /// Phase 7, 7A's own missing primitive: a tree built from an existing
    /// one plus a single file edit, with no working tree or checkout
    /// involved. Proves both directions in one test: a brand-new nested
    /// path (`src/new.txt`, exercising git's own "build the intermediate
    /// tree levels automatically" behavior at `write-tree` time) and an
    /// existing file's content actually changing (`f.txt`, replaced, not
    /// duplicated) -- then commits the result and runs a real `git fsck
    /// --full --strict` against it, the same "not just no error, a
    /// genuinely valid object graph" bar `merge_trees`'s own tests hold
    /// themselves to.
    #[tokio::test]
    async fn write_tree_with_file_builds_a_real_tree_with_a_new_and_a_changed_file() {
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
        std::fs::write(work.path().join("f.txt"), b"original\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;

        // First edit: change an existing top-level file.
        let after_edit = backend
            .write_tree_with_files(id, Oid::new(base_commit.clone()).unwrap(), &[FileOp::Write { path: "f.txt".to_string(), mode: FileMode::Regular, content: b"changed\n".to_vec() }])
            .await
            .unwrap();
        // Second edit, stacked on the first tree: add a brand-new file
        // at a nested path that doesn't exist yet in any tree involved.
        let final_tree = backend
            .write_tree_with_files(id, after_edit, &[FileOp::Write { path: "src/new.txt".to_string(), mode: FileMode::Regular, content: b"new file\n".to_vec() }])
            .await
            .unwrap();

        let signature = Signature { name: "Agent".to_string(), email: "agent@example.com".to_string() };
        let commit = backend
            .create_commit(id, final_tree.clone(), &[Oid::new(base_commit).unwrap()], signature, "propose a file change")
            .await
            .unwrap();
        run_git(&["update-ref", "refs/heads/proposed", commit.as_str()], &bare_path).await;

        let ls_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "ls-tree", "-r", "--name-only", final_tree.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let names = String::from_utf8_lossy(&ls_tree.stdout);
        assert!(names.contains("f.txt") && names.contains("src/new.txt"), "expected both the changed and the new file in the tree, got: {names}");

        let f_content = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "show", &format!("{final_tree}:f.txt")])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&f_content.stdout), "changed\n", "the existing file's content should be replaced, not left alone or duplicated");

        let new_content = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "show", &format!("{final_tree}:src/new.txt")])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&new_content.stdout), "new file\n");

        run_git(&["fsck", "--full", "--strict"], &bare_path).await;
    }

    /// NF-23: multiple files staged in **one real call**, not stacked
    /// across several -- a write, a delete, and an executable-mode write
    /// together, proving `write_tree_with_files` really is a batch
    /// primitive (one temp index, one `write-tree`), not just the old
    /// single-file recipe called in a loop by the caller.
    #[tokio::test]
    async fn write_tree_with_files_applies_a_real_batch_in_one_call() {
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
        std::fs::write(work.path().join("keep.txt"), b"keep\n").unwrap();
        std::fs::write(work.path().join("doomed.txt"), b"about to be deleted\n").unwrap();
        run_git(&["add", "keep.txt", "doomed.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;

        let tree = backend
            .write_tree_with_files(
                id,
                Oid::new(base_commit).unwrap(),
                &[
                    FileOp::Write { path: "keep.txt".to_string(), mode: FileMode::Regular, content: b"still here, changed\n".to_vec() },
                    FileOp::Delete { path: "doomed.txt".to_string() },
                    FileOp::Write { path: "run.sh".to_string(), mode: FileMode::Executable, content: b"#!/bin/sh\necho hi\n".to_vec() },
                ],
            )
            .await
            .unwrap();

        let ls_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "ls-tree", "-r", tree.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let listing = String::from_utf8_lossy(&ls_tree.stdout);
        assert!(listing.contains("keep.txt"), "keep.txt should still be present: {listing}");
        assert!(!listing.contains("doomed.txt"), "doomed.txt should have been deleted: {listing}");
        assert!(listing.contains("100755") && listing.contains("run.sh"), "run.sh should carry the executable mode: {listing}");
        assert!(listing.contains("100644"), "keep.txt should still carry the regular mode: {listing}");

        run_git(&["fsck", "--full", "--strict"], &bare_path).await;
    }

    /// NF-23: a symlink write's real git content is its target path, as
    /// plain text -- the exact content a real `ln -s`+`git add` would
    /// hash, and mode `120000` is what makes `git` (and `git fsck`)
    /// treat it as a symlink rather than a literal text file containing
    /// a path string.
    #[tokio::test]
    async fn write_tree_with_files_writes_a_real_symlink() {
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
        std::fs::write(work.path().join("target.txt"), b"real target\n").unwrap();
        run_git(&["add", "target.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;

        let tree = backend
            .write_tree_with_files(id, Oid::new(base_commit).unwrap(), &[FileOp::Write { path: "link.txt".to_string(), mode: FileMode::Symlink, content: b"target.txt".to_vec() }])
            .await
            .unwrap();

        let ls_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "ls-tree", tree.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let listing = String::from_utf8_lossy(&ls_tree.stdout);
        assert!(listing.contains("120000") && listing.contains("link.txt"), "link.txt should carry the symlink mode: {listing}");

        let link_content = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "show", &format!("{tree}:link.txt")])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&link_content.stdout), "target.txt", "the symlink's own blob content should be its literal target path");

        run_git(&["fsck", "--full", "--strict"], &bare_path).await;
    }

    /// NF-23: an invalid op partway through a batch fails the whole call
    /// -- no tree is ever returned for a partially-applied set, since
    /// `write-tree` never runs until every op in `ops` has already
    /// succeeded against the same temp index.
    #[tokio::test]
    async fn write_tree_with_files_rejects_the_whole_batch_on_one_bad_path() {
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
        std::fs::write(work.path().join("f.txt"), b"base\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;

        let result = backend
            .write_tree_with_files(
                id,
                Oid::new(base_commit).unwrap(),
                &[
                    FileOp::Write { path: "ok.txt".to_string(), mode: FileMode::Regular, content: b"fine\n".to_vec() },
                    FileOp::Write { path: "/leading-slash-is-invalid".to_string(), mode: FileMode::Regular, content: b"bad\n".to_vec() },
                ],
            )
            .await;
        assert!(result.is_err(), "a batch with one invalid path must fail as a whole, got {result:?}");
    }

    /// The MCP `propose_file_change` diff-mode gap, closed at the primitive
    /// level: a `Patch` op changes one exact, unique occurrence without the
    /// caller ever having to reproduce the rest of the file.
    #[tokio::test]
    async fn write_tree_with_files_patches_one_unique_occurrence() {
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
        std::fs::write(work.path().join("f.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;

        let tree = backend
            .write_tree_with_files(
                id,
                Oid::new(base_commit).unwrap(),
                &[FileOp::Patch { path: "f.txt".to_string(), mode: FileMode::Regular, old_content: "two".to_string(), new_content: "TWO CHANGED".to_string() }],
            )
            .await
            .unwrap();

        let show = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "show", &format!("{tree}:f.txt")])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&show.stdout), "one\nTWO CHANGED\nthree\n", "only the matched occurrence should change, everything else untouched");
        run_git(&["fsck", "--full", "--strict"], &bare_path).await;
    }

    /// A patch that touches a path an earlier op in the *same* batch
    /// already wrote must see that pending content, not the stale
    /// pre-batch blob -- otherwise two ops in one call would silently
    /// diverge from what a caller who applied them one at a time, in
    /// order, would get.
    #[tokio::test]
    async fn write_tree_with_files_patch_sees_an_earlier_write_in_the_same_batch() {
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
        std::fs::write(work.path().join("f.txt"), "original\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;

        let tree = backend
            .write_tree_with_files(
                id,
                Oid::new(base_commit).unwrap(),
                &[
                    FileOp::Write { path: "f.txt".to_string(), mode: FileMode::Regular, content: b"freshly written\n".to_vec() },
                    FileOp::Patch { path: "f.txt".to_string(), mode: FileMode::Regular, old_content: "freshly written".to_string(), new_content: "and then patched".to_string() },
                ],
            )
            .await
            .unwrap();

        let show = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "show", &format!("{tree}:f.txt")])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&show.stdout), "and then patched\n");
    }

    /// The two real error shapes a caller must be told apart, never
    /// silently guessed: `old_content` absent (the file moved on) and
    /// `old_content` ambiguous (not enough context to be unique).
    #[tokio::test]
    async fn write_tree_with_files_refuses_a_missing_or_ambiguous_patch() {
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
        std::fs::write(work.path().join("f.txt"), "dup\ndup\n").unwrap();
        run_git(&["add", "f.txt"], work.path()).await;
        run_git(&["commit", "-m", "base"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let base_commit = rev_parse(work.path(), "main").await;
        let base_oid = Oid::new(base_commit).unwrap();

        let missing = backend
            .write_tree_with_files(id, base_oid.clone(), &[FileOp::Patch { path: "f.txt".to_string(), mode: FileMode::Regular, old_content: "not present".to_string(), new_content: "x".to_string() }])
            .await;
        assert!(missing.is_err(), "old_content absent from the file must be a real error");

        let ambiguous = backend
            .write_tree_with_files(id, base_oid.clone(), &[FileOp::Patch { path: "f.txt".to_string(), mode: FileMode::Regular, old_content: "dup".to_string(), new_content: "x".to_string() }])
            .await;
        assert!(ambiguous.is_err(), "old_content matching twice must be refused, not silently pick the first");

        let no_such_file = backend
            .write_tree_with_files(id, base_oid, &[FileOp::Patch { path: "nope.txt".to_string(), mode: FileMode::Regular, old_content: "x".to_string(), new_content: "y".to_string() }])
            .await;
        assert!(no_such_file.is_err(), "patching a path that does not exist at base must be a real error, not a silent create");
    }

    /// Phase 7, 7B's own missing primitive: a real checkout on real disk,
    /// no `.git` directory involved. Proven with a real nested directory
    /// (so `tar -x`'s own directory-creation, not just flat file
    /// extraction, is exercised) and a real assertion that no `.git`
    /// leaked into the destination -- `export_worktree`'s own doc
    /// promises "no `.git` directory created at `dest`," worth actually
    /// checking, not just assuming `git archive` behaves that way.
    #[tokio::test]
    async fn export_worktree_checks_out_real_files_with_no_git_directory() {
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
        std::fs::create_dir_all(work.path().join("src")).unwrap();
        std::fs::write(work.path().join("src").join("lib.rs"), b"pub fn hi() {}\n").unwrap();
        std::fs::write(work.path().join("Cargo.toml"), b"[package]\nname = \"fixture\"\n").unwrap();
        run_git(&["add", "-A"], work.path()).await;
        run_git(&["commit", "-m", "c1"], work.path()).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path()).await;
        let commit = rev_parse(work.path(), "main").await;

        let dest = tempfile::tempdir().unwrap();
        backend.export_worktree(id, Oid::new(commit).unwrap(), dest.path()).await.unwrap();

        assert_eq!(std::fs::read_to_string(dest.path().join("src").join("lib.rs")).unwrap(), "pub fn hi() {}\n");
        assert_eq!(std::fs::read_to_string(dest.path().join("Cargo.toml")).unwrap(), "[package]\nname = \"fixture\"\n");
        assert!(!dest.path().join(".git").exists(), "export_worktree must not create a .git directory at dest");
        assert!(!dest.path().join(".export-worktree-archive.tar").exists(), "the intermediate archive file should be cleaned up");
    }

    async fn tree_of(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git")
            .args(["rev-parse", &format!("{rev}^{{tree}}")])
            .current_dir(cwd)
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    // ------------------------------------------------------------------
    // P2-2: squash merges + rebase
    // ------------------------------------------------------------------

    /// A "squash merge" needs no new `GitBackend` method at all -- it's
    /// exactly `merge_trees` (the same call a regular merge makes) wrapped
    /// in a `create_commit` that lists only **one** parent (`ours`) instead
    /// of two. This test is the proof that composition is correct and
    /// really does behave like a squash: the resulting commit's own
    /// history stops at `ours` -- `theirs`' own commits never appear in
    /// `git log`, even though their *content* landed.
    #[tokio::test]
    async fn squash_merge_is_merge_trees_plus_a_single_parent_commit() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let bare_path = storage.repo_dir(id);
        build_merge_corpus(&bare_path).await;

        let (base, ours, theirs) = scenario_oids(&bare_path, "clean").await;
        let merge = backend.merge_trees(id, base, ours.clone(), theirs.clone(), MergeStrategy::Ort).await.unwrap();
        assert!(merge.conflicts.is_empty());

        let squash_commit = backend
            .create_commit(id, merge.tree, std::slice::from_ref(&ours), Signature { name: "Squasher".into(), email: "squash@example.com".into() }, "squash merge of clean-theirs")
            .await
            .unwrap();

        let show = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-p", squash_commit.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&show.stdout);
        let parent_lines: Vec<&str> = body.lines().filter(|l| l.starts_with("parent ")).collect();
        assert_eq!(parent_lines, vec![format!("parent {ours}")], "a squash commit must have exactly one parent (ours), not two: {body}");

        // The content still landed -- theirs.txt exists in the resulting
        // tree -- even though theirs' own commit is nowhere in the log.
        let ls_tree = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "ls-tree", "--name-only", "-r", squash_commit.as_str()])
            .current_dir(&bare_path)
            .output()
            .await
            .unwrap();
        let names = String::from_utf8_lossy(&ls_tree.stdout);
        assert!(names.contains("theirs.txt"), "squash-merged content should be present: {names}");

        run_git(&["update-ref", "refs/heads/squash-check", squash_commit.as_str()], &bare_path).await;
        let log = tokio::process::Command::new("git").args(["--git-dir", ".", "log", "--oneline", "squash-check"]).current_dir(&bare_path).output().await.unwrap();
        let log_text = String::from_utf8_lossy(&log.stdout);
        assert!(!log_text.contains(&theirs.to_string()[..8]), "theirs' own commit must not appear in a squash commit's history: {log_text}");
    }

    /// **The headline P2-2 proof**: our bare-repo-only, no-working-tree
    /// `rebase` must produce a tree **byte-identical** (same tree oid, not
    /// just equivalent-looking content) to what real `git rebase` produces
    /// for the identical operation -- computed here against a real,
    /// independent clone as the reference oracle, not hardcoded, so this
    /// test can't silently drift if the corpus script ever changes.
    #[tokio::test]
    async fn rebase_matches_a_real_git_rebase_reference_oracle() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let bare_path = storage.repo_dir(id);
        build_merge_corpus(&bare_path).await;

        let base = Oid::new(rev_parse(&bare_path, "rebase-base").await).unwrap();
        let upstream = Oid::new(rev_parse(&bare_path, "rebase-upstream").await).unwrap();
        let branch_tip = Oid::new(rev_parse(&bare_path, "rebase-branch").await).unwrap();

        let outcome = backend.rebase(id, upstream.clone(), base.clone(), branch_tip.clone()).await.unwrap();
        let RebaseOutcome::Completed { new_tip } = outcome else {
            panic!("expected a clean rebase to complete, got {outcome:?}");
        };
        let our_tree = tree_of(&bare_path, new_tip.as_str()).await;

        // Reference oracle: an independent real clone, real `git rebase
        // --onto`, over real local branches (not remote-tracking refs --
        // `git rebase`'s <upstream>/<branch> arguments need real local
        // branches to check out and operate on).
        let oracle_clone = tempfile::tempdir().unwrap();
        run_git(&["clone", "-q", bare_path.to_str().unwrap(), oracle_clone.path().to_str().unwrap()], root.path()).await;
        let oc = oracle_clone.path();
        run_git(&["checkout", "-q", "-b", "oracle-branch", &format!("origin/{}", "rebase-branch")], oc).await;
        run_git(&["checkout", "-q", "-b", "oracle-upstream", &format!("origin/{}", "rebase-upstream")], oc).await;
        run_git(&["checkout", "-q", "-b", "oracle-base", &format!("origin/{}", "rebase-base")], oc).await;
        run_git(&["checkout", "-q", "oracle-branch"], oc).await;
        run_git(&["config", "user.email", "oracle@example.com"], oc).await;
        run_git(&["config", "user.name", "Oracle"], oc).await;
        run_git(&["rebase", "--onto", "oracle-upstream", "oracle-base", "oracle-branch"], oc).await;
        let oracle_tree = tree_of(oc, "HEAD").await;

        assert_eq!(our_tree, oracle_tree, "our rebase's final tree must be byte-identical to real `git rebase`'s own result");
    }

    #[tokio::test]
    async fn rebase_stops_at_the_first_conflicting_commit() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        // A minimal, self-contained fixture (not the shared corpus --
        // this needs a specific conflicting shape the corpus's own
        // `conflict` scenario doesn't produce as a *rebase* range).
        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=base"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"base\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "base"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "base"], w).await;
        let base = rev_parse(w, "base").await;

        run_git(&["checkout", "-b", "upstream"], w).await;
        std::fs::write(w.join("f.txt"), b"upstream changed line\n").unwrap();
        run_git(&["commit", "-am", "upstream conflicting change"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "upstream"], w).await;
        let upstream = rev_parse(w, "upstream").await;

        run_git(&["checkout", "-b", "branch", &base], w).await;
        std::fs::write(w.join("f.txt"), b"branch changed line differently\n").unwrap();
        run_git(&["commit", "-am", "branch commit 1 (will conflict)"], w).await;
        let branch_c1 = rev_parse(w, "branch").await;
        std::fs::write(w.join("g.txt"), b"unrelated\n").unwrap();
        run_git(&["add", "g.txt"], w).await;
        run_git(&["commit", "-m", "branch commit 2 (would be fine on its own)"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "branch"], w).await;
        let branch_tip = rev_parse(w, "branch").await;

        let outcome = backend
            .rebase(id, Oid::new(upstream).unwrap(), Oid::new(base).unwrap(), Oid::new(branch_tip).unwrap())
            .await
            .unwrap();
        match outcome {
            RebaseOutcome::ConflictAt { new_tip_before_conflict, conflicting_commit, conflicts } => {
                assert_eq!(new_tip_before_conflict, None, "the very first replayed commit conflicted, so nothing should have completed yet");
                assert_eq!(conflicting_commit.as_str(), branch_c1, "should stop at the first conflicting commit, not a later one");
                assert_eq!(conflicts, vec!["f.txt".to_string()]);
            }
            other => panic!("expected a conflict at the first commit, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn rebase_rejects_a_merge_commit_in_the_replay_range() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=base"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"base\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "base"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "base"], w).await;
        let base = rev_parse(w, "base").await;

        run_git(&["checkout", "-b", "side", &base], w).await;
        std::fs::write(w.join("g.txt"), b"side\n").unwrap();
        run_git(&["add", "g.txt"], w).await;
        run_git(&["commit", "-m", "side commit"], w).await;
        let _side = rev_parse(w, "side").await;

        run_git(&["checkout", "-b", "branch", &base], w).await;
        std::fs::write(w.join("h.txt"), b"branch\n").unwrap();
        run_git(&["add", "h.txt"], w).await;
        run_git(&["commit", "-m", "branch commit"], w).await;
        run_git(&["merge", "--no-edit", "side"], w).await; // a real merge commit, two parents
        run_git(&["push", bare_path.to_str().unwrap(), "branch"], w).await;
        let branch_tip = rev_parse(w, "branch").await;

        let err = backend.rebase(id, Oid::new(base.clone()).unwrap(), Oid::new(base).unwrap(), Oid::new(branch_tip).unwrap()).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "a merge commit mid-range must be a real, honest rejection, not a guessed resolution, got {err:?}");
    }

    // ------------------------------------------------------------------
    // P2-3: diff_tree
    // ------------------------------------------------------------------

    /// Commits `count` text files of `bytes_each` bytes and returns the
    /// pushed tip. Sizes are exact so a budget can be expressed in files.
    async fn seed_files_of_known_size(backend: &GitBinaryBackend<LocalFilesystemRepositoryStorage>, storage: &LocalFilesystemRepositoryStorage, id: RepoId, count: usize, bytes_each: usize) -> Oid {
        backend.create_repo(id).await.unwrap();
        let bare_path = storage.repo_dir(id);
        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        // One 16-byte line repeated, so a budget can be stated in whole
        // files. `DiffLine::content` carries the line without its newline,
        // so materialised line bytes land just under the blob bytes the
        // budget charges -- which is why the budget assertion is `<=`.
        let line = "0123456789abcde\n";
        assert_eq!(line.len(), 16);
        let content = line.repeat(bytes_each / line.len());
        assert_eq!(content.len(), bytes_each);
        for i in 0..count {
            std::fs::write(w.join(format!("f{i}.txt")), &content).unwrap();
        }
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "seed"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        Oid::new(rev_parse(w, "main").await).unwrap()
    }

    fn line_bytes(diff: &TreeDiff) -> usize {
        diff.files.iter().flat_map(|f| f.hunks.iter()).flat_map(|h| h.lines.iter()).map(|l| l.content.len()).sum()
    }

    /// REQ-OPS-010. The whole point is the *peak*: a tree that adds a
    /// vendored dependency directory must not be turned into millions of
    /// per-line `String`s just because someone opened the merge request.
    /// The named trap for this task is a budget enforced after the hunks
    /// already exist — that would keep this assertion green while the
    /// allocation it is supposed to prevent still happens, so the check
    /// below is on content that was never read, not on content that was
    /// read and then dropped.
    #[tokio::test]
    async fn diff_tree_stops_reading_content_once_the_budget_is_spent_but_still_lists_every_file() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let tip = seed_files_of_known_size(&backend, &storage, id, 5, 4096).await;
        let empty_tree = Oid::new(crate::EMPTY_TREE_OID.to_string()).unwrap();

        // Fits two whole files and not a byte of the third.
        let budget = DiffBudget::new(2 * 4096);
        let diff = backend.diff_tree(id, empty_tree.clone(), tip.clone(), budget).await.unwrap();

        let paths: Vec<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["f0.txt", "f1.txt", "f2.txt", "f3.txt", "f4.txt"], "the changed-path list must stay complete regardless of the budget");
        assert!(diff.truncated, "a diff that skipped content must say so");
        assert!(line_bytes(&diff) as u64 <= budget.max_content_bytes, "materialised {} bytes of line content for a {}-byte budget", line_bytes(&diff), budget.max_content_bytes);

        let with_content: Vec<&str> = diff.files.iter().filter(|f| !f.hunks.is_empty()).map(|f| f.path.as_str()).collect();
        assert_eq!(with_content, vec!["f0.txt", "f1.txt"], "content must be read up to the budget and then stop");
        for file in diff.files.iter().filter(|f| f.hunks.is_empty()) {
            assert!(file.truncated, "{} has no hunks and must be marked truncated, otherwise it reads as an unchanged file", file.path);
            assert!(!file.is_binary, "{} was never read, so it must not claim to be binary", file.path);
        }
        for file in diff.files.iter().filter(|f| !f.hunks.is_empty()) {
            assert!(!file.truncated, "{} was returned in full and must not be marked truncated", file.path);
        }
    }

    /// Peak resident set size of this very process, in bytes. `VmHWM` is
    /// the kernel's own high-water mark, which is the only thing that can
    /// answer "was 32 MiB ever resident during this call" — plain RSS
    /// sampled after the call cannot, because a large transient allocation
    /// is handed back to the OS the moment it is dropped and leaves no
    /// trace. (Learned the hard way: the first version of this test sampled
    /// RSS after the call and stayed green with the bug deliberately put
    /// back in.)
    fn self_peak_rss_bytes() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").expect("Linux test host");
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).expect("VmHWM is always present on Linux");
        let kb: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        kb * 1024
    }

    /// Resets `VmHWM` to the current RSS, so the next reading measures the
    /// peak of what happens *after* this call and not of the whole test
    /// binary's history.
    fn reset_peak_rss() {
        std::fs::write("/proc/self/clear_refs", "5").expect("clear_refs is writable for one's own process");
    }

    /// The trap this task names: a budget enforced *after* the hunks are
    /// built keeps every assertion about the returned value green while the
    /// allocation it exists to prevent still happens. The returned value
    /// cannot distinguish the two, so this measures the process instead, and
    /// measures it differentially: the same diff with an unlimited budget is
    /// the control, so a machine where reading 32 MiB somehow costs no
    /// resident memory fails the control rather than passing this silently.
    #[tokio::test]
    async fn over_budget_content_is_never_read_not_read_and_discarded() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let tip = seed_files_of_known_size(&backend, &storage, id, 1, 32 * 1024 * 1024).await;
        let empty_tree = Oid::new(crate::EMPTY_TREE_OID.to_string()).unwrap();

        reset_peak_rss();
        let before_bounded = self_peak_rss_bytes();
        let bounded = backend.diff_tree(id, empty_tree.clone(), tip.clone(), DiffBudget::new(1024)).await.unwrap();
        let bounded_growth = self_peak_rss_bytes().saturating_sub(before_bounded);
        assert!(bounded.truncated && bounded.files[0].truncated && bounded.files[0].hunks.is_empty());

        reset_peak_rss();
        let before_unlimited = self_peak_rss_bytes();
        let unlimited = backend.diff_tree(id, empty_tree, tip, DiffBudget::unlimited()).await.unwrap();
        let unlimited_growth = self_peak_rss_bytes().saturating_sub(before_unlimited);
        assert!(!unlimited.truncated && !unlimited.files[0].hunks.is_empty());

        assert!(
            unlimited_growth > 16 * 1024 * 1024,
            "control failed: reading a 32 MiB blob moved peak RSS by only {unlimited_growth} bytes, so this measurement cannot prove anything about the bounded case"
        );
        assert!(
            bounded_growth < 8 * 1024 * 1024,
            "the over-budget blob was still read: peak RSS grew by {bounded_growth} bytes for a 1 KiB budget (the control read grew it by {unlimited_growth})"
        );
    }

    /// The other half of the same contract: under a budget that fits, the
    /// result is byte-for-byte what it was before the budget existed.
    #[tokio::test]
    async fn diff_tree_within_budget_is_unchanged_and_not_marked_truncated() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let id = repo_id();
        let tip = seed_files_of_known_size(&backend, &storage, id, 3, 4096).await;
        let empty_tree = Oid::new(crate::EMPTY_TREE_OID.to_string()).unwrap();

        let generous = backend.diff_tree(id, empty_tree.clone(), tip.clone(), DiffBudget::new(1024 * 1024)).await.unwrap();
        assert!(!generous.truncated);
        assert_eq!(generous.files.len(), 3);
        assert!(generous.files.iter().all(|f| !f.truncated && !f.hunks.is_empty()));
        let lines: usize = generous.files.iter().flat_map(|f| f.hunks.iter()).map(|h| h.lines.len()).sum();
        assert_eq!(lines, 3 * 256, "every line of every file must still be there");
        assert_eq!(line_bytes(&generous), 3 * 256 * 15, "each line keeps its full content, minus the newline");

        let unlimited = backend.diff_tree(id, empty_tree, tip, DiffBudget::unlimited()).await.unwrap();
        assert_eq!(unlimited, generous, "an explicit unlimited budget and a budget that simply fits must agree");
    }

    // ------------------------------------------------------------------
    // REQ-OPS-011: diff_tree_paths
    // ------------------------------------------------------------------

    /// Structural correctness: `diff_tree_paths` must agree with
    /// `diff_tree`'s own path/kind/oid composition (including rename
    /// detection), for a real commit pair exercising every change kind --
    /// it is a cheaper way to compute the same composition, not a
    /// different one.
    #[tokio::test]
    async fn diff_tree_paths_agrees_with_diff_tree_on_composition_across_every_change_kind() {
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

        std::fs::write(w.join("modified.txt"), b"line one\nline two\n").unwrap();
        std::fs::write(w.join("deleted.txt"), b"will be deleted\n").unwrap();
        std::fs::write(w.join("old_name.txt"), b"renamed content, unchanged\nsecond line\nthird line\nfourth line\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = Oid::new(rev_parse(w, "main").await).unwrap();

        std::fs::write(w.join("modified.txt"), b"line one\nline TWO CHANGED\n").unwrap();
        std::fs::remove_file(w.join("deleted.txt")).unwrap();
        run_git(&["mv", "old_name.txt", "new_name.txt"], w).await;
        std::fs::write(w.join("added.txt"), b"brand new file\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = Oid::new(rev_parse(w, "main").await).unwrap();

        let full = backend.diff_tree(id, c1.clone(), c2.clone(), DiffBudget::unlimited()).await.unwrap();
        assert_eq!(full.files.len(), 4, "sanity: this commit pair must exercise all four kinds, got {:?}", full.files.iter().map(|f| &f.path).collect::<Vec<_>>());

        let paths_only = backend.diff_tree_paths(id, c1, c2).await.unwrap();

        assert_eq!(paths_only.len(), full.files.len());
        for (path_change, file_change) in paths_only.iter().zip(full.files.iter()) {
            assert_eq!(path_change.path, file_change.path);
            assert_eq!(path_change.kind, file_change.kind, "path {}", path_change.path);
            assert_eq!(path_change.old_oid, file_change.old_oid, "path {}", path_change.path);
            assert_eq!(path_change.new_oid, file_change.new_oid, "path {}", path_change.path);
        }
    }

    /// The whole point (REQ-OPS-011's own cost language): unlike a
    /// [`DiffBudget::new(0)`] call to `diff_tree`, which still reads every
    /// changed blob's *header* to price it against the budget,
    /// `diff_tree_paths` must never touch blob content or headers at all.
    /// Same differential-RSS discipline as `over_budget_content_is_never_
    /// read_not_read_and_discarded`: a large blob addition is the control
    /// (must genuinely move peak RSS), and `diff_tree_paths` over the same
    /// commit pair must not.
    #[tokio::test]
    async fn diff_tree_paths_never_reads_any_blob_content() {
        let root = tempfile::tempdir().unwrap();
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

    /// A whole moved directory must arrive as its moved files, not as the
    /// directory itself. Live 2026-12-03: archiving an OpenSpec change moved
    /// `openspec/changes/<slug>` into `archive/`, and the MR diff listed
    /// `openspec/changes/<slug>`, `.../evidence` and `.../specs` as binary
    /// files with no hunks.
    #[tokio::test]
    async fn a_moved_directory_is_reported_as_its_files_not_as_a_directory() {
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

        std::fs::create_dir_all(w.join("openspec/changes/foo/evidence")).unwrap();
        std::fs::write(w.join("openspec/changes/foo/proposal.md"), b"# Proposal\n").unwrap();
        std::fs::write(w.join("openspec/changes/foo/tasks.md"), b"- [x] 1.1 done\n").unwrap();
        std::fs::write(w.join("openspec/changes/foo/evidence/proof.md"), b"proof\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::create_dir_all(w.join("openspec/changes/archive")).unwrap();
        run_git(&["mv", "openspec/changes/foo", "openspec/changes/archive/2026-12-03-foo"], w).await;
        run_git(&["commit", "-m", "archive the change"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let diff = backend.diff_tree(id, Oid::new(c1.clone()).unwrap(), Oid::new(c2.clone()).unwrap(), DiffBudget::unlimited()).await.unwrap();
        let paths: Vec<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths.len(), 3, "the three moved files, no directory entries: {paths:?}");
        for bogus in [
            "openspec",
            "openspec/changes",
            "openspec/changes/foo",
            "openspec/changes/foo/evidence",
            "openspec/changes/archive",
            "openspec/changes/archive/2026-12-03-foo",
            "openspec/changes/archive/2026-12-03-foo/evidence",
        ] {
            assert!(!paths.contains(&bogus), "a directory must never be a changed entry, got {paths:?}");
        }
        assert!(diff.files.iter().all(|f| !f.is_binary), "moved markdown is not binary: {paths:?}");

        let structural = backend.diff_tree_paths(id, Oid::new(c1).unwrap(), Oid::new(c2).unwrap()).await.unwrap();
        let structural_paths: Vec<&str> = structural.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(structural_paths, paths, "both diff surfaces agree on the moved files");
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

    /// Adoption asks "which commits on this branch's own line touched this
    /// file". A branch commit that touched it arrives at the merge, so the
    /// merge commit is a hit and the branch's own commit is not: the walk
    /// stays on first parents.
    #[tokio::test]
    async fn first_parent_commits_touching_path_stays_on_the_branch_line() {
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

        std::fs::write(w.join("tasks.md"), b"one\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "touch tasks"], w).await;
        let first = Oid::new(rev_parse(w, "main").await).unwrap();

        std::fs::write(w.join("other.txt"), b"x\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "unrelated"], w).await;

        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(w.join("tasks.md"), b"one\ntwo\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "branch touches tasks"], w).await;
        run_git(&["checkout", "main"], w).await;
        run_git(&["merge", "--no-ff", "-m", "merge feature", "feature"], w).await;
        let merge = Oid::new(rev_parse(w, "main").await).unwrap();

        std::fs::write(w.join("tasks.md"), b"one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "touch tasks again"], w).await;
        let latest = Oid::new(rev_parse(w, "main").await).unwrap();
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;

        let touching = backend.first_parent_commits_touching_path(id, latest.clone(), "tasks.md").await.unwrap();
        assert_eq!(touching, vec![latest, merge, first], "newest first, and the feature branch's own commit is not on the first-parent line");

        std::mem::forget(root);
        std::mem::forget(work);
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

    #[tokio::test]
    async fn diff_tree_page_loads_one_window_of_content_and_keeps_the_whole_list() {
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
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(w.join(name), format!("{name}\n")).unwrap();
        }
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-qm", "three files"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let tip = Oid::new(rev_parse(w, "main").await).unwrap();
        let empty = Oid::new(crate::EMPTY_TREE_OID.to_string()).unwrap();

        let first = backend.diff_tree_page(id, empty.clone(), tip.clone(), DiffBudget::default(), 0, 1).await.unwrap();
        let second = backend.diff_tree_page(id, empty.clone(), tip.clone(), DiffBudget::default(), 1, 1).await.unwrap();
        assert_eq!(first.files.len(), 3, "every page carries the complete path list");
        assert_eq!(second.files.len(), 3);
        assert_eq!(first.files.iter().filter(|f| !f.hunks.is_empty()).count(), 1, "one window, one file's content");
        assert_eq!(first.files.iter().filter(|f| f.truncated).count(), 2, "files outside the window are marked, not read");
        let first_loaded = first.files.iter().find(|f| !f.hunks.is_empty()).unwrap().path.clone();
        let second_loaded = second.files.iter().find(|f| !f.hunks.is_empty()).unwrap().path.clone();
        assert_ne!(first_loaded, second_loaded, "the next window advances to the next file");
    }

}
