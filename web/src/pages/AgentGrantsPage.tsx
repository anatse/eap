import { useEffect, useMemo, useState } from "react";
import { AlertCircle, Bot, Check, Copy, Plus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createPat, listAgentTools, listPats, listRepos, revokePat, type AgentToolInfo, type PatInfo, type RepoSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

/// UI-16: capability-scoped agent grants (`NF-20`) -- mint/list/revoke,
/// with a repo/tool/TTL picker, over the real `POST`/`GET`/`DELETE /pats`
/// API (scope fields NF-20, surfaced back through `GET /pats` for real
/// "audit surfacing", not just visible once at mint time).
///
/// **Own top-level page, not a panel on `OrgDetailPage`** -- a grant's
/// own repo set can span organizations, so it structurally can't live in
/// an org-scoped panel, and a revoke action needs to be findable under
/// time pressure the same way `/ssh-keys` already is for a leaked SSH
/// key (this page's own named precedent).
///
/// **The *global* kill-switch has no UI here, deliberately** --
/// `NF-21`'s own row is explicit that `AppState::mcp_gateway_enabled` is
/// real and live-flippable but was never given a REST route ("no UI").
/// The kill-switch this page actually gives an operator is per-grant
/// revocation (`DELETE /pats/{id}`) -- the one every real incident
/// response reaches for first, and the only one with a real backend
/// route to call.
export function AgentGrantsPage() {
  const { t, i18n } = useTranslation();
  const [grants, setGrants] = useState<PatInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);

  async function load() {
    try {
      const all = await listPats();
      setGrants(all.filter((p) => p.kind === "agent"));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
  }, []);

  async function remove(id: string) {
    setPendingDelete(id);
    setError(null);
    try {
      await revokePat(id);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDelete(null);
    }
  }

  const active = grants?.filter((g) => !g.revoked_at) ?? [];
  const revoked = grants?.filter((g) => g.revoked_at) ?? [];

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-1 flex items-center justify-between">
        <h1 className="font-heading text-lg font-medium">{t("agent_grants_page.title")}</h1>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("agent_grants_page.new_agent_grant")}
        </Button>
      </div>
      <p className="mb-4 text-sm text-muted-foreground">{t("agent_grants_page.description")}</p>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {grants === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {grants && (
        <>
          <Card className="p-0">
            <ul className="divide-y">
              {active.map((grant) => (
                <li key={grant.id} className="flex items-center gap-3 px-4 py-3">
                  <Bot className="size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium">{grant.name}</p>
                    <div className="mt-1 flex flex-wrap items-center gap-1.5">
                      <ScopeBadge label={grant.repo_ids ? t("agent_grants_page.repos_scoped", { count: grant.repo_ids.length }) : t("agent_grants_page.all_repos")} />
                      <ScopeBadge label={grant.tool_allowlist ? t("agent_grants_page.tools_scoped", { count: grant.tool_allowlist.length }) : t("agent_grants_page.all_tools")} />
                      <ScopeBadge label={grant.path_globs ? t("agent_grants_page.path_globs_scoped", { count: grant.path_globs.length }) : t("agent_grants_page.all_paths")} />
                      <span className="text-xs text-muted-foreground">
                        {grant.expires_at ? t("agent_grants_page.expires", { date: new Date(grant.expires_at).toLocaleString(i18n.language) }) : t("agent_grants_page.no_expiry")}
                      </span>
                    </div>
                  </div>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="shrink-0 text-destructive hover:text-destructive"
                    disabled={pendingDelete === grant.id}
                    onClick={() => void remove(grant.id)}
                  >
                    <Trash2 className="size-3.5" />
                  </Button>
                </li>
              ))}
              {active.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("agent_grants_page.no_grants_yet")}</li>}
            </ul>
          </Card>

          {revoked.length > 0 && (
            <div className="mt-6">
              <h2 className="mb-2 text-sm font-medium text-muted-foreground">{t("agent_grants_page.revoked")}</h2>
              <Card className="p-0">
                <ul className="divide-y">
                  {revoked.map((grant) => (
                    <li key={grant.id} className="flex items-center gap-3 px-4 py-3 opacity-60">
                      <Bot className="size-4 shrink-0 text-muted-foreground" />
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-sm font-medium line-through">{grant.name}</p>
                      </div>
                      <span className="shrink-0 text-xs text-muted-foreground">{t("agent_grants_page.revoked_on", { date: new Date(grant.revoked_at!).toLocaleDateString(i18n.language) })}</span>
                    </li>
                  ))}
                </ul>
              </Card>
            </div>
          )}
        </>
      )}

      <CreateAgentGrantDialog open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
    </div>
  );
}

