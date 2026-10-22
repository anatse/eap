import { useEffect, useState } from "react";
import { AlertCircle, Radio, RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { createMcpConnection, getOrg, listCatalogSecrets, listMcpConnections, probeMcpConnection, type CatalogSecretRef, type McpConnection, type OrgSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";

export function OrgMcpConnectionsPage() {
  const { t } = useTranslation();
  const { orgId = "" } = useParams<{ orgId: string }>();
  const [org, setOrg] = useState<OrgSummary | null>(null);
  const [connections, setConnections] = useState<McpConnection[]>([]);
  const [secrets, setSecrets] = useState<CatalogSecretRef[]>([]);
  const [slug, setSlug] = useState("");
  const [endpoint, setEndpoint] = useState("");
  const [toolPolicy, setToolPolicy] = useState("");
  const [secretName, setSecretName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  async function load() {
    const [items, refs] = await Promise.all([listMcpConnections(orgId), listCatalogSecrets(orgId)]);
    setConnections(items);
    setSecrets(refs);
  }

  useEffect(() => {
    getOrg(orgId).then(setOrg).catch(() => undefined);
    load().catch((e: unknown) => setError(String(e)));
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);

  async function register() {
    setError(null);
    setBusy("create");
    try {
      const allowed = toolPolicy.split(",").map((entry) => {
        const [name, effect] = entry.trim().split(":");
        if (!name || (effect !== "read" && effect !== "write")) throw new Error(t("org_mcp.policy_format"));
        return { name, effect } as const;
      });
      const ref = secrets.find((item) => item.name === secretName);
      await createMcpConnection(orgId, {
        slug: slug.trim(), endpoint: endpoint.trim(), allowed_tools: allowed,
        ...(ref ? { secret_ref: { store: "platform" as const, name: ref.name, version: ref.version } } : {}),
      });
      setSlug(""); setEndpoint(""); setToolPolicy("");
      await load();
    } catch (e) { setError(String(e)); }
    finally { setBusy(null); }
  }

  async function probe(connection: McpConnection) {
    setBusy(connection.id); setError(null);
    try {
      const updated = await probeMcpConnection(connection.id);
      setConnections((current) => current.map((item) => item.id === updated.id ? updated : item));
    } catch (e) {
      setError(String(e));
      await load().catch(() => undefined);
    } finally { setBusy(null); }
  }

  return (
    <div className="mx-auto max-w-4xl px-4 py-8">
      <div className="mb-5 flex items-center gap-3">
        <div className="flex size-10 items-center justify-center rounded-lg bg-primary text-primary-foreground"><Radio className="size-5" /></div>
        <div>
          <h1 className="font-heading text-lg font-medium">{t("org_mcp.title")}</h1>
          <p className="text-xs text-muted-foreground">{org?.name ?? orgId}: {t("org_mcp.subtitle")}</p>
        </div>
        <Link className="ml-auto text-sm underline" to={`/orgs/${orgId}/models`}>{t("org_mcp.models_link")}</Link>
      </div>
      {error && <Alert variant="destructive" className="mb-4"><AlertCircle /><AlertTitle>{t("common.something_went_wrong")}</AlertTitle><AlertDescription>{error}</AlertDescription></Alert>}
      <Card className="mb-5">
        <CardHeader><CardTitle>{t("org_mcp.register_title")}</CardTitle></CardHeader>
        <CardContent className="grid gap-3">
          <Input value={slug} onChange={(e) => setSlug(e.target.value)} placeholder={t("org_mcp.slug_placeholder")} aria-label={t("org_mcp.slug_label")} />
          <Input value={endpoint} onChange={(e) => setEndpoint(e.target.value)} placeholder="https://mcp.example.org/mcp" aria-label={t("org_mcp.endpoint_label")} />
          <Input value={toolPolicy} onChange={(e) => setToolPolicy(e.target.value)} placeholder="search:read, create_issue:write" aria-label={t("org_mcp.policy_label")} />
          <label className="grid gap-1 text-sm">{t("org_mcp.secret_label")}
            <select className="h-9 rounded-md border bg-background px-3" value={secretName} onChange={(e) => setSecretName(e.target.value)}>
              <option value="">{t("org_mcp.no_secret")}</option>
              {secrets.map((secret) => <option key={secret.name} value={secret.name}>{secret.name} · v{secret.version}</option>)}
            </select>
          </label>
          <p className="text-xs text-muted-foreground">{t("org_mcp.policy_hint")}</p>
          <Button onClick={() => void register()} disabled={busy !== null || !slug.trim() || !endpoint.trim() || !toolPolicy.trim()}>{t("org_mcp.register")}</Button>
        </CardContent>
      </Card>
      <div className="grid gap-3">
        {connections.map((connection) => (
          <Card key={connection.id}>
            <CardHeader className="flex flex-row items-center justify-between space-y-0">
              <CardTitle>{connection.body.display_name} <span className="font-mono text-xs text-muted-foreground">{connection.slug} · v{connection.version}</span></CardTitle>
              <Button variant="outline" size="sm" disabled={busy !== null} onClick={() => void probe(connection)}><RefreshCw className="mr-1 size-3" />{t("org_mcp.probe")}</Button>
            </CardHeader>
            <CardContent className="grid gap-3 text-sm">
              <code className="break-all">{connection.body.endpoint}</code>
              <p>{t("org_mcp.health")}: {connection.body.health?.status ?? t("org_mcp.not_checked")}{connection.body.health?.diagnostic ? ` — ${connection.body.health.diagnostic}` : ""}</p>
              <div><strong>{t("org_mcp.allowed")}</strong><ul className="list-disc pl-5">{connection.body.allowed_tools.map((tool) => <li key={tool.name}><code>{tool.name}</code>: {tool.effect}</li>)}</ul></div>
              <details><summary>{t("org_mcp.discovered", { count: connection.body.discovered_tools.length })}</summary><pre className="mt-2 max-h-64 overflow-auto rounded bg-muted p-3 text-xs">{JSON.stringify(connection.body.discovered_tools, null, 2)}</pre></details>
            </CardContent>
          </Card>
        ))}
        {connections.length === 0 && <p className="text-sm text-muted-foreground">{t("org_mcp.empty")}</p>}
      </div>
    </div>
  );
}
