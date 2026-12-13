//! Repo-creation API (P0-4): `POST /repos` creates a bare repo on disk
//! (via `GitBackend::create_repo`) and a matching metadata row (via
//! `MetadataRepository::create_repository`). As of P1-1, `apps/server`
//! only wires these two trait calls together — the actual git-init +
//! hook-install logic lives in `crates/git`, and the Postgres insert in
//! `crates/metadata`.
//!
//! **PFIX-1** (Phase FIX, Finding 2): the identifier a client supplies
//! (`path`) and the identifier `GitBackend`/`RepositoryStorage` actually
//! key on (`RepoId`, now an opaque UUID) are no longer the same value —
//! `RepoId::generate()` mints the stable id here, `MetadataRepository`
//! records the human path alongside it.
//!
//! **P1-5** closes this endpoint's long-tracked "zero auth check" gap.
//! Every caller must now authenticate, and creating a repository *inside an
//! org* requires `admin` on that org node. `org_id: None` still means "the
//! global, org-less path space" and is still open to any authenticated
//! caller — the deliberate, documented unscoped default (see
//! `auth::authz::Decision::AllowedUnscoped`); org-less repos are the only
//! kind that existed before P1-4 and there is no tree above them to carry a
//! binding.
//!
//! **P1-8** adds `POST /repos/{id}/fork` (`ARCHITECTURE.md` §4.6). Forking
//! is two authorization checks, not one: `read` on the *source* repo
//! (anyone who can clone it may fork it — forking never implicitly grants
//! write access back to upstream) and the same "may I create a repo here"
//! check `create_repo` already makes on the *target* org. The actual
//! not-a-copy mechanism (`objects/info/alternates`,
//! `storage::ForkAwareRepositoryStorage`) lives in `crates/git`/
//! `crates/storage` — this handler only resolves the fork's network root
//! (its source's own network root, or the source itself if the source
//! isn't already a fork) and wires the two trait calls together, the same
//! shape `create_repo` already has for the non-fork case.

