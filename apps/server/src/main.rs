//! Phase 0: minimal axum server — `/healthz`, layered config, structured
//! (JSON) logs (P0-1); Smart HTTP git clone/push via `git http-backend`
//! (P0-2/P0-3); repo-creation API + Postgres metadata row (P0-4).

mod config;
mod git_http;
mod repos;
mod state;

use axum::{
    routing::{get, post},
    Router,
};
use config::AppConfig;
use state::AppState;
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    init_tracing();

    let cfg = AppConfig::load().expect("failed to load config");
    let repo_root = PathBuf::from(&cfg.repo_root);
    std::fs::create_dir_all(&repo_root)
        .unwrap_or_else(|e| panic!("failed to create repo root {}: {e}", repo_root.display()));

    let db_pool = sqlx::PgPool::connect(&cfg.database_url)
        .await
        .unwrap_or_else(|e| panic!("failed to connect to database at {}: {e}", cfg.database_url));

    tracing::info!(
        bind_addr = %cfg.bind_addr,
        repo_root = %repo_root.display(),
        "{} starting",
        common::platform_name()
    );

    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr)
        .await
        .unwrap_or_else(|e| panic!("failed to bind {}: {e}", cfg.bind_addr));

    tracing::info!(addr = %listener.local_addr().unwrap(), "listening");

    let state = AppState { repo_root, db_pool };
    axum::serve(listener, build_app(state))
        .await
        .expect("server error");
}

