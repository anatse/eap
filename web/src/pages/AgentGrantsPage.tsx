import { useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, Bot, Check, Copy, Plus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createPat, getAgentRunGrantRetention, listAgentTools, listPats, listRepos, revokePat, setAgentRunGrantRetention, type AgentToolInfo, type PatPage, type RepoSummary } from "@/api";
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
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

/// UI-16: capability-scoped agent grants (`NF-20`) -- mint/list/revoke,
/// with a repo/tool/TTL picker, over the real `POST`/`GET`/`DELETE /pats`
/// API (scope fields NF-20, surfaced back through `GET /pats` for real
/// "audit surfacing", not just visible once at mint time).
///
/// **One top-level credentials page with source tabs** -- human credentials
/// and Agent Run grants are separate server-side query sources, while their
/// creation/revocation flows stay easy to find from one place. A grant's
/// repo set can span organizations, so this cannot live in an org panel.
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
  const [source, setSource] = useState<"human" | "agent_run">("human");
  const [result, setResult] = useState<PatPage | null>(null);
  const [loading, setLoading] = useState(false);
  const [searchInput, setSearchInput] = useState("");
  const [search, setSearch] = useState("");
  const [cursor, setCursor] = useState<string | undefined>();
  const [cursorHistory, setCursorHistory] = useState<Array<string | undefined>>([]);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  const [retentionDays, setRetentionDays] = useState<number | null>(null);
  const [retentionInput, setRetentionInput] = useState("");
  const [retentionBusy, setRetentionBusy] = useState(false);
  const [retentionMessage, setRetentionMessage] = useState<string | null>(null);
  const listRequestId = useRef(0);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setSearch(searchInput.trim());
      setCursor(undefined);
      setCursorHistory([]);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  async function load() {
    const requestId = ++listRequestId.current;
    setLoading(true);
    setError(null);
    try {
      const page = await listPats({ source, search: search || undefined, limit: 25, cursor });
      if (requestId === listRequestId.current) setResult(page);
    } catch (e) {
      if (requestId === listRequestId.current) {
        setError(String(e));
        setResult(null);
      }
    } finally {
      if (requestId === listRequestId.current) setLoading(false);
    }
  }

  useEffect(() => {
    void load();
    // A tab change intentionally makes a source-filtered request; the other
    // credential source is never fetched speculatively.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [source, search, cursor]);

  useEffect(() => {
    if (source !== "agent_run") return;
    setRetentionMessage(null);
    getAgentRunGrantRetention()
      .then(({ retention_days }) => {
        setRetentionDays(retention_days);
        setRetentionInput(String(retention_days));
      })
      .catch((e: unknown) => setError(String(e)));
  }, [source]);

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

  async function saveRetention() {
    const days = Number(retentionInput);
    if (!Number.isInteger(days) || days < 2 || days > 36500) return;
    setRetentionBusy(true);
    setRetentionMessage(null);
    setError(null);
    try {
      const saved = await setAgentRunGrantRetention(days);
      setRetentionDays(saved.retention_days);
      setRetentionInput(String(saved.retention_days));
      setRetentionMessage(t("agent_grants_page.retention_saved"));
    } catch (e) {
      setError(String(e));
    } finally {
      setRetentionBusy(false);
    }
  }

  const entries = result?.items ?? [];
  const active = entries.filter((g) => !g.revoked_at);
  const revoked = entries.filter((g) => g.revoked_at);
  const canSaveRetention = Number.isInteger(Number(retentionInput)) && Number(retentionInput) >= 2 && Number(retentionInput) <= 36500;

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-1 flex items-center justify-between">
        <h1 className="font-heading text-lg font-medium">{t("agent_grants_page.credentials_title")}</h1>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t(source === "agent_run" ? "agent_grants_page.new_agent_grant" : "agent_grants_page.new_credential")}
        </Button>
      </div>
      <p className="mb-4 text-sm text-muted-foreground">{t("agent_grants_page.credentials_description")}</p>

      <Tabs value={source} onValueChange={(value) => {
        setSource(value as "human" | "agent_run");
        setCursor(undefined);
        setCursorHistory([]);
        setResult(null);
        setError(null);
      }}>
        <TabsList className="mb-4 w-full">
          <TabsTrigger value="human">{t("agent_grants_page.human_tab")}</TabsTrigger>
          <TabsTrigger value="agent_run">{t("agent_grants_page.agent_run_tab")}</TabsTrigger>
        </TabsList>
        <TabsContent value={source}>
          <div className="mb-3">
            <Input aria-label={t("agent_grants_page.search_label")} placeholder={t("agent_grants_page.search_placeholder")} value={searchInput} onChange={(e) => setSearchInput(e.target.value)} />
          </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loading && !result && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {result && (
        <>
          {source === "agent_run" && (
            <Card className="mb-4 p-4">
              <div className="flex flex-wrap items-end gap-3">
                <div className="min-w-48 flex-1">
                  <label htmlFor="agent-grant-retention" className="mb-1 block text-sm font-medium">{t("agent_grants_page.retention_label")}</label>
                  <Input id="agent-grant-retention" type="number" min={2} max={36500} value={retentionInput} onChange={(e) => setRetentionInput(e.target.value)} />
                  <p className="mt-1 text-xs text-muted-foreground">{t("agent_grants_page.retention_description", { days: retentionDays ?? "…" })}</p>
                </div>
                <Button variant="outline" onClick={() => void saveRetention()} disabled={retentionBusy || !canSaveRetention || Number(retentionInput) === retentionDays}>
                  {retentionBusy ? t("agent_grants_page.retention_saving") : t("agent_grants_page.retention_save")}
                </Button>
              </div>
              {retentionMessage && <p role="status" className="mt-2 text-sm text-green-700">{retentionMessage}</p>}
            </Card>
          )}
          <Card className="p-0">
            <ul className="divide-y">
              {active.map((grant) => (
                <li key={grant.id} className="flex items-center gap-3 px-4 py-3">
                  <Bot className="size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium">{grant.name}</p>
                    <div className="mt-1 flex flex-wrap items-center gap-1.5">
                      {source === "agent_run" && <>
                        <ScopeBadge label={grant.repo_ids ? t("agent_grants_page.repos_scoped", { count: grant.repo_ids.length }) : t("agent_grants_page.all_repos")} />
                        <ScopeBadge label={grant.tool_allowlist ? t("agent_grants_page.tools_scoped", { count: grant.tool_allowlist.length }) : t("agent_grants_page.all_tools")} />
                        <ScopeBadge label={grant.path_globs ? t("agent_grants_page.path_globs_scoped", { count: grant.path_globs.length }) : t("agent_grants_page.all_paths")} />
                      </>}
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
              {active.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t(source === "agent_run" ? "agent_grants_page.no_grants_yet" : "agent_grants_page.no_credentials_yet")}</li>}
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
          <div className="mt-4 flex items-center justify-between">
            <Button variant="outline" size="sm" disabled={cursorHistory.length === 0 || loading} onClick={() => {
              const history = [...cursorHistory];
              const previous = history.pop();
              setCursorHistory(history);
              setCursor(previous);
            }}>{t("agent_grants_page.previous_page")}</Button>
            <span className="text-xs text-muted-foreground">{t("agent_grants_page.page_size", { count: entries.length })}</span>
            <Button variant="outline" size="sm" disabled={!result.next_cursor || loading} onClick={() => {
              if (!result.next_cursor) return;
              setCursorHistory((history) => [...history, cursor]);
              setCursor(result.next_cursor);
            }}>{t("agent_grants_page.next_page")}</Button>
          </div>
        </>
      )}
        </TabsContent>
      </Tabs>

      {source === "agent_run" ? <CreateAgentGrantDialog open={createOpen} onOpenChange={setCreateOpen} onCreated={load} /> : <CreateHumanCredentialDialog open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />}
    </div>
  );
}

function CreateHumanCredentialDialog({ open, onOpenChange, onCreated }: { open: boolean; onOpenChange: (open: boolean) => void; onCreated: () => Promise<void> }) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [ttl, setTtl] = useState("30d");
  const [token, setToken] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  function close() {
    onOpenChange(false);
    setName(""); setTtl("30d"); setToken(null); setError(null); setCopied(false);
  }

  async function submit() {
    setBusy(true); setError(null);
    try {
      const expiresAt = ttl === "none" ? undefined : new Date(Date.now() + (ttl === "7d" ? 7 : 30) * 86400000).toISOString();
      const issued = await createPat(name.trim(), "human", expiresAt);
      setToken(issued.token);
      await onCreated();
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }

  return <Dialog open={open} onOpenChange={(next) => next ? onOpenChange(true) : close()}><DialogContent>
    <DialogHeader><DialogTitle>{token ? t("agent_grants_page.create_dialog.created_title") : t("agent_grants_page.human_create_title")}</DialogTitle></DialogHeader>
    {token ? <div className="space-y-3"><Alert><AlertTitle>{t("agent_grants_page.create_dialog.copy_now_title")}</AlertTitle><AlertDescription>{t("agent_grants_page.create_dialog.copy_now_desc")}</AlertDescription></Alert><div className="flex gap-2 rounded-md border bg-muted/40 px-3 py-2"><code className="min-w-0 flex-1 break-all text-xs">{token}</code><Button variant="ghost" size="sm" onClick={() => void navigator.clipboard.writeText(token).then(() => setCopied(true))}>{copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}</Button></div><DialogFooter><Button onClick={close}>{t("agent_grants_page.create_dialog.done")}</Button></DialogFooter></div> : <div className="space-y-4"><Input placeholder={t("agent_grants_page.create_dialog.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} /><div><label className="mb-1 block text-sm font-medium" htmlFor="human-credential-ttl">{t("agent_grants_page.create_dialog.expires_label")}</label><Select value={ttl} onValueChange={setTtl}><SelectTrigger id="human-credential-ttl" className="w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="7d">{t("agent_grants_page.create_dialog.ttl_7d")}</SelectItem><SelectItem value="30d">{t("agent_grants_page.create_dialog.ttl_30d")}</SelectItem><SelectItem value="none">{t("agent_grants_page.create_dialog.ttl_none")}</SelectItem></SelectContent></Select></div>{error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}<DialogFooter><Button onClick={() => void submit()} disabled={busy || !name.trim()}>{busy ? t("agent_grants_page.create_dialog.creating") : t("agent_grants_page.create_credential")}</Button></DialogFooter></div>}
  </DialogContent></Dialog>;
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