use crate::authn;
use crate::merge_requests::resolve_branch_tip;
use crate::mirror_scheduler;
use crate::repo_stats::{is_supported_language, language_for_path};
use crate::refs;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, OrgId, RepoId, RepoPath};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateRepoRequest {
    pub path: String,
    #[serde(default)]
    pub org_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct ForkRepoRequest {
    pub path: String,
    #[serde(default)]
    pub org_id: Option<Uuid>,
}

/// `POST /repos/import` (NF-33: "import via mirror-then-detach").
/// `org_id` is required, not optional like `CreateRepoRequest`'s own —
/// `mirrors::create_mirror` already refuses a mirror on an org-less
/// repository (no `admin` distinct from any other authenticated
/// caller), and an import that can never get a working mirror is a
/// contradiction in terms.
#[derive(Debug, Deserialize)]
pub struct ImportRepoRequest {
    pub path: String,
    pub org_id: Uuid,
    pub remote_url: String,
    /// An already-resolved `SecretId` handle, same "resolve, don't
    /// mint" split `mirrors::CreateMirrorRequest`'s own field follows.
    #[serde(default)]
    pub credentials_secret_id: Option<Uuid>,
}

/// `RepoResponse` plus the one thing a caller needs to actually
/// complete "import via mirror-then-detach" later: the mirror's own id,
/// for the eventual `DELETE /repos/{id}/mirrors/{mirror_id}` "detach"
/// call. Without this, a caller would have to make a second
/// `GET /repos/{id}/mirrors` round trip just to learn the id this
/// response already has in hand.
#[derive(Debug, Serialize)]
pub struct ImportRepoResponse {
    #[serde(flatten)]
    pub repo: RepoResponse,
    pub mirror_id: Uuid,
    /// How many refs the real, synchronous first sync actually updated
    /// — `0` is a legitimate, real outcome (an empty upstream, or one
    /// with a default branch this fetch didn't need to move), not an
    /// error; a caller wanting to distinguish "synced, nothing to bring
    /// over" from "hasn't synced yet" reads this rather than guessing
    /// from `last_pull_synced_at` alone.
    pub updated_refs: usize,
}

#[derive(Debug, Serialize)]
pub struct RepoResponse {
    pub id: Uuid,
    pub path: String,
    pub disk_path: String,
    /// `None` for an org-less repository (P1-5's unscoped default).
    /// Added UI-1a: `list_repos` needs it to group/display repos by org;
    /// `create_repo`/`fork_repo` had this on the `Repository` row all
    /// along but never surfaced it in their own response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<Uuid>,
    /// `None` unless this repository is itself a fork (P1-8).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_parent_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_network_id: Option<Uuid>,
    /// NF-9: `"private"` or `"internal"`.
    pub visibility: String,
    /// NF-9b: `None` unless this repository is currently archived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Real "when did this repository last actually change" (found live:
    /// the repo list had no way to tell a repository with fresh activity
    /// from one untouched for months). Defaults to `Repository::created_at`
    /// here — the honest answer for a repo this response was just built
    /// for fresh (just created/forked/imported, nothing has pushed to it
    /// since) — `list_repos` overrides it per-repo with the real
    /// `MetadataRepository::last_activity_at` answer (`ref.updated_at`,
    /// the actual "a real push landed" signal), since only that handler
    /// has a real reason to pay for the extra bulk query.
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// Backlog item 2: `None` when never set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The branch the repository's HEAD names; set only by `get_repo` (a managed worker clones that branch).
    /// `None` for a repository with no HEAD yet, and in every list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// The address a git remote uses for this repository, without the host and the `.git`:
    /// `<organization path with slashes>/<path>`, or just `path` for a repository outside any organization.
    /// `path` alone is the repository's own name and does not resolve; set only by `get_repo`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_path: Option<String>,
    /// REQ-RMR-013: whether this caller may open the admin-only mirror
    /// history from the list. The summary itself is shown to every reader.
    pub can_admin: bool,
    /// REQ-RMR-013: the mirror summary the repository list needs, resolved in
    /// one bulk query for the whole page. `None` means "no mirror"; it never
    /// carries the remote URL or any credential value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mirror: Option<RepoMirrorSummary>,
}

#[derive(Debug, Serialize)]
pub struct RepoMirrorSummary {
    pub mirrors: Vec<RepoMirrorEntry>,
}

#[derive(Debug, Serialize)]
pub struct RepoMirrorEntry {
    pub mirror_id: Uuid,
    pub direction: String,
    pub last_pull_status: Option<String>,
    pub last_pull_synced_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_pull_outcome: Option<String>,
    pub last_push_status: Option<String>,
    pub last_push_synced_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_push_outcome: Option<String>,
}

impl From<metadata::Repository> for RepoResponse {
    fn from(repository: metadata::Repository) -> Self {
        Self {
            id: repository.id.as_uuid(),
            path: repository.path.to_string(),
            disk_path: repository.disk_path,
            org_id: repository.org_id,
            fork_parent_id: repository.fork_parent_id.map(|id| id.as_uuid()),
            fork_network_id: repository.fork_network_id.map(|id| id.as_uuid()),
            visibility: repository.visibility.as_str().to_string(),
            archived_at: repository.archived_at,
            updated_at: repository.created_at,
            description: repository.description,
            default_branch: None,
            clone_path: None,
            can_admin: false,
            mirror: None,
        }
    }
}

/// `PATCH /repos/{id}` request body (NF-9/NF-9b). Both fields optional and
/// independently applicable — a caller may flip visibility, archive
/// state, or both in one request; `None` on a field leaves it untouched.
#[derive(Debug, Deserialize, Default)]
pub struct PatchRepoRequest {
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub archived: Option<bool>,
    /// NF-16: the branch's short name (`"main"`, not `"refs/heads/main"`)
    /// to make this repository's real default. Must already exist as a
    /// real branch — `GitBackend::set_head` itself doesn't enforce that
    /// (a real `git symbolic-ref` never has), so this route is where
    /// "the caller-chosen default must already exist" is actually
    /// decided, per that trait method's own doc.
    #[serde(default)]
    pub default_branch: Option<String>,
    /// Backlog item 2: absent leaves the description untouched; `""`
    /// clears it back to unset -- the same "empty string clears" contract
    /// `organization.architecture_doc`'s own `PATCH /orgs/{id}` already
    /// established (`orgs::patch_org`, `OrganizationRepository::update_project_fields`).
    #[serde(default)]
    pub description: Option<String>,
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "repo API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

pub async fn create_repo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRepoRequest>,
) -> impl IntoResponse {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // Authorize *before* creating anything on disk: a denied request must
    // leave no trace, and `create_repo` below is not transactional.
    //
    // Deliberately NOT collapsed into a single `if let ... && let ...`
    // chain (found live): the inner check has no `else` of
    // its own -- "org_id present and authorized" must fall straight
    // through to repo creation below, not into the `else if`/`else`
    // arms, which apply only to "org_id absent". A `&&`-chain merges
    // both conditions into one, so that fall-through case would wrongly
    // re-enter the `else if is_strict_org_scoping()` arm and reject a
    // valid, authorized request. This exact collapse shipped once
    // already (41790bb7d, a mechanical clippy `collapsible_if` fix) and
    // broke every org-scoped `POST /repos` under strict mode.
    if let Some(org_id) = req.org_id {
        if let Err(e) =
            state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Admin).await
        {
            return authn::forbidden(e);
        }
    } else if state.authorizer.is_strict_org_scoping() {
        // NF-12 follow-up (found live, not assumed): under strict mode,
        // `CasbinAuthorizer::enforce` denies *every* caller, including
        // this very request's own subject, from ever reading or writing
        // an org-less resource -- letting this request through would
        // create a repository nobody, not even its creator, could ever
        // reach again. Refused here, before anything is created on disk
        // or in the database, rather than left to silently succeed into
        // a permanently orphaned row.
        return (
            StatusCode::BAD_REQUEST,
            "org_id is required under strict org scoping -- an org-less repository would be \
             unreachable by anyone, including its own creator, the moment it's created",
        )
            .into_response();
    } else {
        tracing::debug!(subject = %claims.subject, "creating an org-less repository (P1-5 unscoped default)");
    }

    let repo_path = match RepoPath::new(req.path) {
        Ok(path) => path,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let repo_id = RepoId::generate();

    if let Err(e) = state.git_backend.create_repo(repo_id).await {
        tracing::error!(error = %e, repo_id = %repo_id, path = %repo_path, "failed to create repo on disk");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to initialize repository").into_response();
    }

    let disk_path = state.storage.repo_dir(repo_id).to_string_lossy().to_string();

    // NOTE (known Phase 0 gap, carried forward unchanged by P1-1's
    // extraction): if this insert fails, the bare repo directory created
    // above is left orphaned on disk. Fine for a spike; a real
    // implementation needs either a transactional create (repo row first,
    // dir second, with rollback) or a reconciliation sweep — tracked in
    // the context log, not silently ignored.
    match state.metadata.create_repository(repo_id, repo_path.clone(), req.org_id, &disk_path).await {
        Ok(repository) => (StatusCode::CREATED, Json(RepoResponse::from(repository))).into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, path = %repo_path, "failed to insert repository row");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to record repository").into_response()
        }
    }
}

