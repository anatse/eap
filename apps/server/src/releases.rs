//! Releases, tags, and release artifacts (backlog item 8,
//! `tasks/impr_and_errors.md`'s own "Наброски" list): "Создание релизов и
//! тегов, прикрепление артефактов, артефакты также могут быть
//! прикреплены через ci/cd джобу."
//!
//! **Tag creation reuses `branches.rs::create_branch`'s own ref-update
//! pattern**, just against `refs/tags/*` instead of `refs/heads/*`:
//! resolve the target, run it through `branch_protection::
//! evaluate_ref_updates` (always `Allowed` for a non-`refs/heads/*` ref —
//! see that module's own doc — kept here anyway for parity with every
//! other ref-creating route, not because a tag can realistically be
//! denied today), then `update_ref`. A tag is a real git ref the moment
//! it's created; nothing about it is release-specific, so `POST
//! /repos/{id}/tags` stands on its own, independent of releases.
//!
//! **A release freezes the commit its tag pointed at, at creation time**
//! (`target_commit` on the `release` row) — GitHub's own real semantics.
//! Creating a release for a tag that doesn't exist yet creates it via the
//! exact same tag machinery; creating one for a tag that already exists
//! reuses that tag's current target and never moves it.
//!
//! **Asset upload is presign+verify, mirroring `lfs.rs` exactly**: `POST
//! .../assets` hands out a presigned PUT and creates an `uploaded=false`
//! row; `POST .../assets/{asset_id}/verify` is the one place the server
//! independently confirms the object landed, via `BlobStore::stat` —
//! never the client's own claim. "Artifacts attached via a CI/CD job"
//! needs no separate mechanism: every route below authorizes through the
//! same PAT-bearer path every other write route on this platform already
//! uses, so a CI job's repo-scoped token attaches an asset through these
//! exact same REST calls.

use crate::authn;
use crate::branch_protection::{self, RefUpdateDecision};
use crate::browse::resolve_ref;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId};
use metadata::{Release, ReleaseAsset};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

const ZERO_OID: &str = "0000000000000000000000000000000000000000";

/// Matches `lfs.rs::PRESIGN_TTL`'s own reasoning: generous enough for a
/// real, possibly large artifact over a real, possibly slow connection;
/// short enough that a leaked presigned URL doesn't stay valid forever.
const PRESIGN_TTL: Duration = Duration::from_secs(900);

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "release API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// `releases/<repo_id>/<release_id>/<asset_id>` -- unlike `lfs::object_key`
/// this is never content-addressed (two identically-named/sized assets on
/// two different releases are never the same bytes), so the id already
/// guarantees a unique key with no need to key on a content hash.
fn asset_key(repo_id: RepoId, release_id: Uuid, asset_id: Uuid) -> String {
    format!("releases/{repo_id}/{release_id}/{asset_id}")
}

async fn get_owned_release(state: &AppState, repo_id: RepoId, release_id: Uuid) -> Result<Release, Error> {
    let release = state.releases.get(release_id).await?;
    if release.repo_id != repo_id {
        return Err(Error::NotFound(format!("release {release_id} on repo {repo_id}")));
    }
    Ok(release)
}

async fn get_owned_asset(state: &AppState, release_id: Uuid, asset_id: Uuid) -> Result<ReleaseAsset, Error> {
    let asset = state.releases.get_asset(asset_id).await?;
    if asset.release_id != release_id {
        return Err(Error::NotFound(format!("asset {asset_id} on release {release_id}")));
    }
    Ok(asset)
}

