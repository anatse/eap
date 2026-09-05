//! Serves git Smart HTTP (clone/fetch/push) by shelling out to `git
//! http-backend` as a CGI subprocess — one process per request, the
//! launch-time transport engine chosen in `ARCHITECTURE.md` §6 ("git
//! binary primary, gitoxide plumbing adopted incrementally"). This module
//! is a faithful CGI bridge: it does not interpret the git protocol
//! itself, it only translates a generic request/response shape <-> CGI
//! env vars / stdio.
//!
//! Moved out of `apps/server/src/git_http.rs` (P0-2/P0-3) as P1-1's
//! crate-boundary extraction — no behavior change. Deliberately **not**
//! expressed as `GitBackend` trait methods (see `lib.rs`'s module doc):
//! this is a full protocol pass-through, not typed wants/haves calls.
//! Deliberately **not** axum types either, so this crate never depends on
//! a web framework — `apps/server`'s git HTTP route does the thin
//! axum-Request/Response <-> [`CgiRequest`]/[`CgiResponse`] translation,
//! and does its own auth-gate check (via `auth`) *before* calling this,
//! since `git` must never depend on `auth` (forbidden edge, §4.1).
//!
//! **PFIX-2 (Phase FIX, Finding 4):** this used to take a flat
//! `GIT_PROJECT_ROOT` plus the raw wildcard URL path and let `git
//! http-backend` resolve the repo directory itself, entirely inside the
//! `git` subprocess — meaning `RepositoryStorage`'s hashed-fanout layout
//! (`crates/storage`) was invisible to the actual serving path, and a
//! `ForkAwareRepositoryStorage` decorator (P1-8) could never be consulted
//! here. Now the **caller** resolves the repo directory (via
//! `RepositoryStorage::repo_dir`) before calling in — this module only
//! translates that already-resolved directory into the
//! `GIT_PROJECT_ROOT`/`PATH_INFO` pair `http-backend` expects (its
//! project-name-then-suffix resolution rule, unchanged — we just point it
//! at the resolved directory's parent instead of a flat root).

use std::path::Path;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub struct CgiRequest<'a> {
    pub method: &'a str,
    /// The URL path *after* the repo identifier — e.g. `"info/refs"`,
    /// `"git-upload-pack"` — no leading slash. The caller has already
    /// resolved which repo this request targets (that's what `repo_dir`
    /// is) and stripped that part off.
    pub remainder: &'a str,
    pub query: Option<&'a str>,
    pub content_type: Option<&'a str>,
    /// The request's own `Content-Encoding` header, verbatim (e.g.
    /// `"gzip"`) — forwarded to `git http-backend` as `HTTP_CONTENT_ENCODING`
    /// below, the standard CGI env var name for it, so *git's own* CGI
    /// implementation gunzips the body itself. Found live: a real git
    /// client (2.55) gzips large `git-upload-pack`/`git-receive-pack`
    /// request bodies unprompted (this repo's own ~200+ refs push every
    /// fetch negotiation past that size) -- with this field previously
    /// missing, that raw compressed body reached `http-backend` un-
    /// decompressed and un-announced, which read it as malformed pkt-line
    /// framing ("bad line length character") and aborted every such
    /// request. `body` itself is never decompressed here -- git's own
    /// http-backend already does this correctly and safely (it is the
    /// real reason git clients feel free to send gzip bodies at all), so
    /// there is no separate decompression/bomb-limit logic to get right
    /// on this side of the pipe.
    pub content_encoding: Option<&'a str>,
    pub body: &'a [u8],
}

pub struct CgiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl CgiResponse {
    fn error(status: u16, message: &str) -> Self {
        Self { status, headers: Vec::new(), body: message.as_bytes().to_vec() }
    }
}