/// `GET /repos/{id}`. User-reported: with no matching single-repo read
/// route, every page that needs one repository's own real `path`/`org_id`
/// (the clone-URL dialog chief among them) had to be handed it via
/// React Router's `location.state` from whatever page linked here --
/// silent on a direct link, a refresh, or a chain of pages that each
/// independently fall back to a truncated id-prefix placeholder for
/// *display* and then pass that same placeholder on as if it were the
/// real path. `PATCH /repos/{id}` already existed with no `GET`
/// counterpart at all -- this is that missing, ordinary single-resource
/// read, not a new concept.
pub async fn get_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }
    match state.metadata.get_repository(repo_id).await {
        Ok(repository) => {
            let mut response = RepoResponse::from(repository);
            response.default_branch = state.git_backend.resolve_head(repo_id).await.ok().flatten();
            response.clone_path = Some(match response.org_id {
                Some(org_id) => match state.organizations.get_organization(OrgId::new(org_id)).await {
                    Ok(org) => format!("{}/{}", org.path.replace('.', "/"), response.path),
                    Err(e) => return error_response(e),
                },
                None => response.path.clone(),
            });
            Json(response).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `PATCH /repos/{id}` (NF-9/NF-9b, `default_branch` NF-16): flips
/// visibility and/or archive state, and/or moves the repository's real
/// default branch (`GitBackend::set_head`, validated against the real
/// ref list first — that trait method itself permits a not-yet-existing
/// target, but a REST caller choosing one that doesn't exist is a real
/// mistake worth a `400`, not a silently-accepted unborn HEAD). Requires
/// `admin` on the repo — the same standing branch
/// protection and mirror config already require (`branch_protection::authorize`,
/// `mirrors::authorize`), and the same "org-less repos have no admin
/// distinct from any other authenticated caller" restriction those two
/// establish: visibility/archive are meaningless (and unenforceable, since
/// `CasbinAuthorizer::enforce` only ever consults them for an org-scoped
/// repo) on a repository nothing in the org tree governs.
pub async fn patch_repo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<PatchRepoRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await {
        return authn::forbidden(e);
    }

    let mut repository = match state.metadata.get_repository(repo_id).await {
        Ok(repository) => repository,
        Err(e) => return error_response(e),
    };
    let Some(org_id) = repository.org_id else {
        return error_response(Error::InvalidInput(
            "visibility and archive state cannot be set on a repository with no organization -- \
             org-less repositories have no admin distinct from any other authenticated caller"
                .to_string(),
        ));
    };

    let visibility = match req.visibility.as_deref().map(metadata::RepoVisibility::parse).transpose() {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };

    if let Some(visibility) = visibility {
        repository = match state.metadata.set_repository_visibility(repo_id, visibility).await {
            Ok(r) => r,
            Err(e) => return error_response(e),
        };
    }
    if let Some(archived) = req.archived {
        repository = match state.metadata.set_repository_archived(repo_id, archived).await {
            Ok(r) => r,
            Err(e) => return error_response(e),
        };
    }
    if let Some(description) = &req.description {
        let description = if description.is_empty() { None } else { Some(description.as_str()) };
        repository = match state.metadata.set_repository_description(repo_id, description).await {
            Ok(r) => r,
            Err(e) => return error_response(e),
        };
    }

    if let Some(default_branch) = &req.default_branch {
        let _ref_lock = match metadata::ref_lock::acquire(&state.db_pool, repo_id.as_uuid()).await {
            Ok(lock) => lock,
            Err(error) => return error_response(Error::Other(format!("cannot serialize default branch update: {error}"))),
        };
        let refs = match state.git_backend.list_refs(repo_id).await {
            Ok(refs) => refs,
            Err(e) => return error_response(e),
        };
        let refname = format!("refs/heads/{default_branch}");
        if !refs.iter().any(|r| r.name == refname) {
            return error_response(Error::InvalidInput(format!("branch {default_branch:?} does not exist")));
        }
        if let Err(e) = state.git_backend.set_head(repo_id, default_branch).await {
            return error_response(e);
        }
    }

    // P1-6: both fields ride in `CasbinAuthorizer`'s `resource_facts_of`
    // cache (NF-9/NF-9b), scoped exactly like a role binding — a write
    // here must invalidate the same way `role_bindings.rs`/`orgs.rs` do,
    // or the old value keeps deciding requests for up to `ORG_PATH_CACHE_TTL`.
    if req.visibility.is_some() || req.archived.is_some() {
        let org_path = match state.organizations.get_organization(OrgId::new(org_id)).await {
            Ok(org) => org.path,
            Err(e) => return error_response(e),
        };
        crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &org_path)
            .await;
    }

    Json(RepoResponse::from(repository)).into_response()
}

