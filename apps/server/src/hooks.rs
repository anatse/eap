//! Inbound endpoint a repo's `post-receive` hook calls back into
//! (`ARCHITECTURE.md` §3.3, "Hook Dispatcher: pre-receive/post-receive ->
//! domain events"). The hook itself (installed per-repo by `repos.rs`) is
//! a thin forwarder.
//!
//! **PFIX-2:** the hook reports `X-Repo-Id` (was `X-Repo-Slug`) — since
//! the bare-repo dir's basename is now the repo's stable `RepoId` (a UUID,
//! PFIX-1/PFIX-2), not a human slug, the header name now says what it
//! actually carries.
//!
//! **PFIX-4 (Finding 3):** this used to publish straight to Kafka from
//! inside the callback — a dual write with no outbox, so a Redpanda
//! hiccup or a multi-ref push failing partway through meant some ref
//! updates never produced an event, silently. Now this handler only
//! writes `outbox` rows, all of one push's updates in a single Postgres
//! transaction (`outbox::record_push`) — either every ref update from
//! this push is durably recorded, or none is. A separate relay
//! (`outbox::spawn_relay`) delivers to Kafka on its own schedule.
//!
//! **Cross-architecture review Finding 1 (2026-07-28):** these two
//! handlers used to sit on the same public router as every other route,
//! with **no auth check at all** — verified for real during the review
//! (an anonymous `curl` forged a domain event onto the bus). Deliberately
//! **no application-level auth check was added here** — instead these
//! routes moved to their own listener (`build_internal_app`,
//! `internal_tls`) that requires a valid mTLS client certificate before a
//! connection is even accepted, so an unauthenticated request never
//! reaches this module at all. `X-Repo-Id` is still a bare client-supplied
//! header, unvalidated against what the caller is actually authorized to
//! report on — mTLS proves "this is one of our own hook scripts," not
//! "this hook script is telling the truth about which repo it's for." That
//! residual gap is accepted, not overlooked: the only caller that can ever
//! reach this listener is a hook script this same process installed, and
//! git itself (not this code) is what determines which repo directory that
//! script runs in.

use crate::lease;
use crate::outbox;
use crate::refs;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use common::RepoId;
use uuid::Uuid;

/// Body is git's raw `post-receive` stdin format: one `<old> <new> <ref>`
/// line per updated ref. Records one outbox row per line, all in a single
/// transaction.
pub async fn post_receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let Some(repo_id_str) = headers
        .get("x-repo-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return (StatusCode::BAD_REQUEST, "missing X-Repo-Id header").into_response();
    };
    let Ok(repo_id) = Uuid::parse_str(&repo_id_str) else {
        return (StatusCode::BAD_REQUEST, "X-Repo-Id is not a valid UUID").into_response();
    };

    let text = String::from_utf8_lossy(&body);
    let updates: Vec<(String, String, String)> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next()) else {
                return None;
            };
            Some((old.to_string(), new.to_string(), refname.to_string()))
        })
        .collect();

    if updates.is_empty() {
        return (StatusCode::OK, "recorded 0 update(s)").into_response();
    }

    if let Err(e) = outbox::record_push(&state.db_pool, repo_id, &updates).await {
        tracing::error!(error = %e, repo_id = %repo_id, "failed to record outbox rows");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to record ref updates").into_response();
    }

    tracing::info!(repo_id = %repo_id, count = updates.len(), "outbox rows recorded");
    (StatusCode::OK, format!("recorded {} update(s)", updates.len())).into_response()
}

