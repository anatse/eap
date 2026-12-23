use super::*;

    /// One entry per (method, path) `build_app` registers behind
    /// `authn::authenticate`, excluding `/healthz` (deliberately open) and
    /// the git Smart HTTP wildcard route (its own dedicated auth test below
    /// needs a git-shaped request this generic sweep can't produce).
    ///
    /// **Cross-architecture review Finding 6 (2026-07-28), resolved
    /// 2026-07-29.** `every_gated_route_rejects_an_unauthenticated_request`
    /// and the OpenAPI completeness test below each used to hand-type their
    /// *own* independent route list, and neither was actually swept from
    /// the real router — axum's `Router` exposes no route introspection to
    /// generate one from — so `/pats` was simply missing from both, and
    /// nothing failed. One list, consumed by both tests, removes the "two
    /// lists silently disagree with each other" failure mode. It does
    /// **not** remove "a route added to `build_app` but never added here
    /// goes unnoticed" — that gap is structural, not fixable without axum
    /// exposing route introspection — so this constant stays a real,
    /// permanent, hand-maintained obligation. Say so honestly rather than
    /// naming this a "sweep" the way the old doc comment did.
    ///
    /// **NF-36 note, no companion "publicly readable" list needed.** Three
    /// of these routes (`get_tree`/`get_blob`/`get_blob_raw` in
    /// `browse.rs`) plus the git Smart HTTP wildcard route now tolerate a
    /// fully anonymous caller for a `public` repository — a real,
    /// deliberate exception to "every gated route rejects an
    /// unauthenticated request." The sweep below still passes unmodified
    /// for all of them: every entry is instantiated against a random,
    /// always-nonexistent repo id, and an anonymous request against a
    /// nonexistent-or-non-public repository still 401s (`authn::authenticate_or_anonymous`/
    /// `Authorizer::enforce_anonymous`'s own docs) — a credential-less
    /// request only ever succeeds against a real, existing, `public`
    /// repository, which this sweep's synthetic id can never be. The
    /// anonymous-success path itself is proven separately, by real,
    /// dedicated tests (`anonymous_git_clone_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public`,
    /// `anonymous_browse_of_tree_and_blob_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public`),
    /// not by this constant.
    struct RouteSpec {
        method: &'static str,
        /// Spelled exactly as `build_app` writes it to `.route()` — axum
        /// 0.8's `{id}`-style path params are spelled identically in
        /// `openapi.yaml`, so this one string serves both tests.
        path: &'static str,
        /// A schema-valid JSON body for POST/PATCH, so a 400 from request
        /// parsing never masks the 401 this sweep is actually checking for.
        body: Option<&'static str>,
    }

    const GATED_ROUTES: &[RouteSpec] = &[
        RouteSpec { method: "GET", path: "/build-info", body: None },
        RouteSpec { method: "GET", path: "/pslc/work-items", body: None },
        RouteSpec { method: "GET", path: "/pslc/work-items/{id}", body: None },
        RouteSpec { method: "GET", path: "/repos", body: None },
        RouteSpec { method: "POST", path: "/repos", body: Some(r#"{"path":"x"}"#) },
        RouteSpec {
            method: "POST",
            path: "/repos/import",
            body: Some(r#"{"path":"x","org_id":"00000000-0000-0000-0000-000000000000","remote_url":"https://example.invalid/x.git"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}", body: Some(r#"{"visibility":"internal"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tree", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blob", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blob/raw", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/diff", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/refs", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blame", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commit-graph", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/fork", body: Some(r#"{"path":"x"}"#) },
        RouteSpec { method: "POST", path: "/pats", body: Some(r#"{"name":"x"}"#) },
        RouteSpec { method: "GET", path: "/pats", body: None },
        RouteSpec { method: "GET", path: "/pats/agent-run-retention", body: None },
        RouteSpec { method: "PUT", path: "/pats/agent-run-retention", body: Some(r#"{"retention_days":14}"#) },
        RouteSpec { method: "DELETE", path: "/pats/{id}", body: None },
        RouteSpec { method: "GET", path: "/ssh-keys", body: None },
        RouteSpec { method: "POST", path: "/ssh-keys", body: Some(r#"{"name":"x","public_key_openssh":"ssh-ed25519 AAAA x"}"#) },
        RouteSpec { method: "DELETE", path: "/ssh-keys/{id}", body: None },
        RouteSpec { method: "GET", path: "/orgs", body: None },
        RouteSpec { method: "GET", path: "/agent-catalog", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/model-catalog-secrets", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/mcp-connections", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/mcp-connections", body: Some(r#"{"slug":"x","endpoint":"https://example.org/mcp","allowed_tools":[{"name":"read","effect":"read"}]}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}/model-catalog", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/model-catalog/providers/{slug}/models", body: None },
        RouteSpec { method: "GET", path: "/mcp-connections/{id}", body: None },
        RouteSpec { method: "POST", path: "/mcp-connections/{id}/probe", body: Some("{}") },
        RouteSpec { method: "GET", path: "/orgs/{id}/agent-images", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/agent-images/register", body: Some(r#"{"registry":"x","repository":"a/b","tag":"1","slug":"x","display_name":"x","roles":["coding"]}"#) },
        RouteSpec { method: "GET", path: "/model-catalog/{id}/discover", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/stack-tags", body: None },
        RouteSpec { method: "PUT", path: "/orgs/{id}/stack-tags", body: Some(r#"{"tags":["rust"]}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}/agent-run-journal", body: None },
        RouteSpec { method: "PUT", path: "/orgs/{id}/agent-run-journal", body: Some(r#"{"enabled":true,"retention_days":30}"#) },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/agent-run-journal/entries", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/dynamic-parameters", body: None },
        RouteSpec { method: "PUT", path: "/orgs/{id}/dynamic-parameters/{key}", body: Some(r#"{"value":4}"#) },
        RouteSpec { method: "POST", path: "/orgs/{id}/model-catalog", body: Some(r#"{"kind":"provider","slug":"x","body":{}}"#) },
        RouteSpec { method: "GET", path: "/model-catalog/{id}", body: None },
        RouteSpec { method: "GET", path: "/model-catalog/{id}/budget", body: None },
        RouteSpec { method: "GET", path: "/model-catalog/{id}/gateway-key", body: None },
        RouteSpec { method: "PUT", path: "/model-catalog/{id}", body: Some(r#"{"expected_version":1,"body":{}}"#) },
        RouteSpec { method: "GET", path: "/model-catalog/{id}/history", body: None },
        RouteSpec { method: "DELETE", path: "/model-catalog/{id}", body: None },
        RouteSpec { method: "POST", path: "/orgs", body: Some(r#"{"name":"x","slug":"x"}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}", body: None },
        RouteSpec { method: "PATCH", path: "/orgs/{id}", body: Some(r#"{"slug":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/orgs/{id}", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/descendants", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/ancestors", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/move", body: Some(r#"{"parent_id":null}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}/role-bindings", body: None },
        RouteSpec {
            method: "POST",
            path: "/orgs/{id}/role-bindings",
            body: Some(r#"{"subject":"x","role":"reader"}"#),
        },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/role-bindings/{binding_id}", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/system-repositories", body: None },
        RouteSpec {
            method: "POST",
            path: "/orgs/{id}/system-repositories",
            body: Some(r#"{"repo_id":"00000000-0000-0000-0000-000000000000","role":"IMPLEMENTATION"}"#),
        },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/system-repositories/{repo_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/role-bindings", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/role-bindings",
            body: Some(r#"{"subject":"x","role":"reader"}"#),
        },
        RouteSpec { method: "DELETE", path: "/repos/{id}/role-bindings/{binding_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/permissions", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/architecture", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/impact", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/architecture/edits",
            body: Some(r#"{"source_sha":"x","content":"x","branch":"x","title":"x"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/architecture/sources/edit",
            body: Some(r#"{"source_sha":"x","path":"x","content":"x","branch":"x","title":"x"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/spec", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/product-processes", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/changes/{change_id}/product-process-executions", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/changes/{change_id}/product-process-executions",
            body: Some(r#"{"process_slug":"ai-product-lifecycle","idempotency_key":"request-1"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/changes/{change_id}/product-process-executions/{execution_id}/discovery-results",
            body: Some(r#"{"stage_id":"hypothesis","output":"validated_hypothesis","outcome":"negative","summary":"No evidence","reason":"Contradicted","intent_sha":"1111111111111111111111111111111111111111","spec_sha":"2222222222222222222222222222222222222222","sources":[{"kind":"conversation_event","session_id":"00000000-0000-0000-0000-000000000000","event_id":"00000000-0000-0000-0000-000000000000"}]}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/working-agreement", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/working-agreement/declaration", body: Some("{}") },
        RouteSpec { method: "PUT", path: "/orgs/{id}/working-agreement/declaration", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/spec/status", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/spec/capabilities/{key}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/spec/requirements/{requirement_key}", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes/{slug}", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes/{slug}/tasks", body: None },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/snapshot", body: Some("{}") },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes/{slug}/snapshot", body: None },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/target", body: Some(r#"{"line_key":"main","reason":"reviewed"}"#) },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adoption-preview", body: None },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/workspaces/{workspace_id}/merge", body: Some("{}") },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/set/merge", body: Some("{}") },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/requirement-ids", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/branch-protection", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/branch-protection", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/branch-protection/{rule_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-run-path-policy", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/agent-run-path-policy", body: Some(r#"{"allowed_path_globs":["**/src/**"]}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/agent-run-path-policy", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-run-action-budget", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/rework-limit", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/rework-limit", body: Some(r#"{"max_consecutive":3}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/rework-limit", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/agent-run-action-budget", body: Some(r#"{"low_actions":null,"medium_actions":null,"high_actions":null}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/agent-run-action-budget", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/branch-protection-defaults", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/branch-protection-defaults", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/branch-protection-defaults/{rule_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/default-reviewers", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/default-reviewers", body: Some(r#"{"subject":"alice"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/default-reviewers/{subject}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/branches", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/branches", body: Some(r#"{"name":"x","from":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/branches/{name}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/stats", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/star", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/star", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/tags", body: Some(r#"{"name":"x","from":"main"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/releases", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/releases", body: Some(r#"{"tag_name":"x","title":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/releases/{release_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/releases/{release_id}", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/releases/{release_id}", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/releases/{release_id}/assets",
            body: Some(r#"{"name":"x","size_bytes":1}"#),
        },
        RouteSpec { method: "POST", path: "/repos/{id}/releases/{release_id}/assets/{asset_id}/verify", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/releases/{release_id}/assets/{asset_id}/download", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/releases/{release_id}/assets/{asset_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/history", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/diagnostics", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/tasks/{task_id}", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/tasks/{task_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/claim", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/registry-pull-credential", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/release", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/complete", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/cancel", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/dependencies", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/tasks/{task_id}/dependencies",
            body: Some(r#"{"blocking_task_id":"00000000-0000-0000-0000-000000000000"}"#),
        },
        RouteSpec { method: "DELETE", path: "/repos/{id}/tasks/{task_id}/dependencies/{blocking_task_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/blocked", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/mirrors", body: Some(r#"{"remote_url":"https://example.invalid/x.git"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/mirrors", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/mirrors/{mirror_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/import/gitlab-metadata", body: Some(r#"{"gitlab_base_url":"https://gitlab.example","project_path":"group/project"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-activity", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/validation-executions", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/validation-autostart", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/validation-autostart", body: Some(r#"{"enabled":false}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/validation-autostart", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/validation-executions/{execution_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/validation-executions/{execution_id}/cancel", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/validation-executions", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs", body: Some(r#"{"harness":"codex"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/managed-job-intents", body: Some(r#"{"dedup_key":"managed:repo:task","task_id":"00000000-0000-0000-0000-000000000000","profile_id":"worker","profile_version":1}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/dispatch-evaluation", body: Some(r#"{"dedup_key":"managed:repo:task","state":"waiting","explanation":{"excluded_candidates":[]}}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/dispatch-evaluation", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/managed-job-intents/{intent_id}", body: Some(r#"{"state":"run_created","lease_owner":"00000000-0000-0000-0000-000000000000","expected_state":"pending","expected_run_id":null}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/managed-job-intents/{intent_id}/lease", body: Some(r#"{"lease_owner":"00000000-0000-0000-0000-000000000000"}"#) },
        RouteSpec { method: "GET", path: "/managed-job-intents/due", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/model-requests/admit", body: Some(r#"{"request_key":"explore:turn-1","origin":"explore","estimated_input_tokens":20}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}/context-pack", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/policy-evaluations/pending", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}/policy-evaluations", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/policy-approvals", body: Some(r#"{"policy_evaluation_id":"00000000-0000-0000-0000-000000000000"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/transition", body: Some(r#"{"status":"running"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/advisor-consultations", body: Some(r#"{"purpose":"plan"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/events", body: Some(r#"{"event":"started","data":{}}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}/journal", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/agent-runs/{run_id}/journal-state", body: Some(r#"{"first_missing_seq":1}"#) },
        RouteSpec { method: "PUT", path: "/repos/{id}/agent-runs/{run_id}/journal/{seq}", body: Some(r#"{"kind":"note","body":{}}"#) },
        RouteSpec { method: "GET", path: "/audit-events", body: None },
        RouteSpec { method: "GET", path: "/agent-tools", body: None },
        RouteSpec { method: "GET", path: "/users", body: None },
        RouteSpec { method: "GET", path: "/pat-identities", body: None },
        RouteSpec { method: "GET", path: "/me", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/webhooks", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/webhooks", body: Some(r#"{"url":"http://x","secret":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/webhooks/{webhook_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/webhooks/{webhook_id}", body: Some(r#"{"url":"http://x"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/webhooks/{webhook_id}/rotate-secret", body: Some(r#"{"secret":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/webhooks/{webhook_id}/deliveries", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/merge-requests",
            body: Some(r#"{"source_repo_id":"00000000-0000-0000-0000-000000000000","source_branch":"x","target_branch":"y","title":"x"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/merge-requests/{mr_id}", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/close", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/reopen", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/mark-ready", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/merge", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/reviews", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/reviews", body: Some(r#"{"state":"approved"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/codeowners", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/requested-reviewers", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/requested-reviewers", body: Some(r#"{"subject":"alice"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/merge-requests/{mr_id}/requested-reviewers/{subject}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/diff", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/diff-file", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/commits", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/comments", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/comments", body: Some(r#"{"body":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/check-runs", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/commits/{sha}/code-index", body: Some("x") },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/commits/{sha}/check-runs",
            body: Some(r#"{"context":"ci/build","status":"completed","conclusion":"success"}"#),
        },
        RouteSpec {
            method: "PATCH",
            path: "/repos/{id}/commits/{sha}/check-runs",
            body: Some(r#"{"context":"ci/build","status":"completed","conclusion":"success"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/comments", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/commits/{sha}/comments", body: Some(r#"{"body":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/comments/{comment_id}/replies", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/comments/{comment_id}/review-task/transition", body: Some(r#"{"state":"addressed"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/comments/{comment_id}/review-task/history", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/task-references", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/task-references", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/rationale", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/task-reference-patterns", body: None },
        RouteSpec {
            method: "POST",
            path: "/orgs/{id}/task-reference-patterns",
            body: Some(r#"{"tracker_name":"jira","pattern":"[A-Z]+-[0-9]+"}"#),
        },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/task-reference-patterns/{pattern_id}", body: None },
        // P3-4/P3-5: added here (and to openapi.yaml) only now, UI-1a --
        // both routes shipped with their own dedicated inline 401 test
        // but were never added to this shared sweep/completeness list,
        // a real gap this task found and closed rather than repeating.
        RouteSpec { method: "GET", path: "/cluster/nodes", body: None },
        // Task 2.2: added to this sweep (and to openapi.yaml) with the
        // route itself, rather than leaving the gap `/cluster/nodes` above
        // had to be retrofitted for.
        RouteSpec { method: "GET", path: "/cluster/backfills", body: None },
        // stats-dashboard task 2.1 (REQ-SDB-001/002).
        RouteSpec { method: "GET", path: "/stats", body: None },
        RouteSpec { method: "GET", path: "/stats/compare", body: None },
        RouteSpec { method: "GET", path: "/stats/entities", body: None },
        RouteSpec { method: "GET", path: "/search/commits", body: None },
        RouteSpec { method: "GET", path: "/search/code", body: None },
        // agent-work-continuity tasks 2.5/2.6 (REQ-AWC-005/006).
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations",
            body: Some(r#"{"operation_id":"x","dedup_key":"x","scope":"x","permission":"x","params_digest":"x"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/external-operations/{operation_id}", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations/{operation_id}/submitted",
            body: Some(r#"{"external_job_id":"x","provenance":"x"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations/{operation_id}/wait",
            body: Some(r#"{"run_id":"00000000-0000-0000-0000-000000000000","checkpoint_id":"00000000-0000-0000-0000-000000000000"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations/{operation_id}/reconcile-result",
            body: Some(r#"{"result":"not_found"}"#),
        },
        RouteSpec { method: "POST", path: "/repos/{id}/external-operations/{operation_id}/cancel", body: Some("{}") },
        // Deliberately not repo-scoped -- see `external_operations.rs`'s own doc for why.
        RouteSpec { method: "GET", path: "/external-operations/due", body: None },
    ];

    /// Substitutes a real uuid for every `{id}`/`{binding_id}` placeholder
    /// in a `RouteSpec::path`, so the sweep hits a syntactically real URI.
    fn instantiate_route(path: &str, id: Uuid) -> String {
        let known = path.replace("{id}", &id.to_string())
            .replace("{binding_id}", &id.to_string())
            .replace("{rule_id}", &id.to_string())
            .replace("{change_id}", &id.to_string())
            .replace("{webhook_id}", &id.to_string())
            .replace("{mr_id}", &id.to_string())
            .replace("{pattern_id}", &id.to_string())
            .replace("{delivery_id}", &id.to_string())
            .replace("{mirror_id}", &id.to_string())
            .replace("{repo_id}", &id.to_string())
            .replace("{release_id}", &id.to_string())
            .replace("{asset_id}", &id.to_string())
            .replace("{task_id}", &id.to_string())
            .replace("{blocking_task_id}", &id.to_string())
            .replace("{run_id}", &id.to_string())
            .replace("{workspace_id}", &id.to_string())
            .replace("{comment_id}", &id.to_string())
            .replace("{intent_id}", &id.to_string())
            // `external_operations`'s own id is caller-chosen text, not a
            // Uuid path segment -- same reasoning as `{sha}`/`{name}`
            // below, a placeholder value is fine since this sweep never
            // reaches the handler body.
            .replace("{operation_id}", &id.simple().to_string())
            // Not a real Oid shape (a Uuid has dashes, a sha doesn't) --
            // fine for this sweep, which only ever checks the 401 an
            // unauthenticated request gets, well before any handler
            // would parse this as a real commit sha.
            .replace("{sha}", &id.simple().to_string())
            // NF-16: a branch name, not a Uuid shape at all -- same
            // reasoning as `{sha}` above, a placeholder value is fine
            // since this sweep never reaches the handler body.
            .replace("{name}", "main")
            // A sequence number, not an id.
            .replace("{seq}", "1");
        // Any other path parameter (a route added after this list was written) gets an id too: a
        // placeholder left as it is makes the router answer 400 before it ever reaches the
        // authentication this sweep checks, which is how `{change_id}` and `{execution_id}` made the
        // sweep red.
        regex::Regex::new(r"\{[a-z_]+\}").unwrap().replace_all(&known, id.to_string().as_str()).into_owned()
    }

    #[tokio::test]
    async fn healthz_returns_200_ok() {
        let repo_root = tempfile::tempdir().unwrap();
        let app = build_app(test_state_ephemeral_db(repo_root.path()).await);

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

    #[tokio::test]
    async fn build_info_route_requires_auth_and_reports_the_compiled_sha() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_ephemeral_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let auth = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let (status, _) = get_json_as(&app, None, "/build-info").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, body) = get_json_as(&app, Some(&auth), "/build-info").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["git_sha"], option_env!("APP_BUILD_GIT_SHA").unwrap_or("unknown"));
    }

    // ------------------------------------------------------------------
    // P1-5 — authorization, end to end.
    //
    // These are the tests behind the DoD line "unauthorized clone/push now
    // **rejected** (closes Phase-0's 'any valid token can push' posture)".
    // The permission-*matrix* proof lives in `crates/auth/tests/authz_matrix.rs`
    // against the authorizer directly; what these add is that the decision
    // is actually reached and honoured by the real routes, driven by the
    // real `git` CLI over a real socket with real credentials.
    // ------------------------------------------------------------------

    /// Every route P1-5 gates must reject an unauthenticated caller. Swept
    /// from `GATED_ROUTES` (see its doc for what this test can and cannot
    /// actually guarantee) rather than one test per route.
    #[tokio::test]
    async fn every_gated_route_rejects_an_unauthenticated_request() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let app = build_app(state);
        let some_id = Uuid::new_v4();

        for route in GATED_ROUTES {
            let uri = instantiate_route(route.path, some_id);
            let body = route.body.map(Body::from).unwrap_or_else(Body::empty);
            let mut request = Request::builder().method(route.method).uri(&uri);
            if route.body.is_some() {
                request = request.header("content-type", "application/json");
            }
            let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{} {uri} must require authentication",
                route.method
            );
        }
    }
