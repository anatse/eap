//! Demo-stand helper (2026-08-12): mints a real PAT via `auth::pat::create`
//! for an identity that has no real Keycloak user (e.g. "alice" in
//! `demo/scenario.sh`) and so cannot self-service one through the real
//! `POST /pats` REST route the way a Keycloak-authenticated caller can.
//! Uses the exact production code path — same argon2 hashing, same
//! `personal_access_token` row shape — rather than a hand-rolled bash/psql
//! insert that could silently drift from what the real server accepts.
//!
//! Run via `cargo run -p xtask -- seed-pat --database-url <url> --subject <name>`.
//! Prints the raw token (shown once, matching `auth::pat::create`'s own
//! "never persisted, never reconstructable" contract) to stdout, nothing
//! else — a caller in a shell script can capture it directly.

use std::process::ExitCode;

pub fn run(args: &[String]) -> ExitCode {
    let database_url = match parse_arg(args, "--database-url") {
        Some(v) => v,
        None => {
            eprintln!("usage: cargo run -p xtask -- seed-pat --database-url <url> --subject <name> [--name <token-name>]");
            return ExitCode::FAILURE;
        }
    };
    let subject = match parse_arg(args, "--subject") {
        Some(v) => v,
        None => {
            eprintln!("usage: cargo run -p xtask -- seed-pat --database-url <url> --subject <name> [--name <token-name>]");
            return ExitCode::FAILURE;
        }
    };
    let token_name = parse_arg(args, "--name").unwrap_or_else(|| "demo-seed".to_string());

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("failed to build tokio runtime");
    rt.block_on(async {
        let pool = match sqlx::PgPool::connect(&database_url).await {
            Ok(p) => p,
            Err(e) => {
                eprintln!("seed-pat: failed to connect to {database_url}: {e}");
                return ExitCode::FAILURE;
            }
        };
        match auth::pat::create(&pool, &subject, &token_name, None).await {
            Ok(issued) => {
                println!("{}", issued.token);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("seed-pat: failed to mint a PAT for {subject:?}: {e}");
                ExitCode::FAILURE
            }
        }
    })
}

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    let idx = args.iter().position(|a| a == flag)?;
    args.get(idx + 1).cloned()
}
