//! Issues or renews the agent controller's PAT, so nobody has to do it by hand.
//!
//! The deploy scripts run this before they write the `agent-controller-token` secret. It reads the token the controller
//! currently holds from `APP_AGENT_CONTROLLER_TOKEN` and prints the token the controller should use to stdout: the same
//! one while it has plenty of life left, a new one (same subject, long ttl) when it is expired or about to be. The verdict
//! goes to stderr, never the token. A revoked token is refused with a non-zero exit: revoking is a human decision.
//!
//! Settings: `APP_DATABASE_URL` (default: the local development database), `APP_AGENT_CONTROLLER_TOKEN` (current token, may be
//! empty on a first install), `APP_CONTROLLER_TOKEN_SUBJECT` (owner when there is no usable current token),
//! `APP_CONTROLLER_TOKEN_NAME` (default `agent-controller-human`), `APP_CONTROLLER_TOKEN_TTL_DAYS` (default 365) and
//! `APP_CONTROLLER_TOKEN_RENEW_DAYS` (default 30).

use std::process::ExitCode;

fn days_from_env(name: &str, default: i64) -> Result<chrono::Duration, String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|days| *days > 0)
            .map(chrono::Duration::days)
            .ok_or_else(|| format!("{name} must be a positive whole number of days")),
        _ => Ok(chrono::Duration::days(default)),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("controller-token: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let database_url = std::env::var("APP_DATABASE_URL").unwrap_or_else(|_| "postgres://platform:platform@127.0.0.1:5432/platform".to_string());
    let current = std::env::var("APP_AGENT_CONTROLLER_TOKEN").ok();
    let fallback = std::env::var("APP_CONTROLLER_TOKEN_SUBJECT").ok().filter(|subject| !subject.trim().is_empty());
    let name = std::env::var("APP_CONTROLLER_TOKEN_NAME").unwrap_or_else(|_| "agent-controller-human".to_string());
    let ttl = days_from_env("APP_CONTROLLER_TOKEN_TTL_DAYS", 365)?;
    let renew_within = days_from_env("APP_CONTROLLER_TOKEN_RENEW_DAYS", 30)?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await
        .map_err(|error| format!("cannot reach the database: {error}"))?;
    let ensured = auth::pat::ensure_service_token(&pool, current.as_deref(), fallback.as_deref(), &name, ttl, renew_within)
        .await
        .map_err(|error| error.to_string())?;
    if ensured.minted {
        eprintln!("controller-token: issued a new token named {name}, valid for {} days", ttl.num_days());
    } else {
        eprintln!("controller-token: the current token is still good");
    }
    println!("{}", ensured.token);
    Ok(())
}
