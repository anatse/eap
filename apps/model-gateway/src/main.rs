//! The Model Gateway process: reads its settings from the environment, with the names the server uses for the shared ones.

use std::sync::Arc;

use anyhow::Context;
use model_gateway::{GatewayState, router};

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Without RUST_LOG only errors would show, and the warning that a shadow call disagrees with its worker's report is a warning.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")))
        .init();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(&setting("APP_DATABASE_URL", "postgres://platform:platform@127.0.0.1:5432/platform"))
        .await
        .context("connect to the platform database")?;
    let vault = secrets::VaultTransitConfig {
        addr: setting("APP_VAULT_ADDR", "http://127.0.0.1:8200"),
        token: setting("APP_VAULT_TOKEN", "platform-dev-root-token"),
        key_name: setting("APP_VAULT_KEY_NAME", "platform-secrets-kek"),
    };
    let state = Arc::new(GatewayState {
        catalog: Arc::new(metadata::PostgresModelCatalogRepository::new(pool.clone())),
        // The decryption of a key is not audited from here yet; that is named in the review of task 2.1.
        secrets: Arc::new(secrets::KmsEnvelopeSecretStore::new(pool.clone(), vault, Arc::new(secrets::NoopAuditSink))),
        ledger: Arc::new(model_core::PostgresModelLedger::new(pool.clone())),
        service_token: std::env::var("APP_GATEWAY_SERVICE_TOKEN").ok().filter(|token| !token.is_empty()),
        shadow_reconcile_wait: std::time::Duration::from_secs(std::env::var("APP_GATEWAY_SHADOW_RECONCILE_SECONDS").ok().and_then(|seconds| seconds.parse().ok()).unwrap_or(20)),
        pool,
    });
    let listener = tokio::net::TcpListener::bind(setting("APP_GATEWAY_BIND_ADDR", "0.0.0.0:8081")).await.context("bind the gateway address")?;
    axum::serve(listener, router(state)).await.context("serve")
}
