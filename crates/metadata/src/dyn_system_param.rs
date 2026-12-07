//! Deployment-wide dynamic parameters (`dyn_system_param`, `0235`).
//!
//! A value that an operator may change while the platform runs belongs here rather than in a
//! compile-time constant or a boot-time `AppConfig` field. The storage is one row per key (JSONB);
//! [`DYNAMIC_PARAMETERS`] is the registry that makes each parameter recognisable to people and to a
//! generic editor: key, display name, description, type, default and bounds. Readers use
//! [`DynSystemParams`] on every use, so an update takes effect without a restart.
//!
//! An absent or invalid row is the definition's default; this module never turns "missing" into zero.

use common::{Error, Result};
use serde_json::{Value, json};
use sqlx::PgPool;

/// How many manual/acceptance validation executions one principal may run at once.
pub const VALIDATION_OPERATOR_MAX_ACTIVE: &str = "validation.concurrent.operator_max_active";
/// How many automatic (`agent/validate`) validation executions one principal may run at once.
pub const VALIDATION_AUTOMATIC_MAX_ACTIVE: &str = "validation.concurrent.automatic_max_active";
/// Maximum validation executions dispatched at once across all server pods.
pub const VALIDATION_DISPATCHER_MAX_ACTIVE: &str = "validation.concurrent.dispatcher_max_active";
/// How long a validation dispatcher lease remains valid without renewal.
pub const VALIDATION_DISPATCHER_LEASE_SECONDS: &str = "validation.dispatcher.lease_seconds";
pub const VALIDATION_BUILD_PROFILES: &str = "validation.build_profiles";
pub const AI_REVIEW_QUEUE_POLL_INTERVAL_SECONDS: &str = "ai_review.queue.poll_interval_seconds";
pub const AI_REVIEW_QUEUE_STALE_RUN_SECONDS: &str = "ai_review.queue.stale_run_seconds";
pub const AI_REVIEW_QUEUE_RETRY_LIMIT: &str = "ai_review.queue.retry_limit";
pub const AI_REVIEW_QUEUE_RETRY_BASE_SECONDS: &str = "ai_review.queue.retry_base_seconds";
pub const AI_REVIEW_QUEUE_RETRY_MAX_SECONDS: &str = "ai_review.queue.retry_max_seconds";
pub const AI_REVIEW_DEPLOYMENT_SLOT_LEASE_SECONDS: &str = "ai_review.deployment.slot_lease_seconds";
pub const AI_REVIEW_RUN_MAX_DURATION_SECONDS: &str = "ai_review.run.max_duration_seconds";

pub const AI_REVIEW_QUEUE_POLL_INTERVAL_DEFAULT: i64 = 10;
pub const AI_REVIEW_QUEUE_STALE_RUN_DEFAULT: i64 = 660;
pub const AI_REVIEW_QUEUE_RETRY_LIMIT_DEFAULT: i64 = 5;
pub const AI_REVIEW_QUEUE_RETRY_BASE_DEFAULT: i64 = 30;
pub const AI_REVIEW_QUEUE_RETRY_MAX_DEFAULT: i64 = 900;
pub const AI_REVIEW_DEPLOYMENT_SLOT_LEASE_DEFAULT: i64 = 660;
pub const AI_REVIEW_RUN_MAX_DURATION_DEFAULT: i64 = 600;
pub const VALIDATION_DISPATCHER_LEASE_DEFAULT_SECONDS: i32 = 90;

/// The value type a parameter's editor and validation use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DynParamKind {
    Integer,
    Boolean,
    Text,
}