/// Builds the app's route table, separate from binding/serving, so it can
/// be exercised in tests via `tower::ServiceExt::oneshot` (or a real bound
/// socket + real `git` CLI, for the Smart HTTP tests) without depending on
/// `main()`.
fn build_app(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/repos", post(repos::create_repo))
        .route(
            "/{*path}",
            get(git_http::handler).post(git_http::handler),
        )
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .json()
        .init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    use uuid::Uuid;

    #[tokio::test]
    async fn healthz_returns_200_ok() {
        let repo_root = tempfile::tempdir().unwrap();
        let app = build_app(test_state_lazy_db(repo_root.path()));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Drives the *real* `git` CLI against a *real* bound server socket —
    /// per IMPLEMENTATION_PRINCIPLES.md §4, mocking the git protocol here
    /// would prove nothing. This is the load-bearing test of Phase 0: it
    /// is the thing that proves `git clone` actually works end-to-end
    /// over our Smart HTTP bridge (ARCHITECTURE.md §6 decision gate).
    #[tokio::test]
    async fn git_clone_over_smart_http_succeeds() {
        let repo_root = tempfile::tempdir().unwrap();
        let repo_name = "testrepo.git";
        let bare_repo_path = repo_root.path().join(repo_name);

        // Seed a bare repo with one commit, entirely via git's local
        // transport — independent of the HTTP code under test, so this
        // is a clean fixture, not a chicken-and-egg dependency on the
        // thing we're testing. `--bare <name>` is run from the parent dir
        // so git creates `<repo_root>/testrepo.git` (it doesn't exist yet).
        run_git(
            &["init", "--bare", "--initial-branch=main", repo_name],
            repo_root.path().to_str().unwrap(),
        )
        .await;

        let work_dir = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work_dir.path().to_str().unwrap()).await;
        run_git(
            &["config", "user.email", "test@example.com"],
            work_dir.path().to_str().unwrap(),
        )
        .await;
        run_git(&["config", "user.name", "Test"], work_dir.path().to_str().unwrap()).await;
        std::fs::write(work_dir.path().join("hello.txt"), b"hello phase 0\n").unwrap();
        run_git(&["add", "hello.txt"], work_dir.path().to_str().unwrap()).await;
        run_git(&["commit", "-m", "seed commit"], work_dir.path().to_str().unwrap()).await;
        run_git(
            &["push", bare_repo_path.to_str().unwrap(), "main"],
            work_dir.path().to_str().unwrap(),
        )
        .await;

        // Start our real server on an OS-assigned ephemeral port.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_app(test_state_lazy_db(repo_root.path()));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // Drive the real `git` CLI.
        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("clone")
            .arg(format!("http://{addr}/{repo_name}"))
            .arg(&target)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "git clone over Smart HTTP should succeed");

        // Confirm we actually got the real content, not an empty clone.
        let content = std::fs::read_to_string(target.join("hello.txt"))
            .expect("cloned repo should contain hello.txt");
        assert_eq!(content, "hello phase 0\n");
    }

    /// P0-3's proof point: clone -> commit -> push over Smart HTTP ->
    /// a completely independent *second* clone sees it. Checking the
    /// second clone (not the pusher's own working copy) is what actually
    /// proves the ref update landed in the bare repo on disk, not just in
    /// the pushing client's local view.
    #[tokio::test]
    async fn git_push_over_smart_http_is_visible_to_a_fresh_clone() {
        let repo_root = tempfile::tempdir().unwrap();
        let repo_name = "pushtest.git";
        run_git(
            &["init", "--bare", "--initial-branch=main", repo_name],
            repo_root.path().to_str().unwrap(),
        )
        .await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_app(test_state_lazy_db(repo_root.path()));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://{addr}/{repo_name}");

        // 1. Clone the (empty) repo. Its HEAD is "unborn" (no commits yet),
        //    and which branch name that unborn HEAD points at depends on
        //    the ambient `init.defaultBranch` config, which we don't
        //    control here — force it explicitly rather than assume "main".
        let first_clone_root = tempfile::tempdir().unwrap();
        let first_clone = first_clone_root.path().join("first");
        run_git(&["clone", &remote_url, first_clone.to_str().unwrap()], ".").await;
        run_git(
            &["symbolic-ref", "HEAD", "refs/heads/main"],
            first_clone.to_str().unwrap(),
        )
        .await;

        // 2. Commit locally.
        run_git(&["config", "user.email", "test@example.com"], first_clone.to_str().unwrap()).await;
        run_git(&["config", "user.name", "Test"], first_clone.to_str().unwrap()).await;
        std::fs::write(first_clone.join("pushed.txt"), b"pushed over smart http\n").unwrap();
        run_git(&["add", "pushed.txt"], first_clone.to_str().unwrap()).await;
        run_git(&["commit", "-m", "push test commit"], first_clone.to_str().unwrap()).await;

        // 3. Push over Smart HTTP — this is the actual P0-3 code path
        //    under test (git-receive-pack via our CGI bridge).
        let push_status = tokio::process::Command::new("git")
            .args(["push", "origin", "main"])
            .current_dir(&first_clone)
            .status()
            .await
            .expect("failed to spawn git push");
        assert!(push_status.success(), "git push over Smart HTTP should succeed");

        // 4. A completely independent fresh clone must see the pushed commit.
        let second_clone_root = tempfile::tempdir().unwrap();
        let second_clone = second_clone_root.path().join("second");
        run_git(&["clone", &remote_url, second_clone.to_str().unwrap()], ".").await;
        let content = std::fs::read_to_string(second_clone.join("pushed.txt"))
            .expect("fresh clone should contain the pushed file");
        assert_eq!(content, "pushed over smart http\n");

        // 5. The DoD explicitly calls for an fsck-clean result.
        let fsck = tokio::process::Command::new("git")
            .args(["fsck", "--full"])
            .current_dir(&second_clone)
            .output()
            .await
            .expect("failed to spawn git fsck");
        assert!(
            fsck.status.success() && fsck.stdout.is_empty() && fsck.stderr.is_empty(),
            "git fsck --full should report no issues, got stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&fsck.stdout),
            String::from_utf8_lossy(&fsck.stderr)
        );
    }

    async fn run_git(args: &[&str], cwd: &str) {
        let output = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
        assert!(
            output.status.success(),
            "git {args:?} in {cwd} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// P0-4's proof point: `POST /repos` creates both the bare repo on
    /// disk *and* the Postgres row, and the result is immediately
    /// cloneable by slug. This is the one Phase 0 test that needs the
    /// real dev stack (`podman compose up -d` / `docker compose up -d`)
    /// actually running — see `live_test_db_pool()` below for why the
    /// panic message says so explicitly if it isn't.
    #[tokio::test]
    async fn create_repo_via_api_then_clone_by_slug() {
        let repo_root = tempfile::tempdir().unwrap();
        let db_pool = live_test_db_pool().await;
        // Unique per run so repeated `cargo test` invocations against the
        // same persistent dev Postgres don't collide on the UNIQUE slug
        // constraint (unlike the other Phase 0 tests, this one's Postgres
        // row outlives the test's tempdirs — see the context log for the
        // open question this raises about DB test isolation going
        // forward).
        let slug = format!("p04-{}", Uuid::new_v4().simple());
        let app = build_app(AppState {
            repo_root: repo_root.path().to_path_buf(),
            db_pool: db_pool.clone(),
        });

        // 1. POST /repos — exercised via `oneshot`, no real socket needed
        //    for a plain JSON API call.
        let create_body = serde_json::to_vec(&serde_json::json!({ "slug": slug })).unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/repos")
                    .header("content-type", "application/json")
                    .body(Body::from(create_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response_bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: serde_json::Value = serde_json::from_slice(&response_bytes).unwrap();
        assert_eq!(created["slug"], slug);

        // 2. Now bind a real listener and drive the real `git` CLI against
        //    the slug the API just created — the same Router, reused.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("clone")
            .arg(format!("http://{addr}/{slug}.git"))
            .arg(&target)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "clone of an API-created repo should succeed");

        // Cleanup: this test writes to the real, persistent dev Postgres
        // (unlike the tempdir-backed repo on disk, which cleans itself
        // up) — delete the row so repeated runs don't accumulate cruft.
        sqlx::query("DELETE FROM repository WHERE slug = $1")
            .bind(&slug)
            .execute(&db_pool)
            .await
            .expect("test cleanup: failed to delete test repository row");
    }

    /// Builds an `AppState` for tests that need the type but never
    /// actually touch the database (healthz, clone, push). Uses
    /// `connect_lazy`, which only validates the URL — it does not open a
    /// real connection, so these tests don't require Postgres to be
    /// running at all.
    fn test_state_lazy_db(repo_root: &std::path::Path) -> AppState {
        let db_pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://platform:platform@127.0.0.1:5432/platform")
            .expect("lazy pool construction only validates the URL, it shouldn't fail");
        AppState {
            repo_root: repo_root.to_path_buf(),
            db_pool,
        }
    }

    /// Builds a `PgPool` with a real, eager connection — for the one test
    /// that actually queries Postgres. Panics with an explicit pointer to
    /// `IMPLEMENTATION_PRINCIPLES.md` §1 if the dev stack isn't up, rather
    /// than a bare connection-refused error a cold-start session would
    /// have to puzzle out.
    async fn live_test_db_pool() -> sqlx::PgPool {
        let url = std::env::var("TEST_DATABASE_URL")
            .unwrap_or_else(|_| "postgres://platform:platform@127.0.0.1:5432/platform".to_string());
        sqlx::PgPool::connect(&url).await.unwrap_or_else(|e| {
            panic!(
                "failed to connect to Postgres at {url}: {e}\n\
                 This test needs the real dev stack running (IMPLEMENTATION_PRINCIPLES.md §1).\n\
                 Run: podman compose up -d   (or: docker compose up -d)"
            )
        })
    }
}
