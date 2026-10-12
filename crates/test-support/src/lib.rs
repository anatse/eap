//! DB test isolation (P1-0). Every test **binary** (one `#[cfg(test)] mod
//! tests` block, or one file under `tests/`) that touches Postgres gets its
//! own fresh, migrated database — created once per process and memoized,
//! not shared with the persistent dev-stack `platform` database that
//! `cargo run` uses. This is the fix for the Phase-0 gap recorded in
//! `tasks/phase-1-context.md`: P0-4's test used to write into the same
//! `platform` database `cargo run` does and clean up with a manual
//! `DELETE`, which doesn't scale as more DB-touching tests land.
//!
//! Two isolation mechanisms, matching the two shapes of test this
//! workspace has:
//!
//! - **Pure DB-unit tests** (no real bound socket, just Postgres): call
//!   [`ephemeral_db_pool`], then `pool.begin().await` and never
//!   `.commit()` it — sqlx rolls an unfinished `Transaction` back when it
//!   drops, so nothing survives the test even within the shared ephemeral
//!   database.
//! - **Server-integration tests** (real bound socket, real `AppState`
//!   holding a real `PgPool`): a single transaction can't be threaded
//!   through a pool used from another task/connection, so these use the
//!   pool directly. Isolation here comes from the database being fresh
//!   for this run, not from per-test rollback — keep row keys unique
//!   within a run (e.g. a random slug) the same way P0-4's test already
//!   did, that part didn't change.
//!
//! Migrations are applied by literally executing `db/changelogs/*.sql`
//! against the fresh database — the same files `scripts/migrate.sh` feeds
//! to Liquibase, not a parallel migration path. This works because
//! Liquibase's `--changeset`/`--rollback` directives are plain SQL line
//! comments (`--`); a bare SQL client just sees the changeset's actual
//! DDL. Spinning the real Liquibase container for every `cargo test`
//! process would work too, but is much slower for no isolation benefit —
//! only worth it if the changelogs ever grow non-standard-SQL Liquibase
//! directives that aren't valid `--` comments.
//!
//! Only the database's **URL** is memoized process-wide, not a `PgPool`.
//! A real gotcha found while building this: `#[tokio::test]` gives each
//! test its own single-threaded runtime that's torn down the instant the
//! test's future resolves. `sqlx::Pool` spawns a background maintenance
//! task (idle/lifetime reaping) on whichever runtime is current when it's
//! created (`sqlx-core`'s `spawn_maintenance_tasks`); a `Pool` built in
//! one test's runtime and then reused from a *different* test's runtime
//! silently stops being able to acquire connections (observed: pool size
//! stuck at 0, every acquire hangs for the full `acquire_timeout` and
//! fails with `PoolTimedOut`) once its creating runtime is gone. Handing
//! out a fresh `PgPool::connect` per call, every call within its own
//! caller's runtime, avoids ever letting a pool outlive the runtime it
//! was born on.

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::OnceCell;

/// Every ephemeral test database is named `platform_test_<unix_secs>_<uuid>`.
/// The timestamp lets [`sweep_stale`] reclaim databases a crashed prior run
/// left behind, without racing a *concurrently running* test binary's still
/// -live database — each binary memoizes its own, so two databases can be
/// live at once under normal operation.
const DB_PREFIX: &str = "platform_test_";
const STALE_AFTER_SECS: u64 = 3600;

static DB_URL: OnceCell<String> = OnceCell::const_new();

/// Maintenance connection target: the `postgres` admin database on the same
/// server the dev stack's `platform` database lives on
/// (`docker-compose.yml`'s Postgres service, `127.0.0.1:5432` by default).
/// Overridable via `TEST_PG_MAINTENANCE_URL` for CI or an alternately
/// addressed dev stack.
fn maintenance_url() -> String {
    std::env::var("TEST_PG_MAINTENANCE_URL")
        .unwrap_or_else(|_| "postgres://platform:platform@127.0.0.1:5432/postgres".to_string())
}

fn with_database(url: &str, db_name: &str) -> String {
    let base = url.rsplit_once('/').map(|(base, _)| base).unwrap_or(url);
    format!("{base}/{db_name}")
}

