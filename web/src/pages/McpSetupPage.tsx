import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { config } from "@/config";
import { CopyButton } from "@/components/CopyButton";
import { Card } from "@/components/ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { getWorkingAgreement, listRepos, workingAgreementProvenanceLabel, type RepoSummary, type WorkingAgreementInfo } from "@/api";

// Backlog item 14 (tasks/improve_25-08.md): the platform's MCP endpoint
// was documented only in demo scripts and openspec (docs/ru/AGENT_DEMO_SCENARIOS.md,
// demo/run-external-agent.sh) -- real, but never surfaced to a human
// operator sitting in the actual app. This page turns "how do I point
// my coding agent at this platform" into a page that exists, rather
// than tribal knowledge.
//
// The MCP URL is derived from `config.apiBaseUrl`, the same runtime
// config every other page's own API calls already resolve through
// (`config.ts`'s own doc: `/config.json` can override it per real
// deployment) -- never hardcoded, so this page tells the truth on any
// installation, not just this dev stand. `apiBaseUrl` can be a relative
// same-origin proxy path (the HTTPS dev stand's own `/api`) or an
// absolute URL (a real deployment's own API host); an external client
// (a CLI running on the operator's own machine, not the browser) needs
// an absolute URL either way, so a relative base is resolved against
// `window.location.origin` here.
function resolveMcpUrl(): string {
  const base = config.apiBaseUrl;
  const absoluteBase = base.startsWith("/") ? `${window.location.origin}${base}` : base;
  return `${absoluteBase}/mcp`;
}

function CodeBlock({ code }: { code: string }) {
  return (
    <div className="relative">
      <pre className="overflow-x-auto rounded-md bg-muted p-3 pr-9 font-mono text-xs whitespace-pre-wrap">{code}</pre>
      <CopyButton text={code} className="absolute top-1.5 right-1.5" />
    </div>
  );
}

function Section({ title, body, code }: { title: string; body: string; code: string }) {
  return (
    <Card className="mb-6 p-4">
      <h2 className="mb-2 text-sm font-medium">{title}</h2>
      <p className="mb-3 text-sm text-muted-foreground">{body}</p>
      <CodeBlock code={code} />
    </Card>
  );
}

