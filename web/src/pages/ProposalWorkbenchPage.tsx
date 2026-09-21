import { useEffect, useMemo, useState } from "react";
import { AlertCircle, ArrowLeft, CheckCircle2, FileText, Send } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { type AgentTaskInfo, createTask, listTasks, updateTask } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

const DRAFT_MARKER = "<!-- egp-mvp-intent:v1 -->";

function buildDraft(title: string, intent: string, repoName: string): string {
  return [
    DRAFT_MARKER,
    `# ${title}`,
    "",
    "## Intent",
    intent.trim(),
    "",
    "## Target repository",
    `- ${repoName}`,
    "",
    "## First implementation slice",
    "- [ ] уточнить критерий готовности и границы изменения",
    "- [ ] реализовать вертикальный срез от API до проверки",
    "- [ ] открыть merge request с результатом и доказательствами",
    "",
    "## Queue",
    "- status: open",
    "",
    "<!-- This is the MVP workbench draft stored in the real agent task queue. -->",
  ].join("\n");
}

function parseDraft(description: string): { title: string; intent: string } | null {
  if (!description.startsWith(DRAFT_MARKER)) return null;
  const title = description.match(/^# (.+)$/m)?.[1]?.trim();
  const intent = description.match(/^## Intent\n([\s\S]*?)\n\n## Target repository/m)?.[1]?.trim();
  return title && intent ? { title, intent } : null;
}

export function ProposalWorkbenchPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const [searchParams] = useSearchParams();
  const taskId = searchParams.get("task");
  const repoName = useRepoDisplayName(repoId);
  const [title, setTitle] = useState("");
  const [intent, setIntent] = useState("");
  const [task, setTask] = useState<AgentTaskInfo | null>(null);
  const [loadingDraft, setLoadingDraft] = useState(taskId !== null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!taskId) {
      setTask(null);
      setTitle("");
      setIntent("");
      setLoadingDraft(false);
      return;
    }

    let cancelled = false;
    setLoadingDraft(true);
    setError(null);
    void (async () => {
      try {
        const loaded = (await listTasks(repoId)).find((candidate) => candidate.id === taskId);
        if (cancelled) return;
        if (!loaded) {
          setError(t("proposal_workbench_page.draft_not_found"));
          return;
        }
        const parsed = parseDraft(loaded.description);
        if (!parsed) {
          setError(t("proposal_workbench_page.not_workbench_draft"));
          return;
        }
        setTask(loaded);
        setTitle(parsed.title);
        setIntent(parsed.intent);
      } catch (e) {
        if (!cancelled) setError(String(e));
      } finally {
        if (!cancelled) setLoadingDraft(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repoId, t, taskId]);

  const draft = useMemo(() => buildDraft(title || t("proposal_workbench_page.untitled"), intent || t("proposal_workbench_page.intent_preview"), repoName), [intent, repoName, t, title]);
  const canSubmit = title.trim().length > 0 && intent.trim().length > 0 && !submitting && !loadingDraft;
  const isQueued = task !== null;

  async function submit() {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const saved = task
        ? await updateTask(repoId, task.id, { title: title.trim(), description: buildDraft(title, intent, repoName), priority: task.priority, skillTags: ["mvp", "intent-workbench"] })
        : await createTask(repoId, title.trim(), buildDraft(title, intent, repoName), "high", undefined, ["mvp", "intent-workbench"]);
      setTask(saved);
      navigate(`/repos/${repoId}/intents/new?task=${encodeURIComponent(saved.id)}`, { replace: true });
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="mx-auto max-w-5xl px-4 py-8">
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild><Link to="/">{t("common.repositories")}</Link></BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbLink asChild><Link to={`/repos/${repoId}/tree`} className="font-mono">{repoName}</Link></BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbLink asChild><Link to={`/repos/${repoId}/tasks`}>{t("repo_nav.tasks")}</Link></BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem><BreadcrumbPage>{t("proposal_workbench_page.breadcrumb")}</BreadcrumbPage></BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loadingDraft ? (
        <Skeleton className="h-96 w-full" />
      ) : (
        <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
          <Card>
            <CardHeader>
              <div className="flex items-center gap-2">
                <FileText className="size-5 text-primary" />
                <CardTitle>{t("proposal_workbench_page.title")}</CardTitle>
              </div>
              <CardDescription>{t("proposal_workbench_page.description")}</CardDescription>
              <div className="flex flex-wrap items-center gap-2 pt-2 text-sm">
                <span className="text-muted-foreground">{t("proposal_workbench_page.target_repository")}</span>
                <Badge variant="outline" className="font-mono">{repoName}</Badge>
                {isQueued && <Badge variant="secondary">{t("proposal_workbench_page.queued")}</Badge>}
              </div>
            </CardHeader>
            <CardContent className="flex flex-col gap-4">
              <Input aria-label={t("proposal_workbench_page.intent_title_label")} placeholder={t("proposal_workbench_page.intent_title_placeholder")} value={title} onChange={(event) => setTitle(event.target.value)} />
              <Textarea aria-label={t("proposal_workbench_page.intent_label")} placeholder={t("proposal_workbench_page.intent_placeholder")} value={intent} onChange={(event) => setIntent(event.target.value)} className="min-h-48" />
              <p className="text-xs text-muted-foreground">{t("proposal_workbench_page.queue_hint")}</p>
              <div className="flex flex-wrap justify-between gap-2">
                <Button variant="ghost" asChild>
                  <Link to={`/repos/${repoId}/tasks`}><ArrowLeft className="size-4" />{t("proposal_workbench_page.back_to_tasks")}</Link>
                </Button>
                <Button onClick={() => void submit()} disabled={!canSubmit}>
                  {isQueued ? <CheckCircle2 className="size-4" /> : <Send className="size-4" />}
                  {submitting ? t("proposal_workbench_page.saving") : isQueued ? t("proposal_workbench_page.update_queue") : t("proposal_workbench_page.send_to_queue")}
                </Button>
              </div>
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <CardTitle>{t("proposal_workbench_page.preview_title")}</CardTitle>
              <CardDescription>{t("proposal_workbench_page.preview_description")}</CardDescription>
            </CardHeader>
            <CardContent>
              <pre className="max-h-[32rem] overflow-auto rounded-md border bg-muted/30 p-4 text-sm whitespace-pre-wrap">{draft}</pre>
            </CardContent>
          </Card>
        </div>
      )}
    </div>
  );
}