/// Returns a fresh `PgPool` connected to this test binary's ephemeral,
/// migrated Postgres database — the *database* is created and migrated
/// once per process (memoized), but every call builds its own `PgPool` in
/// the caller's own runtime (see the module doc for why that matters).
/// Panics with a pointer to the dev-stack bring-up command if the
/// maintenance Postgres isn't reachable, matching the existing Phase-0
/// test style (`apps/server/src/main.rs`'s old `live_test_db_pool`, which
/// this replaces).
pub async fn ephemeral_db_pool() -> PgPool {
    let db_url = DB_URL.get_or_init(create_and_migrate).await;
    PgPoolOptions::new()
        .max_connections(5)
        // P1-10: matches `apps/server::main`'s own tightening (Finding 3,
        // resolved 2026-07-29) — without it, sqlx's 30s default silently
        // undid the whole point of a real-outage test. Found by hand: a
        // P1-10 multi-node outage test using this pool took 100+ real
        // seconds to fail over even though the application code's own
        // fallback caching was already correct — the *pool* was still
        // using sqlx's default, masking how fast production actually
        // recovers and turning a fast, honest test into a slow, flaky one.
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(db_url)
        .await
        .unwrap_or_else(|e| panic!("test-support: failed to connect to ephemeral database at {db_url}: {e}"))
}

/// The connection URL of this process's ephemeral, migrated database, for a test that boots
/// a whole server and hands it a `database_url` instead of a pool.
pub async fn ephemeral_db_url() -> String {
    DB_URL.get_or_init(create_and_migrate).await.clone()
}

/// PgBouncer's own frontend (`docker-compose.yml`'s `pgbouncer` service,
/// transaction-pooling mode). Overridable via `TEST_PGBOUNCER_URL` for the
/// same reason [`maintenance_url`] is.
fn pgbouncer_url() -> String {
    std::env::var("TEST_PGBOUNCER_URL").unwrap_or_else(|_| "postgres://platform:platform@127.0.0.1:6432".to_string())
}

/// The exact same ephemeral, already-migrated database [`ephemeral_db_pool`]
/// hands out — created and migrated the identical way, on the identical
/// memoized [`DB_URL`] — but connected **through PgBouncer** instead of
/// directly to Postgres (P3-2, `tasks/phase-3-scale-out.md`: PFIX-7's lease
/// pattern proven against the *actual* pooled connection setup, transaction
/// mode, the mode that actually stresses session-scoped assumptions like
/// sqlx's own server-side prepared-statement cache surviving a mid-session
/// backend reassignment). `CREATE DATABASE`/migrations still go through the
/// direct connection (`create_and_migrate`) — DDL has no business going
/// through a pooler meant for short OLTP transactions.
pub async fn ephemeral_db_pool_via_pgbouncer() -> PgPool {
    let direct_url = DB_URL.get_or_init(create_and_migrate).await;
    let db_name = direct_url.rsplit_once('/').map(|(_, name)| name).unwrap_or_else(|| {
        panic!("test-support: expected the memoized db url {direct_url} to carry a database name")
    });
    let pooled_url = format!("{}/{db_name}", pgbouncer_url());
    PgPoolOptions::new()
        .max_connections(20)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(&pooled_url)
        .await
        .unwrap_or_else(|e| {
            panic!(
                "test-support: failed to connect to ephemeral database {pooled_url} through pgbouncer: {e}\n\
                 This needs the P3-2 pgbouncer service running (docker-compose.yml).\n\
                 Run: podman compose up -d pgbouncer   (or: docker compose up -d pgbouncer)"
            )
        })
}

