use agent_controller::ControllerConfig;
use std::env;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let enabled = env::var("APP_AGENT_CONTROLLER_ENABLED").unwrap_or_else(|_| "false".into());
    let mode = env::var("APP_AGENT_CONTROLLER_MODE").unwrap_or_else(|_| "external".into());
    let config = ControllerConfig::from_env_values(&enabled, &mode)
        .unwrap_or_else(|error| panic!("invalid agent controller configuration: {error:?}"));

    tracing::info!(
        enabled = config.enabled,
        mode = ?config.mode,
        "agent controller process started"
    );
    if let Err(error) = tokio::signal::ctrl_c().await {
        panic!("agent controller shutdown signal failed: {error}");
    }
}
