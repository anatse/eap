//! Phase 0: minimal axum server — `/healthz`, layered config, structured
//! (JSON) logs (P0-1), and Smart HTTP git clone/push via `git http-backend`
//! (P0-2/P0-3).

mod config;
mod git_http;

use axum::{routing::get, Router};
use config::AppConfig;
use git_http::GitHttpState;
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    init_tracing();

    let cfg = AppConfig::load().expect("failed to load config");
    let repo_root = PathBuf::from(&cfg.repo_root);
    std::fs::create_dir_all(&repo_root)
        .unwrap_or_else(|e| panic!("failed to create repo root {}: {e}", repo_root.display()));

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

    axum::serve(listener, build_app(repo_root))
        .await
        .expect("server error");
}

/// Builds the app's route table, separate from binding/serving, so it can
/// be exercised in tests via `tower::ServiceExt::oneshot` (or a real bound
/// socket + real `git` CLI, for the Smart HTTP tests) without depending on
/// `main()`.
fn build_app(repo_root: PathBuf) -> Router {
    let state = GitHttpState { repo_root };
    Router::new()
        .route("/healthz", get(healthz))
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

    #[tokio::test]
    async fn healthz_returns_200_ok() {
        let repo_root = tempfile::tempdir().unwrap();
        let app = build_app(repo_root.path().to_path_buf());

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
        let app = build_app(repo_root.path().to_path_buf());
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
}