impl DynParamKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Boolean => "boolean",
            Self::Text => "text",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DynParamDefault {
    Integer(i64),
    Boolean(bool),
    Text(&'static str),
}

/// Everything a person (or a generic editor) needs to recognise and fill a parameter.
#[derive(Debug, Clone, Copy)]
pub struct DynSystemParamDefinition {
    pub key: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub kind: DynParamKind,
    pub default: DynParamDefault,
    /// Inclusive integer bounds; `None` for other kinds and for an unbounded integer.
    pub minimum: Option<i64>,
    pub maximum: Option<i64>,
}

impl DynSystemParamDefinition {
    pub fn default_value(&self) -> Value {
        match self.default {
            DynParamDefault::Integer(value) => json!(value),
            DynParamDefault::Boolean(value) => json!(value),
            DynParamDefault::Text(value) => json!(value),
        }
    }

    /// Refuses a value of another type and an integer outside the definition's bounds.
    pub fn validate(&self, value: &Value) -> Result<()> {
        match self.kind {
            DynParamKind::Integer => {
                let number = value.as_i64().ok_or_else(|| {
                    Error::InvalidInput(format!("{} must be an integer", self.key))
                })?;
                if let Some(minimum) = self.minimum
                    && number < minimum
                {
                    return Err(Error::InvalidInput(format!(
                        "{} must be at least {minimum}",
                        self.key
                    )));
                }
                if let Some(maximum) = self.maximum
                    && number > maximum
                {
                    return Err(Error::InvalidInput(format!(
                        "{} must be at most {maximum}",
                        self.key
                    )));
                }
                Ok(())
            }
            DynParamKind::Boolean => value
                .as_bool()
                .map(|_| ())
                .ok_or_else(|| Error::InvalidInput(format!("{} must be a boolean", self.key))),
            DynParamKind::Text => value
                .as_str()
                .map(|_| ())
                .ok_or_else(|| Error::InvalidInput(format!("{} must be a string", self.key))),
        }
    }
}

/// Every dynamic parameter the platform knows. A new one is declared here, so the editor renders it
/// and a reader can find its type/default without a second copy.
pub const DYNAMIC_PARAMETERS: &[DynSystemParamDefinition] = &[
    DynSystemParamDefinition {
        key: VALIDATION_OPERATOR_MAX_ACTIVE,
        display_name: "Parallel manual and acceptance validations",
        description: "How many validation executions of one principal may run at once for a manual start or a required acceptance. The next reservation reads it; no restart.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(1),
        minimum: Some(1),
        maximum: Some(8),
    },
    DynSystemParamDefinition {
        key: VALIDATION_AUTOMATIC_MAX_ACTIVE,
        display_name: "Parallel automatic validations",
        description: "How many automatic agent/validate executions of one principal may run at once. The next reservation reads it; no restart.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(3),
        minimum: Some(1),
        maximum: Some(8),
    },
    DynSystemParamDefinition {
        key: VALIDATION_DISPATCHER_MAX_ACTIVE,
        display_name: "Глобальный параллелизм validation",
        description: "Максимум одновременно выполняемых validation Jobs во всём кластере, общий для всех POD. Диспетчер применяет лимит через PostgreSQL; квоты на principal остаются отдельным ограничением. Значение перечитывается при каждом claim без перезапуска.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(3),
        minimum: Some(1),
        maximum: Some(i64::from(i32::MAX)),
    },
    DynSystemParamDefinition {
        key: VALIDATION_DISPATCHER_LEASE_SECONDS,
        display_name: "Срок аренды validation dispatcher (секунды)",
        description: "Сколько секунд validation execution остаётся закреплённым за dispatcher без продления lease. Значение перечитывается при каждом claim без перезапуска.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(VALIDATION_DISPATCHER_LEASE_DEFAULT_SECONDS as i64),
        minimum: Some(1),
        maximum: Some(3600),
    },
    DynSystemParamDefinition {
        key: VALIDATION_BUILD_PROFILES,
        display_name: "Профили сборки validation Jobs",
        description: "JSON-объект, сопоставляющий точный image ref с переменными окружения и необязательным cache volume. Настройки применяются к следующему Job без перезапуска сервера; по умолчанию cache volume не подключён.",
        kind: DynParamKind::Text,
        default: DynParamDefault::Text(r#"{"localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache":{"environment":{"PATH":"/opt/rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:/opt/rustup/bin:/usr/local/cargo/bin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin","CARGO_BUILD_TARGET":"x86_64-unknown-linux-gnu","RUSTFLAGS":"","ORT_LIB_PATH":"/opt/onnxruntime","ORT_SKIP_DOWNLOAD":"1","CARGO_BUILD_JOBS":"4"}}}"#),
        minimum: None,
        maximum: None,
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_QUEUE_POLL_INTERVAL_SECONDS,
        display_name: "AI review queue poll interval (seconds)",
        description: "Idle delay between durable AI review queue checks. The next poll reads it without a restart.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_QUEUE_POLL_INTERVAL_DEFAULT),
        minimum: Some(1),
        maximum: Some(300),
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_QUEUE_STALE_RUN_SECONDS,
        display_name: "AI review stale run timeout (seconds)",
        description: "How long an AI review run may remain running before another worker can recover it.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_QUEUE_STALE_RUN_DEFAULT),
        minimum: Some(60),
        maximum: Some(3600),
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_QUEUE_RETRY_LIMIT,
        display_name: "AI review retry limit",
        description: "Maximum provider or quota retries for an AI review run before it becomes incomplete or unavailable.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_QUEUE_RETRY_LIMIT_DEFAULT),
        minimum: Some(1),
        maximum: Some(20),
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_QUEUE_RETRY_BASE_SECONDS,
        display_name: "AI review retry base delay (seconds)",
        description: "Base delay for bounded exponential backoff when the provider does not give a retry time.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_QUEUE_RETRY_BASE_DEFAULT),
        minimum: Some(1),
        maximum: Some(3600),
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_QUEUE_RETRY_MAX_SECONDS,
        display_name: "AI review retry maximum delay (seconds)",
        description: "Maximum delay for bounded exponential backoff when the provider does not give a retry time.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_QUEUE_RETRY_MAX_DEFAULT),
        minimum: Some(1),
        maximum: Some(86400),
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_DEPLOYMENT_SLOT_LEASE_SECONDS,
        display_name: "AI review deployment slot lease (seconds)",
        description: "How long an AI review deployment slot remains occupied if its worker exits without releasing it.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_DEPLOYMENT_SLOT_LEASE_DEFAULT),
        minimum: Some(60),
        maximum: Some(3600),
    },
    DynSystemParamDefinition {
        key: AI_REVIEW_RUN_MAX_DURATION_SECONDS,
        display_name: "AI review run maximum duration (seconds)",
        description: "Maximum wall-clock time for one legacy title-triggered AI review run.",
        kind: DynParamKind::Integer,
        default: DynParamDefault::Integer(AI_REVIEW_RUN_MAX_DURATION_DEFAULT),
        minimum: Some(60),
        maximum: Some(3600),
    },
];

pub fn definition(key: &str) -> Option<&'static DynSystemParamDefinition> {
    DYNAMIC_PARAMETERS
        .iter()
        .find(|definition| definition.key == key)
}

/// A parameter as a generic editor sees it: its definition plus its current value.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DynSystemParamView {
    pub key: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub kind: &'static str,
    pub value: Value,
    pub default_value: Value,
    pub minimum: Option<i64>,
    pub maximum: Option<i64>,
}