function ScopeBadge({ label }: { label: string }) {
  return (
    <Badge variant="secondary" className="text-xs font-normal">
      {label}
    </Badge>
  );
}

function ttlOptions(t: (key: string) => string): { value: string; label: string; ms: number | null }[] {
  return [
    { value: "1h", label: t("agent_grants_page.create_dialog.ttl_1h"), ms: 60 * 60 * 1000 },
    { value: "1d", label: t("agent_grants_page.create_dialog.ttl_1d"), ms: 24 * 60 * 60 * 1000 },
    { value: "7d", label: t("agent_grants_page.create_dialog.ttl_7d"), ms: 7 * 24 * 60 * 60 * 1000 },
    { value: "30d", label: t("agent_grants_page.create_dialog.ttl_30d"), ms: 30 * 24 * 60 * 60 * 1000 },
    { value: "none", label: t("agent_grants_page.create_dialog.ttl_none"), ms: null },
  ];
}

function CreateAgentGrantDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const TTL_OPTIONS = useMemo(() => ttlOptions(t), [t]);
  const [name, setName] = useState("");
  const [ttl, setTtl] = useState("7d");
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [tools, setTools] = useState<AgentToolInfo[] | null>(null);
  const [selectedRepoIds, setSelectedRepoIds] = useState<Set<string>>(new Set());
  const [selectedTools, setSelectedTools] = useState<Set<string>>(new Set());
  const [repoFilter, setRepoFilter] = useState("");
  const [pathGlobsText, setPathGlobsText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [issuedToken, setIssuedToken] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!open) return;
    void listRepos().then(setRepos).catch((e: unknown) => setError(String(e)));
    void listAgentTools().then(setTools).catch((e: unknown) => setError(String(e)));
  }, [open]);

  function reset() {
    setName("");
    setTtl("7d");
    setSelectedRepoIds(new Set());
    setSelectedTools(new Set());
    setRepoFilter("");
    setPathGlobsText("");
    setError(null);
    setIssuedToken(null);
    setCopied(false);
  }

  function toggleRepo(id: string) {
    setSelectedRepoIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleTool(name: string) {
    setSelectedTools((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  }

  const filteredRepos = useMemo(() => {
    if (!repos) return [];
    const q = repoFilter.trim().toLowerCase();
    return q ? repos.filter((r) => r.path.toLowerCase().includes(q)) : repos;
  }, [repos, repoFilter]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const ttlOption = TTL_OPTIONS.find((o) => o.value === ttl);
      const expiresAt = ttlOption?.ms ? new Date(Date.now() + ttlOption.ms).toISOString() : undefined;
      const pathGlobs = pathGlobsText
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line.length > 0);
      const issued = await createPat(
        name,
        "agent",
        expiresAt,
        selectedRepoIds.size > 0 ? [...selectedRepoIds] : undefined,
        pathGlobs.length > 0 ? pathGlobs : undefined,
        selectedTools.size > 0 ? [...selectedTools] : undefined,
      );
      setIssuedToken(issued.token);
      await onCreated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  function close() {
    onOpenChange(false);
    reset();
  }

  async function copyToken() {
    if (!issuedToken) return;
    await navigator.clipboard.writeText(issuedToken);
    setCopied(true);
  }

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? onOpenChange(true) : close())}>
      <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
        {issuedToken ? (
          <>
            <DialogHeader>
              <DialogTitle>{t("agent_grants_page.create_dialog.created_title")}</DialogTitle>
            </DialogHeader>
            <div className="flex flex-col gap-3">
              <Alert>
                <AlertTitle>{t("agent_grants_page.create_dialog.copy_now_title")}</AlertTitle>
                <AlertDescription>{t("agent_grants_page.create_dialog.copy_now_desc")}</AlertDescription>
              </Alert>
              <div className="flex items-start gap-2 rounded-md border bg-muted/40 px-3 py-2">
                <code className="min-w-0 flex-1 select-all break-all font-mono text-xs">{issuedToken}</code>
                <Button variant="ghost" size="sm" onClick={() => void copyToken()}>
                  {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                </Button>
              </div>
            </div>
            <DialogFooter>
              <Button onClick={close}>{t("agent_grants_page.create_dialog.done")}</Button>
            </DialogFooter>
          </>
        ) : (
          <>
            <DialogHeader>
              <DialogTitle>{t("agent_grants_page.create_dialog.title")}</DialogTitle>
            </DialogHeader>
            <div className="flex flex-col gap-4">
              <Input placeholder={t("agent_grants_page.create_dialog.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />

              <div>
                <p className="mb-1.5 text-sm font-medium">{t("agent_grants_page.create_dialog.expires_label")}</p>
                <Select value={ttl} onValueChange={setTtl}>
                  <SelectTrigger className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {TTL_OPTIONS.map((o) => (
                      <SelectItem key={o.value} value={o.value}>
                        {o.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              <div>
                <p className="mb-1.5 text-sm font-medium">
                  {t("agent_grants_page.create_dialog.repositories_label")}{" "}
                  {selectedRepoIds.size === 0 && <span className="font-normal text-muted-foreground">{t("agent_grants_page.create_dialog.none_selected_unrestricted")}</span>}
                </p>
                <Input placeholder={t("agent_grants_page.create_dialog.filter_repos_placeholder")} value={repoFilter} onChange={(e) => setRepoFilter(e.target.value)} className="mb-2" />
                <div className="max-h-40 overflow-y-auto rounded-md border">
                  {repos === null && <p className="px-3 py-2 text-sm text-muted-foreground">{t("agent_grants_page.create_dialog.loading")}</p>}
                  {repos && filteredRepos.length === 0 && <p className="px-3 py-2 text-sm text-muted-foreground">{t("agent_grants_page.create_dialog.no_matching_repos")}</p>}
                  {filteredRepos.map((repo) => (
                    <label key={repo.id} className="flex items-center gap-2 border-b px-3 py-1.5 text-sm last:border-b-0 hover:bg-muted/40">
                      <Checkbox checked={selectedRepoIds.has(repo.id)} onCheckedChange={() => toggleRepo(repo.id)} />
                      <span className="truncate font-mono text-xs">{repo.path}</span>
                    </label>
                  ))}
                </div>
              </div>

              <div>
                <p className="mb-1.5 text-sm font-medium">
                  {t("agent_grants_page.create_dialog.tool_allowlist_label")}{" "}
                  {selectedTools.size === 0 && <span className="font-normal text-muted-foreground">{t("agent_grants_page.create_dialog.none_selected_unrestricted")}</span>}
                </p>
                <div className="max-h-40 overflow-y-auto rounded-md border">
                  {tools === null && <p className="px-3 py-2 text-sm text-muted-foreground">{t("agent_grants_page.create_dialog.loading")}</p>}
                  {tools?.map((tool) => (
                    <label key={tool.name} className="flex items-center gap-2 border-b px-3 py-1.5 text-sm last:border-b-0 hover:bg-muted/40">
                      <Checkbox checked={selectedTools.has(tool.name)} onCheckedChange={() => toggleTool(tool.name)} />
                      <span className="truncate font-mono text-xs">{tool.name}</span>
                    </label>
                  ))}
                </div>
              </div>

              <div>
                <p className="mb-1.5 text-sm font-medium">
                  {t("agent_grants_page.create_dialog.path_globs_label")} <span className="font-normal text-muted-foreground">{t("agent_grants_page.create_dialog.path_globs_hint")}</span>
                </p>
                <Textarea placeholder={"src/*\ndocs/README.md"} value={pathGlobsText} onChange={(e) => setPathGlobsText(e.target.value)} className="min-h-20 font-mono text-xs" />
              </div>

              {error && (
                <Alert variant="destructive">
                  <AlertDescription>{error}</AlertDescription>
                </Alert>
              )}
            </div>
            <DialogFooter>
              <Button onClick={() => void submit()} disabled={submitting || !name.trim()}>
                {submitting ? t("agent_grants_page.create_dialog.creating") : t("agent_grants_page.create_dialog.create_grant")}
              </Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