async fn create_and_migrate() -> String {
    let admin_url = maintenance_url();
    let admin_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&admin_url)
        .await
        .unwrap_or_else(|e| {
            panic!(
                "test-support: failed to connect to maintenance Postgres at {admin_url}: {e}\n\
                 This needs the real dev stack running (IMPLEMENTATION_PRINCIPLES.md §1).\n\
                 Run: podman compose up -d   (or: docker compose up -d)"
            )
        });

    sweep_stale(&admin_pool).await;

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_secs();
    let db_name = format!("{DB_PREFIX}{now_secs}_{}", uuid::Uuid::new_v4().simple());

    sqlx::query(sqlx::AssertSqlSafe(format!(r#"CREATE DATABASE "{db_name}""#)))
        .execute(&admin_pool)
        .await
        .unwrap_or_else(|e| panic!("test-support: failed to create ephemeral database {db_name}: {e}"));
    drop(admin_pool);

    let db_url = with_database(&admin_url, &db_name);
    // A throwaway pool, used only to apply migrations and dropped at the
    // end of this function — never handed to a caller, so it never
    // outlives the runtime it was created on.
    let migration_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&db_url)
        .await
        .unwrap_or_else(|e| panic!("test-support: failed to connect to freshly created {db_name}: {e}"));
    apply_changelogs(&migration_pool).await;
    drop(migration_pool);

    db_url
}

/// Drops ephemeral test databases older than [`STALE_AFTER_SECS`], left
/// behind by a prior run that crashed or was killed before it could clean
/// up. There is no async `Drop`-time teardown for the database this run
/// creates: `#[tokio::test]` gives each test its own runtime, torn down
/// as soon as the test future resolves, so a cleanup task spawned from a
/// synchronous `Drop` impl would frequently lose the race against its own
/// runtime shutting down. Sweeping stale databases at the *start* of the
/// next run is the same pattern sqlx's and diesel's own test suites use,
/// for the same reason.
async fn sweep_stale(admin_pool: &PgPool) {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_secs();

    let stale_names: Vec<(String,)> = sqlx::query_as("SELECT datname FROM pg_database WHERE datname LIKE $1")
        .bind(format!("{DB_PREFIX}%"))
        .fetch_all(admin_pool)
        .await
        .unwrap_or_default();

    for (datname,) in stale_names {
        let created_secs = datname
            .strip_prefix(DB_PREFIX)
            .and_then(|rest| rest.split('_').next())
            .and_then(|ts| ts.parse::<u64>().ok());
        let Some(created_secs) = created_secs else { continue };
        if now_secs.saturating_sub(created_secs) < STALE_AFTER_SECS {
            continue; // could still be a live sibling test binary's database
        }
        // Best-effort: another process may already be dropping this one,
        // or (rarely) it's still live despite the age check — either way,
        // a failure here shouldn't fail this run's own setup.
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DROP DATABASE IF EXISTS "{datname}" WITH (FORCE)"#
        )))
        .execute(admin_pool)
        .await;
    }
}

/// Pulls one Liquibase changeset's literal SQL body out of a migration
/// file's full text (typically brought in via `include_str!` at the call
/// site, so a renamed/moved file is a compile error, not a silently
/// skipped test) — for a test that must run the artifact itself rather
/// than a hand-copied restatement of it (`IMPLEMENTATION_PRINCIPLES.md`
/// §4b: "a test exercises the artifact, never a copy of it").
///
/// `changeset_id` is the exact text following `--changeset ` on that
/// changeset's marker line, e.g. `"ai-author:0063-organization-kind"` —
/// matched by prefix, so a changeset with trailing Liquibase attributes
/// (`splitStatements:false`) still matches on its id alone. Returns every
/// line between that marker and the next `--changeset`/`--rollback` line,
/// comment-only lines (`--...`) stripped out; everything else — including
/// blank lines — comes back exactly as written in the file, so the caller
/// executes the real statements verbatim rather than a transcription of
/// them.
///
/// Panics if `changeset_id` isn't found — a missing changeset is a test
/// bug (wrong id) or a real migration-file change the test must be told
/// about, never something to silently skip.
pub fn extract_changeset(migration_sql: &str, changeset_id: &str) -> String {
    let marker = format!("--changeset {changeset_id}");
    let mut lines = migration_sql.lines();
    assert!(
        lines.by_ref().any(|line| line.trim_start().starts_with(&marker)),
        "test-support::extract_changeset: no changeset {changeset_id:?} found in the given migration text"
    );

    lines
        .take_while(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("--changeset") && !trimmed.starts_with("--rollback")
        })
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn changelog_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../db/changelogs")
}