/// The read/write side of `dyn_system_param`.
#[derive(Debug, Clone)]
pub struct DynSystemParams {
    pool: PgPool,
}

impl DynSystemParams {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The raw value of `key`, or `None` when the row is absent.
    pub async fn get(&self, key: &str) -> Result<Option<Value>> {
        sqlx::query_scalar::<_, Value>("SELECT value FROM dyn_system_param WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Error::Other(error.to_string()))
    }

    /// A registered parameter's value: the stored one when it still validates, otherwise its default.
    pub async fn value_of(&self, definition: &DynSystemParamDefinition) -> Value {
        match self.get(definition.key).await {
            Ok(Some(value)) if definition.validate(&value).is_ok() => value,
            _ => definition.default_value(),
        }
    }

    /// A registered integer parameter, or `fallback` when the definition is missing or the stored value is invalid.
    pub async fn integer(&self, key: &str, fallback: i32) -> i32 {
        let Some(definition) = definition(key) else {
            return fallback;
        };
        self.value_of(definition)
            .await
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value >= 1)
            .unwrap_or(fallback)
    }

    /// A registered integer parameter, using its declared default when absent or invalid.
    pub async fn registered_integer(&self, key: &str) -> Option<i32> {
        let definition = definition(key)?;
        self.value_of(definition)
            .await
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
    }