/// `reference-transaction` (committed phase) callback — mirrors the refs
/// git just made durable into the `REF` read-model (PFIX-3,
/// `ARCHITECTURE.md` §3.3).
///
/// **This is a mirror, not a gate.** git has already committed the ref
/// transaction by the time this runs; nothing here can reject a push, and
/// the hook script deliberately ignores our response. That is why a
/// failure below is logged and reported but costs the user nothing — the
/// authoritative state is on disk, and `REF` is rebuildable from
/// `git for-each-ref` at any time.
///
/// Same body format as `post_receive`: one `<old> <new> <ref>` line per
/// updated ref. An all-zero `<new>` means the ref was deleted.
pub async fn reference_transaction(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let Some(repo_id_str) = headers
        .get("x-repo-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return (StatusCode::BAD_REQUEST, "missing X-Repo-Id header").into_response();
    };
    let Ok(repo_id) = Uuid::parse_str(&repo_id_str) else {
        return (StatusCode::BAD_REQUEST, "X-Repo-Id is not a valid UUID").into_response();
    };

    let text = String::from_utf8_lossy(&body);
    let updates: Vec<(String, String, String)> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next()) else {
                return None;
            };
            Some((old.to_string(), new.to_string(), refname.to_string()))
        })
        .collect();

    if updates.is_empty() {
        return (StatusCode::OK, "mirrored 0 ref(s)").into_response();
    }

    let mut fast_forward_refs = Vec::new();
    for (old, new, ref_name) in &updates {
        if !ref_name.starts_with("refs/heads/") || old.chars().all(|ch| ch == '0') || new.chars().all(|ch| ch == '0') {
            continue;
        }
        let (Ok(old), Ok(new)) = (common::Oid::new(old.clone()), common::Oid::new(new.clone())) else {
            continue;
        };
        if state.git_backend.merge_base(RepoId::new(repo_id), old.clone(), new, None).await.is_ok_and(|base| base == old) {
            fast_forward_refs.push(ref_name.clone());
        }
    }

    match refs::mirror_transaction_with_fast_forwards(&state.db_pool, repo_id, &updates, &fast_forward_refs).await {
        Ok(()) => {
            tracing::info!(repo_id = %repo_id, count = updates.len(), "REF read-model mirrored");
            (StatusCode::OK, format!("mirrored {} ref(s)", updates.len())).into_response()
        }
        Err(e) => {
            // Logged loudly, but the push already succeeded — see the doc
            // comment. Reconciliation, not rollback, is the answer here.
            tracing::error!(error = %e, repo_id = %repo_id, "failed to mirror REF read-model; push unaffected");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to mirror refs").into_response()
        }
    }
}

/// The fencing check the `pre-receive` hook makes before letting any ref
/// update land (cross-architecture review Finding 4, 2026-07-29). Unlike
/// `post_receive`/`reference_transaction`, this one's answer actually
/// gates the push: a non-`200` response makes the hook script `exit 1`,
/// which git honors as a full rejection before touching any ref (see
/// `crates/git::git_binary`'s `PRE_RECEIVE_HOOK` doc for why `pre-receive`
/// specifically, not `reference-transaction`, is what makes real fencing
/// possible here).
///
/// "Held" means: `job_lease` has an unexpired `push` row for this repo
/// whose `holder_node` is *this process*. Since `git_http::handler`
/// already acquired that lease before ever spawning the subprocess this
/// hook runs inside of, `state.node_id` is always the right node to check
/// against — no need to thread anything through the request itself beyond
/// which repo.
pub async fn fence_check(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let Some(repo_id_str) = headers.get("x-repo-id").and_then(|v| v.to_str().ok()).map(str::to_string) else {
        return (StatusCode::BAD_REQUEST, "missing X-Repo-Id header").into_response();
    };
    let Ok(repo_id) = Uuid::parse_str(&repo_id_str) else {
        return (StatusCode::BAD_REQUEST, "X-Repo-Id is not a valid UUID").into_response();
    };

    match lease::is_held_by(&state.db_pool, repo_id, lease::PUSH, &state.node_id).await {
        Ok(true) => StatusCode::OK.into_response(),
        Ok(false) => {
            tracing::error!(
                repo_id = %repo_id, node_id = %state.node_id,
                "fence check failed: this node no longer holds the write lease — rejecting the push"
            );
            (StatusCode::CONFLICT, "write lease no longer held by this node").into_response()
        }
        Err(e) => {
            // Postgres is unreachable, or some other real failure: refuse
            // to guess. A push that can't be fenced is not a push we can
            // vouch for as exclusive.
            tracing::error!(error = %e, repo_id = %repo_id, "fence check failed to query the lease");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to verify the write lease").into_response()
        }
    }
}

