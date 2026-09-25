import { useEffect, useState } from "react";
import { AlertCircle, MessageSquare, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
import { type ConversationSessionInfo, createConversationSession, listConversationSessions } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// `mvp-ai-programming-path` task 3.1: the human-facing entry point onto
/// the durable conversation store -- the caller's own sessions in this
/// repository, newest first, structure mirroring `RepoTasksPage`
/// (centered max-w-3xl, breadcrumb, header Plus button, Card p-0 +
/// ul.divide-y).
export function RepoConversationsPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const navigate = useNavigate();

  const [sessions, setSessions] = useState<ConversationSessionInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  // The dialog that asks for a name and a kind before a conversation exists.
  const [dialogOpen, setDialogOpen] = useState(false);
  const [newTitle, setNewTitle] = useState("");
  const [newMode, setNewMode] = useState<"explore" | "intent">("explore");

  async function load() {
    try {
      setSessions(await listConversationSessions(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    setSessions(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function startNew() {
    setCreating(true);
    setError(null);
    try {
      const session = await createConversationSession(repoId, { title: newTitle, mode: newMode });
      navigate(`/repos/${repoId}/conversations/${session.id}`, { state: { repoPath: repoName } });
    } catch (e) {
      setError(String(e));
      setCreating(false);
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4 flex flex-wrap items-center justify-between gap-4">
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
              <BreadcrumbPage>{t("repo_nav.conversations")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <Button variant="outline" size="sm" disabled={creating} onClick={() => setDialogOpen(true)}>
          <Plus className="size-3.5" />
          {t("repo_conversations_page.new_conversation")}
        </Button>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {sessions === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {sessions && (
        <Card className="p-0">
          <ul className="divide-y">
            {sessions.map((session) => (
              <li key={session.id}>
                <Link
                  to={`/repos/${repoId}/conversations/${session.id}`}
                  state={{ repoPath: repoName }}
                  className="flex items-center gap-3 px-4 py-3 hover:bg-muted/50"
                >
                  <MessageSquare className="size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <span className="flex items-center gap-2">
                      <span className="truncate font-medium">{session.title || t("repo_conversations_page.untitled")}</span>
                      <Badge variant="outline" className="shrink-0">{t(`repo_conversations_page.mode_${session.mode}`)}</Badge>
                    </span>
                    <p className="text-xs text-muted-foreground">
                      {t("repo_conversations_page.updated_at", { date: new Date(session.updated_at).toLocaleString(i18n.language) })}
                    </p>
                  </div>
                </Link>
              </li>
            ))}
            {sessions.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_conversations_page.no_conversations")}</li>}
          </ul>
        </Card>
      )}

      <Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{t("repo_conversations_page.new_title")}</DialogTitle>
            <DialogDescription>{t("repo_conversations_page.new_hint")}</DialogDescription>
          </DialogHeader>
          <label className="flex flex-col gap-1 text-sm">
            {t("repo_conversations_page.name_label")}
            <Input value={newTitle} maxLength={120} onChange={(e) => setNewTitle(e.target.value)} placeholder={t("repo_conversations_page.name_placeholder")} autoFocus />
          </label>
          <fieldset className="flex flex-col gap-2" data-testid="conversation-mode">
            <legend className="mb-1 text-sm">{t("repo_conversations_page.mode_label")}</legend>
            {(["explore", "intent"] as const).map((mode) => (
              <label key={mode} className={`flex cursor-pointer gap-3 rounded-md border p-3 text-sm ${newMode === mode ? "border-primary bg-muted/50" : ""}`}>
                <input type="radio" name="conversation-mode" checked={newMode === mode} onChange={() => setNewMode(mode)} />
                <span>
                  <span className="font-medium">{t(`repo_conversations_page.mode_${mode}`)}</span>
                  <span className="block text-xs text-muted-foreground">{t(`repo_conversations_page.mode_${mode}_hint`)}</span>
                </span>
              </label>
            ))}
          </fieldset>
          <DialogFooter>
            <Button variant="ghost" onClick={() => setDialogOpen(false)} disabled={creating}>{t("repo_conversations_page.cancel")}</Button>
            <Button onClick={() => void startNew()} disabled={creating}>{t("repo_conversations_page.create")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