/// Where each installed git hook POSTs back to. Passed down as env vars on
/// the `http-backend` subprocess, which inherits them through
/// `receive-pack` into the hooks themselves (see `git_binary`'s hook
/// scripts). A struct rather than positional arguments because there are
/// now two and they are easy to transpose.
pub struct HookCallbacks<'a> {
    /// `post-receive` → publishes `RepositoryUpdated` via the outbox (P0-5, PFIX-4).
    pub post_receive: &'a str,
    /// `reference-transaction` → mirrors committed refs into the `REF`
    /// read-model (PFIX-3). Observation only; never gates a push.
    pub reference_transaction: &'a str,
    /// `pre-receive` → the write-lease fencing check (cross-architecture
    /// review Finding 4, 2026-07-29). Unlike the two above, a non-2xx
    /// response here makes the hook script veto the entire push — see
    /// `git_binary`'s `PRE_RECEIVE_HOOK` doc.
    pub fence_check: &'a str,
    /// `pre-receive` → the branch-protection check (P1-7), called right
    /// after `fence_check` passes. Same veto power, same reason: this is
    /// `pre-receive`, the one hook that can still reject the push.
    pub branch_protection_check: &'a str,
    /// The identity `git_http::handler` already authenticated and
    /// authorized `write` for, before spawning this subprocess — passed
    /// through so the branch-protection check can ask the authorizer one
    /// more question (does this identity hold `admin`, the documented
    /// override) without re-deriving who is pushing from scratch.
    pub pusher_subject: &'a str,
    /// mTLS client credentials the hook scripts present to the URLs
    /// above (cross-architecture review Finding 1, 2026-07-28 — these
    /// endpoints used to accept unauthenticated callers). File paths, not
    /// PEM contents: the consumer is `curl` inside a POSIX shell script,
    /// which only takes `--cert`/`--key`/`--cacert` as paths. `git` itself
    /// never reads these — it only forwards them into the hook's
    /// environment, the same way it already forwards the callback URLs —
    /// so this crate stays ignorant of what mTLS or `rustls` even are.
    pub client_cert_path: &'a str,
    pub client_key_path: &'a str,
    pub ca_cert_path: &'a str,
}

