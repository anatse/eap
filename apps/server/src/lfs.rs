//! Git LFS Batch API (NF-34, `tasks/new_features_plan.md` §3.9;
//! `ARCHITECTURE.md`'s own "LFS Handler"/"BlobStore adapter" components).
//!
//! **Real presigned direct-to-object-store transfers, never proxied.**
//! `ARCHITECTURE.md`: "large LFS ... transfers go client <-> object
//! store directly, instead of proxying gigabytes through the platform
//! pods" — this handler only ever negotiates *where* a blob goes
//! (`storage::BlobStore::presign_get`/`presign_put`); it never reads or
//! writes a byte of actual object content itself. That's also why a
//! successful upload is only ever learned about through the real
//! "verify" step below, not the batch response's own "you may now
//! upload" answer — this process genuinely never sees the bytes land.
//!
//! **Routed from `git_http::handler`, not a separate REST route.** A
//! real `git-lfs` client resolves batch/verify requests relative to the
//! exact same `<clone-url>/info/lfs/...` address every git remote
//! already has (git-lfs's own real, published Batch API spec) — so this
//! needs the identical `.git/`-remainder split and repo-address
//! resolution `git_http::handler` already does for Smart HTTP, reused
//! rather than re-derived.
//!
//! **Auth mirrors Smart HTTP's own real rule** (`git_http::is_write_operation`'s
//! doc): `download` needs `Read` on the repo, `upload` needs `Write` —
//! but unlike Smart HTTP, LFS's "which one is this" only becomes known
//! *after* parsing the JSON body (both operations POST the identical
//! URL), so `git_http::handler` parses far enough to read `operation`
//! before authorizing, rather than deciding from method+path alone.

use crate::state::AppState;
use common::RepoId;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// git-lfs's own real Batch API request shape. `transfers`/`ref` are
/// real fields every client sends but this platform doesn't need to
/// consult: `transfers` because `"basic"` (presigned single-shot
/// PUT/GET) is the only transfer adapter this handler ever offers, and
/// `ref` because storage here isn't branch-scoped.
#[derive(Debug, Deserialize)]
pub struct BatchRequest {
    pub operation: String,
    #[serde(default)]
    pub objects: Vec<BatchObjectRequest>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchObjectRequest {
    pub oid: String,
    pub size: i64,
}

#[derive(Debug, Serialize)]
pub struct BatchResponse {
    pub transfer: &'static str,
    pub objects: Vec<BatchObjectResponse>,
}

#[derive(Debug, Serialize)]
pub struct BatchObjectResponse {
    pub oid: String,
    pub size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<BatchActions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BatchObjectError>,
}

#[derive(Debug, Default, Serialize)]
pub struct BatchActions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<BatchAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload: Option<BatchAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<BatchAction>,
}

#[derive(Debug, Serialize)]
pub struct BatchAction {
    pub href: String,
    pub expires_in: u64,
}

#[derive(Debug, Serialize)]
pub struct BatchObjectError {
    pub code: u16,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct VerifyRequest {
    pub oid: String,
    pub size: i64,
}

/// 15 minutes — generous for a real, possibly large LFS transfer over a
/// real, possibly slow client connection; short enough that a leaked
/// presigned URL doesn't stay valid indefinitely.
const PRESIGN_TTL: Duration = Duration::from_secs(900);

/// `lfs/<repo_id>/<oid>` — repo-scoped even though `oid` (a real content
/// hash) would itself dedupe identical content across repos, because
/// this platform's own authorization is per-repo: two repos must never
/// be able to read each other's objects just by knowing (or guessing) a
/// shared oid. `pub(crate)`: `repos::delete_repo` reuses this directly
/// (NF-37's own real LFS cleanup) rather than re-deriving the key format
/// a second place.
pub(crate) fn object_key(repo_id: RepoId, oid: &str) -> String {
    format!("lfs/{repo_id}/{oid}")
}

pub enum BatchOutcome {
    Ok(BatchResponse),
    /// The request body's own `operation` field was neither `"upload"`
    /// nor `"download"` — a real client error, not a server one.
    UnknownOperation(String),
}

/// Decides the batch response for every requested object. Does not
/// itself decide authorization — `git_http::handler` derives the
/// `Action` from `req.operation` and enforces it before ever calling
/// this, matching this module's own doc.
pub async fn plan_batch(state: &AppState, repo_id: RepoId, repo_address: &str, req: BatchRequest) -> BatchOutcome {
    // A plain sequential loop, not a concurrent join -- a real batch
    // request carries a handful of objects (git-lfs itself chunks large
    // pushes client-side), and each iteration's own work is a local
    // presign call, not a real network round trip, so there's nothing
    // real to gain from running them concurrently.
    match req.operation.as_str() {
        "download" => {
            let mut objects = Vec::with_capacity(req.objects.len());
            for obj in &req.objects {
                objects.push(plan_download(state, repo_id, obj).await);
            }
            BatchOutcome::Ok(BatchResponse { transfer: "basic", objects })
        }
        "upload" => {
            let mut objects = Vec::with_capacity(req.objects.len());
            for obj in &req.objects {
                objects.push(plan_upload(state, repo_id, repo_address, obj).await);
            }
            BatchOutcome::Ok(BatchResponse { transfer: "basic", objects })
        }
        other => BatchOutcome::UnknownOperation(other.to_string()),
    }
}

async fn plan_download(state: &AppState, repo_id: RepoId, obj: &BatchObjectRequest) -> BatchObjectResponse {
    match state.lfs.get_object(repo_id, &obj.oid).await {
        Ok(Some(_)) => match state.blob_store.presign_get(&object_key(repo_id, &obj.oid), PRESIGN_TTL).await {
            Ok(url) => BatchObjectResponse {
                oid: obj.oid.clone(),
                size: obj.size,
                actions: Some(BatchActions { download: Some(BatchAction { href: url.to_string(), expires_in: PRESIGN_TTL.as_secs() }), ..Default::default() }),
                error: None,
            },
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, oid = %obj.oid, "lfs: failed to presign a download URL for a real, recorded object");
                BatchObjectResponse {
                    oid: obj.oid.clone(),
                    size: obj.size,
                    actions: None,
                    error: Some(BatchObjectError { code: 500, message: "failed to prepare a download URL".to_string() }),
                }
            }
        },
        Ok(None) => BatchObjectResponse {
            oid: obj.oid.clone(),
            size: obj.size,
            actions: None,
            error: Some(BatchObjectError { code: 404, message: "object does not exist".to_string() }),
        },
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, oid = %obj.oid, "lfs: failed to look up object metadata");
            BatchObjectResponse { oid: obj.oid.clone(), size: obj.size, actions: None, error: Some(BatchObjectError { code: 500, message: "failed to look up object metadata".to_string() }) }
        }
    }
}

