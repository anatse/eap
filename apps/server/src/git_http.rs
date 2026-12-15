//! Thin axum <-> `git::smart_http` adapter (P1-1). All the actual CGI
//! bridging (spawning `git http-backend`, building its env, parsing its
//! response) lives in `crates/git::smart_http` now — this module only
//! does the auth gate (P0-6), resolving the requested repo (PFIX-2), and
//! the axum `Request`/`Response` <-> `CgiRequest`/`CgiResponse`
//! translation. The auth check stays here, not in `crates/git`, because
//! `git` must never depend on `auth` (`ARCHITECTURE.md` §4.1's forbidden
//! edge).
//!
//! **PFIX-2 (Phase FIX, Finding 4):** Phase 0/P1-1 handed `git
//! http-backend` a flat `GIT_PROJECT_ROOT` and the raw wildcard URL path,
//! letting *git itself* resolve which on-disk directory to serve —
//! `RepositoryStorage` was never actually consulted on this path, even
//! though §3.4 shows a `ForkAwareRepositoryStorage` decorator (P1-8) sitting
//! right here. Now this handler does that resolution itself: split the
//! wildcard path into the human-facing `RepoPath` and the CGI remainder,
//! resolve the path to a `RepoId` via `MetadataRepository`, then to a real
//! on-disk directory via `RepositoryStorage::repo_dir` — *that* directory
//! is what gets handed to `serve_smart_http`, not a raw root + guess.
//!
//! **P1-5:** this route is now *authorized*, not merely authenticated. The
//! doc comment that used to sit on `handler` — "this only proves 'some
//! valid identity,' not 'the right identity for this repo'" — described the
//! Phase-0 posture the phase's exit criteria required closing, and it is
//! closed: a clone needs `read` and a push needs `write` on the
//! repository's org node. The check stays here in `apps/server` rather than
//! moving into `crates/git`, for the same reason the auth check always did:
//! `git` must never depend on `auth` (§4.1's forbidden edge).

use crate::authn;
use crate::lfs;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header::{CONTENT_ENCODING, CONTENT_TYPE}, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
};
use crate::lease;
use common::{RepoId, RepoPath};
use git::smart_http::{serve_smart_http, CgiRequest, CgiResponse, HookCallbacks};

