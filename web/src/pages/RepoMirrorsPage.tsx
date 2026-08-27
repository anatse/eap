import { useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, GitFork, Plus, Unlink, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router";
import { createMirror, deleteMirror, listMirrors, type MirrorInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-6: admin (per-repo) view over `GET/POST /repos/{id}/mirrors` --
/// `mirrors.rs`'s own doc: configuring/viewing a pull-mirror both
/// require `admin` on this specific repo, not a platform-wide role, the
/// same reason `list_mirrors_for_repo` is scoped to one repo rather than
/// the scheduler's own unscoped global list.
export function RepoMirrorsPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [mirrors, setMirrors] = useState<MirrorInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [detaching, setDetaching] = useState<string | null>(null);

  async function load() {
    try {
      setMirrors(await listMirrors(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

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
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("repo_mirrors_page.new_mirror")}
        </Button>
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
              <li key={mirror.id} className="flex items-center gap-3 px-4 py-3">
                <GitFork className="size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1">
                  <p className="truncate font-mono text-sm">{mirror.remote_url}</p>
                  <p className="mt-0.5 text-xs text-muted-foreground">
                    {mirror.last_synced_at ? t("repo_mirrors_page.last_synced", { date: new Date(mirror.last_synced_at).toLocaleString(i18n.language) }) : t("repo_mirrors_page.never_synced")}
                  </p>
                </div>
                <SyncStatusBadge status={mirror.last_sync_status} />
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
              </li>
            ))}
            {mirrors.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_mirrors_page.no_mirrors")}</li>}
          </ul>
        </Card>
      )}

      <CreateMirrorDialog repoId={repoId} open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
    </div>
  );
}

/// `last_sync_status` is a free-form operator string (`"success"` or
/// `"error: ..."`), not a closed enum (`MirrorRepository`'s own doc) --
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
  if (status.startsWith("error")) {
    return (
      <Badge variant="outline" title={status} className="max-w-60 gap-1 text-ellipsis text-red-700">
        <XCircle className="size-3.5 shrink-0" />
        <span className="truncate">{status}</span>
      </Badge>
    );
  }
  return (
    <Badge variant="outline" className="gap-1 text-green-700">
      <CheckCircle2 className="size-3.5" />
      {status}
    </Badge>
  );
}

function CreateMirrorDialog({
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
  const [remoteUrl, setRemoteUrl] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createMirror(repoId, remoteUrl);
      setRemoteUrl("");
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
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !remoteUrl.trim()}>
            {submitting ? t("repo_mirrors_page.create_dialog.creating") : t("repo_mirrors_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