/// Applies every `db/changelogs/*.sql` file, in filename order, to `pool`
/// — see the module doc for why running the raw files directly (instead of
/// invoking Liquibase) reproduces the same schema.
///
/// **Deliberately not registration-aware**: this glob-and-apply-everything
/// path is what every ordinary test gets via [`ephemeral_db_pool`], and it
/// is exactly the path that stayed blind to `0097-semantic-projection-coverage.sql`
/// sitting unregistered in `changelog-master.xml` for as long as it did — a
/// file this function *does* find and apply, in a directory a real
/// `scripts/migrate.sh` run never would have touched. Left unchanged on
/// purpose (switching every test's schema-bootstrap path is a much larger
/// blast radius than this regression gate needs); see
/// [`registered_changelog_filenames`] and [`apply_registered_changelogs`]
/// for the registration-aware sibling that exists specifically to catch
/// that gap.
async fn apply_changelogs(pool: &PgPool) {
    let mut entries: Vec<_> = std::fs::read_dir(changelog_dir())
        .unwrap_or_else(|e| panic!("test-support: failed to read changelog dir {}: {e}", changelog_dir().display()))
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("sql"))
        .collect();
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let sql = std::fs::read_to_string(entry.path())
            .unwrap_or_else(|e| panic!("test-support: failed to read {}: {e}", entry.path().display()));
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .unwrap_or_else(|e| panic!("test-support: failed to apply changelog {}: {e}", entry.path().display()));
    }
}

/// Every `.sql` filename actually sitting in `db/changelogs/`, sorted.
/// The raw directory listing — deliberately independent of
/// `changelog-master.xml` — so a caller can compare "what's on disk" against
/// "what's registered" without either side being derived from the other.
pub fn on_disk_changelog_filenames() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(changelog_dir())
        .unwrap_or_else(|e| panic!("test-support: failed to read changelog dir {}: {e}", changelog_dir().display()))
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("sql"))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Every filename registered in `db/changelogs/changelog-master.xml`'s
/// `<include file="..."/>` list, in the file's own order — the actual list
/// Liquibase (and `scripts/migrate.sh`) reads to decide what applies to a
/// real database. `0097-semantic-projection-coverage.sql`'s own incident
/// (see its file header) was exactly this: a `.sql` file present in
/// [`on_disk_changelog_filenames`] with no corresponding entry here.
///
/// Deliberately not a general XML parser: `changelog-master.xml`'s own
/// header comment ("Add new changesets here, not by re-pointing
/// scripts/migrate.sh at a different file") makes clear this file's shape
/// is fixed and hand-maintained, one `<include file="...">` per line — a
/// narrow, controlled scan for exactly that one attribute is enough, and
/// doesn't add an XML-parsing dependency for one regression test.
pub fn registered_changelog_filenames() -> Vec<String> {
    let path = changelog_dir().join("changelog-master.xml");
    let xml = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("test-support: failed to read {}: {e}", path.display()));
    xml.lines()
        .filter_map(|line| {
            let after_include = line.trim_start().strip_prefix("<include file=\"")?;
            let (name, _) = after_include.split_once('"')?;
            Some(name.to_string())
        })
        .collect()
}

/// Applies only the files [`registered_changelog_filenames`] lists, in that
/// exact order — the schema a real `scripts/migrate.sh` run would actually
/// produce, as opposed to [`apply_changelogs`]'s "everything in the
/// directory" shortcut every ordinary test relies on. Panics with the exact
/// missing filename if `changelog-master.xml` registers a file that isn't on
/// disk, the mirror-image gap from the one this whole function exists to
/// catch.
pub async fn apply_registered_changelogs(pool: &PgPool) {
    for name in registered_changelog_filenames() {
        let path = changelog_dir().join(&name);
        let sql = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("test-support: changelog-master.xml registers {name}, but it could not be read: {e}"));
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .unwrap_or_else(|e| panic!("test-support: failed to apply registered changelog {name}: {e}"));
    }
}

#[cfg(test)]
mod migration_registration_tests {
    use super::*;