/// The branch-protection check `pre-receive` makes right after fencing
/// (P1-7). Same gating shape as [`fence_check`]: a non-`200` response makes
/// the hook script `exit 1`, and because `pre-receive` runs once for the
/// *whole* push (not once per ref), a single matching-and-rejected line
/// vetoes every ref update in the batch — the "rejection matrix" the DoD
/// asks for is a per-push decision, not a per-ref one.
///
/// Body is the same raw stdin format as [`post_receive`]: one
/// `<old> <new> <ref>` line per updated ref. `X-Pusher-Subject` carries the
/// identity `git_http::handler` already authenticated and authorized
/// `write` on this repo for, before ever spawning the subprocess this hook
/// runs inside — forwarded through to `evaluate_ref_updates`, which
/// reconstructs it as a minimal `Claims` (`auth::Claims::from_subject`)
/// purely to ask the same authorizer one more question: does this identity
/// *additionally* hold `admin` (the documented override)?
///
/// **The rejection matrix itself** (NF-14) is
/// [`branch_protection::evaluate_ref_updates`](crate::branch_protection::evaluate_ref_updates)
/// — see that function's own doc for the exact fast-forward/creation/force
/// matrix. This handler now does only what's genuinely specific to being a
/// `pre-receive` hook callback: parsing headers/body into that function's
/// own input shape, and translating its decision back into an HTTP status
/// and body.
pub async fn branch_protection_check(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let Some(repo_id_str) = headers.get("x-repo-id").and_then(|v| v.to_str().ok()).map(str::to_string) else {
        return (StatusCode::BAD_REQUEST, "missing X-Repo-Id header").into_response();
    };
    let Ok(repo_id_uuid) = Uuid::parse_str(&repo_id_str) else {
        return (StatusCode::BAD_REQUEST, "X-Repo-Id is not a valid UUID").into_response();
    };
    let repo_id = RepoId::new(repo_id_uuid);
    let pusher_subject =
        headers.get("x-pusher-subject").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    // Finding 1 (2026-07-30 review): `pre-receive`'s own environment has
    // these two set for a real push with incoming objects; forwarded here
    // so `evaluate_ref_updates`'s own `merge_base` call can see objects
    // `receive-pack` has quarantined and not yet migrated into this
    // repo's permanent object store.
    let quarantine = headers.get("x-git-quarantine-path").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()).map(
        |object_directory| git::QuarantineObjectDirs {
            object_directory: object_directory.to_string(),
            alternate_object_directories: headers
                .get("x-git-alternate-object-directories")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.is_empty())
                .map(str::to_string),
        },
    );

    let text = String::from_utf8_lossy(&body);
    let updates: Vec<crate::branch_protection::RefUpdate> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next()) else {
                return None;
            };
            Some(crate::branch_protection::RefUpdate { old: old.to_string(), new: new.to_string(), refname: refname.to_string() })
        })
        .collect();

    // NF-14: the actual rejection matrix now lives in
    // `branch_protection::evaluate_ref_updates`, shared with any future
    // REST ref-mutator -- this handler is left doing only what's
    // genuinely specific to being a `pre-receive` hook callback: header/
    // body parsing in, an HTTP status/body out.
    match crate::branch_protection::evaluate_ref_updates(&state, repo_id, &pusher_subject, &updates, quarantine).await {
        Ok(crate::branch_protection::RefUpdateDecision::Allowed) => StatusCode::OK.into_response(),
        Ok(crate::branch_protection::RefUpdateDecision::Denied(rejection)) => {
            tracing::warn!(
                repo_id = %repo_id, r#ref = %rejection.refname, pattern = %rejection.pattern, subject = %pusher_subject,
                fast_forward = rejection.fast_forward, reason = ?rejection.reason, "branch protection rejected a push"
            );
            let requirement = match rejection.reason {
                crate::branch_protection::RefUpdateRejectionReason::PolicyRequiresAdmin => "admin required",
                crate::branch_protection::RefUpdateRejectionReason::NotAnAllowedPusher => {
                    "pusher is not on the branch's allowed_pushers list and does not hold admin"
                }
            };
            (
                StatusCode::FORBIDDEN,
                format!("branch protection: {} matches protected pattern {:?}; {requirement}", rejection.refname, rejection.pattern),
            )
                .into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "branch protection check failed to evaluate ref updates");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to evaluate branch protection").into_response()
        }
    }
}