/// Resolves `refname` (`refs/tags/<name>`) against the repo's real refs;
/// creates it via the same allow/deny + `update_ref` sequence
/// `branches.rs::create_branch` runs, if it doesn't already exist.
/// Returns the tag's real target either way.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn resolve_or_create_tag(state: &AppState, repo_id: RepoId, actor: &str, tag_name: &str, target: &str) -> Result<Oid, Response> {
    let refname = format!("refs/tags/{tag_name}");
    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed while resolving a release tag");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to resolve tag").into_response());
        }
    };
    if let Some(existing) = refs.iter().find(|r| r.name == refname) {
        return Ok(existing.target.clone());
    }

    let target_oid = resolve_ref(state.git_backend.as_ref(), repo_id, target).await?;

    let update = branch_protection::RefUpdate { old: ZERO_OID.to_string(), new: target_oid.to_string(), refname: refname.clone() };
    match branch_protection::evaluate_ref_updates(state, repo_id, actor, std::slice::from_ref(&update), None).await {
        Ok(RefUpdateDecision::Allowed) => {}
        Ok(RefUpdateDecision::Denied(rejection)) => {
            return Err((
                StatusCode::FORBIDDEN,
                format!("branch protection: {} matches protected pattern {:?}; admin required", rejection.refname, rejection.pattern),
            )
                .into_response());
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "failed to evaluate branch protection for release tag creation");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to evaluate branch protection").into_response());
        }
    }

    let zero = Oid::new(ZERO_OID).unwrap_or_else(|_| unreachable!("ZERO_OID is a constant, always valid hex"));
    if let Err(e) = state.git_backend.update_ref(repo_id, &refname, zero, target_oid.clone()).await {
        return Err(match e {
            Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
            other => {
                tracing::error!(error = %other, repo_id = %repo_id, tag = %tag_name, "update_ref failed while creating a release tag");
                (StatusCode::INTERNAL_SERVER_ERROR, "failed to create tag").into_response()
            }
        });
    }

    Ok(target_oid)
}

#[derive(Debug, Deserialize)]
pub struct CreateTagRequest {
    pub name: String,
    /// A ref name or raw commit sha to tag, same resolution
    /// `browse.rs::resolve_ref` gives everywhere else; empty resolves to
    /// the repo's real default branch.
    #[serde(default)]
    pub from: String,
}

#[derive(Debug, Serialize)]
pub struct TagResponse {
    pub name: String,
    pub target: String,
}

/// `POST /repos/{id}/tags` -- `write` (the same standing a real `git push
/// --tags` needs), then `branch_protection::evaluate_ref_updates` for
/// parity with every other ref-creating route (see this module's own
/// doc for why that call is always `Allowed` here in practice).
pub async fn create_tag(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<CreateTagRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.name.is_empty() {
        return (StatusCode::BAD_REQUEST, "name must not be empty").into_response();
    }
    let refname = format!("refs/tags/{}", req.name);

    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed while creating a tag");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to create tag").into_response();
        }
    };
    if refs.iter().any(|r| r.name == refname) {
        return (StatusCode::CONFLICT, format!("tag {:?} already exists", req.name)).into_response();
    }

    let target = match resolve_ref(state.git_backend.as_ref(), repo_id, &req.from).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };

    let update = branch_protection::RefUpdate { old: ZERO_OID.to_string(), new: target.to_string(), refname: refname.clone() };
    match branch_protection::evaluate_ref_updates(&state, repo_id, &claims.subject, std::slice::from_ref(&update), None).await {
        Ok(RefUpdateDecision::Allowed) => {}
        Ok(RefUpdateDecision::Denied(rejection)) => {
            return (
                StatusCode::FORBIDDEN,
                format!("branch protection: {} matches protected pattern {:?}; admin required", rejection.refname, rejection.pattern),
            )
                .into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "failed to evaluate branch protection for create_tag");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to evaluate branch protection").into_response();
        }
    }

    let zero = Oid::new(ZERO_OID).unwrap_or_else(|_| unreachable!("ZERO_OID is a constant, always valid hex"));
    if let Err(e) = state.git_backend.update_ref(repo_id, &refname, zero, target.clone()).await {
        return match e {
            Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
            other => {
                tracing::error!(error = %other, repo_id = %repo_id, tag = %req.name, "update_ref failed for create_tag");
                (StatusCode::INTERNAL_SERVER_ERROR, "failed to create tag").into_response()
            }
        };
    }

    tracing::info!(actor = %claims.subject, repo_id = %repo_id, tag = %req.name, "tag created");
    (StatusCode::CREATED, Json(TagResponse { name: refname, target: target.to_string() })).into_response()
}