    /// REQ-OPS-006, task 1.1. A `.sql` file can sit in `db/changelogs/`
    /// without a matching `<include>` line in `changelog-master.xml` and
    /// nothing here notices, unless something compares the two lists
    /// directly — `0097-semantic-projection-coverage.sql` did exactly this
    /// for however long it took someone to notice indexers dead-lettering
    /// with "relation ... does not exist" (see that file's own header).
    /// [`apply_changelogs`]/[`ephemeral_db_pool`] never would have caught
    /// it: that path globs the directory itself, so an unregistered file
    /// still gets applied there, which is precisely why it stayed invisible
    /// to every ordinary DB-backed test the whole time.
    #[test]
    fn every_changelog_on_disk_is_registered_exactly_once_in_changelog_master_xml() {
        let on_disk = on_disk_changelog_filenames();
        let registered = registered_changelog_filenames();

        let mut seen = std::collections::HashSet::new();
        let duplicates: Vec<&String> = registered.iter().filter(|name| !seen.insert(name.as_str())).collect();
        assert!(duplicates.is_empty(), "changelog-master.xml registers these files more than once: {duplicates:?}");

        let registered_set: std::collections::HashSet<&str> = registered.iter().map(String::as_str).collect();
        let on_disk_set: std::collections::HashSet<&str> = on_disk.iter().map(String::as_str).collect();

        let unregistered: Vec<&&str> = on_disk_set.difference(&registered_set).collect();
        assert!(
            unregistered.is_empty(),
            "these db/changelogs/*.sql files exist but have no <include> entry in changelog-master.xml, \
             so a real `scripts/migrate.sh` run never applies them (this is exactly the class of bug \
             0097-semantic-projection-coverage.sql was, silently, for as long as it went unnoticed): {unregistered:?}"
        );

        let dangling: Vec<&&str> = registered_set.difference(&on_disk_set).collect();
        assert!(dangling.is_empty(), "changelog-master.xml registers these files, but they don't exist in db/changelogs/: {dangling:?}");
    }

    /// REQ-OPS-006, task 1.2. Booting a schema through the *registered*
    /// path specifically — not [`ephemeral_db_pool`]'s directory-glob
    /// shortcut — is the only way to prove `semantic_projection_coverage`
    /// (the table `IntelligenceBackfillMode::Missing`'s freshness check
    /// depends on, per `crates/intelligence/src/lib.rs`'s
    /// `projection_is_current`) is real and writable when reached the way
    /// production actually reaches it. A real insert-then-read round trip,
    /// not just a `SELECT 1 FROM` existence probe, so a table that exists
    /// but is missing a column `record_projection_coverage`'s own INSERT
    /// needs would fail this too.
    #[tokio::test]
    async fn semantic_projection_coverage_is_real_and_writable_after_the_registered_migration_path() {
        let pool = ephemeral_db_pool_with_no_migrations().await;
        apply_registered_changelogs(&pool).await;

        let repo_id = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(&pool)
            .await
            .expect("repository row (needed for semantic_projection_coverage's own FK) must insert on a schema built via the registered path");

        sqlx::query(
            "INSERT INTO semantic_projection_coverage (projection, repo_id, entity_key, source_sha, source_blob_oid, model_id, schema_version)
             VALUES ('files', $1, 'src/lib.rs', 'tip-a', 'blob-a', 'model-a', 'v1')",
        )
        .bind(repo_id)
        .execute(&pool)
        .await
        .expect("semantic_projection_coverage must accept a real insert on a schema built via changelog-master.xml's own registered path");

        let covered: (String,) = sqlx::query_as("SELECT source_blob_oid FROM semantic_projection_coverage WHERE repo_id = $1 AND entity_key = 'src/lib.rs'")
            .bind(repo_id)
            .fetch_one(&pool)
            .await
            .expect("a row just inserted into semantic_projection_coverage must read back");
        assert_eq!(covered.0, "blob-a");
    }

    /// A pool over a fresh, empty ephemeral database — same creation and
    /// stale-database-sweeping machinery as [`ephemeral_db_pool`], just
    /// without its `apply_changelogs` call, since this test applies the
    /// registered subset itself instead.
    async fn ephemeral_db_pool_with_no_migrations() -> PgPool {
        let admin_url = maintenance_url();
        let admin_pool = PgPoolOptions::new().max_connections(2).connect(&admin_url).await.unwrap_or_else(|e| {
            panic!(
                "test-support: failed to connect to maintenance Postgres at {admin_url}: {e}\n\
                 This needs the real dev stack running (IMPLEMENTATION_PRINCIPLES.md §1).\n\
                 Run: podman compose up -d   (or: docker compose up -d)"
            )
        });
        sweep_stale(&admin_pool).await;

        let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).expect("system clock should be after the Unix epoch").as_secs();
        let db_name = format!("{DB_PREFIX}{now_secs}_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"CREATE DATABASE "{db_name}""#)))
            .execute(&admin_pool)
            .await
            .unwrap_or_else(|e| panic!("test-support: failed to create ephemeral database {db_name}: {e}"));
        drop(admin_pool);

        let db_url = with_database(&admin_url, &db_name);
        PgPoolOptions::new()
            .max_connections(4)
            .connect(&db_url)
            .await
            .unwrap_or_else(|e| panic!("test-support: failed to connect to freshly created {db_name}: {e}"))
    }
}