    /// Every registered parameter with its current value, in registry order.
    pub async fn list(&self) -> Result<Vec<DynSystemParamView>> {
        let mut views = Vec::with_capacity(DYNAMIC_PARAMETERS.len());
        for definition in DYNAMIC_PARAMETERS {
            views.push(DynSystemParamView {
                key: definition.key,
                display_name: definition.display_name,
                description: definition.description,
                kind: definition.kind.as_str(),
                value: self.value_of(definition).await,
                default_value: definition.default_value(),
                minimum: definition.minimum,
                maximum: definition.maximum,
            });
        }
        Ok(views)
    }

    /// Writes a registered parameter after validating it against its definition, and returns its view.
    pub async fn set_checked(
        &self,
        key: &str,
        value: Value,
        actor: &str,
    ) -> Result<DynSystemParamView> {
        let definition = definition(key).ok_or_else(|| {
            Error::InvalidInput(format!("{key} is not a registered dynamic parameter"))
        })?;
        definition.validate(&value)?;
        sqlx::query(
            "INSERT INTO dyn_system_param (key, value, updated_by) VALUES ($1, $2, $3) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(key)
        .bind(&value)
        .bind(actor)
        .execute(&self.pool)
        .await
        .map_err(|error| Error::Other(error.to_string()))?;
        Ok(DynSystemParamView {
            key: definition.key,
            display_name: definition.display_name,
            description: definition.description,
            kind: definition.kind.as_str(),
            value,
            default_value: definition.default_value(),
            minimum: definition.minimum,
            maximum: definition.maximum,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_parameter_has_a_name_type_default_and_bounds_and_the_value_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let params = DynSystemParams::new(pool.clone());

        let definition =
            definition(VALIDATION_OPERATOR_MAX_ACTIVE).expect("the parameter is registered");
        assert_eq!(
            (
                definition.display_name.is_empty(),
                definition.description.is_empty()
            ),
            (false, false),
            "a person can recognise it"
        );
        assert_eq!(
            (definition.kind, definition.minimum, definition.maximum),
            (DynParamKind::Integer, Some(1), Some(8))
        );

        assert_eq!(
            params.integer("dynamic.test.absent", 7).await,
            7,
            "an absent registered/default uses the definition default, not zero"
        );

        let saved = params
            .set_checked(VALIDATION_OPERATOR_MAX_ACTIVE, json!(4), "test")
            .await
            .unwrap();
        assert_eq!(saved.value, json!(4));
        assert_eq!(params.integer(VALIDATION_OPERATOR_MAX_ACTIVE, 1).await, 4);

        let refused = params
            .set_checked(VALIDATION_OPERATOR_MAX_ACTIVE, json!(9), "test")
            .await;
        assert!(
            matches!(refused, Err(Error::InvalidInput(_))),
            "a value above the bound is refused: {refused:?}"
        );
        let refused = params
            .set_checked(VALIDATION_OPERATOR_MAX_ACTIVE, json!("four"), "test")
            .await;
        assert!(
            matches!(refused, Err(Error::InvalidInput(_))),
            "a value of another type is refused: {refused:?}"
        );

        let listed = params.list().await.unwrap();
        let operator = listed
            .iter()
            .find(|view| view.key == VALIDATION_OPERATOR_MAX_ACTIVE)
            .unwrap();
        assert_eq!(
            (operator.kind, operator.value.clone()),
            ("integer", json!(4))
        );
        assert_eq!(listed.len(), DYNAMIC_PARAMETERS.len());
    }
}
