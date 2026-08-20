--liquibase formatted sql

-- NF-20 (`tasks/new_features_plan.md` §3.1): capability-scoped agent
-- grants -- a repo set, a set of path globs, and a tool allowlist, on
-- top of the TTL (`expires_at`) that already existed. All three are
-- nullable: `NULL` means "no restriction on this axis," so every
-- existing row (every human PAT, every unscoped `create_agent` call)
-- keeps behaving exactly as before -- the same "invisible to code that
-- doesn't ask for it" convention `0024-agent-principal-kind.sql`'s own
-- `kind` column already established. A non-null empty array, by
-- contrast, is a real, usable "matches nothing" scope -- an operator who
-- genuinely wants a token that can do nothing yet can ask for one; this
-- migration doesn't collapse that case into NULL.
--
-- `scope_repo_ids` is the one axis `auth::authz::CasbinAuthorizer::enforce`
-- itself reads (an attenuation of the subject's own casbin standing,
-- never a widening -- see that function's own new doc). `scope_path_globs`
-- and `scope_tool_allowlist` are deliberately invisible to `enforce`
-- (it only ever sees `Resource`/`Action`, per its own trait doc) and are
-- checked one layer up, in `crates/agentgw::AgentGateway::authorize_tool`.

--changeset ai-author:0038-pat-agent-scope
ALTER TABLE personal_access_token ADD COLUMN scope_repo_ids UUID[] NULL;
ALTER TABLE personal_access_token ADD COLUMN scope_path_globs TEXT[] NULL;
ALTER TABLE personal_access_token ADD COLUMN scope_tool_allowlist TEXT[] NULL;

--rollback ALTER TABLE personal_access_token DROP COLUMN scope_repo_ids;
--rollback ALTER TABLE personal_access_token DROP COLUMN scope_path_globs;
--rollback ALTER TABLE personal_access_token DROP COLUMN scope_tool_allowlist;
