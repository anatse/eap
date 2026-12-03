//! Who may call which tool: authentication, the tool allowlist and the rate limit.

use crate::*;

impl AgentGateway {
    /// NF-20: checks a token's own `tool_allowlist` scope in isolation —
    /// the one piece every real tool call needs, including the two
    /// (`list_repositories`, `search_commits`) that filter access
    /// per-repo internally rather than through the single `repo_id`
    /// [`Self::authorize_tool`] below needs. `None` (no allowlist on this
    /// token) means every tool is reachable, same as every pre-NF-20
    /// token — an attenuation, never a widening.
    pub(crate) fn check_tool_allowed(&self, claims: &Claims, tool: &str) -> Result<(), McpError> {
        if let Some(allowlist) = &claims.agent_scope.tool_allowlist
            && !allowlist.iter().any(|t| t == tool)
        {
            return Err(McpError::invalid_request("this token's tool allowlist does not include this tool", None));
        }
        Ok(())
    }
    /// NF-20: the one real authorization chokepoint every repo-scoped
    /// tool call goes through — replaces the separately-copied
    /// `authorize_read`/`authorize_write` this crate had before, so a
    /// future tool can't quietly skip a check the way a copy-pasted call
    /// site could. Checked once per tool call, same as those two were —
    /// never cached across calls, since a revoked grant must stop
    /// working on the very next call, not eventually. Three real,
    /// independent gates, all of which must pass:
    ///
    /// 1. The subject's own real casbin standing on `(repo_id, action)`,
    ///    attenuated by the token's `repo_ids` scope if it has one —
    ///    `Authorizer::enforce` itself reads that half (see its own doc
    ///    for why: the repo/action decision genuinely belongs there, not
    ///    duplicated here).
    /// 2. `tool`'s own name against the token's `tool_allowlist`, via
    ///    [`Self::check_tool_allowed`] — invisible to `enforce`, which
    ///    only ever sees a `Resource`/`Action`, never a tool name.
    /// 3. `path`, if this call carries one, against the token's
    ///    `path_globs`, also invisible to `enforce`. A tool call with no
    ///    path (most of them) is unaffected by a path-glob scope — that
    ///    axis only ever narrows the path-bearing tools
    ///    (`get_file_content`, `get_repo_tree`, `propose_file_change`).
    ///    A real, named limit, not an oversight: an operator who wants a
    ///    path-scoped grant to also block pathless tools should pair it
    ///    with a `tool_allowlist`.
    pub(crate) async fn authorize_tool(&self, claims: &Claims, repo_id: RepoId, action: Action, tool: &str, path: Option<&str>) -> Result<(), McpError> {
        self.authorizer
            .enforce(claims, Resource::Repository(repo_id), action)
            .await
            .map_err(|_| McpError::invalid_request(format!("not authorized to {} this repository", action.as_str()), None))?;

        self.check_tool_allowed(claims, tool)?;

        if let (Some(globs), Some(p)) = (&claims.agent_scope.path_globs, path)
            && !globs.iter().any(|g| path_glob_matches(p, g))
        {
            return Err(McpError::invalid_request("this token's path scope does not include this path", None));
        }
        Ok(())
    }
    /// `agent-call-observability` REQ-AOBS-001: [`Self::authorize_tool`],
    /// plus a durable `agent_provenance` row for the call either way --
    /// success or refusal. Before this, `record_provenance` only ever ran
    /// from the handful of write-tool call sites that built their own
    /// `ProvenanceMeta` and called it directly (`propose_file_change`,
    /// `open_merge_request`, `submit_review`, `post_comment`,
    /// `record_decision`) -- every other repo-scoped tool, read or write,
    /// left no trace at all, so a human looking at `AgentActivityPage`
    /// only ever saw that small write-only slice of what an agent actually
    /// did in a session. No specification-trace metadata is attached here
    /// (`repository_change_id`/`agent_task_id`/`commit_sha`/
    /// `merge_request_id` stay `None`) -- those fields are meaningful only
    /// for the artifact-producing writes that already set them themselves.
    /// `outcome` stays within `agent_provenance`'s own `CHECK` (`0029`):
    /// `None` on success (the same convention every existing write-tool
    /// call site already uses), `Some("error: ...")` on refusal, matching
    /// the constraint's `outcome LIKE 'error: %'` branch.
    ///
    /// The per-call particulars are grouped into [`ToolCall`] rather than
    /// five separate parameters -- `clippy::too_many_arguments` flags
    /// anything past seven, and `self`/`parts`/`claims`/`kind` are already
    /// four fixed ones every call site needs regardless of which tool.
    pub(crate) async fn authorize_and_record(&self, parts: &http::request::Parts, claims: &Claims, kind: auth::pat::TokenKind, call: ToolCall<'_>) -> Result<(), McpError> {
        let ToolCall { repo_id, action, tool, path, resource_ref } = call;
        // `agent-call-observability` REQ-AOBS-002's own "a run's timeline
        // shows both classes of action" scenario needs `agent_run_id` set
        // on these rows -- found live, verifying task 1.3: a run-scoped
        // child grant already carries its own bound run in
        // `claims.agent_scope.agent_run_id` (`crates/auth/src/pat.rs`'s
        // own `AgentScope`), the same field `validate_agent_run`/
        // `validate_bound_run` already read elsewhere in this file. No
        // read-tool's own params need a new `agent_run_id` field for
        // this -- it was already available at every call site, just
        // unused here until now.
        let meta = ProvenanceMeta { session_id: Self::session_id_header(parts), agent_run_id: claims.agent_scope.agent_run_id, ..Default::default() };
        match self.authorize_tool(claims, repo_id, action, tool, path).await {
            Ok(()) => {
                self.record_provenance(repo_id, &claims.subject, kind, tool, resource_ref, None, &meta).await;
                Ok(())
            }
            Err(e) => {
                self.record_provenance(repo_id, &claims.subject, kind, tool, resource_ref, Some(&format!("error: {}", e.message)), &meta).await;
                Err(e)
            }
        }
    }
    /// Phase 9/9c-1: System-scoped reads use the System as their resource,
    /// just like the REST change routes. A change may name repositories the
    /// caller cannot independently write, so checking one implementation
    /// repository here would be both too broad and the wrong boundary.
    ///
    /// **User-reported (2026-09-10), diagnosed against a real deployment**:
    /// a caller with real, working `Read` on a System's own `SPEC`-role
    /// repository (`get_file_content` on `openspec/changes/<slug>/tasks.md`
    /// already succeeds for them) still got "not authorized to read this
    /// System" from every read-only spec tool -- System-org standing and
    /// SPEC-repository standing are two genuinely independent grants
    /// (`ensure_system_for_repository`'s own doc: a System's own org node
    /// may be a disconnected root with only its creator on it), and nothing
    /// carried one to the other. For a **read**, the repository grant is
    /// not a weaker signal than a dedicated System-org one: everything a
    /// read-only spec tool projects is already visible to that caller one
    /// `get_file_content` call away, just unparsed -- so a caller who fails
    /// the direct System-org check falls back to `Read` on the System's own
    /// bound `SPEC` repository before being refused. **Read only.** A
    /// `Write` action (`adopt_spec_change`, `create_workspace`,
    /// `open_change_set`) durably changes System-level state and gets no
    /// such fallback -- repository standing alone must never be enough to
    /// mint queue rows or start execution against a System that caller has
    /// no direct grant on.
    pub(crate) async fn authorize_system_tool(&self, claims: &Claims, system_id: Uuid, action: Action, tool: &str) -> Result<(), McpError> {
        let org = self
            .organizations
            .get_organization(OrgId::new(system_id))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to resolve System: {e}"), None))?;
        if org.kind != metadata::OrgKind::System {
            return Err(McpError::invalid_request("system_id must identify an ORGANIZATION with kind SYSTEM", None));
        }
        if self.authorizer.enforce(claims, Resource::Organization(OrgId::new(system_id)), action).await.is_ok() {
            return self.check_tool_allowed(claims, tool);
        }
        if action == Action::Read
            && let Ok(members) = self.system_repositories.list_for_system(OrgId::new(system_id)).await
        {
            let spec_repo = members.iter().find(|m| m.role == SystemRepositoryRole::Spec);
            if let Some(spec_repo) = spec_repo
                && self.authorizer.enforce(claims, Resource::Repository(spec_repo.repo_id), Action::Read).await.is_ok()
            {
                return self.check_tool_allowed(claims, tool);
            }
        }
        Err(McpError::invalid_request(
            format!(
                "not authorized to {action} System {slug:?} ({system_id}) -- grant {action} on this org via a role binding, or (for a read) on its SPEC repository; ensure_system_for_repository's own bootstrap grant covers only whoever created the System",
                action = action.as_str(),
                slug = org.slug.as_str(),
            ),
            None,
        ))
    }
    /// `agent-task-orchestration` task 1.3 (REQ-AEP-004), MCP side of
    /// `apps/server::agent_tasks::authorize_cross_repo_task_write` --
    /// independent code, same crate-boundary reason as every other
    /// duplicated helper in this file. A dependency edge is
    /// cross-repository by design, so the blocking task's own repository
    /// gets its own `Action::Read` check (the same action every other
    /// task-queue MCP tool authorizes with -- `claim_task`/`complete_task`
    /// above never require `Write` either; the queue's real safety is the
    /// atomic CAS and the claimant check, not RBAC). Any failure (the
    /// task doesn't exist, or the caller lacks standing on its repo)
    /// collapses to the same error `owned_task` already gives, so a
    /// caller cannot tell "forbidden" from "doesn't exist".
    pub(crate) async fn authorize_cross_repo_task(&self, claims: &Claims, task_id: Uuid) -> Result<RepoId, McpError> {
        let task = self.agent_tasks.get(task_id).await.map_err(|_| McpError::invalid_request(format!("agent task {task_id}"), None))?;
        self.authorizer
            .enforce(claims, Resource::Repository(task.repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request(format!("agent task {task_id}"), None))?;
        Ok(task.repo_id)
    }
    /// Drops any task from `tasks` whose own repository the caller
    /// cannot `Read` -- mirrors REST's own `filter_readable`. A task
    /// already in the authorized `repo_id` is kept without a second
    /// round trip.
    pub(crate) async fn filter_readable_tasks(&self, claims: &Claims, repo_id: RepoId, tasks: Vec<AgentTask>) -> Vec<DependencyTaskOutput> {
        let mut out = Vec::with_capacity(tasks.len());
        for t in tasks {
            let readable = t.repo_id == repo_id || self.authorizer.enforce(claims, Resource::Repository(t.repo_id), Action::Read).await.is_ok();
            if readable {
                out.push(DependencyTaskOutput { id: t.id, repo_id: t.repo_id.as_uuid(), title: t.title.clone(), status: t.status.as_str().to_string() });
            }
        }
        out
    }
    /// Resolves the caller's identity from the HTTP request's own
    /// `Authorization: Bearer <PAT>` header — the same PAT mechanism
    /// every other HTTPS-facing caller in this platform already uses,
    /// not a second, MCP-specific credential kind. Returns an MCP-shaped
    /// `invalid_request` error (not a bare HTTP 401 — this endpoint
    /// speaks JSON-RPC, so its auth failures are JSON-RPC errors, the
    /// same way every other tool failure is) on a missing header,
    /// malformed scheme, or a token `auth::pat::verify_with_kind` itself
    /// rejects (unknown, revoked, expired, or wrong secret — deliberately
    /// not distinguished here either, mirroring `auth::pat::verify`'s own
    /// "don't hand an attacker a free oracle" reasoning).
    pub(crate) async fn authenticate(&self, parts: &http::request::Parts) -> Result<Claims, McpError> {
        self.authenticate_with_kind(parts).await.map(|(claims, _kind)| claims)
    }
    /// Same as [`authenticate`](Self::authenticate), but also returns the
    /// token's real `TokenKind` — the two write-capable tools (7E, this
    /// slice) need it to record who/what made a change, not just who to
    /// authorize; every read-only tool keeps using the plain
    /// `authenticate` and stays unaware this even exists.
    pub(crate) async fn authenticate_with_kind(&self, parts: &http::request::Parts) -> Result<(Claims, auth::pat::TokenKind), McpError> {
        // NF-21: the kill-switch, first -- before parsing the header, let
        // alone touching Postgres. A disabled gateway refuses everyone,
        // not only already-authenticated callers.
        if !self.is_mcp_gateway_enabled() {
            return Err(McpError::invalid_request("the agent gateway is currently disabled", None));
        }

        let header = parts
            .headers
            .get(http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| McpError::invalid_request("missing Authorization header", None))?;
        let token = header
            .strip_prefix("Bearer ")
            .ok_or_else(|| McpError::invalid_request("Authorization header must be a Bearer token", None))?;
        let verified = auth::pat::verify_with_kind(&self.db_pool, token)
            .await
            .map_err(|_| McpError::invalid_request("invalid or expired token", None))?;

        // NF-21: per-subject rate limit, checked (and consumed) only
        // once identity is real -- rate-limiting an unauthenticated
        // caller by IP/token isn't this task's DoD ("per-subject").
        if let Err(retry_after_seconds) = self.check_rate_limit(&verified.subject) {
            return Err(McpError::invalid_request(
                format!("rate limit exceeded for this subject; retry after approximately {retry_after_seconds} seconds"),
                Some(serde_json::json!({
                    "scope": "subject",
                    "retry_after_seconds": retry_after_seconds,
                })),
            ));
        }

        let kind = verified.kind;
        Ok((Claims::from_verified_pat(verified), kind))
    }
    /// NF-21: `true` if `subject` has a token left in its bucket (and
    /// consumes it), `false` if not. A plain `std::sync::Mutex`, not
    /// `tokio::sync::Mutex` — the critical section is a few arithmetic
    /// ops on an in-memory map, never an `.await` point, so there's
    /// nothing async about it (same reasoning `validation_in_flight`'s
    /// own mutex already uses).
    pub(crate) fn check_rate_limit(&self, subject: &str) -> Result<(), u64> {
        let mut limits = self.rate_limits.lock().expect("rate_limits mutex poisoned");
        let config = self.rate_limit_config;
        limits.entry(subject.to_string()).or_insert_with(|| TokenBucket::with_config(config)).try_consume()
    }
    /// NF-4: the `Mcp-Session-Id` header rmcp's own streamable-HTTP
    /// transport assigns on `initialize` and expects back on every
    /// subsequent call (already relied on by this crate's own real
    /// end-to-end tests, e.g. `apps/server`'s
    /// `mcp_validate_proposed_change_tool_...` reading it off the
    /// `initialize` response) -- read here server-side, never
    /// caller-asserted, unlike `model_id`/`prompt_hash` below.
    pub(crate) fn session_id_header(parts: &http::request::Parts) -> Option<String> {
        parts.headers.get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_string)
    }
}