async fn plan_upload(state: &AppState, repo_id: RepoId, repo_address: &str, obj: &BatchObjectRequest) -> BatchObjectResponse {
    match state.lfs.get_object(repo_id, &obj.oid).await {
        // Already uploaded and verified -- no actions at all is git-lfs's
        // own real spec for "nothing to do," not an error shape.
        Ok(Some(_)) => BatchObjectResponse { oid: obj.oid.clone(), size: obj.size, actions: None, error: None },
        Ok(None) => {
            let key = object_key(repo_id, &obj.oid);
            let upload = state.blob_store.presign_put(&key, PRESIGN_TTL).await;
            // Real bug found live (a real `git-lfs` push): the verify
            // href must be scoped under the same `<address>.git/...`
            // prefix the client resolved the batch request itself
            // against, or the client's own verify POST 404s -- it never
            // re-derives the repo's own address, only ever resolves
            // relative to the URL it already has.
            let verify_href = format!("{}/{repo_address}.git/info/lfs/objects/verify", state.git_clone_base_url);
            match upload {
                Ok(url) => BatchObjectResponse {
                    oid: obj.oid.clone(),
                    size: obj.size,
                    actions: Some(BatchActions {
                        upload: Some(BatchAction { href: url.to_string(), expires_in: PRESIGN_TTL.as_secs() }),
                        verify: Some(BatchAction { href: verify_href, expires_in: PRESIGN_TTL.as_secs() }),
                        ..Default::default()
                    }),
                    error: None,
                },
                Err(e) => {
                    tracing::error!(error = %e, repo_id = %repo_id, oid = %obj.oid, "lfs: failed to presign an upload URL");
                    BatchObjectResponse {
                        oid: obj.oid.clone(),
                        size: obj.size,
                        actions: None,
                        error: Some(BatchObjectError { code: 500, message: "failed to prepare an upload URL".to_string() }),
                    }
                }
            }
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, oid = %obj.oid, "lfs: failed to look up object metadata");
            BatchObjectResponse { oid: obj.oid.clone(), size: obj.size, actions: None, error: Some(BatchObjectError { code: 500, message: "failed to look up object metadata".to_string() }) }
        }
    }
}

pub enum VerifyOutcome {
    Verified,
    /// The object was found but its real, stored size didn't match what
    /// the client claims it uploaded.
    SizeMismatch { expected: i64, actual: u64 },
    /// `BlobStore::stat` itself failed — folds "genuinely not there" and
    /// "the store had trouble" into one outcome, matching that trait's
    /// own current error granularity (`OpenDalBlobStore::stat` wraps
    /// every real cause into one `Error::Other`).
    NotFound,
}

/// The one point in this whole flow where the server independently
/// confirms a presigned upload actually landed — see this module's own
/// doc for why nothing upstream of this call may record
/// `lfs_object_meta` instead.
pub async fn verify(state: &AppState, repo_id: RepoId, req: &VerifyRequest) -> common::Result<VerifyOutcome> {
    let key = object_key(repo_id, &req.oid);
    match state.blob_store.stat(&key).await {
        Ok(meta) if meta.size == req.size as u64 => {
            state.lfs.record_object(repo_id, &req.oid, req.size).await?;
            Ok(VerifyOutcome::Verified)
        }
        Ok(meta) => Ok(VerifyOutcome::SizeMismatch { expected: req.size, actual: meta.size }),
        Err(_) => Ok(VerifyOutcome::NotFound),
    }
}
