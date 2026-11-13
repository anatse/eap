//! Per-repository switch for starting `agent/validate` on its own when a branch with an open merge request is pushed
//! (durable-validation-runtime option B). Off unless a repository administrator turns it on, and never on without an image:
//! `start_validation` needs one and `.platform/tasks.yaml` does not name it.

use common::{Error, RepoId, Result};
use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ValidationAutostart {
    pub enabled: bool,
    pub image: Option<String>,
}

impl ValidationAutostart {
    /// An image is one container reference: no whitespace, no control characters, at most 255 bytes. Enabling needs one.
    pub fn validate(self) -> Result<Self> {
        if let Some(image) = &self.image
            && (image.is_empty() || image.len() > 255 || image.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return Err(Error::InvalidInput("the validation image must be one container reference of at most 255 characters without whitespace".into()));
        }
        if self.enabled && self.image.is_none() {
            return Err(Error::InvalidInput("automatic validation cannot be enabled without an image".into()));
        }
        Ok(self)
    }
}

pub struct PostgresValidationAutostartRepository {
    pool: PgPool,
}

impl PostgresValidationAutostartRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The setting of `repo_id`; a repository that never set it is off.
    pub async fn get(&self, repo_id: RepoId) -> Result<ValidationAutostart> {
        let row = sqlx::query_as::<_, (bool, Option<String>)>("SELECT enabled, image FROM validation_autostart WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row.map_or_else(ValidationAutostart::default, |(enabled, image)| ValidationAutostart { enabled, image }))
    }

    pub async fn set(&self, repo_id: RepoId, setting: ValidationAutostart, updated_by: &str) -> Result<()> {
        let setting = setting.validate()?;
        sqlx::query(
            "INSERT INTO validation_autostart (repo_id, enabled, image, updated_by) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (repo_id) DO UPDATE SET enabled = EXCLUDED.enabled, image = EXCLUDED.image, \
             updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(setting.enabled)
        .bind(&setting.image)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    pub async fn clear(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM validation_autostart WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("validation-autostart-{repo_id}"))
            .bind(format!("/tmp/validation-autostart-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        repo_id
    }

    fn setting(enabled: bool, image: Option<&str>) -> ValidationAutostart {
        ValidationAutostart { enabled, image: image.map(str::to_owned) }
    }

    #[test]
    fn enabling_needs_an_image_and_an_image_is_one_reference() {
        assert!(setting(false, None).validate().is_ok(), "off without an image is the default");
        assert!(setting(false, Some("registry/rust:1")).validate().is_ok(), "an image may be kept while off");
        assert!(setting(true, Some("registry/rust:1")).validate().is_ok());
        assert!(setting(true, None).validate().is_err(), "on without an image");
        for bad in ["", "two words", "tab\there", "nl\nx"] {
            assert!(setting(false, Some(bad)).validate().is_err(), "{bad:?} accepted");
        }
        assert!(setting(false, Some(&"a".repeat(256))).validate().is_err());
        assert!(setting(false, Some(&"a".repeat(255))).validate().is_ok());
    }

    #[tokio::test]
    async fn the_setting_is_off_until_set_and_returns_what_was_stored() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = repo(&pool).await;
        let repository = PostgresValidationAutostartRepository::new(pool.clone());
        assert_eq!(repository.get(repo_id).await.unwrap(), ValidationAutostart::default());
        repository.set(repo_id, setting(true, Some("registry/rust:1")), "admin").await.unwrap();
        assert_eq!(repository.get(repo_id).await.unwrap(), setting(true, Some("registry/rust:1")));
        repository.set(repo_id, setting(false, Some("registry/rust:1")), "admin").await.unwrap();
        assert_eq!(repository.get(repo_id).await.unwrap(), setting(false, Some("registry/rust:1")), "off keeps the image");
        assert!(repository.set(repo_id, setting(true, None), "admin").await.is_err());
        assert_eq!(repository.get(repo_id).await.unwrap(), setting(false, Some("registry/rust:1")), "a refused write changes nothing");
        repository.clear(repo_id).await.unwrap();
        assert_eq!(repository.get(repo_id).await.unwrap(), ValidationAutostart::default());
    }

    /// The database refuses an enabled row without an image even when the application check is bypassed.
    #[tokio::test]
    async fn the_database_refuses_an_enabled_row_without_an_image() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = repo(&pool).await;
        let result = sqlx::query("INSERT INTO validation_autostart (repo_id, enabled, image, updated_by) VALUES ($1, true, NULL, 'x')")
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await;
        assert!(result.is_err());
    }
}