/// `DELETE /repos/{id}` (NF-37: "repository delete — refuse rather than
/// corrupt"). Requires `admin`, and refuses an org-less repository the
/// same way `patch_repo` already does — deleting one is *more*
/// consequential than flipping its visibility, not less, so the same
/// "no admin distinct from any other authenticated caller" restriction
/// applies at least as strongly.
///
/// **Refuses outright rather than repacking** if this repository is a
/// fork-network root any live fork still depends on
/// (`MetadataRepository::is_fork_network_root_with_live_forks`) — forks
/// share objects via `objects/info/alternates` pointing directly at this
/// repository's own `objects/` directory; deleting it out from under a
/// live fork would leave that fork's own history unreadable. A real
/// repack-and-reparent onto a surviving fork is real, separate future
/// scope (this task's own DoD title is "refuse rather than corrupt," not
/// "never blocked") — the caller detaches/deletes the forks first.
///
/// Order of operations, each a real, separate failure mode: (0) list this
/// repository's own LFS objects (`lfs_object_meta`'s rows cascade away
/// the instant step 1 runs, so this is the last chance to learn which
/// `BlobStore` keys existed at all) (1) the Postgres row, and everything
/// else `ON DELETE CASCADE` reaches from it (`delete_repository`'s own
/// doc) (2) the `RepositoryDeleted` event, so `search_indexer`/
/// `code_search_indexer` clean up the one thing a Postgres cascade can
/// never reach (3) the on-disk git directory (4) the real LFS objects
/// listed in step 0, one `BlobStore::delete` each. (1) and (2)/(3)/(4)
/// are **not** one atomic transaction — the same accepted gap `NF-18`'s
/// own domain events already have (that row's own doc: the metadata
/// trait exposes no transaction across the crate boundary). If any of
/// (2)/(3)/(4) fails after (1) succeeds, the repository is gone from
/// every API and search result but some of its bytes linger (on disk,
/// in the object store, or both) — a real, named, bounded gap (a
/// reclaim sweep for either is real future scope), logged loudly rather
/// than silently, and strictly safer than the reverse ordering would be
/// (deleting bytes out from under a still-registered repository's own
/// routes, which would then 500 trying to read them).
pub async fn delete_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await {
        return authn::forbidden(e);
    }

    let repository = match state.metadata.get_repository(repo_id).await {
        Ok(repository) => repository,
        Err(e) => return error_response(e),
    };
    let Some(org_id) = repository.org_id else {
        return error_response(Error::InvalidInput(
            "a repository with no organization cannot be deleted through this route -- \
             org-less repositories have no admin distinct from any other authenticated caller"
                .to_string(),
        ));
    };

    match state.metadata.is_fork_network_root_with_live_forks(repo_id).await {
        Ok(true) => {
            return (
                StatusCode::CONFLICT,
                "this repository is a fork-network root with real, live forks -- detach or delete them first",
            )
                .into_response();
        }
        Ok(false) => {}
        Err(e) => return error_response(e),
    }

    // NF-37 follow-up: real LFS blob-store cleanup, closing the gap that
    // task's own DoD named and deliberately deferred ("blob-store (LFS)
    // object cleanup... a real, separate follow-up, not attempted
    // here"). Read *before* the metadata delete below -- `lfs_object_meta`
    // itself is `ON DELETE CASCADE` off `repository`, so its rows are
    // gone the instant that row is, same as every other real FK on that
    // table (`MetadataRepository::delete_repository`'s own doc); this is
    // the one and only chance to learn which `BlobStore` keys this
    // repository ever owned before that happens. A lookup failure here
    // is logged, not fatal -- the same "the real deletion is more
    // important than a cleanup step" posture the on-disk directory
    // removal below already takes.
    let lfs_objects = match state.lfs.list_objects_for_repo(repo_id).await {
        Ok(objects) => objects,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "failed to list this repository's LFS objects before deleting it -- its blob-store objects will not be cleaned up");
            Vec::new()
        }
    };

    if let Err(e) = state.metadata.delete_repository(repo_id).await {
        return error_response(e);
    }

    // P1-6/NF-9's own trap, now for delete too: `CasbinAuthorizer`'s
    // `resource_facts_of` cache (`Finding 3`) deliberately serves a stale
    // answer instead of erroring when a refresh fails -- built for a
    // real Postgres *outage*, but a deleted repository's refresh also
    // fails (a real `NotFound`), so without this invalidation a request
    // already holding this repository's facts cached would keep sailing
    // straight through `enforce` after the row is gone, all the way to
    // `GitBackend` trying to open a now-missing directory (found live:
    // that path 500s, not 404s). Same call `patch_repo` already makes
    // after its own visibility/archive writes.
    if let Ok(org) = state.organizations.get_organization(OrgId::new(org_id)).await {
        crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &org.path).await;
    }

    let event = crate::events::RepositoryDeleted { repo: repo_id.to_string() };
    let payload = serde_json::to_value(&event).expect("RepositoryDeleted always serializes to a valid JSON value");
    if let Err(e) =
        crate::outbox::record_event(&state.db_pool, repo_id.as_uuid(), crate::events::REPOSITORY_DELETED_TOPIC, &repo_id.to_string(), &payload).await
    {
        tracing::error!(
            error = %e, repo_id = %repo_id,
            "failed to record the RepositoryDeleted outbox event -- search indexes will not clean up for this repository until manually reindexed"
        );
    }

    let repo_dir = state.storage.repo_dir(repo_id);
    if let Err(e) = tokio::fs::remove_dir_all(&repo_dir).await {
        tracing::error!(
            error = %e, repo_id = %repo_id, path = %repo_dir.display(),
            "failed to remove the repository's on-disk directory after deleting its metadata row -- its bytes remain on disk"
        );
    }

    // The real LFS cleanup itself -- one `BlobStore::delete` per object
    // this repository ever verified (`lfs::object_key`'s own doc: always
    // repo-scoped, `lfs/<repo_id>/<oid>`, so this can never touch another
    // repository's object even when both share a real content hash). A
    // per-object failure is logged, not fatal -- a partial cleanup still
    // leaves fewer orphaned objects than none at all, and the repository
    // itself is already gone regardless.
    for object in lfs_objects {
        let key = crate::lfs::object_key(repo_id, &object.oid);
        if let Err(e) = state.blob_store.delete(&key).await {
            tracing::error!(error = %e, repo_id = %repo_id, oid = %object.oid, "failed to delete an LFS object from the blob store after deleting its repository");
        }
    }

    StatusCode::NO_CONTENT.into_response()
}

