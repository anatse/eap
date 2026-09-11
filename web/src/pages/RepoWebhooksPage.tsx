import { useEffect, useState } from "react";
import { AlertCircle, ChevronDown, ChevronRight, KeyRound, Pencil, Plus, Trash2, Webhook } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { createWebhook, deleteWebhook, listWebhooks, patchWebhook, rotateWebhookSecret, type WebhookConfigInfo, type WebhookEventType } from "@/api";
import { WebhookDeliveriesPanel } from "@/components/WebhookDeliveriesPanel";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// UI-12: admin (per-repo) view over `GET/POST/DELETE
/// /repos/{id}/webhooks` -- `webhooks.rs`'s own doc: registering or
/// reading a webhook both require `admin` on this specific repo, the
/// same gate `RepoMirrorsPage`'s mirrors already need. Structure mirrors
/// that page (centered `max-w-3xl`, breadcrumb, header `Plus` button,
/// `Card p-0` + `ul.divide-y`, `Skeleton`, empty state); the delete
/// button follows `RoleBindingsPanel`'s precedent instead (a bare ghost
/// icon, immediate delete + reload, no confirm dialog) since
/// `RepoMirrorsPage` itself has no delete route to copy. Each row
/// expands into its own delivery log via `WebhookDeliveriesPanel`, the
/// same `OrgReposPanel` -> `BranchProtectionPanel` expand-in-place
/// pattern.
///
/// UI-13: edit (URL) and rotate-secret actions, over `NF-13`'s new
/// `PATCH`/`rotate-secret` routes. Rotate is its own dedicated dialog,
/// not folded into edit -- the plan's own sequencing note calls it out
/// as the one to build first among the three, since its old workaround
/// (delete+recreate the webhook) was the actively destructive one
/// (`CASCADE`-deletes the whole delivery log), unlike a merely-annoying
/// URL typo.
export function RepoWebhooksPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

  const [webhooks, setWebhooks] = useState<WebhookConfigInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  const [editing, setEditing] = useState<WebhookConfigInfo | null>(null);
  const [rotatingId, setRotatingId] = useState<string | null>(null);

  async function load() {
    try {
      setWebhooks(await listWebhooks(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function remove(webhookId: string) {
    setError(null);
    setPendingDelete(webhookId);
    try {
      await deleteWebhook(repoId, webhookId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDelete(null);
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
              <BreadcrumbPage>{t("repo_nav.webhooks")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("repo_webhooks_page.new_webhook")}
        </Button>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {webhooks === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {webhooks && (
        <Card className="p-0">
          <ul className="divide-y">
            {webhooks.map((hook) => (
              <li key={hook.id}>
                <div className="flex items-center gap-3 px-4 py-3">
                  <button
                    type="button"
                    onClick={() => setExpandedId((id) => (id === hook.id ? null : hook.id))}
                    className="flex min-w-0 flex-1 items-center gap-3 text-left"
                  >
                    {expandedId === hook.id ? (
                      <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                    ) : (
                      <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                    )}
                    <Webhook className="size-4 shrink-0 text-muted-foreground" />
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-mono text-sm">{hook.url}</p>
                      <p className="mt-0.5 text-xs text-muted-foreground">{t("repo_webhooks_page.registered", { date: new Date(hook.created_at).toLocaleString(i18n.language) })}</p>
                    </div>
                  </button>
                  {hook.events.includes("task_status_changed") && <Badge variant="outline">{t("repo_webhooks_page.task_status_changed_badge")}</Badge>}
                  {hook.has_transform && <Badge variant="outline">{t("repo_webhooks_page.transform")}</Badge>}
                  <Button variant="ghost" size="sm" title={t("repo_webhooks_page.edit_webhook_url")} onClick={() => setEditing(hook)}>
                    <Pencil className="size-3.5" />
                  </Button>
                  <Button variant="ghost" size="sm" title={t("repo_webhooks_page.rotate_signing_secret")} onClick={() => setRotatingId(hook.id)}>
                    <KeyRound className="size-3.5" />
                  </Button>
                  <Button variant="ghost" size="sm" title={t("repo_webhooks_page.delete_webhook")} disabled={pendingDelete === hook.id} onClick={() => void remove(hook.id)}>
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
                {expandedId === hook.id && <WebhookDeliveriesPanel repoId={repoId} webhookId={hook.id} />}
              </li>
            ))}
            {webhooks.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_webhooks_page.no_webhooks")}</li>}
          </ul>
        </Card>
      )}

      <CreateWebhookDialog repoId={repoId} open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
      <EditWebhookDialog repoId={repoId} webhook={editing} onOpenChange={(open) => !open && setEditing(null)} onUpdated={load} />
      <RotateWebhookSecretDialog repoId={repoId} webhookId={rotatingId} onOpenChange={(open) => !open && setRotatingId(null)} onRotated={load} />
    </div>
  );
}

/// task-webhooks (REQ-TWH-001): the two known event types, shared by the
/// create and edit dialogs below. Not a `<select multiple>` -- two known
/// values read better as two checkboxes than as a list box.
function EventsCheckboxes({ events, onChange }: { events: WebhookEventType[]; onChange: (events: WebhookEventType[]) => void }) {
  const { t } = useTranslation();

  function toggle(event: WebhookEventType) {
    onChange(events.includes(event) ? events.filter((e) => e !== event) : [...events, event]);
  }

  return (
    <div className="flex flex-col gap-2">
      <p className="text-xs font-medium text-muted-foreground">{t("repo_webhooks_page.events_label")}</p>
      <label className="flex items-center gap-2 text-sm">
        <Checkbox checked={events.includes("push")} onCheckedChange={() => toggle("push")} />
        {t("repo_webhooks_page.event_push")}
      </label>
      <label className="flex items-center gap-2 text-sm">
        <Checkbox checked={events.includes("task_status_changed")} onCheckedChange={() => toggle("task_status_changed")} />
        {t("repo_webhooks_page.event_task_status_changed")}
      </label>
    </div>
  );
}

function CreateWebhookDialog({
  repoId,
  open,
  onOpenChange,
  onCreated,
}: {
  repoId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [url, setUrl] = useState("");
  const [secret, setSecret] = useState("");
  const [events, setEvents] = useState<WebhookEventType[]>(["push"]);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createWebhook(repoId, url, secret, events);
      setUrl("");
      setSecret("");
      setEvents(["push"]);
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
          <DialogTitle>{t("repo_webhooks_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_webhooks_page.create_dialog.url_placeholder")} value={url} onChange={(e) => setUrl(e.target.value)} />
          <Input
            type="password"
            placeholder={t("repo_webhooks_page.create_dialog.secret_placeholder")}
            value={secret}
            onChange={(e) => setSecret(e.target.value)}
            autoComplete="new-password"
          />
          <p className="text-xs text-muted-foreground">
            {t("repo_webhooks_page.create_dialog.secret_notice_prefix")}
            <code>X-Hub-Signature-256</code>
            {t("repo_webhooks_page.create_dialog.secret_notice_suffix")}
          </p>
          <EventsCheckboxes events={events} onChange={setEvents} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !url.trim() || !secret.trim() || events.length === 0}>
            {submitting ? t("repo_webhooks_page.create_dialog.creating") : t("repo_webhooks_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// UI-13: URL-only edit over `PATCH /repos/{id}/webhooks/{webhook_id}`.
/// `webhook` (not a bare id/open flag) doubles as both "is this dialog
/// open" and "what URL to prefill" -- `null` closes it, matching how
/// `setEditing(null)` is what `onOpenChange(false)` (e.g. pressing
/// Escape) ends up calling.
function EditWebhookDialog({
  repoId,
  webhook,
  onOpenChange,
  onUpdated,
}: {
  repoId: string;
  webhook: WebhookConfigInfo | null;
  onOpenChange: (open: boolean) => void;
  onUpdated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [url, setUrl] = useState("");
  const [events, setEvents] = useState<WebhookEventType[]>(["push"]);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (webhook) {
      setUrl(webhook.url);
      setEvents(webhook.events);
      setError(null);
    }
  }, [webhook]);

  async function submit() {
    if (!webhook) return;
    setSubmitting(true);
    setError(null);
    try {
      await patchWebhook(repoId, webhook.id, url.trim(), events);
      onOpenChange(false);
      await onUpdated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={webhook !== null} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("repo_webhooks_page.edit_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_webhooks_page.edit_dialog.url_placeholder")} value={url} onChange={(e) => setUrl(e.target.value)} />
          <EventsCheckboxes events={events} onChange={setEvents} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !url.trim() || events.length === 0}>
            {submitting ? t("repo_webhooks_page.edit_dialog.saving") : t("repo_webhooks_page.edit_dialog.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// UI-13: sequenced first among the three new actions per the plan's own
/// note -- the workaround it replaces (delete+recreate the webhook) was
/// the actively destructive one, `CASCADE`-deleting the entire delivery
/// log (`0014-webhook.sql`'s own FK). Rotation itself never touches that
/// log (`NF-13`'s own doc): a new secret is minted and the config row is
/// repointed at it in place.
function RotateWebhookSecretDialog({
  repoId,
  webhookId,
  onOpenChange,
  onRotated,
}: {
  repoId: string;
  webhookId: string | null;
  onOpenChange: (open: boolean) => void;
  onRotated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [secret, setSecret] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (webhookId) {
      setSecret("");
      setError(null);
    }
  }, [webhookId]);

  async function submit() {
    if (!webhookId) return;
    setSubmitting(true);
    setError(null);
    try {
      await rotateWebhookSecret(repoId, webhookId, secret);
      onOpenChange(false);
      await onRotated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={webhookId !== null} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("repo_webhooks_page.rotate_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input
            type="password"
            placeholder={t("repo_webhooks_page.rotate_dialog.secret_placeholder")}
            value={secret}
            onChange={(e) => setSecret(e.target.value)}
            autoComplete="new-password"
          />
          <p className="text-xs text-muted-foreground">{t("repo_webhooks_page.rotate_dialog.notice")}</p>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !secret.trim()}>
            {submitting ? t("repo_webhooks_page.rotate_dialog.rotating") : t("repo_webhooks_page.rotate_dialog.rotate")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