/// Handles both GET (`/repo.git/info/refs?service=...`) and POST
/// (`/repo.git/git-upload-pack`, `/repo.git/git-receive-pack`) Smart HTTP
/// requests, authenticating the caller and then authorizing the specific
/// operation against the specific repository.
pub async fn handler(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Path(path): Path<String>,
    body: Bytes,
) -> Response {
    // Two ways in, one claims shape out (`ARCHITECTURE.md` §3.3) — see
    // `authn::authenticate`. NF-36: `authenticate_or_anonymous`, not
    // `authenticate` directly, so a real anonymous clone/fetch of a
    // `public` repository (the only case a `None` here can ever end in
    // success — see the `enforce_anonymous` branch below) becomes
    // possible. A caller who *presents* credentials still gets exactly
    // today's behavior: bad/malformed credentials 401 immediately, right
    // here, before repository resolution even runs (`authenticate_or_anonymous`'s
    // own doc: presenting-but-failing must never silently downgrade to
    // anonymous).
    let git_fetch = path.split_once(".git/").is_some_and(|(_, operation)| {
        (method == Method::POST && operation == "git-upload-pack")
            || (method == Method::GET && operation == "info/refs" && uri.query() == Some("service=git-upload-pack"))
    });
    let identity = if git_fetch {
        authn::authenticate_git_fetch(&state, &headers).await
    } else {
        authn::authenticate_or_anonymous(&state, &headers).await
    };
    let claims = match identity {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    // Every real git-protocol request against a repo carries a `.git/`
    // separator (git itself appends `/info/refs`, `/git-upload-pack`, etc.
    // onto a `...repo.git` remote URL) — split there rather than assuming
    // a single path segment, so an org-scoped address
    // (`acme/platform/backend.git/info/refs`, P1-4/P1-5) resolves correctly.
    //
    // NF-36: a malformed path or a genuinely nonexistent repository both
    // 401 here for an anonymous caller, **not** 404 -- an unauthenticated
    // prober must never be able to distinguish "you can't have this"
    // from "this doesn't exist" (a real information-disclosure gap this
    // task's own reordering would otherwise open: repo resolution now
    // has to run *before* the read/write decision, since it needs a real
    // `repo_id` to check a `public` visibility; without this, a bare
    // `curl` with no credentials against any made-up path would 404
    // instead of 401, exactly the `git_route_401_matches_the_spec` test's
    // own regression when this was first tried). An *authenticated*
    // caller still gets the honest 404 below, unchanged.
    let Some((repo_path_str, remainder)) = path.split_once(".git/") else {
        if claims.is_none() {
            return authn::unauthorized("missing Authorization header");
        }
        return (StatusCode::NOT_FOUND, "repository not found").into_response();
    };
    let Some(repo_id) = resolve_repository(&state, repo_path_str).await else {
        tracing::debug!(path = %repo_path_str, "repository not found");
        if claims.is_none() {
            return authn::unauthorized("missing Authorization header");
        }
        return (StatusCode::NOT_FOUND, "repository not found").into_response();
    };

    // NF-34: Git LFS's own real Batch API resolves relative to this same
    // `<clone-url>/info/lfs/...` address (git-lfs's own published spec)
    // -- routed here, before the Smart HTTP write/read decision below,
    // since neither LFS request is CGI-shaped and `apps/server::lfs`'s
    // own module doc explains why its auth decision needs the parsed
    // body, not just method+path. NF-36: LFS stays authenticated-only --
    // a real, named scope cut, not an oversight (`handle_lfs_request`'s
    // own doc has the reasoning); an anonymous caller is refused before
    // either LFS operation's own read/write split ever runs.
    if let Some(lfs_response) = handle_lfs_request(&state, repo_id, repo_path_str, claims.as_ref(), method.clone(), remainder, &body).await {
        return lfs_response;
    }

    // P1-5: the actual authorization gate. Which of the two actions this
    // request needs is the same question the write lease below already
    // asks, deliberately reusing one definition of "this request writes"
    // rather than two that could disagree.
    let action = if is_write_operation(&method, remainder) { Action::Write } else { Action::Read };
    match &claims {
        Some(claims) => {
            if let Err(e) = state.authorizer.enforce(claims, Resource::Repository(repo_id), action).await {
                return authn::forbidden(e);
            }
        }
        // NF-36: an anonymous caller can only ever reach here for a
        // `Read` (a `Write` -- `git push` -- was never anonymous-eligible
        // in the first place, `enforce_anonymous`'s own doc). Denied with
        // `401`, not `403`: git's own Smart HTTP client only retries with
        // credentials after a `401` naming a scheme it supports
        // (`authn::unauthorized`'s own doc, PFIX-... "libcurl never sends
        // Basic credentials on the first request"). This is also why the
        // existing `every_gated_route_rejects_an_unauthenticated_request`
        // sweep and this route's own dedicated 401 test both keep passing
        // unmodified -- a credential-less request only ever succeeds
        // against a real, existing, `public` repository.
        None => {
            if let Err(e) = state.authorizer.enforce_anonymous(Resource::Repository(repo_id), action).await {
                tracing::debug!(error = %e, repo_id = %repo_id, "anonymous git request denied");
                return authn::unauthorized("this repository requires authentication");
            }
        }
    }

    let repo_dir = state.storage.repo_dir(repo_id);

    // PFIX-7: only the operation that actually writes takes the lease.
    // `POST .../git-receive-pack` is the push itself; ref advertisement
    // (`info/refs?service=git-receive-pack`) announces refs but writes
    // nothing, and every upload-pack path is a read. Keeping the lease this
    // narrow is what leaves clone/fetch fully stateless across all nodes.
    let lease = if is_write_operation(&method, remainder) {
        match lease::acquire_waiting(&state.db_pool, repo_id.as_uuid(), lease::PUSH, &state.node_id).await {
            Ok(Some(handle)) => Some(handle),
            Ok(None) => {
                // Another node is mid-push on this repository and did not
                // finish within the wait window. Proceeding without the lease
                // is precisely the concurrent-write case this prevents, so
                // the honest answer is "retry", not "go ahead anyway".
                tracing::warn!(repo_id = %repo_id, "timed out waiting for the repository write lease");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "repository is busy with another push, please retry",
                )
                    .into_response();
            }
            Err(e) => {
                // Postgres is the write path's arbiter (§3.3): if we cannot
                // reach it we cannot know whether another node is writing, so
                // we refuse rather than risk a silent concurrent write. This
                // is the deliberately accepted cost of the model — reads are
                // unaffected.
                tracing::error!(error = %e, repo_id = %repo_id, "failed to claim the repository write lease");
                return (StatusCode::SERVICE_UNAVAILABLE, "cannot claim repository write lease").into_response();
            }
        }
    } else {
        None
    };

    let ref_lock = if is_write_operation(&method, remainder) {
        match metadata::ref_lock::acquire(&state.db_pool, repo_id.as_uuid()).await {
            Ok(lock) => Some(lock),
            Err(error) => {
                tracing::error!(error = %error, repo_id = %repo_id, "failed to acquire repository ref lock");
                return (StatusCode::SERVICE_UNAVAILABLE, "cannot serialize repository ref update").into_response();
            }
        }
    } else {
        None
    };

    // Finding 4 (2026-07-29): a push can run well past `LEASE_TTL` on a
    // large repo or a saturated shared filesystem (exactly the environment
    // §4.9/§9 #1 name), and the TTL exists for crash recovery, not as a
    // deadline on legitimate work. This heartbeat renews the lease for as
    // long as the push runs; `pre-receive` (`hooks::fence_check`) is the
    // other half — it checks the lease is still held right before any ref
    // update lands, so a renewal that failed (Postgres hiccup, or the
    // lease genuinely lost to another node) turns into a loud rejection
    // instead of two writers silently interleaving.
    let renew_task = lease.as_ref().map(|handle| {
        let pool = state.db_pool.clone();
        let handle = handle.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(lease::RENEW_INTERVAL).await;
                match lease::renew(&pool, &handle).await {
                    Ok(true) => {}
                    Ok(false) => {
                        tracing::error!(
                            repo_id = %handle.repo_id,
                            "failed to renew the write lease — another node may now hold it; \
                             the pre-receive fence check will reject this push if so"
                        );
                        break;
                    }
                    Err(e) => {
                        tracing::error!(error = %e, repo_id = %handle.repo_id, "failed to renew the write lease, will retry");
                    }
                }
            }
        })
    });

    let post_receive_url = format!("{}/internal/hooks/post-receive", state.callback_base_url);
    let ref_txn_url = format!("{}/internal/hooks/reference-transaction", state.callback_base_url);
    let fence_url = format!("{}/internal/hooks/fence-check", state.callback_base_url);
    let branch_protection_url = format!("{}/internal/hooks/branch-protection-check", state.callback_base_url);
    let content_type = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    let content_encoding = headers.get(CONTENT_ENCODING).and_then(|v| v.to_str().ok());
    let response = serve_smart_http(
        &repo_dir,
        &HookCallbacks {
            post_receive: &post_receive_url,
            reference_transaction: &ref_txn_url,
            fence_check: &fence_url,
            branch_protection_check: &branch_protection_url,
            // P1-7: this identity has already been authenticated (`claims`,
            // above) and authorized `write`/`read` for this specific
            // request — the branch-protection check only needs it to ask
            // one more question (does it *also* hold `admin`), not to
            // re-establish who it is. NF-36: an anonymous caller can only
            // ever reach this point via a `Read` (`enforce_anonymous`
            // above refuses every `Write`), so branch-protection's own
            // admin-override question never actually gets asked about
            // this literal string for a real push -- it exists only to
            // give `HookCallbacks` a real `&str` to hold.
            pusher_subject: claims.as_ref().map(|c| c.subject.as_str()).unwrap_or("anonymous"),
            client_cert_path: &state.hook_client_paths.cert.to_string_lossy(),
            client_key_path: &state.hook_client_paths.key.to_string_lossy(),
            ca_cert_path: &state.hook_client_paths.ca.to_string_lossy(),
        },
        CgiRequest {
            method: method.as_str(),
            remainder,
            query: uri.query(),
            content_type,
            content_encoding,
            body: &body,
        },
    )
    .await;
    drop(ref_lock);

    if let Some(task) = renew_task {
        task.abort();
    }

    // Released on every path out of the push, including a git-level failure —
    // the lease guards the repository, not the outcome. A missed release (this
    // task panicking, the process dying) is covered by the lease's expiry, not
    // by leaving the repository blocked.
    if let Some(handle) = &lease
        && let Err(e) = lease::release(&state.db_pool, handle).await
    {
        // The expiry will clear it; log loudly because until then this
        // repository rejects pushes.
        tracing::error!(error = %e, repo_id = %repo_id, "failed to release the repository write lease");
    }

    to_axum_response(response)
}

