//! NF-11 (`tasks/new_features_plan.md` §3.1) dry-run reporter: connects to
//! a real Postgres and reports what `db/changelogs/0034-unclaimed-org-repo-backfill.sql`
//! would do — **read-only, no writes** — so the real blast radius is a
//! measured number before the migration ever runs for real, not a guess.
//! Same "run the real thing against the real dev-stack DB first" discipline
//! `seed_pat.rs` established for a mutating tool; this one never mutates
//! at all.
//!
//! Run via `cargo run -p xtask -- nf11-backfill-report --database-url <url>`.

use std::process::ExitCode;

pub fn run(args: &[String]) -> ExitCode {
    let database_url = match parse_arg(args, "--database-url") {
        Some(v) => v,
        None => {
            eprintln!("usage: cargo run -p xtask -- nf11-backfill-report --database-url <url>");
            return ExitCode::FAILURE;
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("failed to build tokio runtime");
    rt.block_on(async {
        let pool = match sqlx::PgPool::connect(&database_url).await {
            Ok(p) => p,
            Err(e) => {
                eprintln!("nf11-backfill-report: failed to connect to {database_url}: {e}");
                return ExitCode::FAILURE;
            }
        };

        let counts: Result<(i64, i64), sqlx::Error> =
            sqlx::query_as("SELECT count(*), count(*) FILTER (WHERE org_id IS NULL) FROM repository")
                .fetch_one(&pool)
                .await;
        let (total_repos, org_less_repos) = match counts {
            Ok(c) => c,
            Err(e) => {
                eprintln!("nf11-backfill-report: failed to count repository rows: {e}");
                return ExitCode::FAILURE;
            }
        };

        let unclaimed_exists: Result<(bool,), sqlx::Error> = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM organization WHERE slug = 'unclaimed' AND parent_id IS NULL)",
        )
        .fetch_one(&pool)
        .await;
        let unclaimed_exists = match unclaimed_exists {
            Ok((exists,)) => exists,
            Err(e) => {
                eprintln!("nf11-backfill-report: failed to check for an existing 'unclaimed' org: {e}");
                return ExitCode::FAILURE;
            }
        };

        println!("nf11-backfill-report (DRY RUN — read-only, no changes made):");
        println!("  total repository rows:      {total_repos}");
        println!("  org-less (org_id IS NULL):  {org_less_repos}");
        println!(
            "  'unclaimed' root org exists: {}",
            if unclaimed_exists { "yes (migration will reuse it, no duplicate)" } else { "no (migration will create it)" }
        );
        println!(
            "  after the real migration, exactly {org_less_repos} of {total_repos} repositories \
             will have org_id set to the 'unclaimed' org; the other {} were already org-scoped and are untouched.",
            total_repos - org_less_repos
        );
        ExitCode::SUCCESS
    })
}

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    let idx = args.iter().position(|a| a == flag)?;
    args.get(idx + 1).cloned()
}