#[derive(Debug, Serialize)]
pub struct ReleaseResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub tag_name: String,
    pub target_commit: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub prerelease: bool,
    pub author_subject: String,
    pub created_at: DateTime<Utc>,
}

impl From<Release> for ReleaseResponse {
    fn from(r: Release) -> Self {
        ReleaseResponse {
            id: r.id,
            repo_id: r.repo_id.as_uuid(),
            tag_name: r.tag_name,
            target_commit: r.target_commit,
            title: r.title,
            body: r.body,
            draft: r.draft,
            prerelease: r.prerelease,
            author_subject: r.author_subject,
            created_at: r.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ReleaseAssetResponse {
    pub id: Uuid,
    pub name: String,
    pub content_type: Option<String>,
    pub size_bytes: i64,
    pub uploaded: bool,
    pub author_subject: String,
    pub created_at: DateTime<Utc>,
}

impl From<ReleaseAsset> for ReleaseAssetResponse {
    fn from(a: ReleaseAsset) -> Self {
        ReleaseAssetResponse { id: a.id, name: a.name, content_type: a.content_type, size_bytes: a.size_bytes, uploaded: a.uploaded, author_subject: a.author_subject, created_at: a.created_at }
    }
}

#[derive(Debug, Serialize)]
pub struct ReleaseDetailResponse {
    #[serde(flatten)]
    pub release: ReleaseResponse,
    pub assets: Vec<ReleaseAssetResponse>,
}

#[derive(Debug, Deserialize)]
pub struct CreateReleaseRequest {
    pub tag_name: String,
    /// A ref name or raw commit sha to cut the tag from; ignored (a
    /// no-op) if `tag_name` already names a real ref -- that ref's own
    /// current target is used instead, mirroring GitHub's own real
    /// behavior. Empty resolves to the repo's real default branch.
    #[serde(default)]
    pub target: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
}

/// `POST /repos/{id}/releases` -- `write`. See this module's own doc for
/// the tag-creation-or-reuse contract.
pub async fn create_release(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<CreateReleaseRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.tag_name.is_empty() {
        return (StatusCode::BAD_REQUEST, "tag_name must not be empty").into_response();
    }
    if req.title.is_empty() {
        return (StatusCode::BAD_REQUEST, "title must not be empty").into_response();
    }

    match state.releases.get_by_tag(repo_id, &req.tag_name).await {
        Ok(Some(_)) => return (StatusCode::CONFLICT, format!("a release for tag {:?} already exists", req.tag_name)).into_response(),
        Ok(None) => {}
        Err(e) => return error_response(e),
    }

    let target_commit = match resolve_or_create_tag(&state, repo_id, &claims.subject, &req.tag_name, &req.target).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };

    match state
        .releases
        .create(Uuid::new_v4(), repo_id, &req.tag_name, &target_commit.to_string(), &req.title, &req.body, req.draft, req.prerelease, &claims.subject)
        .await
    {
        Ok(release) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, tag = %req.tag_name, "release created");
            (StatusCode::CREATED, Json(ReleaseResponse::from(release))).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `GET /repos/{id}/releases` -- `read`. Flat, newest-first; no nested
/// assets (matching `merge_requests::list_merge_requests`'s own "no N+1
/// on the list endpoint" discipline) -- fetch a single release's detail
/// for its asset list.
pub async fn list_releases(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match state.releases.list_for_repo(repo_id).await {
        Ok(releases) => Json(releases.into_iter().map(ReleaseResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn get_release(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let release = match get_owned_release(&state, repo_id, release_id).await {
        Ok(release) => release,
        Err(e) => return error_response(e),
    };
    let assets = match state.releases.list_assets(release.id).await {
        Ok(assets) => assets,
        Err(e) => return error_response(e),
    };
    Json(ReleaseDetailResponse { release: release.into(), assets: assets.into_iter().map(ReleaseAssetResponse::from).collect() }).into_response()
}

#[derive(Debug, Deserialize, Default)]
pub struct PatchReleaseRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: Option<bool>,
    #[serde(default)]
    pub prerelease: Option<bool>,
}

/// `PATCH /repos/{id}/releases/{release_id}` -- `write`. `tag_name`/
/// `target_commit` are fixed at creation; see `ReleaseRepository::
/// update_fields`'s own doc for why.
pub async fn patch_release(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id)): Path<(Uuid, Uuid)>, Json(req): Json<PatchReleaseRequest>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    if let Err(e) = get_owned_release(&state, repo_id, release_id).await {
        return error_response(e);
    }
    match state.releases.update_fields(release_id, req.title.as_deref(), req.body.as_deref(), req.draft, req.prerelease).await {
        Ok(release) => Json(ReleaseResponse::from(release)).into_response(),
        Err(e) => error_response(e),
    }
}

/// `DELETE /repos/{id}/releases/{release_id}` -- `write`. Never touches
/// the underlying `refs/tags/*` ref -- see this module's own doc.
pub async fn delete_release(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned_release(&state, repo_id, release_id).await {
        return error_response(e);
    }
    match state.releases.delete(release_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, release_id = %release_id, "release deleted");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateAssetRequest {
    pub name: String,
    #[serde(default)]
    pub content_type: Option<String>,
    pub size_bytes: i64,
}

#[derive(Debug, Serialize)]
pub struct CreateAssetResponse {
    #[serde(flatten)]
    pub asset: ReleaseAssetResponse,
    pub upload_url: String,
    pub expires_in: u64,
}

/// `POST /repos/{id}/releases/{release_id}/assets` -- `write`. Hands out
/// a presigned PUT and records an `uploaded=false` row; see
/// [`verify_asset`] for the other half.
pub async fn create_asset(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id)): Path<(Uuid, Uuid)>, Json(req): Json<CreateAssetRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let release = match get_owned_release(&state, repo_id, release_id).await {
        Ok(release) => release,
        Err(e) => return error_response(e),
    };

    if req.name.is_empty() {
        return (StatusCode::BAD_REQUEST, "name must not be empty").into_response();
    }
    if req.size_bytes < 0 {
        return (StatusCode::BAD_REQUEST, "size_bytes must not be negative").into_response();
    }

    let existing = match state.releases.list_assets(release.id).await {
        Ok(assets) => assets,
        Err(e) => return error_response(e),
    };
    if existing.iter().any(|a| a.name == req.name) {
        return (StatusCode::CONFLICT, format!("an asset named {:?} already exists on this release", req.name)).into_response();
    }

    let asset = match state.releases.create_asset(Uuid::new_v4(), release.id, &req.name, req.content_type.as_deref(), req.size_bytes, &claims.subject).await {
        Ok(asset) => asset,
        Err(e) => return error_response(e),
    };

    let key = asset_key(repo_id, release.id, asset.id);
    match state.blob_store.presign_put(&key, PRESIGN_TTL).await {
        Ok(url) => (
            StatusCode::CREATED,
            Json(CreateAssetResponse { asset: asset.into(), upload_url: url.to_string(), expires_in: PRESIGN_TTL.as_secs() }),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, asset_id = %asset.id, "failed to presign a release asset upload URL");
            // The metadata row already exists (uploaded=false) even though
            // presigning failed -- consistent with `lfs.rs::plan_upload`'s
            // own "the record and the presign are separate real steps"
            // shape; a caller can retry by deleting and recreating the
            // asset, or a future `POST .../assets/{id}/upload-url` retry
            // route could reuse the existing row (not needed for v1).
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to prepare an upload URL").into_response()
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "status")]
enum VerifyAssetResponse {
    #[serde(rename = "verified")]
    Verified {
        #[serde(flatten)]
        asset: ReleaseAssetResponse,
    },
    #[serde(rename = "size_mismatch")]
    SizeMismatch { expected: i64, actual: u64 },
    #[serde(rename = "not_found")]
    NotFound,
}

/// `POST /repos/{id}/releases/{release_id}/assets/{asset_id}/verify` --
/// `write`. The one point in this flow where the server independently
/// confirms a presigned upload actually landed, mirroring
/// `lfs.rs::verify`'s own doc. Idempotent: verifying an already-verified
/// asset just re-confirms it.
pub async fn verify_asset(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id, asset_id)): Path<(Uuid, Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    let release = match get_owned_release(&state, repo_id, release_id).await {
        Ok(release) => release,
        Err(e) => return error_response(e),
    };
    let asset = match get_owned_asset(&state, release.id, asset_id).await {
        Ok(asset) => asset,
        Err(e) => return error_response(e),
    };

    let key = asset_key(repo_id, release.id, asset.id);
    match state.blob_store.stat(&key).await {
        Ok(meta) if meta.size == asset.size_bytes as u64 => match state.releases.mark_asset_uploaded(asset.id, meta.size as i64).await {
            Ok(updated) => Json(VerifyAssetResponse::Verified { asset: updated.into() }).into_response(),
            Err(e) => error_response(e),
        },
        Ok(meta) => Json(VerifyAssetResponse::SizeMismatch { expected: asset.size_bytes, actual: meta.size }).into_response(),
        Err(_) => Json(VerifyAssetResponse::NotFound).into_response(),
    }
}

/// `GET /repos/{id}/releases/{release_id}/assets/{asset_id}/download` --
/// `read`. A real redirect to a presigned GET, so a plain `curl -L` (from
/// a human or a CI job) just works, exactly like `lfs.rs`'s own
/// direct-to-object-store download shape.
pub async fn download_asset(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id, asset_id)): Path<(Uuid, Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let release = match get_owned_release(&state, repo_id, release_id).await {
        Ok(release) => release,
        Err(e) => return error_response(e),
    };
    let asset = match get_owned_asset(&state, release.id, asset_id).await {
        Ok(asset) => asset,
        Err(e) => return error_response(e),
    };
    if !asset.uploaded {
        return (StatusCode::NOT_FOUND, "asset has not finished uploading").into_response();
    }

    let key = asset_key(repo_id, release.id, asset.id);
    match state.blob_store.presign_get(&key, PRESIGN_TTL).await {
        Ok(url) => Redirect::temporary(url.as_str()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, asset_id = %asset.id, "failed to presign a release asset download URL");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to prepare a download URL").into_response()
        }
    }
}

