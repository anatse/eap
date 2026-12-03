import { useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, GitFork, History, KeyRound, Pencil, Plus, RefreshCw, Unlink, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { createMirror, createMirrorCredential, deleteMirror, getRepo, listMirrorCredentials, listMirrors, listMirrorSyncs, manualMirrorSync, revokeMirrorCredential, updateMirrorCredential, type MirrorCredentialInfo, type MirrorInfo, type MirrorSyncAttempt } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// UI-6: admin (per-repo) view over `GET/POST /repos/{id}/mirrors` --
/// `mirrors.rs`'s own doc: configuring/viewing a pull-mirror both
/// require `admin` on this specific repo, not a platform-wide role, the
/// same reason `list_mirrors_for_repo` is scoped to one repo rather than
/// the scheduler's own unscoped global list.
export function RepoMirrorsPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

  const [mirrors, setMirrors] = useState<MirrorInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [credentialsOpen, setCredentialsOpen] = useState(false);
  const [detaching, setDetaching] = useState<string | null>(null);
  const [orgId, setOrgId] = useState<string | null>(null);
  const [historyFor, setHistoryFor] = useState<string | null>(null);
  const [syncs, setSyncs] = useState<MirrorSyncAttempt[]>([]);
  const [syncing, setSyncing] = useState<string | null>(null);

  async function load() {
    try {
      setMirrors(await listMirrors(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    void getRepo(repoId).then((repo) => setOrgId(repo.org_id ?? null)).catch((e) => setError(String(e)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function showHistory(mirrorId: string) {
    setError(null);
    setHistoryFor(mirrorId);
    try { setSyncs(await listMirrorSyncs(repoId, mirrorId)); } catch (e) { setError(String(e)); }
  }

  /// REQ-RMR-011: queue one direction; the scheduler performs it. Reloading
  /// the list and the open history shows the queued state, not a local sync.
  async function syncNow(mirrorId: string, direction: "pull" | "push") {
    setError(null);
    setSyncing(`${mirrorId}:${direction}`);
    try {
      await manualMirrorSync(repoId, mirrorId, direction);
      await load();
      if (historyFor === mirrorId) await showHistory(mirrorId);
    } catch (e) {
      setError(String(e));
    } finally {
      setSyncing(null);
    }
  }

  /// NF-33's "detach" — same "no confirm dialog, admin-only access is
  /// the real guard" convention `RepoBranchesPage`'s own delete already
  /// established. Turns a mirror-imported repository into an ordinary,
  /// independently-owned one; also stops a plain pull-mirror's schedule.
  async function detach(mirrorId: string) {
    setError(null);
    setDetaching(mirrorId);
    try {
      await deleteMirror(repoId, mirrorId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setDetaching(null);
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between gap-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>{t("repo_nav.mirrors")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <div className="flex shrink-0 items-center gap-2">
          {orgId && <Button variant="outline" size="sm" onClick={() => setCredentialsOpen(true)}>
            <KeyRound className="size-3.5" />
            {t("repo_mirrors_page.manage_credentials")}
          </Button>}
          <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="size-3.5" />
            {t("repo_mirrors_page.new_mirror")}
          </Button>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {mirrors === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {mirrors && (
        <Card className="p-0">
          <ul className="divide-y">
            {mirrors.map((mirror) => (
              <li key={mirror.id} className="flex flex-col gap-3 px-4 py-3 lg:flex-row lg:items-start">
                <div className="flex min-w-0 flex-1 items-start gap-3">
                  <GitFork className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <p className="break-all font-mono text-sm" title={mirror.remote_url}>{mirror.remote_url}</p>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      {t(`repo_mirrors_page.directions.${mirror.direction}`, { defaultValue: mirror.direction })}
                    </p>
                    <div className="mt-1 flex flex-col gap-1">
                      {(mirror.direction === "pull" || mirror.direction === "both") && (
                        <DirectionSyncStatus label={t("repo_mirrors_page.directions.pull")} status={mirror.last_pull_status} at={mirror.last_pull_synced_at} />
                      )}
                      {(mirror.direction === "push" || mirror.direction === "both") && (
                        <DirectionSyncStatus label={t("repo_mirrors_page.directions.push")} status={mirror.last_push_status} at={mirror.last_push_synced_at} />
                      )}
                    </div>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-1 pl-7 lg:justify-end lg:pl-0">
                {(mirror.direction === "pull" || mirror.direction === "both") && (
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={syncing !== null}
                    onClick={() => void syncNow(mirror.id, "pull")}
                    title={t("repo_mirrors_page.sync_pull_now")}
                  >
                    <RefreshCw className={syncing === `${mirror.id}:pull` ? "size-3.5 animate-spin" : "size-3.5"} />
                    {mirror.direction === "both" ? t("repo_mirrors_page.pull_now") : t("repo_mirrors_page.sync_now")}
                  </Button>
                )}
                {(mirror.direction === "push" || mirror.direction === "both") && (
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={syncing !== null}
                    onClick={() => void syncNow(mirror.id, "push")}
                    title={t("repo_mirrors_page.sync_push_now")}
                  >
                    <RefreshCw className={syncing === `${mirror.id}:push` ? "size-3.5 animate-spin" : "size-3.5"} />
                    {mirror.direction === "both" ? t("repo_mirrors_page.push_now") : t("repo_mirrors_page.sync_now")}
                  </Button>
                )}
                <Button variant="ghost" size="sm" onClick={() => void showHistory(mirror.id)} title={t("repo_mirrors_page.history")}>
                  <History className="size-3.5" /> {t("repo_mirrors_page.history")}
                </Button>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => void detach(mirror.id)}
                  disabled={detaching === mirror.id}
                  title={t("repo_mirrors_page.detach_title")}
                >
                  <Unlink className="size-3.5" />
                  {detaching === mirror.id ? t("repo_mirrors_page.detaching") : t("repo_mirrors_page.detach")}
                </Button>
                </div>
              </li>
            ))}
            {mirrors.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_mirrors_page.no_mirrors")}</li>}
          </ul>
        </Card>
      )}

      {historyFor && <Card className="mt-4 p-4" aria-label={t("repo_mirrors_page.history")}>
        <div className="mb-3 flex items-center justify-between"><h2 className="font-medium">{t("repo_mirrors_page.history")}</h2><Button variant="ghost" size="sm" onClick={() => setHistoryFor(null)}>{t("repo_mirrors_page.close_history")}</Button></div>
        {syncs.length === 0 ? <p className="text-sm text-muted-foreground">{t("repo_mirrors_page.no_history")}</p> : <ul className="space-y-3">{syncs.map((sync) => <li key={sync.id} className="border-b pb-3 text-sm">
          <div className="flex flex-wrap gap-2"><Badge variant="outline">{sync.direction}</Badge><Badge variant="outline">{sync.status}</Badge><span>{new Date(sync.started_at).toLocaleString(i18n.language)}</span>{sync.duration_ms != null && <span>{sync.duration_ms} ms</span>}</div>
          {sync.updated_refs.length > 0 && <p className="mt-1">{t("repo_mirrors_page.updated_refs")}: <code>{sync.updated_refs.join(", ")}</code></p>}
          {sync.rejected_refs.length > 0 && <p className="mt-1 text-amber-700">{t("repo_mirrors_page.rejected_refs")}: <code>{sync.rejected_refs.join("; ")}</code></p>}
          {sync.error && <pre className="mt-1 whitespace-pre-wrap break-words rounded bg-muted p-2 text-xs">{sync.error}</pre>}
        </li>)}</ul>}
      </Card>}

      <CredentialManagementDialog orgId={orgId} open={credentialsOpen} onOpenChange={setCredentialsOpen} />
      <CreateMirrorDialog repoId={repoId} orgId={orgId} open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
    </div>
  );
}

/// One direction's own state: status and the time of *that* direction's
/// last attempt. A `both` mirror renders two of these, so a rejected push
/// stays visible next to a successful pull (REQ-RMR-009).
function DirectionSyncStatus({ label, status, at }: { label: string; status?: string; at?: string }) {
  const { t, i18n } = useTranslation();
  return (
    <div className="flex flex-wrap items-center gap-2 text-xs">
      <span className="text-muted-foreground">{label}</span>
      <SyncStatusBadge status={status} />
      {at && <span className="text-muted-foreground">{t("repo_mirrors_page.last_synced", { date: new Date(at).toLocaleString(i18n.language) })}</span>}
    </div>
  );
}

/// `last_*_status` is a free-form operator string (`"success"`, `"nothing"`
/// or `"error: ..."`), not a closed enum (`MirrorRepository`'s own doc) --
/// matched by prefix rather than exact equality. An error string is real
/// `git` stderr output, unbounded in length (found live: a real failed
/// fetch's own message overflowed the card entirely) -- truncated with
/// an ellipsis and the full text on hover via `title`, rather than left
/// to grow the badge past the row.
function SyncStatusBadge({ status }: { status?: string }) {
  const { t } = useTranslation();
  if (!status) {
    return <Badge variant="outline">{t("repo_mirrors_page.pending")}</Badge>;
  }
  if (status === "nothing") {
    return <Badge variant="outline" className="gap-1 text-muted-foreground">{t("repo_mirrors_page.nothing_to_transfer")}</Badge>;
  }
  if (status.startsWith("error")) {
    return (
      <Badge variant="outline" title={status} className="max-w-60 gap-1 text-ellipsis text-red-700">
        <XCircle className="size-3.5 shrink-0" />
        <span className="truncate">{status}</span>
      </Badge>
    );
  }
  if (status.startsWith("partial")) {
    return <Badge variant="outline" title={status} className="max-w-60 gap-1 text-amber-700">{status}</Badge>;
  }
  return (
    <Badge variant="outline" className="gap-1 text-green-700">
      <CheckCircle2 className="size-3.5" />
      {status}
    </Badge>
  );
}

function CredentialManagementDialog({
  orgId,
  open,
  onOpenChange,
}: {
  orgId: string | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const [credentials, setCredentials] = useState<MirrorCredentialInfo[]>([]);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const [kind, setKind] = useState<"https_token" | "https_username_password" | "ssh_key">("https_token");
  const [token, setToken] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [privateKey, setPrivateKey] = useState("");
  const [knownHostsValue, setKnownHostsValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  async function loadCredentials() {
    if (!orgId) return;
    try {
      setCredentials(await listMirrorCredentials(orgId));
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    if (open) void loadCredentials();
  }, [open, orgId]);

  function clearEditor() {
    setEditingId(null);
    setLabel("");
    setKind("https_token");
    setToken("");
    setUsername("");
    setPassword("");
    setPrivateKey("");
    setKnownHostsValue("");
  }

  function editCredential(credential: MirrorCredentialInfo) {
    setEditingId(credential.id);
    setLabel(credential.label);
    setKind(credential.kind as typeof kind);
    setToken("");
    setUsername("");
    setPassword("");
    setPrivateKey("");
    setKnownHostsValue("");
    setError(null);
  }

  async function saveCredential() {
    if (!orgId || !editingId) return;
    setSaving(true);
    setError(null);
    try {
      const input: Record<string, string> = { kind, label: label.trim() };
      if (kind === "https_token") input.token = token;
      if (kind === "https_username_password") {
        input.username = username;
        input.password = password;
      }
      if (kind === "ssh_key") {
        input.private_key = privateKey;
        input.known_hosts = knownHostsValue;
      }
      await updateMirrorCredential(orgId, editingId, input);
      clearEditor();
      await loadCredentials();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
      setToken("");
      setPassword("");
      setPrivateKey("");
    }
  }

  async function revokeCredential(credential: MirrorCredentialInfo) {
    if (!orgId || !credential.active) return;
    if (!window.confirm(t("repo_mirrors_page.revoke_confirm", { label: credential.label }))) return;
    setError(null);
    try {
      await revokeMirrorCredential(orgId, credential.id);
      await loadCredentials();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next) clearEditor(); onOpenChange(next); }}>
      <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
        <DialogHeader><DialogTitle>{t("repo_mirrors_page.manage_credentials")}</DialogTitle></DialogHeader>
        {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
        {orgId === null ? <p className="text-sm text-muted-foreground">{t("repo_mirrors_page.no_org_credentials")}</p> : (
          <>
            <ul className="divide-y rounded-md border">
              {credentials.map((credential) => (
                <li key={credential.id} className="flex flex-wrap items-center gap-2 px-3 py-3 text-sm">
                  <div className="min-w-0 flex-1">
                    <p className="truncate font-medium">{credential.label}</p>
                    <p className="text-xs text-muted-foreground">
                      {credential.kind} · {credential.active ? t("repo_mirrors_page.credential_active") : t("repo_mirrors_page.credential_revoked")}
                    </p>
                    <p className="text-xs text-muted-foreground">
                      {t("repo_mirrors_page.credential_created", { date: new Date(credential.created_at).toLocaleString(i18n.language) })}
                      {" · "}
                      {t("repo_mirrors_page.credential_updated", { date: new Date(credential.updated_at).toLocaleString(i18n.language) })}
                    </p>
                  </div>
                  <Button variant="outline" size="sm" onClick={() => editCredential(credential)}>
                    <Pencil className="size-3.5" /> {t("repo_mirrors_page.rotate_credential")}
                  </Button>
                  <Button variant="ghost" size="sm" disabled={!credential.active} onClick={() => void revokeCredential(credential)}>
                    {t("repo_mirrors_page.revoke_credential")}
                  </Button>
                </li>
              ))}
              {credentials.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">{t("repo_mirrors_page.no_saved_credentials")}</li>}
            </ul>
            {editingId && (
              <div className="flex flex-col gap-3 rounded-md border p-3" aria-label={t("repo_mirrors_page.rotate_credential")}>
                <p className="text-sm font-medium">{t("repo_mirrors_page.rotate_secret_hint")}</p>
                <Input value={label} onChange={(event) => setLabel(event.target.value)} placeholder={t("repo_mirrors_page.credential_label")} />
                <select className="rounded-md border bg-background p-2" value={kind} onChange={(event) => setKind(event.target.value as typeof kind)}>
                  <option value="https_token">HTTPS token</option>
                  <option value="https_username_password">HTTPS username/password</option>
                  <option value="ssh_key">SSH private key</option>
                </select>
                {kind === "https_username_password" && <Input value={username} onChange={(event) => setUsername(event.target.value)} placeholder={t("repo_mirrors_page.username")} autoComplete="off" />}
                {kind === "ssh_key" ? (
                  <>
                    <textarea className="min-h-24 rounded-md border bg-background p-2 font-mono text-sm" value={privateKey} onChange={(event) => setPrivateKey(event.target.value)} placeholder={t("repo_mirrors_page.private_key")} autoComplete="new-password" />
                    <textarea className="min-h-20 rounded-md border bg-background p-2 font-mono text-sm" value={knownHostsValue} onChange={(event) => setKnownHostsValue(event.target.value)} placeholder={t("repo_mirrors_page.known_hosts")} />
                  </>
                ) : (
                  <Input
                    type="password"
                    autoComplete="new-password"
                    value={kind === "https_token" ? token : password}
                    onChange={(event) => kind === "https_token" ? setToken(event.target.value) : setPassword(event.target.value)}
                    placeholder={kind === "https_token" ? t("repo_mirrors_page.token") : t("repo_mirrors_page.password")}
                  />
                )}
                <div className="flex justify-end gap-2">
                  <Button variant="ghost" onClick={clearEditor}>{t("common.cancel")}</Button>
                  <Button onClick={() => void saveCredential()} disabled={saving || !label.trim() || (kind === "https_token" ? !token : kind === "https_username_password" ? !username.trim() || !password : !privateKey || !knownHostsValue.trim())}>
                    {saving ? t("repo_mirrors_page.saving_credential") : t("repo_mirrors_page.save_credential")}
                  </Button>
                </div>
              </div>
            )}
          </>
        )}
        <DialogFooter><Button variant="outline" onClick={() => onOpenChange(false)}>{t("common.close")}</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function CreateMirrorDialog({
  repoId,
  orgId,
  open,
  onOpenChange,
  onCreated,
}: {
  repoId: string;
  orgId: string | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [remoteUrl, setRemoteUrl] = useState("");
  const [direction, setDirection] = useState<"pull" | "push" | "both">("pull");
  const [credentialId, setCredentialId] = useState("");
  const [credentials, setCredentials] = useState<MirrorCredentialInfo[]>([]);
  const [credentialKind, setCredentialKind] = useState("https_token");
  const [credentialLabel, setCredentialLabel] = useState("");
  const [credentialValue, setCredentialValue] = useState("");
  const [credentialUsername, setCredentialUsername] = useState("");
  const [credentialPassword, setCredentialPassword] = useState("");
  const [knownHosts, setKnownHosts] = useState("");
  const [createCredential, setCreateCredential] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open || !orgId) return;
    void listMirrorCredentials(orgId).then(setCredentials).catch((e) => setError(String(e)));
  }, [open, orgId]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      let selectedCredentialId = credentialId || undefined;
      if (createCredential && orgId) {
        const input: Record<string, string> = { kind: credentialKind, label: credentialLabel };
        if (credentialKind === "https_token") input.token = credentialValue;
        if (credentialKind === "https_username_password") { input.username = credentialUsername; input.password = credentialPassword; }
        if (credentialKind === "ssh_key") { input.private_key = credentialValue; input.known_hosts = knownHosts; }
        selectedCredentialId = (await createMirrorCredential(orgId, input)).id;
      }
      await createMirror(repoId, remoteUrl, direction, selectedCredentialId);
      setRemoteUrl("");
      setCredentialId("");
      setCreateCredential(false);
      setCredentialLabel("");
      setCredentialValue("");
      setCredentialUsername("");
      setCredentialPassword("");
      setKnownHosts("");
      onOpenChange(false);
      await onCreated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("repo_mirrors_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_mirrors_page.create_dialog.remote_url_placeholder")} value={remoteUrl} onChange={(e) => setRemoteUrl(e.target.value)} />
          <label className="text-sm">{t("repo_mirrors_page.direction")}
            <select className="mt-1 w-full rounded-md border bg-background p-2" value={direction} onChange={(e) => setDirection(e.target.value as typeof direction)}>
              <option value="pull">{t("repo_mirrors_page.directions.pull")}</option><option value="push">{t("repo_mirrors_page.directions.push")}</option><option value="both">{t("repo_mirrors_page.directions.both")}</option>
            </select>
          </label>
          {orgId && <>
            <label className="text-sm">{t("repo_mirrors_page.credentials")}
              <select className="mt-1 w-full rounded-md border bg-background p-2" value={createCredential ? "new" : credentialId} onChange={(e) => { setCreateCredential(e.target.value === "new"); setCredentialId(e.target.value === "new" ? "" : e.target.value); }}>
                <option value="">{t("repo_mirrors_page.no_credentials")}</option>{credentials.filter((c) => c.active).map((c) => <option key={c.id} value={c.id}>{c.label} ({c.kind})</option>)}<option value="new">{t("repo_mirrors_page.create_credential")}</option>
              </select>
            </label>
            {createCredential && <>
              <Input placeholder={t("repo_mirrors_page.credential_label")} value={credentialLabel} onChange={(e) => setCredentialLabel(e.target.value)} />
              <select className="rounded-md border bg-background p-2" value={credentialKind} onChange={(e) => setCredentialKind(e.target.value)}><option value="https_token">HTTPS token</option><option value="https_username_password">HTTPS username/password</option><option value="ssh_key">SSH private key</option></select>
              {credentialKind === "https_username_password" && <Input placeholder={t("repo_mirrors_page.username")} value={credentialUsername} onChange={(e) => setCredentialUsername(e.target.value)} />}
              {credentialKind === "ssh_key" ? <textarea className="min-h-24 rounded-md border bg-background p-2 font-mono text-sm" placeholder={t("repo_mirrors_page.private_key")} value={credentialValue} onChange={(e) => setCredentialValue(e.target.value)} /> : <Input type="password" autoComplete="new-password" placeholder={credentialKind === "https_username_password" ? t("repo_mirrors_page.password") : t("repo_mirrors_page.token")} value={credentialKind === "https_username_password" ? credentialPassword : credentialValue} onChange={(e) => credentialKind === "https_username_password" ? setCredentialPassword(e.target.value) : setCredentialValue(e.target.value)} />}
              {credentialKind === "ssh_key" && <textarea className="min-h-20 rounded-md border bg-background p-2 font-mono text-sm" placeholder={t("repo_mirrors_page.known_hosts")} value={knownHosts} onChange={(e) => setKnownHosts(e.target.value)} />}
            </>}
          </>}
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !remoteUrl.trim() || (createCredential && (!credentialLabel.trim() || (credentialKind === "https_username_password" ? (!credentialUsername.trim() || !credentialPassword.trim()) : !credentialValue.trim()) || (credentialKind === "ssh_key" && !knownHosts.trim())))}>
            {submitting ? t("repo_mirrors_page.create_dialog.creating") : t("repo_mirrors_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