/// Liquibase's formatted-SQL parser rejects a changelog whose header (the
/// lines before the first `--changeset`) contains a comment that *looks like*
/// one of its own directives -- e.g. a line starting `-- comment too ...` is
/// read as a `--comment:` directive outside a changeset ("Formatted SQL
/// changelogs do not allow comment lines outside of changesets"), and the
/// server then cannot start. [`apply_changelogs`] runs the files as plain SQL,
/// where such a line is just a comment, so no DB-backed test can see this;
/// this check reads the same files the way Liquibase's parser does, without
/// needing Docker or a database.
#[cfg(test)]
mod formatted_sql_lint_tests {
    use super::*;

    const DIRECTIVES: &[&str] = &["comment", "rollback", "precondition", "validchecksum", "property", "include", "changeset"];

    /// `(1-based line, text)` of every header comment line that Liquibase
    /// would parse as a directive.
    fn header_directive_violations(text: &str) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("--changeset") {
                break;
            }
            if i == 0 && t.starts_with("--liquibase formatted sql") {
                continue;
            }
            let Some(rest) = t.strip_prefix("--") else { continue };
            let rest = rest.trim_start().to_ascii_lowercase();
            for d in DIRECTIVES {
                if let Some(after) = rest.strip_prefix(d)
                    && (after.is_empty() || after.starts_with(' ') || after.starts_with(':'))
                {
                    out.push((i + 1, line.to_string()));
                }
            }
        }
        out
    }

    #[test]
    fn the_detector_flags_the_line_that_stopped_the_server_from_starting() {
        let bad = "--liquibase formatted sql\n\n-- `root_id` is `NULL` for a root\n-- comment too (its own id)\n\n--changeset a:1\nSELECT 1;\n";
        assert_eq!(header_directive_violations(bad), vec![(4, "-- comment too (its own id)".to_string())]);
    }

    #[test]
    fn the_detector_does_not_flag_ordinary_prose_or_directives_inside_a_changeset() {
        let ok = "--liquibase formatted sql\n\n-- comment's apostrophe is fine, and so is a comments plural\n-- the rollback below is inside the changeset\n\n--changeset a:1\n-- comment inside a changeset is fine\nSELECT 1;\n--rollback SELECT 2;\n";
        assert!(header_directive_violations(ok).is_empty());
    }

    #[test]
    fn no_changelog_has_a_header_line_liquibase_would_parse_as_a_directive() {
        let mut problems = Vec::new();
        for name in on_disk_changelog_filenames() {
            let path = changelog_dir().join(&name);
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            for (line, content) in header_directive_violations(&text) {
                problems.push(format!("{name}:{line}: {content}"));
            }
        }
        assert!(problems.is_empty(), "changelog header lines Liquibase would parse as directives:\n{}", problems.join("\n"));
    }
}

#[cfg(test)]
mod validation_postgres_tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires the isolated validation postgres-vector profile"]
    async fn isolated_validation_postgres_applies_real_migrations() {
        let maintenance = std::env::var("TEST_PG_MAINTENANCE_URL").expect("isolated maintenance URL must be explicitly injected");
        assert_eq!(maintenance, "postgres://validation@127.0.0.1:5432/postgres");
        let pool = ephemeral_db_pool().await;
        let database: String = sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await.unwrap();
        assert!(database.starts_with(DB_PREFIX), "{database}");
        let role: String = sqlx::query_scalar("SELECT current_user").fetch_one(&pool).await.unwrap();
        assert_eq!(role, "validation");
        let extensions: Vec<String> = sqlx::query_scalar("SELECT extname FROM pg_extension WHERE extname IN ('vector', 'ltree')").fetch_all(&pool).await.unwrap();
        assert_eq!(extensions.len(), 2);
        let migrated: bool = sqlx::query_scalar("SELECT to_regclass('public.agent_run') IS NOT NULL").fetch_one(&pool).await.unwrap();
        assert!(migrated, "the real registered migration chain must create agent_run");
        println!("VALIDATION_POSTGRES_REAL_MIGRATIONS database={database} role={role}");
    }
}