/// Resolves the repository a clone/push URL addresses. `pub(crate)`:
/// P3-6's `ssh_server` reuses this directly (its own `exec` command
/// carries an address in the same two-address-space shape, just without
/// this route's own `.git/`-remainder split) rather than re-deriving
/// address resolution a second time.
///
/// Two address spaces coexist, tried **most-specific-first**:
/// 1. **Org-qualified** — the owning org's `ltree` path with `/` for `.`,
///    then the repository's own path (`acme/platform/backend`). This is how
///    every org-owned repository is reachable, and P1-5 needs it: a
///    repository has to be *addressable* before "may this caller reach it"
///    means anything.
/// 2. **Org-less** — the single global path space every repository created
///    before P1-4 lives in (`org_id IS NULL`).
///
/// Trying (1) first means a nested org is never shadowed by an org-less
/// repository that happens to share its address.
///
/// **Cross-architecture review Finding 3 (2026-07-28), resolved
/// 2026-07-29:** this is the read path's first Postgres round trip on
/// *every* request, including a bare clone, so it's exactly what made
/// reads hang instead of degrade during a Postgres outage. Wrapped in
/// `state.repo_address_cache`: a resolution that already succeeded once
/// survives a subsequent outage by falling back to that answer instead of
/// propagating the error.
///
/// Only falls through to the org-less address space on a genuine
/// `NotFound` from the first attempt — not on *any* error. Found by
/// actually stopping Postgres and timing this by hand: a real backend
/// failure (`Error::Other`, e.g. a pool-acquire timeout) used to fall
/// through anyway and pay a *second* doomed query before the cache's
/// fallback ever got a chance, needlessly compounding the one outage into
/// two sequential timeouts.
pub(crate) async fn resolve_repository(state: &AppState, address: &str) -> Option<RepoId> {
    let address_owned = address.to_string();
    state
        .repo_address_cache
        .get_or_refresh(address_owned, || async {
            match state.metadata.resolve_org_qualified_path(address).await {
                Ok(id) => return Ok(id),
                Err(common::Error::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
            let repo_path = RepoPath::new(address)?;
            state.metadata.resolve_path(repo_path, None).await
        })
        .await
        .ok()
}

/// Whether this Smart HTTP request is the one that writes. Only
/// `POST .../git-receive-pack` mutates the repository; `git-upload-pack`
/// (clone/fetch) and `info/refs` (advertisement, either service) are reads.
///
/// Used twice, deliberately from one definition: to pick the authorization
/// action (P1-5) and to decide whether to take the write lease (PFIX-7).
/// Two separate notions of "this request writes" could disagree, and the
/// disagreement would be a security hole in one direction and a
/// correctness hole in the other.
fn is_write_operation(method: &Method, remainder: &str) -> bool {
    method == Method::POST && remainder.trim_end_matches('/').ends_with("git-receive-pack")
}

/// `None` when this isn't an LFS request at all (the ordinary Smart HTTP
/// path continues); `Some` is this request's real, final response.
/// `repo_address` is the exact address the client itself resolved this
/// request against (`repo_path_str`, from the `.git/`-remainder split
/// above) -- needed so a batch response's own `verify.href` can be
/// scoped under that same address (`lfs::plan_upload`'s own doc: a
/// real `git-lfs` client never re-derives it, only ever resolves
/// relative to the URL it already has).
///
/// NF-36: `claims: Option<&auth::Claims>`, not a bare `&auth::Claims` --
/// LFS deliberately stays authenticated-only (a real, named scope cut:
/// public-repo LFS objects are real future scope, not built here), so an
/// anonymous caller hitting either LFS-shaped remainder is refused
/// outright, before either operation's own read/write split ever runs,
/// rather than silently threading a fabricated `Claims` through
/// `enforce`.
async fn handle_lfs_request(state: &AppState, repo_id: RepoId, repo_address: &str, claims: Option<&auth::Claims>, method: Method, remainder: &str, body: &Bytes) -> Option<Response> {
    let is_lfs = matches!(remainder.trim_end_matches('/'), "info/lfs/objects/batch" | "info/lfs/objects/verify");
    if !is_lfs {
        return None;
    }
    let Some(claims) = claims else {
        return Some(authn::unauthorized("Git LFS requires authentication"));
    };
    match (method, remainder.trim_end_matches('/')) {
        (Method::POST, "info/lfs/objects/batch") => Some(handle_lfs_batch(state, repo_id, repo_address, claims, body).await),
        (Method::POST, "info/lfs/objects/verify") => Some(handle_lfs_verify(state, repo_id, claims, body).await),
        _ => None,
    }
}

async fn handle_lfs_batch(state: &AppState, repo_id: RepoId, repo_address: &str, claims: &auth::Claims, body: &Bytes) -> Response {
    let req: lfs::BatchRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("malformed LFS batch request: {e}")).into_response(),
    };
    // `lfs.rs`'s own module doc: LFS's write/read split needs the parsed
    // body, not method+path -- both operations POST the same URL.
    // Anything other than a real "upload" is treated as a read for this
    // gate's purposes; `plan_batch` itself is the one place an
    // unrecognized `operation` value gets a real, loud rejection.
    let action = if req.operation == "upload" { Action::Write } else { Action::Read };
    if let Err(e) = state.authorizer.enforce(claims, Resource::Repository(repo_id), action).await {
        return authn::forbidden(e);
    }
    match lfs::plan_batch(state, repo_id, repo_address, req).await {
        lfs::BatchOutcome::Ok(response) => {
            (StatusCode::OK, [(CONTENT_TYPE, "application/vnd.git-lfs+json")], Json(response)).into_response()
        }
        lfs::BatchOutcome::UnknownOperation(op) => (StatusCode::UNPROCESSABLE_ENTITY, format!("unknown LFS operation {op:?}")).into_response(),
    }
}

