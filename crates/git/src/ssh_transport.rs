//! Serves git-over-SSH (`git-upload-pack`/`git-receive-pack`) by shelling
//! out to the real `git` binary directly against the SSH channel's own
//! bidirectional stream (P3-6, `P3-T6`) — the second real transport
//! alongside [`crate::smart_http`]'s CGI bridge to `git http-backend`,
//! and in a real sense simpler than it: the classic git-over-SSH
//! convention *is* "invoke `git-upload-pack '<path>'` as the SSH exec
//! command and pipe the channel straight onto the subprocess's stdio,"
//! no CGI request/response framing needed at all.
//!
//! **Reuses [`crate::smart_http::HookCallbacks`] unchanged** — that
//! struct was already transport-agnostic (see its own doc): a
//! `receive-pack` child process's installed hooks (`pre-receive`,
//! `post-receive`, `reference-transaction`) fire identically regardless
//! of whether `receive-pack` was invoked via `http-backend` CGI or
//! directly over an SSH channel, since the hook shell scripts
//! (`git_binary.rs`) only ever read the `APP_INTERNAL_*` env vars this
//! module sets on the child process the exact same way `smart_http.rs`
//! already does.
//!
//! **Deliberately not axum/russh types either** — same reasoning as
//! `smart_http.rs`: this crate must never depend on a web framework or an
//! SSH server implementation (forbidden edge, §4.1). `apps/server`'s SSH
//! server owns the actual `russh` `Handler` and the auth/authz/lease
//! orchestration; this module's only job is spawning the right child
//! process with the right environment and handing back its piped stdio
//! for the caller to pump.
//!
//! **No `GIT_HTTP_EXPORT_ALL`/`http.receivepack` gating** — those are
//! HTTP-transport-specific (`git http-backend`'s own access-control
//! knobs). The classic SSH/local invocation of `git-upload-pack`/
//! `git-receive-pack` has no analogous built-in gate at all; *who* may
//! clone or push is entirely the platform's own authz layer's job
//! (`apps/server::ssh_server`, checked before this is ever called), the
//! same division of responsibility `smart_http.rs`'s own doc already
//! establishes for the HTTP path.

use crate::smart_http::HookCallbacks;
use std::path::Path;
use std::process::Stdio;
use tokio::process::{Child, Command};

/// Which git-over-SSH service the client's exec command named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshGitService {
    UploadPack,
    ReceivePack,
}

impl SshGitService {
    /// Parses the SSH exec command a real git client sends —
    /// `git-upload-pack '/path/to/repo.git'` or `git upload-pack
    /// '/path/to/repo.git'` (both forms are real: OpenSSH's own
    /// `git-shell` historically required the hyphenated form, but modern
    /// git clients send either depending on version/config) — into the
    /// service and the repo path the client asked for. Returns `None` for
    /// anything else (a real client never sends `git-upload-pack` without
    /// exactly one single-quoted argument, so anything that doesn't match
    /// this shape is rejected as a malformed/unsupported command, not
    /// guessed at).
    pub fn parse_exec_command(command: &str) -> Option<(Self, String)> {
        let command = command.trim();
        let (service, rest) = if let Some(rest) = command.strip_prefix("git-upload-pack ") {
            (SshGitService::UploadPack, rest)
        } else if let Some(rest) = command.strip_prefix("git upload-pack ") {
            (SshGitService::UploadPack, rest)
        } else if let Some(rest) = command.strip_prefix("git-receive-pack ") {
            (SshGitService::ReceivePack, rest)
        } else if let Some(rest) = command.strip_prefix("git receive-pack ") {
            (SshGitService::ReceivePack, rest)
        } else {
            return None;
        };

        let rest = rest.trim();
        let path = rest.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))?;
        if path.is_empty() {
            return None;
        }
        Some((service, path.to_string()))
    }
}