// add-working-agreement-tool 1.6 / REQ-AGENT-SDD-032: the person deciding
// which repositories to grant an agent access to, and on what terms, sees
// each repository's own working agreement right here -- from the same
// `GET /repos/{id}/working-agreement` route the `get_working_agreement`
// MCP tool answers with, so this is never a second copy that could drift.
function WorkingAgreementSection() {
  const { t } = useTranslation();
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [selectedRepoId, setSelectedRepoId] = useState<string | null>(null);
  const [agreement, setAgreement] = useState<WorkingAgreementInfo | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void listRepos()
      .then((r) => setRepos(r.slice().sort((a, b) => a.path.localeCompare(b.path))))
      .catch((e: unknown) => setError(String(e)));
  }, []);

  useEffect(() => {
    if (!selectedRepoId) return;
    setLoading(true);
    setError(null);
    setAgreement(null);
    void getWorkingAgreement(selectedRepoId)
      .then(setAgreement)
      .catch((e: unknown) => setError(String(e)))
      .finally(() => setLoading(false));
  }, [selectedRepoId]);

  const selectedPath = useMemo(() => repos?.find((r) => r.id === selectedRepoId)?.path ?? null, [repos, selectedRepoId]);

  return (
    <Card className="mb-6 p-4">
      <h2 className="mb-2 text-sm font-medium">
        {t("mcp_setup_page.agreement_title", { defaultValue: "Agent working agreement" })}
      </h2>
      <p className="mb-3 text-sm text-muted-foreground">
        {t("mcp_setup_page.agreement_body", {
          defaultValue:
            "Each repository declares its own rules of engagement for agents in its openspec/config.yaml. This is exactly what get_working_agreement returns to a connected agent -- check it for the repositories you are about to grant access to.",
        })}
      </p>

      <div className="mb-3 max-w-sm">
        <Select value={selectedRepoId ?? undefined} onValueChange={setSelectedRepoId}>
          <SelectTrigger>
            <SelectValue placeholder={t("mcp_setup_page.agreement_pick_repo", { defaultValue: "Choose a repository" })} />
          </SelectTrigger>
          <SelectContent>
            {(repos ?? []).map((r) => (
              <SelectItem key={r.id} value={r.id}>
                {r.path}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      {loading && <p className="text-sm text-muted-foreground">{t("common.loading", { defaultValue: "Loading..." })}</p>}
      {error && <p className="text-sm text-destructive">{error}</p>}

      {agreement && !agreement.has_agreement && (
        <p className="rounded-md border border-dashed p-3 text-sm text-muted-foreground">
          {t("mcp_setup_page.agreement_none", {
            repo: selectedPath ?? "",
            defaultValue: "{{repo}} declares no working agreement (no openspec/config.yaml with context or rules). An agent gets an explicit \"nothing declared\" answer, not a default.",
          })}
        </p>
      )}

      {agreement && agreement.has_agreement && (
        <div className="flex flex-col gap-4">
          {agreement.context && (
            <div>
              <h3 className="mb-1 text-xs font-medium tracking-wide text-muted-foreground uppercase">
                {t("mcp_setup_page.agreement_context", { defaultValue: "Project context" })}
                {agreement.context_source && (
                  <span className="ml-2 lowercase font-normal">({workingAgreementProvenanceLabel(agreement.context_source)})</span>
                )}
              </h3>
              <pre className="overflow-x-auto rounded-md bg-muted p-3 font-mono text-xs whitespace-pre-wrap">{agreement.context}</pre>
            </div>
          )}
          {agreement.available_artifact_types.length > 0 && (
            <div>
              <h3 className="mb-1 text-xs font-medium tracking-wide text-muted-foreground uppercase">
                {t("mcp_setup_page.agreement_rules", { defaultValue: "Rules by artifact type" })}
              </h3>
              <ul className="flex flex-col gap-1">
                {agreement.available_artifact_types.map((entry) => (
                  <li key={entry.artifact_type} className="flex items-baseline gap-2 text-xs">
                    <span className="rounded-md bg-muted px-2 py-1 font-mono">{entry.artifact_type}</span>
                    <span className="text-muted-foreground">{workingAgreementProvenanceLabel(entry.source)}</span>
                  </li>
                ))}
              </ul>
              <p className="mt-1 text-xs text-muted-foreground">
                {t("mcp_setup_page.agreement_rules_hint", {
                  defaultValue: "An agent asks get_working_agreement with an artifact_type to get the full text of one rule.",
                })}
              </p>
            </div>
          )}
        </div>
      )}
    </Card>
  );
}

export function McpSetupPage() {
  const { t } = useTranslation();
  const mcpUrl = resolveMcpUrl();
  const placeholderToken = "<YOUR_TOKEN>";

  const claudeCodeSnippet = `claude mcp add --transport http enterprise-git-platform ${mcpUrl} \\\n  --header "Authorization: Bearer ${placeholderToken}"`;
  const claudeDesktopSnippet = JSON.stringify(
    { mcpServers: { "enterprise-git-platform": { type: "http", url: mcpUrl, headers: { Authorization: `Bearer ${placeholderToken}` } } } },
    null,
    2,
  );
  const cursorSnippet = JSON.stringify(
    { mcpServers: { "enterprise-git-platform": { url: mcpUrl, headers: { Authorization: `Bearer ${placeholderToken}` } } } },
    null,
    2,
  );
  const curlSnippet =
    `curl -X POST ${mcpUrl} \\\n` +
    `  -H "Authorization: Bearer ${placeholderToken}" \\\n` +
    `  -H "Content-Type: application/json" \\\n` +
    `  -H "Accept: application/json, text/event-stream" \\\n` +
    `  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"my-client","version":"1"}}}'`;

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <h1 className="mb-1 font-heading text-lg font-medium">{t("mcp_setup_page.title", { defaultValue: "MCP setup" })}</h1>
      <p className="mb-6 text-sm text-muted-foreground">
        {t("mcp_setup_page.intro", {
          defaultValue:
            "Connect a coding agent -- Claude Code, Claude Desktop, Cursor, or any other MCP client -- to this platform over the real Model Context Protocol, the same interface an autonomous Agent Run uses.",
        })}
      </p>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">{t("mcp_setup_page.step1_title", { defaultValue: "1. Create a token" })}</h2>
        <p className="text-sm text-muted-foreground">
          {t("mcp_setup_page.step1_body_start", {
            defaultValue: "Every MCP client authenticates with its own scoped token -- which repositories it can see, which tools it may call, and for how long. Create one on the",
          })}{" "}
          <Link to="/agent-grants" className="underline underline-offset-2">
            {t("app_header.agent_grants")}
          </Link>{" "}
          {t("mcp_setup_page.step1_body_end", { defaultValue: "page and copy it once -- it is never shown again." })}
        </p>
      </Card>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">{t("mcp_setup_page.step2_title", { defaultValue: "2. The endpoint" })}</h2>
        <p className="mb-3 text-sm text-muted-foreground">
          {t("mcp_setup_page.step2_body", { defaultValue: "One Streamable HTTP endpoint, the same one every client below talks to:" })}
        </p>
        <CodeBlock code={mcpUrl} />
      </Card>

      <WorkingAgreementSection />

      <Section
        title="Claude Code (CLI)"
        body={t("mcp_setup_page.claude_code_body", { defaultValue: "Run once, from any directory -- Claude Code remembers it from then on:" })}
        code={claudeCodeSnippet}
      />
      <Section
        title="Claude Desktop"
        body={t("mcp_setup_page.claude_desktop_body", { defaultValue: "Add this server to claude_desktop_config.json, then restart Claude Desktop:" })}
        code={claudeDesktopSnippet}
      />
      <Section
        title="Cursor"
        body={t("mcp_setup_page.cursor_body", { defaultValue: "Add this server to .cursor/mcp.json (project-local) or ~/.cursor/mcp.json (every project):" })}
        code={cursorSnippet}
      />

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">{t("mcp_setup_page.other_title", { defaultValue: "Any other client" })}</h2>
        <p className="mb-3 text-sm text-muted-foreground">
          {t("mcp_setup_page.other_body", {
            defaultValue:
              "The endpoint speaks plain JSON-RPC 2.0 over MCP's Streamable HTTP transport. A client that only supports local stdio servers needs a small local process bridging its stdin/stdout to this URL with the same bearer token. A raw request, to confirm the endpoint itself answers:",
          })}
        </p>
        <CodeBlock code={curlSnippet} />
      </Card>
    </div>
  );
}