async fn handle_lfs_verify(state: &AppState, repo_id: RepoId, claims: &auth::Claims, body: &Bytes) -> Response {
    // Verify only ever follows a real upload -- the same `Write`
    // standing the presigned upload URL itself already required.
    if let Err(e) = state.authorizer.enforce(claims, Resource::Repository(repo_id), Action::Write).await {
        return authn::forbidden(e);
    }
    let req: lfs::VerifyRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("malformed LFS verify request: {e}")).into_response(),
    };
    match lfs::verify(state, repo_id, &req).await {
        Ok(lfs::VerifyOutcome::Verified) => StatusCode::OK.into_response(),
        Ok(lfs::VerifyOutcome::SizeMismatch { expected, actual }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("uploaded object size {actual} does not match the expected {expected}"),
        )
            .into_response(),
        Ok(lfs::VerifyOutcome::NotFound) => (StatusCode::NOT_FOUND, "uploaded object was not found in the blob store").into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "lfs: verify failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

fn to_axum_response(response: CgiResponse) -> Response {
    let mut builder = Response::builder().status(response.status);
    for (name, value) in &response.headers {
        if let (Ok(header_name), Ok(header_value)) =
            (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value))
        {
            builder = builder.header(header_name, header_value);
        }
    }
    builder
        .body(Body::from(response.body))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "failed to build response").into_response())
}
