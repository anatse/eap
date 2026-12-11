//! Organizations, role bindings, tokens, keys, users and the audit log.

use crate::*;
use axum::Router;
use axum::routing::{get, post};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        // NF-10: list + revoke, alongside the pre-existing create.
        .route("/pats", get(pats::list_pats).post(pats::create_pat))
        .route(
            "/pats/agent-run-retention",
            get(pats::get_agent_run_retention).put(pats::set_agent_run_retention),
        )
        .route("/pats/{id}", axum::routing::delete(pats::revoke_pat))
        // P3-6: SSH public-key self-service (`ssh_keys.rs`).
        .route(
            "/ssh-keys",
            get(ssh_keys::list_ssh_keys).post(ssh_keys::register_ssh_key),
        )
        .route(
            "/ssh-keys/{id}",
            axum::routing::delete(ssh_keys::revoke_ssh_key),
        )
        // UI-3a: org-tree discovery entry point (`orgs::list_orgs`).
        .route("/orgs", get(orgs::list_orgs).post(orgs::create_org))
        .route(
            "/orgs/{id}",
            get(orgs::get_org)
                .patch(orgs::patch_org)
                .delete(orgs::delete_org),
        )
        .route(
            "/orgs/{id}/ai-review-processes",
            get(ai_review_admin::get_org_ai_review_processes)
                .put(ai_review_admin::put_org_ai_review_process),
        )
        .route(
            "/orgs/{id}/ai-review-language",
            get(ai_review_admin::get_org_ai_review_language)
                .put(ai_review_admin::put_org_ai_review_language),
        )
        .route(
            "/orgs/{id}/ai-review-data-policy",
            get(ai_review_admin::get_org_ai_review_data_policy)
                .put(ai_review_admin::put_org_ai_review_data_policy),
        )
        .route(
            "/orgs/{id}/ai-review-processes/predefined-profiles",
            post(ai_review_admin::install_ai_review_profile_presets),
        )
        .route("/orgs/{id}/descendants", get(orgs::list_descendants))
        .route("/orgs/{id}/ancestors", get(orgs::list_ancestors))
        .route("/orgs/{id}/move", post(orgs::move_org))
        // P1-5: how authorization is administered (`role_bindings.rs`).
        .route(
            "/orgs/{id}/role-bindings",
            get(role_bindings::list_bindings).post(role_bindings::create_binding),
        )
        .route(
            "/orgs/{id}/role-bindings/{binding_id}",
            axum::routing::delete(role_bindings::delete_binding),
        )
        // Phase 9, 9a-1: a System's explicit engineering composition
        // (`system_repositories.rs`) -- deliberately its own route, not
        // `/repos?org_id=` (see that module's own doc for why the two
        // must never be confused).
        .route(
            "/orgs/{id}/system-repositories",
            get(system_repositories::list_system_repositories)
                .post(system_repositories::add_system_repository),
        )
        .route(
            "/orgs/{id}/system-repositories/{repo_id}",
            axum::routing::delete(system_repositories::remove_system_repository),
        )
        // NF-25: the repo-scoped sibling (`repo_role_bindings.rs`).
        .route(
            "/repos/{id}/role-bindings",
            get(repo_role_bindings::list_bindings).post(repo_role_bindings::create_binding),
        )
        .route(
            "/repos/{id}/role-bindings/{binding_id}",
            axum::routing::delete(repo_role_bindings::delete_binding),
        )
        // UI-18: the resolved "who can reach this repo and why" view.
        .route(
            "/repos/{id}/permissions",
            get(repo_role_bindings::list_permissions),
        )
        // P1-13: paginated audit-event query API (`audit.rs`).
        .route("/audit-events", get(audit::list_audit_events))
        // NF-26: real Keycloak user lookup, for UI-17's user picker.
        .route("/users", get(users::list_users))
        .route("/pat-identities", get(users::list_pat_identities))
        .route("/me", get(users::get_me))
}