/// Spawns `git upload-pack <dir>` / `git receive-pack <dir>` with the
/// same `HookCallbacks` env vars `smart_http::serve_smart_http` sets on
/// its own CGI child, and piped stdin/stdout/stderr — the caller (an SSH
/// server's exec-channel handler) owns pumping bytes between this
/// process's stdio and the real SSH channel for the life of the session;
/// this function's only job is spawning it correctly.
pub fn spawn_git_over_ssh(repo_dir: &Path, service: SshGitService, callbacks: &HookCallbacks<'_>) -> std::io::Result<Child> {
    let mut cmd = Command::new("git");
    match service {
        SshGitService::UploadPack => cmd.arg("upload-pack"),
        SshGitService::ReceivePack => cmd.arg("receive-pack"),
    };
    cmd.arg(repo_dir);
    cmd.env("APP_INTERNAL_CALLBACK_URL", callbacks.post_receive);
    cmd.env("APP_INTERNAL_REF_CALLBACK_URL", callbacks.reference_transaction);
    cmd.env("APP_INTERNAL_FENCE_URL", callbacks.fence_check);
    cmd.env("APP_INTERNAL_BRANCH_PROTECTION_URL", callbacks.branch_protection_check);
    cmd.env("APP_INTERNAL_PUSHER_SUBJECT", callbacks.pusher_subject);
    cmd.env("APP_INTERNAL_CLIENT_CERT", callbacks.client_cert_path);
    cmd.env("APP_INTERNAL_CLIENT_KEY", callbacks.client_key_path);
    cmd.env("APP_INTERNAL_CA_CERT", callbacks.ca_cert_path);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_hyphenated_form() {
        let (service, path) = SshGitService::parse_exec_command("git-upload-pack '/acme/repo.git'").unwrap();
        assert_eq!(service, SshGitService::UploadPack);
        assert_eq!(path, "/acme/repo.git");
    }

    #[test]
    fn parses_the_spaced_form() {
        let (service, path) = SshGitService::parse_exec_command("git receive-pack '/acme/repo.git'").unwrap();
        assert_eq!(service, SshGitService::ReceivePack);
        assert_eq!(path, "/acme/repo.git");
    }

    #[test]
    fn rejects_an_unquoted_path() {
        assert!(SshGitService::parse_exec_command("git-upload-pack /acme/repo.git").is_none());
    }

    #[test]
    fn rejects_an_empty_path() {
        assert!(SshGitService::parse_exec_command("git-upload-pack ''").is_none());
    }

    #[test]
    fn rejects_an_unrelated_command() {
        assert!(SshGitService::parse_exec_command("rm -rf /").is_none());
        assert!(SshGitService::parse_exec_command("").is_none());
    }

    fn unused_callbacks() -> HookCallbacks<'static> {
        HookCallbacks {
            post_receive: "http://127.0.0.1:0/unused",
            reference_transaction: "http://127.0.0.1:0/unused",
            fence_check: "http://127.0.0.1:0/unused",
            branch_protection_check: "http://127.0.0.1:0/unused",
            pusher_subject: "unused",
            client_cert_path: "/unused",
            client_key_path: "/unused",
            ca_cert_path: "/unused",
        }
    }

    /// Drives real `upload-pack` against a real bare repo -- proving the
    /// spawned child actually speaks the real git wire protocol (a real
    /// pkt-line ref advertisement on its stdout), not just that a process
    /// started.
    #[tokio::test]
    async fn upload_pack_against_a_real_bare_repo_advertises_real_refs() {
        let root = tempfile::tempdir().unwrap();
        let repo_dir = root.path().join("sshtest.git");
        let status = tokio::process::Command::new("git")
            .args(["init", "--bare", "--initial-branch=main", "sshtest.git"])
            .current_dir(root.path())
            .status()
            .await
            .unwrap();
        assert!(status.success());

        let mut child = spawn_git_over_ssh(&repo_dir, SshGitService::UploadPack, &unused_callbacks()).unwrap();
        drop(child.stdin.take()); // no wants/haves -- just read the initial advertisement
        let output = child.wait_with_output().await.unwrap();

        // A client disconnecting right after the advertisement (no
        // want/have negotiation) is exactly what real `git upload-pack`
        // considers an abrupt hangup -- confirmed against a real `git
        // upload-pack repo.git < /dev/null` invocation directly: it exits
        // 128 with "fatal: the remote end hung up unexpectedly" on
        // stderr, *after* already writing a real, valid advertisement to
        // stdout. The advertisement's real content is what this test
        // actually verifies; the non-zero exit is expected, not a bug.
        assert!(
            output.stdout.len() >= 4 && output.stdout[..4].iter().all(|b| b.is_ascii_hexdigit()),
            "expected real pkt-line framing, got {:?} (stderr: {})",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