pub async fn fork_repo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<ForkRepoRequest>,
) -> impl IntoResponse {
    let source_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // §4.6: "forking is a grant evaluated on the network root" -- anyone
    // who can read the source may fork it. Checked before the target-org
    // check below so a caller with no standing on the source at all learns
    // "forbidden" without needing to also name a valid target org first.
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(source_id), Action::Read).await {
        return authn::forbidden(e);
    }
    // Same "may I create a repo here" check `create_repo` already makes --
    // forking into an org is exactly as privileged as creating any other
    // repo there, no more, no less. Never implicitly grants anything back
    // on the source: this check is entirely about the *destination*.
    if let Some(org_id) = req.org_id
        && let Err(e) =
            state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Admin).await
    {
        return authn::forbidden(e);
    }

    let source = match state.metadata.get_repository(source_id).await {
        Ok(repository) => repository,
        Err(e) => return error_response(e),
    };
    // Finding 5 (2026-07-30 review), user's call: forbid at the edge,
    // matching the earlier review's Finding-8 precedent ("forbid the
    // operation rather than invent a governance rule"). An org-scoped
    // source repo forked with no destination org_id landed in the
    // org-less, `AllowedUnscoped` space -- read *and* write for any
    // authenticated caller -- republishing its full history (fork seeding
    // is a real ref/object share, not an empty shell) into a strictly
    // wider audience than the source ever had, with one authenticated POST
    // and no other privilege. A fork of an already org-less repo is
    // unaffected: it was already in the open space, so forking it there
    // again changes nothing about who can already reach its content.
    if source.org_id.is_some() && req.org_id.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            "forking an org-scoped repository requires naming a destination org_id -- forking into the \
             unscoped space would make this repository's full history readable and writable by any \
             authenticated caller, wider than the source's own audience",
        )
            .into_response();
    }
    // A fork of a fork still belongs to the *original* network -- forking
    // an already-forked repo must not create a chain of alternates several
    // levels deep, just one more fork pointing directly at the one real
    // object store every fork in the network ultimately shares.
    let network_root = source.fork_network_id.unwrap_or(source_id);

    let repo_path = match RepoPath::new(req.path) {
        Ok(path) => path,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let fork_id = RepoId::generate();

    if let Err(e) = state.git_backend.create_repo_as_fork(fork_id, network_root).await {
        tracing::error!(error = %e, fork_id = %fork_id, source_id = %source_id, "failed to create fork on disk");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to initialize fork").into_response();
    }

    // Finding 7 (2026-07-30 review): `create_repo_as_fork` seeds the fork's
    // refs by shelling `git update-ref` out from this server process, not
    // from the CGI subprocess `serve_smart_http` sets
    // `APP_INTERNAL_REF_CALLBACK_URL` on -- so the `reference-transaction`
    // hook it installed exits 0 and mirrors nothing, leaving a fresh fork
    // with a full ref set on disk and zero rows in `REF` until the first
    // real push. `GitBackend::list_refs` is the source of truth here (the
    // fork's own directory, already written above), so this reconciles the
    // read-model directly rather than threading the callback env vars
    // through a non-CGI subprocess -- keeps `crates/git` unaware of the
    // read-model, matching every other boundary in this file. Logged, not
    // fatal: the fork itself is real and complete on disk either way, and
    // `refs::reconcile` can be re-run for any repo at any time.
    match state.git_backend.list_refs(fork_id).await {
        Ok(refs) => {
            let truth: Vec<(String, String)> = refs.into_iter().map(|r| (r.name, r.target.to_string())).collect();
            if let Err(e) = refs::reconcile(&state.db_pool, fork_id.as_uuid(), &truth).await {
                tracing::error!(error = %e, fork_id = %fork_id, "failed to mirror a fresh fork's seeded refs into the REF read-model");
            }
        }
        Err(e) => {
            tracing::error!(error = %e, fork_id = %fork_id, "failed to list a fresh fork's refs for REF read-model reconciliation");
        }
    }

    let disk_path = state.storage.repo_dir(fork_id).to_string_lossy().to_string();

    match state
        .metadata
        .create_fork_repository(fork_id, repo_path.clone(), req.org_id, &disk_path, source_id, network_root)
        .await
    {
        Ok(repository) => (StatusCode::CREATED, Json(RepoResponse::from(repository))).into_response(),
        Err(e) => {
            tracing::error!(error = %e, fork_id = %fork_id, path = %repo_path, "failed to insert fork repository row");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to record fork repository").into_response()
        }
    }
}