/// `DELETE /repos/{id}/releases/{release_id}/assets/{asset_id}` --
/// `write`. Best-effort object deletion: the metadata row is the source
/// of truth for what a viewer sees, so a real store error here is logged
/// and swallowed rather than failing the request -- the same posture
/// `repos::delete_repo`'s own LFS cleanup already takes.
pub async fn delete_asset(State(state): State<AppState>, headers: HeaderMap, Path((id, release_id, asset_id)): Path<(Uuid, Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let release = match get_owned_release(&state, repo_id, release_id).await {
        Ok(release) => release,
        Err(e) => return error_response(e),
    };
    let asset = match get_owned_asset(&state, release.id, asset_id).await {
        Ok(asset) => asset,
        Err(e) => return error_response(e),
    };

    if let Err(e) = state.releases.delete_asset(asset.id).await {
        return error_response(e);
    }

    let key = asset_key(repo_id, release.id, asset.id);
    if let Err(e) = state.blob_store.delete(&key).await {
        tracing::warn!(error = %e, repo_id = %repo_id, asset_id = %asset.id, "failed to delete a release asset's underlying object (metadata row already removed)");
    }

    tracing::info!(actor = %claims.subject, repo_id = %repo_id, asset_id = %asset.id, "release asset deleted");
    StatusCode::NO_CONTENT.into_response()
}
