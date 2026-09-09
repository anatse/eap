import { useEffect, useState } from "react";
import { AlertTriangle, Settings as SettingsIcon, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
import { deleteRepo, getRepo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// User-reported ("Как удалить репозиторий? Нужна кнопка в UI"):
/// `DELETE /repos/{id}` (manual §4.8) existed only as a REST route --
/// no page anywhere in `web/src/pages` called it, so deleting a
/// repository meant a raw `curl`. This is the first "repository
/// settings" surface at all; scoped to just the one destructive action
/// asked for, not the other REST-only repo-level toggles (`visibility`/
/// `archived`/`default_branch` via `PATCH /repos/{id}`, manual §4.4) --
/// those are real, separate gaps of the same shape, left for their own
/// follow-up rather than folded in here unasked.
///
/// **Type-to-confirm, unlike this codebase's own established "bare
/// ghost-icon-button, immediate, no confirm dialog" precedent**
/// (`RepoBranchesPage`/`RepoReleasesPage`) -- a deliberate departure, not
/// an oversight: deleting a whole repository cascades through every real
/// foreign key on it, the on-disk directory, and every LFS object ever
/// confirmed for it, all unrecoverable, which is categorically more
/// severe than losing one branch or release. Requiring the caller to
/// type the repository's own path back is the same bar GitHub itself
/// uses for this exact action.
export function RepoSettingsPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

  // Deliberately not `repoName` above: that hook falls back to a
  // truncated `12345678…` placeholder while its own fetch is still in
  // flight (fine for a breadcrumb, wrong here) -- typing the real path
  // back has to be checked against the real path, never a placeholder
  // the caller could never have typed correctly. Same "grow it locally
  // instead of widening the shared hook" precedent that hook's own doc
  // already establishes for `RepoBrowsePage`'s org_id need.
  const [realPath, setRealPath] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    void getRepo(repoId)
      .then((repo) => {
        if (!cancelled) setRealPath(repo.path);
      })
      .catch(() => {
        // Non-fatal: the breadcrumb above already shows a name (or a
        // placeholder) via the shared hook. The delete button below
        // just stays disabled until this resolves.
      });
    return () => {
      cancelled = true;
    };
  }, [repoId]);

  const [confirmOpen, setConfirmOpen] = useState(false);
  const [confirmText, setConfirmText] = useState("");
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function handleDelete() {
    setDeleting(true);
    setError(null);
    try {
      await deleteRepo(repoId);
      navigate("/");
    } catch (e) {
      setError(String(e));
      setDeleting(false);
    }
  }

  const confirmMatches = realPath !== null && confirmText.trim() === realPath;

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4">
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
              <BreadcrumbPage>{t("repo_settings_page.title")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      <div className="mb-4 flex items-center gap-1.5 text-sm font-medium">
        <SettingsIcon className="size-4 text-muted-foreground" />
        {t("repo_settings_page.title")}
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <Card className="border-destructive/50 p-4">
        <div className="flex items-center gap-1.5 font-medium text-destructive">
          <AlertTriangle className="size-4" />
          {t("repo_settings_page.danger_zone")}
        </div>
        <p className="mt-2 text-sm text-muted-foreground">{t("repo_settings_page.delete_desc")}</p>
        <Button variant="destructive" size="sm" className="mt-3" disabled={realPath === null} onClick={() => setConfirmOpen(true)}>
          <Trash2 className="size-3.5" />
          {t("repo_settings_page.delete_button")}
        </Button>
      </Card>

      <Dialog
        open={confirmOpen}
        onOpenChange={(open) => {
          setConfirmOpen(open);
          if (!open) setConfirmText("");
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("repo_settings_page.delete_dialog_title", { name: realPath ?? "" })}</DialogTitle>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <p className="text-sm text-muted-foreground">{t("repo_settings_page.delete_dialog_desc")}</p>
            <p className="text-sm">
              {t("repo_settings_page.delete_dialog_type_prompt")} <span className="font-mono font-medium">{realPath}</span>
            </p>
            <Input value={confirmText} onChange={(e) => setConfirmText(e.target.value)} placeholder={realPath ?? undefined} autoFocus />
          </div>
          <DialogFooter>
            <Button variant="destructive" disabled={!confirmMatches || deleting} onClick={() => void handleDelete()}>
              {deleting ? t("repo_settings_page.deleting") : t("repo_settings_page.delete_button")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