/// `POST /repos/import` (NF-33 — §3.9's "import via mirror-then-detach"):
/// creates a repository, configures a real pull-mirror on it, and runs
/// that mirror's *first* sync **synchronously**, inline with this
/// request, rather than creating an empty shell and waiting on
/// `mirror_scheduler`'s own periodic sweep to get to it — an import
/// must feel synchronous ("I imported this repo" means the content is
/// there when the request returns). Reuses
/// `mirror_scheduler::sync_one`, the exact same fetch → publish-through-
/// `outbox::record_push` → `record_sync_result` sequence a real
/// scheduled sync already runs, so an imported repository's history is
/// indistinguishable, downstream (indexer, webhooks, search), from one
/// that arrived via `git push` — this module's own doc for why that
/// matters. The mirror config this leaves behind is real, ordinary
/// `mirror_config` machinery: it keeps syncing on `mirror_scheduler`'s
/// normal interval until an operator calls
/// `DELETE /repos/{id}/mirrors/{mirror_id}` to "detach" it (`mirrors.rs`).
pub async fn import_repo(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<ImportRepoRequest>) -> impl IntoResponse {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // Same "may I create a repo here" check `create_repo` makes for an
    // org-scoped target -- an import is a repo creation with an extra
    // step, not a different privilege level.
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(req.org_id)), Action::Admin).await {
        return authn::forbidden(e);
    }

    if req.remote_url.is_empty() {
        return (StatusCode::BAD_REQUEST, "remote_url must not be empty").into_response();
    }
    if crate::mirrors::remote_url_contains_credentials(&req.remote_url) {
        return (StatusCode::BAD_REQUEST, "credentials must be stored separately from remote_url").into_response();
    }
    let repo_path = match RepoPath::new(req.path) {
        Ok(path) => path,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let repo_id = RepoId::generate();

    if let Err(e) = state.git_backend.create_repo(repo_id).await {
        tracing::error!(error = %e, repo_id = %repo_id, path = %repo_path, "import: failed to create repo on disk");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to initialize repository").into_response();
    }

    let disk_path = state.storage.repo_dir(repo_id).to_string_lossy().to_string();
    let repository = match state.metadata.create_repository(repo_id, repo_path.clone(), Some(req.org_id), &disk_path).await {
        Ok(repository) => repository,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, path = %repo_path, "import: failed to insert repository row");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to record repository").into_response();
        }
    };

    let mirror_id = Uuid::new_v4();
    if let Some(secret_id) = req.credentials_secret_id
        && let Err(error) = crate::mirror_credentials::prepare_import_credential(&state.db_pool, state.secret_store.as_ref(), req.org_id, common::SecretId::new(secret_id)).await
    {
        tracing::error!(%error, repo_id = %repo_id, mirror_id = %mirror_id, "import: failed to register mirror credentials");
        return (StatusCode::INTERNAL_SERVER_ERROR, "repository created, but failed to register mirror credentials").into_response();
    }
    let mirror = match state
        .mirrors
        .create_mirror(mirror_id, repo_id, metadata::MirrorDirection::Pull, &req.remote_url, req.credentials_secret_id.map(common::SecretId::new))
        .await
    {
        Ok(mirror) => mirror,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, mirror_id = %mirror_id, "import: repository was created but recording its mirror config failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "repository created, but failed to record its mirror config").into_response();
        }
    };

    // The real, synchronous first sync -- same lease-then-sync shape
    // `mirror_scheduler::run_once` uses, so a scheduler tick racing this
    // request can't double-fetch the mirror this handler just created.
    let job_kind = crate::lease::mirror_job_kind(mirror_id);
    let lease_handle = match crate::lease::try_acquire(&state.db_pool, repo_id.as_uuid(), &job_kind, &state.node_id).await {
        Ok(Some(handle)) => Some(handle),
        Ok(None) => {
            // A vanishingly unlikely race (the scheduler's own sweep
            // claimed this brand-new mirror before this request got to
            // it) -- not an error: the scheduler's own sync is real and
            // will complete this import just as correctly.
            tracing::info!(repo_id = %repo_id, mirror_id = %mirror_id, "import: the periodic mirror scheduler already claimed the first sync; letting it complete");
            None
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, mirror_id = %mirror_id, "import: failed to acquire the mirror lease for the first sync");
            None
        }
    };
    let sync_result = if lease_handle.is_some() {
        match state.mirror_sync_limiter.acquire_wait(mirror_id, &mirror.remote_url, mirror.credentials_secret_id).await {
            Ok(sync_lease) => {
                let started = std::time::Instant::now();
                let result = sync_lease
                    .run(mirror_scheduler::sync_one(&state.db_pool, state.git_backend.as_ref(), state.mirrors.as_ref(), state.secret_store.as_ref(), &mirror))
                    .await;
                state.availability.observe_mirror_sync_duration(crate::availability::MirrorSyncDirection::Pull, started.elapsed());
                if let Err(error) = sync_lease.release().await {
                    tracing::warn!(error = %error, repo_id = %repo_id, mirror_id = %mirror_id, "import: failed to release mirror concurrency slots");
                }
                Some(result)
            }
            Err(error) => Some(Err(error)),
        }
    } else {
        None
    };
    if let Some(handle) = &lease_handle
        && let Err(e) = crate::lease::release(&state.db_pool, handle).await
    {
        tracing::error!(error = %e, repo_id = %repo_id, mirror_id = %mirror_id, "import: failed to release the mirror lease after the first sync");
    }

    match sync_result {
        Some(Ok(report)) => (
            StatusCode::CREATED,
            Json(ImportRepoResponse { repo: RepoResponse::from(repository), mirror_id, updated_refs: report.updated_refs.len() }),
        )
            .into_response(),
        Some(Err(e)) => {
            tracing::error!(error = %e, repo_id = %repo_id, mirror_id = %mirror_id, "import: the initial mirror sync failed -- repository and mirror config were still created; the periodic scheduler will retry");
            (
                StatusCode::BAD_GATEWAY,
                format!("repository and mirror config created, but the initial sync from the remote failed: {e} -- the periodic mirror scheduler will retry automatically"),
            )
                .into_response()
        }
        // The scheduler's own sweep won the race for the first sync --
        // still a real success from this caller's point of view: the
        // repository and mirror both exist and will sync momentarily.
        None => (
            StatusCode::CREATED,
            Json(ImportRepoResponse { repo: RepoResponse::from(repository), mirror_id, updated_refs: 0 }),
        )
            .into_response(),
    }
}