/// `repo_dir` is the already-resolved bare-repo directory (`RepositoryStorage::repo_dir`'s
/// output — hashed-fanout as of PFIX-2); `callbacks` are where the installed
/// hooks POST back to on a successful push.
pub async fn serve_smart_http(
    repo_dir: &Path,
    callbacks: &HookCallbacks<'_>,
    req: CgiRequest<'_>,
) -> CgiResponse {
    if req.remainder.contains("..") {
        return CgiResponse::error(400, "invalid repository path");
    }

    // `http-backend` resolves `GIT_PROJECT_ROOT + <project-name-prefix of
    // PATH_INFO>` to a repo directory itself — we already know the exact
    // directory (the caller resolved it via `RepositoryStorage`), so we
    // hand back exactly the parent/leaf split that makes http-backend's
    // own resolution land on that same directory, rather than relying on
    // a flat root + human-typed path the way Phase 0 did.
    let Some(project_root) = repo_dir.parent() else {
        return CgiResponse::error(500, "repo directory has no parent");
    };
    let Some(repo_name) = repo_dir.file_name().and_then(|n| n.to_str()) else {
        return CgiResponse::error(500, "repo directory has no valid name");
    };

    let mut cmd = Command::new("git");
    cmd.arg("http-backend");
    cmd.env("GIT_PROJECT_ROOT", project_root);
    cmd.env("GIT_HTTP_EXPORT_ALL", "1");
    // `git http-backend` refuses git-receive-pack (push) over HTTP unless
    // the repo's own config sets `http.receivepack = true` — a sensible
    // git default. Overridden centrally via GIT_CONFIG_* env vars
    // (propagates to the receive-pack subprocess http-backend spawns)
    // rather than requiring every repo on disk to carry that config —
    // *who* is allowed to push is the auth/authz layer's job
    // (`apps/server`, calling into `auth`), not git's.
    cmd.env("GIT_CONFIG_COUNT", "1");
    cmd.env("GIT_CONFIG_KEY_0", "http.receivepack");
    cmd.env("GIT_CONFIG_VALUE_0", "true");
    cmd.env("APP_INTERNAL_CALLBACK_URL", callbacks.post_receive);
    cmd.env("APP_INTERNAL_REF_CALLBACK_URL", callbacks.reference_transaction);
    cmd.env("APP_INTERNAL_FENCE_URL", callbacks.fence_check);
    cmd.env("APP_INTERNAL_BRANCH_PROTECTION_URL", callbacks.branch_protection_check);
    cmd.env("APP_INTERNAL_PUSHER_SUBJECT", callbacks.pusher_subject);
    cmd.env("APP_INTERNAL_CLIENT_CERT", callbacks.client_cert_path);
    cmd.env("APP_INTERNAL_CLIENT_KEY", callbacks.client_key_path);
    cmd.env("APP_INTERNAL_CA_CERT", callbacks.ca_cert_path);
    cmd.env("PATH_INFO", format!("/{repo_name}/{}", req.remainder));
    cmd.env("REQUEST_METHOD", req.method);
    cmd.env("QUERY_STRING", req.query.unwrap_or(""));
    cmd.env("CONTENT_LENGTH", req.body.len().to_string());
    if let Some(ct) = req.content_type {
        cmd.env("CONTENT_TYPE", ct);
    }
    if let Some(ce) = req.content_encoding {
        cmd.env("HTTP_CONTENT_ENCODING", ce);
    }
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "failed to spawn git http-backend");
            return CgiResponse::error(500, "failed to start git http-backend");
        }
    };

    // Write the request body *concurrently* with draining stdout/stderr
    // (`wait_with_output` below), not sequentially before it — P4-3 found
    // this the hard way: every push this codebase's own test suite had
    // ever exercised before was small enough (well under a pipe's ~64KB
    // OS buffer on Linux) that writing the whole body first, then
    // reading output, never mattered. A real multi-megabyte push (P4-3's
    // own partial-clone fixture, three real ~3MB blobs) deadlocked
    // outright: `git receive-pack` (which `http-backend` execs for a
    // push) reads its input and writes progress/status output to stdout
    // *as it goes*, not "read everything, then respond" — once this
    // process's own stdin-write filled the pipe buffer and blocked
    // (nothing draining stdout yet, since that only happened *after*
    // this `await` returned), and the child's own stdout pipe filled and
    // blocked it right back (nothing reading it either), neither side
    // could make progress. `tokio::join!` runs both halves on the same
    // task, so the child's stdout/stderr keep draining while its stdin
    // is still being fed, exactly as CGI's own duplex-pipe contract
    // assumes. `stdin` drops (closing the pipe, signaling EOF) as soon
    // as the write future itself completes, same as before.
    let stdin = child.stdin.take();
    let body = req.body;
    let write_body = async move {
        if let Some(mut stdin) = stdin {
            stdin.write_all(body).await
        } else {
            Ok(())
        }
    };
    let (write_result, output_result) = tokio::join!(write_body, child.wait_with_output());
    if let Err(e) = write_result {
        tracing::error!(error = %e, "failed to write request body to git http-backend");
        return CgiResponse::error(500, "failed to write request body");
    }
    let output = match output_result {
        Ok(o) => o,
        Err(e) => {
            tracing::error!(error = %e, "git http-backend process failed");
            return CgiResponse::error(500, "git http-backend process failed");
        }
    };

    if !output.status.success() {
        // Not necessarily fatal — http-backend can exit non-zero on a
        // well-formed 4xx (e.g. unknown repo) while still writing a valid
        // CGI response to stdout. Log it; let parse_cgi_response decide.
        tracing::warn!(
            status = ?output.status,
            stderr = %String::from_utf8_lossy(&output.stderr),
            "git http-backend exited non-zero"
        );
    }

    parse_cgi_response(&output.stdout)
}

