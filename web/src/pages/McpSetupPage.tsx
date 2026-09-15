import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { Download } from "lucide-react";
import { config } from "@/config";
import { CopyButton } from "@/components/CopyButton";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { getWorkingAgreement, listRepos, workingAgreementProvenanceLabel, type RepoSummary, type WorkingAgreementInfo } from "@/api";

// Backlog item 14 (tasks/improve_25-08.md): the platform's MCP endpoint
// was documented only in demo scripts and openspec (docs/ru/AGENT_DEMO_SCENARIOS.md,
// demo/run-external-agent.sh) -- real, but never surfaced to a human
// operator sitting in the actual app. This page turns "how do I point
// my coding agent at this platform" into a page that exists, rather
// than tribal knowledge.
//
// The public MCP address is the same-origin gateway. The backend's :8080
// listener is an implementation detail; using it directly bypasses the
// gateway and breaks when the deployment exposes only the web entrypoint.
function resolveMcpUrl(): string {
  const base = config.apiBaseUrl.startsWith("/") ? config.apiBaseUrl : "/api";
  return `${window.location.origin}${base}/mcp`;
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

const MCP_BRIDGE_SCRIPT = `#!/usr/bin/env python3
"""Generic stdio-to-Streamable-HTTP MCP bridge for external harnesses."""

from __future__ import annotations

import json
import os
import ssl
import sys
import urllib.error
import urllib.request


MCP_URL = os.environ.get("EGP_MCP_URL", "")
BEARER_TOKEN = os.environ.get("EGP_MCP_BEARER_TOKEN", "")
INSECURE_TLS = os.environ.get("EGP_MCP_INSECURE_TLS", "false").lower() == "true"
SESSION_ID: str | None = None
INITIALIZE_MESSAGE: dict | None = None


def write_message(message: dict) -> None:
    sys.stdout.write(json.dumps(message, separators=(",", ":")) + "\\n")
    sys.stdout.flush()


def error_response(message: dict, code: int, text: str) -> dict:
    return {"jsonrpc": "2.0", "id": message.get("id"), "error": {"code": code, "message": text}}


def remote_call_once(message: dict) -> dict:
    global SESSION_ID
    headers = {
        "Host": "127.0.0.1",
        "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream",
        "Authorization": f"Bearer {BEARER_TOKEN}",
    }
    if SESSION_ID:
        headers["mcp-session-id"] = SESSION_ID
    request = urllib.request.Request(
        MCP_URL,
        data=json.dumps(message, separators=(",", ":")).encode(),
        headers=headers,
        method="POST",
    )
    tls_context = ssl._create_unverified_context() if INSECURE_TLS else None
    try:
        with urllib.request.urlopen(request, context=tls_context, timeout=120) as response:
            SESSION_ID = response.headers.get("mcp-session-id") or SESSION_ID
            raw = response.read().decode("utf-8")
    except urllib.error.HTTPError:
        raise
    except (urllib.error.URLError, TimeoutError) as exc:
        raise RuntimeError(f"remote MCP request failed: {exc}") from exc
    data_events = [line[6:] for line in raw.splitlines() if line.startswith("data: ") and line[6:]]
    payload = data_events[-1] if data_events else raw.strip()
    if not payload:
        if "id" not in message:
            return {}
        raise RuntimeError("remote MCP returned an empty response")
    result = json.loads(payload)
    if not isinstance(result, dict):
        raise RuntimeError("remote MCP returned a non-object JSON response")
    return result


def remote_call(message: dict) -> dict:
    global INITIALIZE_MESSAGE, SESSION_ID
    if not MCP_URL or not BEARER_TOKEN:
        raise RuntimeError("EGP_MCP_URL and EGP_MCP_BEARER_TOKEN are required")
    if message.get("method") == "initialize":
        INITIALIZE_MESSAGE = message.copy()
    try:
        return remote_call_once(message)
    except urllib.error.HTTPError as exc:
        can_recover = (
            exc.code == 404
            and SESSION_ID is not None
            and INITIALIZE_MESSAGE is not None
            and message.get("method") != "initialize"
        )
        if not can_recover:
            raise RuntimeError(f"remote MCP request failed: {exc}") from exc
        SESSION_ID = None
        remote_call_once(INITIALIZE_MESSAGE)
        remote_call_once({"jsonrpc": "2.0", "method": "notifications/initialized"})
        try:
            return remote_call_once(message)
        except urllib.error.HTTPError as retry_exc:
            raise RuntimeError(f"remote MCP request failed after session recovery: {retry_exc}") from retry_exc


def main() -> int:
    for line in sys.stdin:
        if not line.strip():
            continue
        message = {}
        try:
            message = json.loads(line)
            if not isinstance(message, dict):
                raise ValueError("MCP message must be an object")
            if "id" not in message:
                try:
                    remote_call(message)
                except Exception as exc:
                    print(f"MCP bridge notification failed: {exc}", file=sys.stderr)
                continue
            write_message(remote_call(message))
        except Exception as exc:
            write_message(error_response(message, -32603, str(exc)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
`;

function BridgeScriptSection() {
  const { t } = useTranslation();

  function downloadScript() {
    const blob = new Blob([MCP_BRIDGE_SCRIPT], { type: "text/x-python" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = "mcp_stdio_bridge.py";
    anchor.click();
    URL.revokeObjectURL(url);
  }

  return (
    <Card className="mb-6 p-4">
      <details>
        <summary className="cursor-pointer text-sm font-medium">{t("mcp_setup_page.bridge_script_title")}</summary>
        <p className="mt-2 mb-3 text-sm text-muted-foreground">{t("mcp_setup_page.bridge_script_body")}</p>
        <div className="mb-2 flex gap-2">
          <Button type="button" variant="outline" size="sm" onClick={downloadScript}>
            <Download />
            {t("mcp_setup_page.bridge_script_download")}
          </Button>
          <div className="relative">
            <CopyButton text={MCP_BRIDGE_SCRIPT} className="static h-7 w-auto px-2.5" />
            <span className="pointer-events-none absolute inset-0 flex items-center justify-center text-xs">{t("mcp_setup_page.bridge_script_copy")}</span>
          </div>
        </div>
        <CodeBlock code={MCP_BRIDGE_SCRIPT} />
      </details>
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

function FaqSection() {
  const { t } = useTranslation();
  const questions = [
    ["faq_404_q", "faq_404_a"],
    ["faq_endpoint_q", "faq_endpoint_a"],
    ["faq_tls_q", "faq_tls_a"],
    ["faq_token_q", "faq_token_a"],
    ["faq_restart_q", "faq_restart_a"],
    ["faq_tools_q", "faq_tools_a"],
  ] as const;

  return (
    <Card className="p-4">
      <h2 className="mb-1 text-sm font-medium">{t("mcp_setup_page.faq_title")}</h2>
      <p className="mb-4 text-sm text-muted-foreground">{t("mcp_setup_page.faq_intro")}</p>
      <div className="flex flex-col divide-y">
        {questions.map(([question, answer]) => (
          <details key={question} className="py-3 first:pt-0 last:pb-0">
            <summary className="cursor-pointer text-sm font-medium">{t(`mcp_setup_page.${question}`)}</summary>
            <p className="mt-2 text-sm text-muted-foreground">{t(`mcp_setup_page.${answer}`)}</p>
          </details>
        ))}
      </div>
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
  const codexConfigSnippet = [
    "[mcp_servers.enterprise_git_platform]",
    'command = "python3"',
    'args = ["/path/to/mcp_stdio_bridge.py"]',
    "",
    "[mcp_servers.enterprise_git_platform.env]",
    `EGP_MCP_URL = "${mcpUrl}"`,
    `EGP_MCP_BEARER_TOKEN = "${placeholderToken}"`,
    'EGP_MCP_INSECURE_TLS = "true"',
  ].join("\n");

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <h1 className="mb-1 font-heading text-lg font-medium">{t("mcp_setup_page.title", { defaultValue: "MCP setup" })}</h1>
      <p className="mb-6 text-sm text-muted-foreground">
        {t("mcp_setup_page.intro", {
          defaultValue:
            "Connect a coding agent -- Claude Code, Claude Desktop, Cursor, or any other MCP client -- to this platform over the real Model Context Protocol, the same interface an autonomous Agent Run uses.",
        })}
      </p>

      <Tabs defaultValue="setup">
        <TabsList className="mb-6">
          <TabsTrigger value="setup">{t("mcp_setup_page.setup_tab")}</TabsTrigger>
          <TabsTrigger value="faq">{t("mcp_setup_page.faq_tab")}</TabsTrigger>
        </TabsList>
        <TabsContent value="setup">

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
          {t("mcp_setup_page.step2_body", { defaultValue: "Use the public Streamable HTTP gateway below. Do not replace it with the backend's internal :8080 address:" })}
        </p>
        <CodeBlock code={mcpUrl} />
        <p className="mt-3 text-xs text-muted-foreground">{t("mcp_setup_page.gateway_note")}</p>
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

      <Section
        title="Codex CLI"
        body={t("mcp_setup_page.codex_body", { defaultValue: "Codex uses the local bridge because the development certificate is self-signed. Point the bridge at the public gateway; it recovers the MCP session after a backend restart:" })}
        code={codexConfigSnippet}
      />

      <Section
        title="Codex config.toml"
        body={t("mcp_setup_page.codex_config_body", { defaultValue: "Equivalent explicit configuration for ~/.codex/config.toml. Keep the token in the environment instead of writing it to this file:" })}
        code={codexConfigSnippet}
      />

      <BridgeScriptSection />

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

        </TabsContent>
        <TabsContent value="faq">
          <FaqSection />
        </TabsContent>
      </Tabs>
    </div>
  );
}