/// `GET /repos` (UI-1a) — every repository the caller may `Read`, casbin-
/// re-checked per repo rather than trusted from a single coarse check.
/// Same "ACL-filter at the query boundary" shape `search_api::search_commits`
/// (P3-5) already established for an analogous "one query, many
/// resources" situation — this isn't a new pattern, it's the second real
/// adopter of one.
///
/// Reuses `MetadataRepository::list_all_repository_ids` (P3-3's own
/// discovery query) rather than adding a second one — same real,
/// documented scope limit that method's own doc already carries: a flat,
/// unscoped sweep, fine at today's scale, a real pagination need once a
/// deployment has enough repositories for it to matter (tracked in
/// `tasks/ui-workstream-context.md`, not silently assumed away).
///
/// `?org_id=` (`tasks/impr_and_errors.md`'s "Project" idea): a real,
/// indexed, server-side filter (`list_repository_ids_by_org`) rather
/// than the caller fetching every repo on the platform just to filter
/// client-side — the exact gap a "Project" view listing just its own
/// repos would otherwise hit at any real repo count.
#[derive(Debug, Deserialize)]
pub struct ListReposQuery {
    #[serde(default)]
    pub org_id: Option<Uuid>,
    /// Optional language filter. The value is matched against the files on
    /// each repository's current default branch. Unknown values are ignored
    /// so a newly added language classifier cannot make the whole repository
    /// list disappear for an older client.
    #[serde(default)]
    pub language: Option<String>,
}