/// Parses a CGI-style response (headers, blank line, body) into a
/// [`CgiResponse`]. `git http-backend` emits a `Status:` header for
/// non-200 responses; its absence means 200 OK, per the CGI convention.
fn parse_cgi_response(raw: &[u8]) -> CgiResponse {
    let separator = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)));

    let Some((split_at, sep_len)) = separator else {
        tracing::error!(output_len = raw.len(), "git http-backend output had no header/body separator");
        return CgiResponse::error(500, "malformed CGI response from git http-backend");
    };

    let header_bytes = &raw[..split_at];
    let body = raw[split_at + sep_len..].to_vec();

    let mut status = 200u16;
    let mut headers = Vec::new();

    for line in header_bytes.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let name = String::from_utf8_lossy(&line[..colon]).trim().to_string();
        let value = String::from_utf8_lossy(&line[colon + 1..]).trim().to_string();

        if name.eq_ignore_ascii_case("status") {
            // "200 OK" / "404 Not Found" — take the leading numeric code.
            if let Some(code) = value.split_whitespace().next().and_then(|s| s.parse::<u16>().ok()) {
                status = code;
            }
            continue; // "Status" is a CGI-ism, not a real HTTP header.
        }

        headers.push((name, value));
    }

    CgiResponse { status, headers, body }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neither test below pushes, so no hook ever fires — the URLs only
    /// have to be present and well-formed.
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

    /// Drives the real `git` CLI against a real bound-repo-root, same
    /// spirit as Phase 0's `git_clone_over_smart_http_succeeds` — proving
    /// this module's CGI bridge still works after moving out of
    /// `apps/server`, independent of axum/auth entirely.
    #[tokio::test]
    async fn info_refs_advertisement_for_a_real_bare_repo_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let status = tokio::process::Command::new("git")
            .args(["init", "--bare", "--initial-branch=main", "smarttest.git"])
            .current_dir(root.path())
            .status()
            .await
            .unwrap();
        assert!(status.success());

        let response = serve_smart_http(
            &root.path().join("smarttest.git"),
            &unused_callbacks(),
            CgiRequest {
                method: "GET",
                remainder: "info/refs",
                query: Some("service=git-upload-pack"),
                content_type: None,
                content_encoding: None,
                body: &[],
            },
        )
        .await;

        assert_eq!(response.status, 200, "body: {}", String::from_utf8_lossy(&response.body));
        assert!(
            response.body.starts_with(b"001e# service=git-upload-pack\n"),
            "expected a valid git-upload-pack advertisement, got {:?}",
            String::from_utf8_lossy(&response.body)
        );
    }

    /// User-reported live bug: a real git client (2.55) gzip-compresses
    /// large `git-upload-pack`/`git-receive-pack` request bodies on its
    /// own, unprompted (this repo's own real ~200+ refs makes every
    /// fetch negotiation body large enough to cross that threshold) --
    /// found live as `git fetch` failing with "the remote end hung up
    /// unexpectedly" against the real dogfood deployment. Root cause,
    /// reproduced exactly here: `git http-backend` supports gzip request
    /// bodies natively (that's the only reason a git client feels free to
    /// send one), gated on the standard CGI env var `HTTP_CONTENT_ENCODING`
    /// -- which `CgiRequest` never carried before `content_encoding`
    /// existed, so a gzip body reached `http-backend` un-decompressed and
    /// un-announced. `http-backend` still exits 0 and writes real CGI
    /// headers with an *empty* body in that case (this module's own
    /// `output.status.success()` check only logs, `parse_cgi_response`
    /// still runs) -- a silent, misleadingly-200 failure, exactly
    /// matching the real client's own confused "hung up unexpectedly"
    /// rather than a clean, loud error.
    #[tokio::test]
    async fn a_gzip_compressed_request_body_is_forwarded_correctly_when_content_encoding_is_set() {
        let root = tempfile::tempdir().unwrap();
        let repo_dir = root.path().join("gziptest.git");
        let status = tokio::process::Command::new("git")
            .args(["init", "--bare", "--initial-branch=main", "gziptest.git"])
            .current_dir(root.path())
            .status()
            .await
            .unwrap();
        assert!(status.success());
        // A real commit to `want` -- `git commit-tree` against the bare
        // repo's own empty tree needs no working checkout at all.
        let empty_tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        let commit_output = tokio::process::Command::new("git")
            .args(["-c", "user.email=t@t.com", "-c", "user.name=t", "commit-tree", empty_tree, "-m", "c1"])
            .current_dir(&repo_dir)
            .output()
            .await
            .unwrap();
        assert!(commit_output.status.success(), "{}", String::from_utf8_lossy(&commit_output.stderr));
        let sha = String::from_utf8(commit_output.stdout).unwrap().trim().to_string();
        tokio::process::Command::new("git")
            .args(["update-ref", "refs/heads/main", &sha])
            .current_dir(&repo_dir)
            .status()
            .await
            .unwrap();

        // A real, minimal git-upload-pack negotiation: `want <sha>`, a
        // flush, then `done` -- each wrapped in real pkt-line framing
        // (a 4-hex-digit length prefix, itself included in the count).
        fn pkt_line(content: &str) -> String {
            format!("{:04x}{content}", content.len() + 4)
        }
        let negotiation = format!("{}0000{}", pkt_line(&format!("want {sha} side-band-64k ofs-delta\n")), pkt_line("done\n"));
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, negotiation.as_bytes()).unwrap();
        let gzip_body = encoder.finish().unwrap();

        let request = |content_encoding: Option<&'static str>| CgiRequest {
            method: "POST",
            remainder: "git-upload-pack",
            query: None,
            content_type: Some("application/x-git-upload-pack-request"),
            content_encoding,
            body: &gzip_body,
        };

        // Without the header: the real bug, reproduced exactly --
        // `http-backend` reads the raw gzip bytes as garbage pkt-line
        // framing, fails internally (real stderr: "protocol error: bad
        // line length character"), yet still exits through the normal
        // CGI path with a 200-shaped response and an *empty* body --
        // never a loud, visible error at this layer, matching the real
        // client's own confused "hung up unexpectedly" rather than a
        // clean one.
        let without_header = serve_smart_http(&repo_dir, &unused_callbacks(), request(None)).await;
        assert_eq!(without_header.status, 200, "body: {}", String::from_utf8_lossy(&without_header.body));
        assert!(
            without_header.body.is_empty(),
            "the real bug: raw, undeclared gzip bytes read as garbage pkt-line framing produce a real (if empty) response, not a loud error -- got {} bytes",
            without_header.body.len()
        );

        // With it: `http-backend` decompresses the real negotiation
        // itself and actually answers it -- a real packfile, "PACK"
        // magic and all.
        let with_header = serve_smart_http(&repo_dir, &unused_callbacks(), request(Some("gzip"))).await;
        assert_eq!(with_header.status, 200, "body: {}", String::from_utf8_lossy(&with_header.body));
        assert!(
            with_header.body.windows(4).any(|w| w == b"PACK"),
            "content_encoding: Some(\"gzip\") should have let http-backend decompress and actually answer the real `want` negotiation with a real packfile -- got {} bytes: {:?}",
            with_header.body.len(),
            String::from_utf8_lossy(&with_header.body.iter().take(200).copied().collect::<Vec<_>>())
        );
    }

    #[tokio::test]
    async fn path_traversal_is_rejected_before_spawning_git() {
        let response = serve_smart_http(
            Path::new("/tmp/whatever.git"),
            &unused_callbacks(),
            CgiRequest {
                method: "GET",
                remainder: "../../../../etc/passwd",
                query: None,
                content_type: None,
                content_encoding: None,
                body: &[],
            },
        )
        .await;
        assert_eq!(response.status, 400);
    }
}
