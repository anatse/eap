//! "About this repository" sidebar API (backlog item 2,
//! `tasks/impr_and_errors.md`'s own "Наброски" list — a GitVerse-style
//! stats panel: real size, language breakdown, README presence, fork
//! count, star count, and a community-standards checklist).
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/stats` | `read` on the repo |
//! | `POST /repos/{id}/star` | `read` on the repo |
//! | `DELETE /repos/{id}/star` | `read` on the repo |
//!
//! `read`, not `write`, for star/unstar — starring is a per-viewer
//! bookmark with no bearing on the repository itself (no row it owns
//! changes), the same "participation, not a structural change" reasoning
//! `merge_requests.rs`'s own module doc already gives for review-level
//! actions needing only `read`.
//!
//! **Everything here except the star count/state is computed live from
//! git on every request, nothing cached.** `GitBackend::list_files_with_sizes`
//! (one in-process `gix` tree walk) is the single read every other
//! number on this page derives from — total size, language breakdown,
//! README presence, and the community-standards checklist all fold over
//! its own output rather than making a second, separate read each. A
//! repository whose default branch has no commits yet (`resolve_head`
//! returns `None`) gets the honest all-zero/all-false answer, not an
//! error — the same "empty repo is a normal state" contract this
//! codebase already holds throughout (`browse.rs`'s own unborn-HEAD
//! handling is the precedent).

use crate::authn;
use crate::merge_requests::resolve_branch_tip;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, RepoId};
use serde::Serialize;
use std::collections::BTreeMap;
use uuid::Uuid;

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "repo stats API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), Action::Read).await.map_err(authn::forbidden)?;
    Ok(claims)
}

/// The classification GitHub/GitVerse's own "languages" bar shows —
/// deliberately a small, hand-picked extension map (not a vendored
/// linguist-style database, which this platform doesn't depend on
/// anywhere else): every extension real to this project's own stack,
/// plus the handful most repositories on any such platform will have.
/// `None` for an unrecognized extension leaves that file out of the
/// language breakdown entirely — it still counts toward `size_bytes`.
pub(crate) const SUPPORTED_LANGUAGES: &[&str] = &[
    "Rust", "TypeScript", "JavaScript", "Python", "Go", "Java", "Kotlin", "C", "C++", "Ruby", "PHP", "Shell", "CSS", "HTML", "SQL", "YAML", "Markdown", "JSON", "TOML", "Dockerfile",
];

pub(crate) fn is_supported_language(language: &str) -> bool {
    SUPPORTED_LANGUAGES.iter().any(|supported| supported.eq_ignore_ascii_case(language.trim()))
}

pub(crate) fn language_for_path(path: &str) -> Option<&'static str> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if file_name.eq_ignore_ascii_case("dockerfile") {
        return Some("Dockerfile");
    }
    let ext = file_name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    match ext.as_str() {
        "rs" => Some("Rust"),
        "ts" | "tsx" => Some("TypeScript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
        "py" => Some("Python"),
        "go" => Some("Go"),
        "java" => Some("Java"),
        "kt" | "kts" => Some("Kotlin"),
        "c" | "h" => Some("C"),
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" => Some("C++"),
        "rb" => Some("Ruby"),
        "php" => Some("PHP"),
        "sh" | "bash" => Some("Shell"),
        "css" | "scss" | "sass" => Some("CSS"),
        "html" | "htm" => Some("HTML"),
        "sql" => Some("SQL"),
        "yaml" | "yml" => Some("YAML"),
        "md" | "mdx" => Some("Markdown"),
        "json" => Some("JSON"),
        "toml" => Some("TOML"),
        _ => None,
    }
}

#[derive(Debug, Serialize)]
pub struct LanguageStat {
    pub name: String,
    pub bytes: u64,
    /// Of the *classified* bytes only (files with a recognized
    /// language), not of `size_bytes` as a whole -- matches GitHub's own
    /// "languages" bar, whose percentages sum to ~100%, not to a smaller
    /// number diluted by every unrecognized file (lockfiles, images,
    /// generated assets) a real repository also contains.
    pub percent: f64,
}

#[derive(Debug, Serialize)]
pub struct CommunityStandards {
    pub readme: bool,
    pub license: bool,
    pub security_policy: bool,
    pub code_of_conduct: bool,
    pub contributing: bool,
}

#[derive(Debug, Serialize)]
pub struct RepoStatsResponse {
    /// Convenience mirror of `RepoResponse::description` -- the sidebar's
    /// own single read needs the description alongside everything else
    /// here, and there is no other `GET /repos/{id}` read route to fetch
    /// it from separately.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub size_bytes: u64,
    pub fork_count: usize,
    pub star_count: i64,
    pub starred_by_me: bool,
    pub languages: Vec<LanguageStat>,
    pub community_standards: CommunityStandards,
}

/// Root-level filename matching, case-insensitive, one specific spelling
/// per standard -- real repositories vary capitalization/extension
/// (`LICENSE` vs `LICENSE.md` vs `LICENSE.txt`); matching a fixed prefix
/// covers the overwhelming majority without a second dependency the way
/// a real glob library would need.
fn root_file_named(root_names: &[&str], prefix: &str) -> bool {
    root_names.iter().any(|name| name.to_ascii_uppercase().starts_with(prefix))
}

pub async fn get_repo_stats(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let repository = match state.metadata.get_repository(repo_id).await {
        Ok(r) => r,
        Err(e) => return error_response(e),
    };

    let star_count = match state.repo_stars.count_stars(repo_id).await {
        Ok(n) => n,
        Err(e) => return error_response(e),
    };
    let starred_by_me = match state.repo_stars.is_starred(repo_id, &claims.subject).await {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    let fork_count = match state.metadata.list_fork_network(repository.fork_network_id.unwrap_or(repo_id)).await {
        Ok(network) => network.iter().filter(|r| r.fork_parent_id == Some(repo_id)).count(),
        Err(e) => return error_response(e),
    };

    let default_branch = match state.git_backend.resolve_head(repo_id).await {
        Ok(branch) => branch,
        Err(e) => return error_response(e),
    };

    // An empty repository (no commits yet) has nothing to walk -- every
    // git-derived number is honestly zero/false, not an error.
    let files = match default_branch {
        Some(branch) => {
            let tip = match resolve_branch_tip(state.git_backend.as_ref(), repo_id, &branch).await {
                Ok(tip) => tip,
                Err(e) => return error_response(e),
            };
            match state.git_backend.list_files_with_sizes(repo_id, tip).await {
                Ok(files) => files,
                Err(e) => return error_response(e),
            }
        }
        None => Vec::new(),
    };

    let size_bytes: u64 = files.iter().map(|(_, size)| size).sum();

    let root_names: Vec<&str> = files.iter().filter(|(path, _)| !path.contains('/')).map(|(path, _)| path.as_str()).collect();
    let community_standards = CommunityStandards {
        readme: root_file_named(&root_names, "README"),
        license: root_file_named(&root_names, "LICENSE"),
        security_policy: root_file_named(&root_names, "SECURITY"),
        code_of_conduct: root_file_named(&root_names, "CODE_OF_CONDUCT"),
        contributing: root_file_named(&root_names, "CONTRIBUTING"),
    };

    let mut bytes_by_language: BTreeMap<&'static str, u64> = BTreeMap::new();
    for (path, size) in &files {
        if let Some(language) = language_for_path(path) {
            *bytes_by_language.entry(language).or_insert(0) += size;
        }
    }
    let classified_total: u64 = bytes_by_language.values().sum();
    let mut languages: Vec<LanguageStat> = bytes_by_language
        .into_iter()
        .map(|(name, bytes)| LanguageStat {
            name: name.to_string(),
            bytes,
            percent: if classified_total > 0 { (bytes as f64 / classified_total as f64) * 100.0 } else { 0.0 },
        })
        .collect();
    languages.sort_by_key(|l| std::cmp::Reverse(l.bytes));

    Json(RepoStatsResponse { description: repository.description, size_bytes, fork_count, star_count, starred_by_me, languages, community_standards }).into_response()
}

pub async fn star_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match state.repo_stars.star(repo_id, &claims.subject).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn unstar_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match state.repo_stars.unstar(repo_id, &claims.subject).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn language_for_path_classifies_by_extension_and_the_dockerfile_special_case() {
        assert_eq!(language_for_path("src/main.rs"), Some("Rust"));
        assert_eq!(language_for_path("web/src/api.ts"), Some("TypeScript"));
        assert_eq!(language_for_path("Dockerfile"), Some("Dockerfile"));
        assert_eq!(language_for_path("docker/Dockerfile"), Some("Dockerfile"));
        assert_eq!(language_for_path("Cargo.lock"), None, "an unrecognized extension is left out, not misclassified");
        assert_eq!(language_for_path("README"), None, "no extension at all, and not the Dockerfile special case");
    }

    #[test]
    fn root_file_named_matches_case_insensitively_and_a_real_extension_variant() {
        assert!(root_file_named(&["LICENSE.md", "src"], "LICENSE"));
        assert!(root_file_named(&["license.txt"], "LICENSE"));
        assert!(!root_file_named(&["src", "README.md"], "LICENSE"));
    }
}