/// The language filter is intentionally derived from the real default-branch
/// tree, not from the repository name, description, or a client-supplied
/// label. This is the same live file walk used by the repository stats page;
/// an empty repository simply cannot match a language.
async fn repository_contains_language(state: &AppState, repo_id: RepoId, requested: &str) -> Result<bool, Error> {
    let Some(branch) = state.git_backend.resolve_head(repo_id).await? else {
        return Ok(false);
    };
    let tip = resolve_branch_tip(state.git_backend.as_ref(), repo_id, &branch).await?;
    let files = state.git_backend.list_files_with_sizes(repo_id, tip).await?;
    Ok(files.iter().any(|(path, _)| language_for_path(path).is_some_and(|language| language.eq_ignore_ascii_case(requested))))
}

pub async fn list_repos(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<ListReposQuery>) -> impl IntoResponse {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let ids = match query.org_id {
        Some(org_id) => state.metadata.list_repository_ids_by_org(org_id).await,
        None => state.metadata.list_all_repository_ids().await,
    };
    let ids = match ids {
        Ok(ids) => ids,
        Err(e) => return error_response(e),
    };

    // Keep the filter tolerant of clients sending a language this server
    // does not classify yet. Such a value means "no language filter", not
    // "hide every repository"; the UI only offers this known list, while
    // this compatibility behavior protects older/newer clients.
    let requested_language = query
        .language
        .as_deref()
        .map(str::trim)
        .filter(|language| is_supported_language(language));

    let mut repos = Vec::with_capacity(ids.len());
    for id in ids {
        if state.authorizer.enforce(&claims, Resource::Repository(id), Action::Read).await.is_err() {
            continue;
        }
        match state.metadata.get_repository(id).await {
            Ok(repository) => {
                if let Some(language) = requested_language {
                    match repository_contains_language(&state, id, language).await {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(e) => return error_response(e),
                    }
                }
                let can_admin = state.authorizer.enforce(&claims, Resource::Repository(id), Action::Admin).await.is_ok();
                let mut response = RepoResponse::from(repository);
                response.can_admin = can_admin;
                repos.push(response);
            }
            // A repo listed a moment ago and deleted since is a real,
            // ordinary race under concurrent writers -- skip it, don't
            // fail the whole listing over one now-gone row.
            Err(Error::NotFound(_)) => continue,
            Err(e) => return error_response(e),
        }
    }

    // Real last-activity, one bulk query for the whole visible list --
    // see `RepoResponse::updated_at`'s own doc for why `list_repos`
    // specifically is worth this over the `created_at` default every
    // other repo-returning response keeps.
    let visible_ids: Vec<RepoId> = repos.iter().map(|r| RepoId::new(r.id)).collect();
    match state.metadata.last_activity_at(&visible_ids).await {
        Ok(activity) => {
            for repo in &mut repos {
                if let Some(at) = activity.get(&RepoId::new(repo.id)) {
                    repo.updated_at = *at;
                }
            }
        }
        Err(e) => {
            // A real, non-fatal degradation: the list itself is still
            // correct without this, just less useful for "what's fresh" --
            // worth logging, not worth failing the whole listing over.
            tracing::error!(error = %e, "failed to look up real repository last-activity times; list_repos falling back to created_at for all rows");
        }
    }

    // REQ-RMR-013: one bulk query for the whole page. Never the admin-only
    // per-mirror route once per row, and never the remote URL or a secret.
    match state.mirrors.list_mirrors_for_repos(&visible_ids).await {
        Ok(configs) => {
            let mut by_repo: std::collections::HashMap<Uuid, Vec<RepoMirrorEntry>> = std::collections::HashMap::new();
            for mirror in configs {
                by_repo.entry(mirror.repo_id.as_uuid()).or_default().push(RepoMirrorEntry {
                    mirror_id: mirror.id,
                    direction: mirror.direction.as_str().to_string(),
                    last_pull_status: mirror.last_pull_status,
                    last_pull_synced_at: mirror.last_pull_synced_at,
                    last_pull_outcome: mirror.last_pull_outcome,
                    last_push_status: mirror.last_push_status,
                    last_push_synced_at: mirror.last_push_synced_at,
                    last_push_outcome: mirror.last_push_outcome,
                });
            }
            for repo in &mut repos {
                if let Some(mirrors) = by_repo.remove(&repo.id) {
                    repo.mirror = Some(RepoMirrorSummary { mirrors });
                }
            }
        }
        Err(e) => return error_response(e),
    }

    Json(repos).into_response()
}
