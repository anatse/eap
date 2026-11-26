//! Org-scoped mirror credentials; plaintext exists only while entering or resolving a SecretStore value.

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use common::{Error, OrgId, RepoId, Result, SecretId};
use git::RemoteCredentials;
use secrets::SecretStore;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

type ImportCredentialRow = Option<(
    Option<Uuid>,
    Option<Uuid>,
    Option<chrono::DateTime<chrono::Utc>>,
)>;
type CredentialResolutionRow = (
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    String,
    Option<Uuid>,
    Option<chrono::DateTime<chrono::Utc>>,
);

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CredentialKind {
    HttpsToken,
    HttpsUsernamePassword,
    SshKey,
    Legacy,
}

impl CredentialKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::HttpsToken => "https_token",
            Self::HttpsUsernamePassword => "https_username_password",
            Self::SshKey => "ssh_key",
            Self::Legacy => "legacy",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CredentialBundle {
    HttpsToken {
        token: String,
    },
    HttpsUsernamePassword {
        username: String,
        password: String,
    },
    SshKey {
        private_key: String,
        known_hosts: String,
    },
}

impl CredentialBundle {
    fn into_remote(self) -> RemoteCredentials {
        match self {
            Self::HttpsToken { token } => RemoteCredentials {
                username: Some("git".to_owned()),
                password_or_token: Some(token),
                ..RemoteCredentials::default()
            },
            Self::HttpsUsernamePassword { username, password } => RemoteCredentials {
                username: Some(username),
                password_or_token: Some(password),
                ..RemoteCredentials::default()
            },
            Self::SshKey {
                private_key,
                known_hosts,
            } => RemoteCredentials {
                ssh_private_key: Some(private_key),
                known_hosts: Some(known_hosts),
                ..RemoteCredentials::default()
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CredentialInput {
    HttpsToken {
        label: String,
        token: String,
    },
    HttpsUsernamePassword {
        label: String,
        username: String,
        password: String,
    },
    SshKey {
        label: String,
        private_key: String,
        known_hosts: String,
    },
}

impl CredentialInput {
    fn label(&self) -> &str {
        match self {
            Self::HttpsToken { label, .. }
            | Self::HttpsUsernamePassword { label, .. }
            | Self::SshKey { label, .. } => label,
        }
    }

    fn kind(&self) -> CredentialKind {
        match self {
            Self::HttpsToken { .. } => CredentialKind::HttpsToken,
            Self::HttpsUsernamePassword { .. } => CredentialKind::HttpsUsernamePassword,
            Self::SshKey { .. } => CredentialKind::SshKey,
        }
    }

    fn bundle(self) -> CredentialBundle {
        match self {
            Self::HttpsToken { token, .. } => CredentialBundle::HttpsToken { token },
            Self::HttpsUsernamePassword {
                username, password, ..
            } => CredentialBundle::HttpsUsernamePassword { username, password },
            Self::SshKey {
                private_key,
                known_hosts,
                ..
            } => CredentialBundle::SshKey {
                private_key,
                known_hosts,
            },
        }
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct MirrorCredentialResponse {
    pub id: Uuid,
    pub label: String,
    pub kind: String,
    pub active: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Forbidden(_) => authn::forbidden(error),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response(),
    }
}

#[allow(clippy::result_large_err)]
async fn authorize_org(
    state: &AppState,
    headers: &HeaderMap,
    org_id: Uuid,
) -> std::result::Result<(), Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(
            &claims,
            Resource::Organization(OrgId::new(org_id)),
            Action::Admin,
        )
        .await
        .map(|_| ())
        .map_err(authn::forbidden)
}

fn validate_input(input: &CredentialInput) -> Result<()> {
    if input.label().trim().is_empty() || input.label().len() > 120 {
        return Err(Error::InvalidInput(
            "credential label must be 1 to 120 bytes".into(),
        ));
    }
    match input {
        CredentialInput::HttpsToken { token, .. } if token.is_empty() || token.len() > 8192 => Err(
            Error::InvalidInput("HTTPS token must be 1 byte to 8 KiB".into()),
        ),
        CredentialInput::HttpsUsernamePassword {
            username, password, ..
        } if username.is_empty()
            || password.is_empty()
            || username.len() > 1024
            || password.len() > 8192 =>
        {
            Err(Error::InvalidInput(
                "username and password must be non-empty and within size limits".into(),
            ))
        }
        CredentialInput::SshKey {
            private_key,
            known_hosts,
            ..
        } if private_key.is_empty()
            || private_key.len() > 16 * 1024
            || known_hosts.trim().is_empty()
            || known_hosts.len() > 32 * 1024 =>
        {
            Err(Error::InvalidInput(
                "SSH private key and known_hosts must be present and within size limits".into(),
            ))
        }
        _ => Ok(()),
    }
}

async fn store_input(
    state: &AppState,
    input: CredentialInput,
) -> Result<(CredentialKind, String, SecretId)> {
    validate_input(&input)?;
    let label = input.label().to_owned();
    let kind = input.kind();
    let bundle = serde_json::to_vec(&input.bundle())
        .map_err(|_| Error::Other("failed to encode mirror credential".into()))?;
    let secret_id = state.secret_store.put_secret(&bundle).await?;
    Ok((kind, label, secret_id))
}

#[allow(clippy::result_large_err)]
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(org_id): Path<Uuid>,
) -> std::result::Result<Json<Vec<MirrorCredentialResponse>>, Response> {
    authorize_org(&state, &headers, org_id).await?;
    let rows = sqlx::query_as::<_, MirrorCredentialResponse>(
        "SELECT id, label, kind, (secret_id IS NOT NULL AND revoked_at IS NULL) AS active, created_at, updated_at \
         FROM mirror_credential WHERE org_id = $1 ORDER BY label, id",
    )
    .bind(org_id)
    .fetch_all(&state.db_pool)
    .await
    .map_err(|_| error_response(Error::Other("failed to list mirror credentials".into())))?;
    Ok(Json(rows))
}

#[allow(clippy::result_large_err)]
pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(org_id): Path<Uuid>,
    Json(input): Json<CredentialInput>,
) -> std::result::Result<(StatusCode, Json<MirrorCredentialResponse>), Response> {
    authorize_org(&state, &headers, org_id).await?;
    let (kind, label, secret_id) = store_input(&state, input).await.map_err(error_response)?;
    let row = sqlx::query_as::<_, MirrorCredentialResponse>(
        "INSERT INTO mirror_credential (org_id, label, kind, secret_id) VALUES ($1, $2, $3, $4) \
         RETURNING id, label, kind, true AS active, created_at, updated_at",
    )
    .bind(org_id)
    .bind(label)
    .bind(kind.as_str())
    .bind(secret_id.as_uuid())
    .fetch_one(&state.db_pool)
    .await;
    match row {
        Ok(row) => Ok((StatusCode::CREATED, Json(row))),
        Err(_) => {
            let _ = state.secret_store.delete_secret(secret_id).await;
            Err(error_response(Error::Other(
                "failed to create mirror credential".into(),
            )))
        }
    }
}

#[allow(clippy::result_large_err)]
pub async fn rotate(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((org_id, credential_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<CredentialInput>,
) -> std::result::Result<Json<MirrorCredentialResponse>, Response> {
    authorize_org(&state, &headers, org_id).await?;
    let (kind, label, new_secret_id) = store_input(&state, input).await.map_err(error_response)?;
    let mut transaction = match state.db_pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            let _ = state.secret_store.delete_secret(new_secret_id).await;
            return Err(error_response(Error::Other(
                "failed to rotate mirror credential".into(),
            )));
        }
    };
    let previous_result: sqlx::Result<Option<(Option<Uuid>,)>> = sqlx::query_as(
        "SELECT secret_id FROM mirror_credential WHERE id = $1 AND org_id = $2 FOR UPDATE",
    )
    .bind(credential_id)
    .bind(org_id)
    .fetch_optional(&mut *transaction)
    .await;
    let previous = match previous_result {
        Ok(previous) => previous,
        Err(_) => {
            let _ = transaction.rollback().await;
            let _ = state.secret_store.delete_secret(new_secret_id).await;
            return Err(error_response(Error::Other(
                "failed to rotate mirror credential".into(),
            )));
        }
    };
    if previous.is_none() {
        let _ = state.secret_store.delete_secret(new_secret_id).await;
        return Err(error_response(Error::NotFound(
            "mirror credential not found".into(),
        )));
    }
    let updated = sqlx::query_as::<_, MirrorCredentialResponse>(
        "UPDATE mirror_credential SET label = $3, kind = $4, secret_id = $5, revoked_at = NULL, updated_at = now() \
         WHERE id = $1 AND org_id = $2 RETURNING id, label, kind, true AS active, created_at, updated_at",
    )
    .bind(credential_id)
    .bind(org_id)
    .bind(label)
    .bind(kind.as_str())
    .bind(new_secret_id.as_uuid())
    .fetch_one(&mut *transaction)
    .await;
    let row = match updated {
        Ok(row) => row,
        Err(_) => {
            let _ = state.secret_store.delete_secret(new_secret_id).await;
            return Err(error_response(Error::Other(
                "failed to rotate mirror credential".into(),
            )));
        }
    };
    if transaction.commit().await.is_err() {
        let _ = state.secret_store.delete_secret(new_secret_id).await;
        return Err(error_response(Error::Other(
            "failed to rotate mirror credential".into(),
        )));
    }
    if let Some((Some(old_secret),)) = previous
        && old_secret != new_secret_id.as_uuid()
        && let Err(error) = state
            .secret_store
            .delete_secret(SecretId::new(old_secret))
            .await
    {
        tracing::warn!(%error, credential_id = %credential_id, "failed to delete the previous mirror credential secret");
    }
    Ok(Json(row))
}

#[allow(clippy::result_large_err)]
pub async fn revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((org_id, credential_id)): Path<(Uuid, Uuid)>,
) -> std::result::Result<StatusCode, Response> {
    authorize_org(&state, &headers, org_id).await?;
    let mut transaction =
        state.db_pool.begin().await.map_err(|_| {
            error_response(Error::Other("failed to revoke mirror credential".into()))
        })?;
    let previous: Option<(Option<Uuid>,)> = sqlx::query_as(
        "SELECT secret_id FROM mirror_credential WHERE id = $1 AND org_id = $2 AND revoked_at IS NULL FOR UPDATE",
    )
    .bind(credential_id)
    .bind(org_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| error_response(Error::Other("failed to revoke mirror credential".into())))?;
    let Some((Some(secret_id),)) = previous else {
        return Err(error_response(Error::NotFound(
            "active mirror credential not found".into(),
        )));
    };
    sqlx::query("UPDATE mirror_credential SET secret_id = NULL, revoked_at = now(), updated_at = now() WHERE id = $1 AND org_id = $2")
        .bind(credential_id)
        .bind(org_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| error_response(Error::Other("failed to revoke mirror credential".into())))?;
    transaction
        .commit()
        .await
        .map_err(|_| error_response(Error::Other("failed to revoke mirror credential".into())))?;
    if let Err(error) = state
        .secret_store
        .delete_secret(SecretId::new(secret_id))
        .await
    {
        tracing::warn!(%error, credential_id = %credential_id, "failed to delete revoked mirror credential secret");
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn require_credential_for_org(
    pool: &PgPool,
    org_id: Uuid,
    credential_id: Uuid,
) -> Result<()> {
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT secret_id IS NOT NULL AND revoked_at IS NULL FROM mirror_credential WHERE id = $1 AND org_id = $2",
    )
    .bind(credential_id)
    .bind(org_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| Error::Other("failed to validate mirror credential".into()))?;
    match active {
        Some(true) => Ok(()),
        _ => Err(Error::InvalidInput(
            "credentials required: select an active credential from this organization".into(),
        )),
    }
}

pub async fn register_legacy_credential(
    pool: &PgPool,
    org_id: Uuid,
    secret_id: SecretId,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO mirror_credential (id, org_id, label, kind, secret_id) VALUES ($1, $2, 'Imported credential', 'legacy', $1) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(secret_id.as_uuid())
    .bind(org_id)
    .execute(pool)
    .await
    .map_err(|_| Error::Other("failed to register imported mirror credential".into()))?;
    Ok(())
}

pub async fn prepare_import_credential(
    pool: &PgPool,
    secret_store: &dyn SecretStore,
    org_id: Uuid,
    credential_id: SecretId,
) -> Result<()> {
    let row: ImportCredentialRow =
        sqlx::query_as("SELECT org_id, secret_id, revoked_at FROM mirror_credential WHERE id = $1")
            .bind(credential_id.as_uuid())
            .fetch_optional(pool)
            .await
            .map_err(|_| Error::Other("failed to validate imported mirror credentials".into()))?;
    match row {
        Some((Some(credential_org), Some(secret_id), None)) if credential_org == org_id => {
            secret_store
                .resolve(SecretId::new(secret_id))
                .await
                .map_err(|_| {
                    Error::InvalidInput("configured mirror credentials are unavailable".into())
                })?;
            Ok(())
        }
        Some(_) => Err(Error::InvalidInput(
            "configured mirror credentials are revoked or outside the import organization".into(),
        )),
        None => {
            secret_store.resolve(credential_id).await.map_err(|_| {
                Error::InvalidInput(
                    "credentials required: imported mirror credential does not exist".into(),
                )
            })?;
            register_legacy_credential(pool, org_id, credential_id).await
        }
    }
}

pub async fn resolve_for_repo(
    pool: &PgPool,
    secret_store: &dyn SecretStore,
    repo_id: RepoId,
    credential_id: Option<SecretId>,
) -> Result<RemoteCredentials> {
    let Some(credential_id) = credential_id else {
        return Ok(RemoteCredentials::default());
    };
    let row: Option<CredentialResolutionRow> = sqlx::query_as(
        "SELECT c.id, c.org_id, r.org_id, c.kind, c.secret_id, c.revoked_at \
         FROM mirror_credential c CROSS JOIN repository r WHERE c.id = $1 AND r.id = $2",
    )
    .bind(credential_id.as_uuid())
    .bind(repo_id.as_uuid())
    .fetch_optional(pool)
    .await
    .map_err(|_| Error::Other("failed to resolve mirror credential".into()))?;
    let Some((_, credential_org, repo_org, kind, secret_id, revoked_at)) = row else {
        return Err(Error::NotFound(
            "configured mirror credential is missing".into(),
        ));
    };
    if revoked_at.is_some()
        || credential_org.is_none()
        || credential_org != repo_org
        || secret_id.is_none()
    {
        return Err(Error::NotFound(
            "configured mirror credential is revoked or outside the repository organization".into(),
        ));
    }
    let Some(secret_id) = secret_id else {
        return Err(Error::NotFound(
            "configured mirror credential secret is unavailable".into(),
        ));
    };
    let value = secret_store
        .resolve(SecretId::new(secret_id))
        .await
        .map_err(|_| {
            Error::NotFound("configured mirror credential secret is unavailable".into())
        })?;
    let bytes = value.as_bytes();
    if kind != "legacy" {
        let bundle = serde_json::from_slice::<CredentialBundle>(bytes).map_err(|_| {
            Error::Other("configured mirror credential has an invalid format".into())
        })?;
        let matches_kind = matches!(
            (&kind[..], &bundle),
            ("https_token", CredentialBundle::HttpsToken { .. })
                | (
                    "https_username_password",
                    CredentialBundle::HttpsUsernamePassword { .. }
                )
                | ("ssh_key", CredentialBundle::SshKey { .. })
        );
        if !matches_kind {
            return Err(Error::Other(
                "configured mirror credential type does not match its stored value".into(),
            ));
        }
        return Ok(bundle.into_remote());
    }
    let text = String::from_utf8_lossy(bytes);
    match text.split_once(':') {
        Some((username, password)) => Ok(RemoteCredentials {
            username: Some(username.to_owned()),
            password_or_token: Some(password.to_owned()),
            ..RemoteCredentials::default()
        }),
        None => Ok(RemoteCredentials {
            username: Some("git".to_owned()),
            password_or_token: Some(text.into_owned()),
            ..RemoteCredentials::default()
        }),
    }
}

pub async fn resolve_for_scheduler(
    pool: &PgPool,
    secret_store: &dyn SecretStore,
    repo_id: RepoId,
    credential_id: Option<SecretId>,
) -> Result<RemoteCredentials> {
    resolve_for_repo(pool, secret_store, repo_id, credential_id).await
}
