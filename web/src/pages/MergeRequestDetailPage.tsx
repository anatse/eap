import { useEffect, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  CircleCheck,
  CircleDashed,
  CircleDot,
  CircleX,
  GitCommitHorizontal,
  GitMerge,
  Layers,
  ListTodo,
  Loader2,
  Lock,
  MessageSquare,
  Network,
  Play,
  Plus,
  RotateCcw,
  Undo2,
  XCircle,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams, useSearchParams } from "react-router";
import {
  cancelTask,
  claimTask,
  closeMergeRequest,
  completeTask,
  confirmAiReviewFinding,
  createTask,
  getCurrentUser,
  getMergeRequest,
  getMrComments,
  createMrComment,
  getMrCommits,
  getMrDiff,
  listCheckRuns,
  listReviews,
  listTasksForMergeRequest,
  markMergeRequestReady,
  mergeMergeRequest,
  MergeFailureError,
  releaseTask,
  reopenMergeRequest,
  rerunMergeRequestVerification,
  submitReview,
  transitionReviewTask as transitionReviewTaskApi,
  type AgentTaskInfo,
  type CheckRunInfo,
  type CommitComment,
  type CommitInfo,
  type CurrentUser,
  type MergeRequestDetail,
  type MrDiff,
  type MrReviewInfo,
} from "@/api";
import { MrAiReviewProcessPanel } from "@/components/MrAiReviewProcessPanel";
import { CheckRunsPanel } from "@/components/CheckRunsPanel";
import { CommentAttributionBadge } from "@/components/CommentAttributionBadge";
import { hasMoreReplies, loadMoreReplies } from "@/lib/replies";
import { CommentClassificationBadge } from "@/components/CommentClassificationBadge";
import { DiffView } from "@/components/DiffView";
import { LinkedCommitMessage } from "@/components/LinkedCommitMessage";
import { Markdown } from "@/components/Markdown";
import { MrReviewersPanel } from "@/components/MrReviewersPanel";
import { MrValidationsPanel } from "@/components/MrValidationsPanel";
import { TaskHistoryBadge } from "@/components/TaskHistory";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

/// User-requested: "delete branch on merge" must remember its own value
/// per user + repository, not reset to unchecked on every visit. No
/// backend user-preference store exists (nor is one warranted for one
/// checkbox) -- `localStorage`, keyed by the real subject and this repo,
/// the same convention `RepoBrowsePage`'s own remembered tree-pane width
/// already established for a lighter-weight per-viewer preference.
function deleteBranchPrefKey(subject: string, repoId: string): string {
  return `mr_delete_branch_on_merge:${subject}:${repoId}`;
}

const STATUS_VARIANT: Record<string, "default" | "outline" | "secondary" | "destructive"> = {
  open: "default",
  merged: "secondary",
  closed: "destructive",
};

const CHECK_ICON: Record<string, React.ReactNode> = {
  success: <CheckCircle2 className="size-3.5 text-green-600" />,
  failure: <XCircle className="size-3.5 text-red-600" />,
};

const TABS = ["overview", "diff", "commits", "builds", "tasks"] as const;
type Tab = (typeof TABS)[number];

const TASK_STATUS_FILTERS = ["all", "open", "in_progress", "blocked", "done", "cancelled"] as const;
type TaskStatusFilter = (typeof TASK_STATUS_FILTERS)[number];

function firstLine(message: string): string {
  return message.split("\n")[0];
}

/// `MergeFailureError` (REQ-CR-004/006) carries the real conflicting
/// paths, not just a message -- shown here rather than dropped, the same
/// reason the error was structured in the first place.
function formatActionError(t: (key: string, opts?: Record<string, unknown>) => string, e: unknown): string {
  if (e instanceof MergeFailureError && e.conflictingPaths.length > 0) {
    return t("mr_detail_page.merge_conflict_paths", { reason: e.message, paths: e.conflictingPaths.join(", ") });
  }
  return String(e);
}

function statusLabel(t: (key: string) => string, status: string): string {
  switch (status) {
    case "open":
      return t("mr_list_page.status_open");
    case "merged":
      return t("mr_list_page.status_merged");
    case "closed":
      return t("mr_list_page.status_closed");
    default:
      return status;
  }
}

export function MergeRequestDetailPage() {
  const { t } = useTranslation();
  const { repoId = "", mrId = "" } = useParams<{ repoId: string; mrId: string }>();
  const location = useLocation();
  const [searchParams, setSearchParams] = useSearchParams();
  const repoName = useRepoDisplayName(repoId);
  const activeTab: Tab = (TABS as readonly string[]).includes(searchParams.get("tab") ?? "") ? (searchParams.get("tab") as Tab) : "overview";
  // Called unconditionally here, not as `useDisplayName(mr.author_subject)`
  // down in the `{mr && (...)}` render below -- `mr` starts `null` while
  // this page's own data loads, and a hook can never be called
  // conditionally (React's own rules-of-hooks, caught live by oxlint).
  const usersBySub = useUserDirectory();

  const [mr, setMr] = useState<MergeRequestDetail | null>(null);
  const [diff, setDiff] = useState<MrDiff | null>(null);
  const [reviews, setReviews] = useState<MrReviewInfo[] | null>(null);
  const [commits, setCommits] = useState<CommitInfo[] | null>(null);
  const [comments, setComments] = useState<CommitComment[] | null>(null);
  const [checkRuns, setCheckRuns] = useState<CheckRunInfo[] | null>(null);
  const [tasks, setTasks] = useState<AgentTaskInfo[] | null>(null);
  const [allTasks, setAllTasks] = useState<AgentTaskInfo[] | null>(null);
  const [taskStatusFilter, setTaskStatusFilter] = useState<TaskStatusFilter>("all");
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionPending, setActionPending] = useState(false);
  const [reviewPending, setReviewPending] = useState(false);
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);
  const [deleteBranchOnMerge, setDeleteBranchOnMerge] = useState(false);
  // Backlog item 10 (tasks/improve_25-08.md): the create-task dialog is
  // shared between the Tasks tab's own "New task" button (empty prefill)
  // and each comment's "Convert to task" action (prefilled from that
  // comment's own body) -- one dialog, two entry points, matching
  // `RepoBranchesPage`'s own "same dialog, a null default vs. a specific
  // row's own value" shape for `CreateBranchDialog`.
  const [createTaskOpen, setCreateTaskOpen] = useState(false);
  const [createTaskPrefill, setCreateTaskPrefill] = useState<{ title: string; description: string }>({ title: "", description: "" });

  useEffect(() => {
    getCurrentUser().then(setCurrentUser).catch(() => setCurrentUser(null));
  }, []);

  useEffect(() => {
    if (!currentUser) return;
    try {
      setDeleteBranchOnMerge(window.localStorage.getItem(deleteBranchPrefKey(currentUser.subject, repoId)) === "true");
    } catch {
      // localStorage can throw (private mode, blocked site data) -- default stays unchecked.
    }
  }, [currentUser, repoId]);

  function setDeleteBranchPref(value: boolean) {
    setDeleteBranchOnMerge(value);
    if (!currentUser) return;
    try {
      window.localStorage.setItem(deleteBranchPrefKey(currentUser.subject, repoId), String(value));
    } catch {
      // best-effort persistence only -- the checkbox itself still works this session either way.
    }
  }

  async function load() {
    setError(null);
    const [mrResult, reviewsResult, commitsResult, commentsResult, tasksResult] = await Promise.allSettled([
      getMergeRequest(repoId, mrId),
      listReviews(repoId, mrId),
      getMrCommits(repoId, mrId),
      getMrComments(repoId, mrId),
      listTasksForMergeRequest(repoId, mrId, taskStatusFilter === "all" ? undefined : taskStatusFilter),
    ]);

    // The MR itself and its actions must remain usable even when historical
    // Git data is unavailable (for example, an obsolete stacked MR whose
    // source branch was deleted after its parent was closed). Optional
    // tabs must never turn that expected condition into a page-level error.
    if (mrResult.status === "rejected") {
      setError(String(mrResult.reason));
      return;
    }
    setMr(mrResult.value);
    setReviews(reviewsResult.status === "fulfilled" ? reviewsResult.value : []);
    setCommits(commitsResult.status === "fulfilled" ? commitsResult.value : []);
    setComments(commentsResult.status === "fulfilled" ? commentsResult.value : []);
    const loadedTasks = tasksResult.status === "fulfilled" ? tasksResult.value : [];
    setTasks(loadedTasks);
    setAllTasks(loadedTasks);

    try {
      const diffData = await getMrDiff(repoId, mrId);
      setDiff(diffData);
      setCheckRuns(await listCheckRuns(repoId, diffData.source_oid));
    } catch {
      // A deleted source branch makes diff/check-run history unavailable,
      // but must not hide close/reopen/merge actions for the MR record.
      setDiff(null);
      setCheckRuns([]);
    }
  }

  async function reloadTasks() {
    const all = await listTasksForMergeRequest(repoId, mrId);
    const filtered = taskStatusFilter === "all" ? all : await listTasksForMergeRequest(repoId, mrId, taskStatusFilter);
    setAllTasks(all);
    setTasks(filtered);
    // A task closing/opening changes whether the gate blocks the merge --
    // re-fetch the MR detail too so the mergeability badge/alert stay
    // truthful without a manual page refresh.
    setMr(await getMergeRequest(repoId, mrId));
  }

  async function changeTaskStatusFilter(next: TaskStatusFilter) {
    setTaskStatusFilter(next);
    const all = await listTasksForMergeRequest(repoId, mrId);
    const filtered = next === "all" ? all : await listTasksForMergeRequest(repoId, mrId, next);
    setAllTasks(all);
    setTasks(filtered);
  }

  function openCreateTaskDialog(prefill: { title: string; description: string } = { title: "", description: "" }) {
    setCreateTaskPrefill(prefill);
    setCreateTaskOpen(true);
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, mrId]);

  const verificationPending = checkRuns?.some(
    (check) => check.context === "agent/validate" && check.status !== "completed",
  );
  const verificationSha = diff?.source_oid;
  useEffect(() => {
    if (!verificationPending || !verificationSha || mr?.status !== "open") return;
    const sha = verificationSha;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const [currentMr, checks] = await Promise.all([
          getMergeRequest(repoId, mrId),
          listCheckRuns(repoId, sha),
        ]);
        if (!cancelled) {
          setMr(currentMr);
          setCheckRuns(checks);
        }
      } finally {
        if (!cancelled) timer = setTimeout(() => void refresh().catch(() => {}), 5000);
      }
    }
    timer = setTimeout(() => void refresh().catch(() => {}), 5000);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [repoId, mrId, mr?.status, verificationPending, verificationSha]);

  async function runAction(action: () => Promise<unknown>) {
    setActionPending(true);
    setActionError(null);
    try {
      await action();
      // Re-fetch the full detail response, not just the mutation's own
      // return value -- a merge also retargets this MR's own stacked
      // children (their `target_branch` moves), which only the detail
      // route's own fresh `children` list reflects.
      setMr(await getMergeRequest(repoId, mrId));
      // A merge/close changes what `getMrDiff`/`getMrCommits`/
      // `getMrComments` resolve. These are historical views, so a
      // deleted source branch must not make a successful close look like
      // a failed action or hide the updated MR state.
      const [diffResult, commitsResult, commentsResult] = await Promise.allSettled([getMrDiff(repoId, mrId), getMrCommits(repoId, mrId), getMrComments(repoId, mrId)]);
      if (diffResult.status === "fulfilled") {
        setDiff(diffResult.value);
        try {
          setCheckRuns(await listCheckRuns(repoId, diffResult.value.source_oid));
        } catch {
          setCheckRuns([]);
        }
      } else {
        setDiff(null);
        setCheckRuns([]);
      }
      setCommits(commitsResult.status === "fulfilled" ? commitsResult.value : []);
      setComments(commentsResult.status === "fulfilled" ? commentsResult.value : []);
    } catch (e) {
      setActionError(formatActionError(t, e));
    } finally {
      setActionPending(false);
    }
  }

  async function submit(state: "approved" | "changes_requested") {
    setReviewPending(true);
    setActionError(null);
    try {
      await submitReview(repoId, mrId, state);
      setReviews(await listReviews(repoId, mrId));
    } catch (e) {
      setActionError(String(e));
    } finally {
      setReviewPending(false);
    }
  }

  async function rerunVerification() {
    await rerunMergeRequestVerification(repoId, mrId);
    await load();
  }

  function selectTab(tab: Tab) {
    setSearchParams(tab === "overview" ? {} : { tab }, { state: location.state });
  }

  return (
    // GitVerse-style full-width layout (user-requested) -- the Diff tab's
    // own hunks are the same long-line/wide-content case RepoBrowsePage's
    // identical change addresses; the Overview/Commits/Activity tabs ride
    // along rather than getting their own separate width.
    <div className="px-6 py-8">
      <Breadcrumb className="mb-4">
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
            <BreadcrumbLink asChild>
              <Link to={`/repos/${repoId}/merge-requests`} state={{ repoPath: repoName }}>
                {t("repo_nav.merge_requests")}
              </Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage>{mr?.title ?? "…"}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {!mr && !error && <Skeleton className="mb-4 h-24 w-full" />}

      {mr && (
        <>
          <div className="mb-4 flex items-start justify-between gap-4">
            <div className="min-w-0">
              <h1 className="text-lg font-medium">
                {mr.title} {mr.is_draft && <span className="text-sm font-normal text-muted-foreground">{t("mr_detail_page.draft")}</span>}
              </h1>
              <p className="mt-1 text-xs text-muted-foreground">
                {resolveDisplayName(usersBySub, mr.author_subject)} {t("mr_detail_page.wants_to_merge")} <span className="font-mono font-medium">{mr.source_branch}</span> {t("mr_detail_page.into")}{" "}
                <span className="font-mono font-medium">{mr.target_branch}</span>
              </p>
              {!!mr.tags?.length && (
                <ul className="mt-2 flex flex-wrap gap-1.5">
                  {mr.tags.map((tag, index) => (
                    <li className="rounded-md border px-2 py-0.5 text-xs" key={index}>{tag}</li>
                  ))}
                </ul>
              )}
              {mr.stacked_on && (
                <p className="mt-1 flex items-center gap-1.5 text-xs text-muted-foreground">
                  <Layers className="size-3" />
                  {t("mr_detail_page.stacked_on")}{" "}
                  <Link to={`/repos/${repoId}/merge-requests/${mr.stacked_on.id}`} className="font-medium underline underline-offset-2">
                    {mr.stacked_on.title}
                  </Link>
                  <Badge variant={STATUS_VARIANT[mr.stacked_on.status] ?? "outline"} className="text-[10px]">
                    {statusLabel(t, mr.stacked_on.status)}
                  </Badge>
                  {mr.stacked_on.status === "closed" && <span>{t("mr_detail_page.abandoned_notice")}</span>}
                </p>
              )}
            </div>
            <Badge variant={STATUS_VARIANT[mr.status] ?? "outline"} className="shrink-0">
              {statusLabel(t, mr.status)}
            </Badge>
            {mr.status === "open" && !mr.is_draft && mr.mergeability?.status === "MERGEABLE" && (
              <Badge variant="outline" className="shrink-0 gap-1 text-green-700 dark:text-green-400">
                <CheckCircle2 className="size-3.5" />
                {t("mr_detail_page.mergeability_mergeable")}
              </Badge>
            )}
            {mr.status === "open" && !mr.is_draft && mr.mergeability?.status === "CONFLICT" && (
              <Badge variant="destructive" className="shrink-0 gap-1">
                <XCircle className="size-3.5" />
                {t("mr_detail_page.mergeability_conflict_badge")}
              </Badge>
            )}
            {mr.status === "open" && !mr.is_draft && mr.mergeability?.status === "GATE_BLOCKED" && (
              <Badge variant="destructive" className="shrink-0 gap-1">
                <XCircle className="size-3.5" />
                {t("mr_detail_page.mergeability_gate_blocked_badge")}
              </Badge>
            )}
          </div>

          {mr.children.length > 0 && (
            <Card className="mb-4 p-3">
              <p className="mb-2 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                <Layers className="size-3" />
                {t("mr_detail_page.stack")}
              </p>
              <ul className="flex flex-col gap-1.5">
                {mr.children.map((child) => (
                  <li key={child.id} className="flex items-center gap-2 text-sm">
                    <Link to={`/repos/${repoId}/merge-requests/${child.id}`} className="font-medium underline underline-offset-2">
                      {child.title}
                    </Link>
                    <Badge variant={STATUS_VARIANT[child.status] ?? "outline"} className="text-[10px]">
                      {statusLabel(t, child.status)}
                    </Badge>
                    <span className="font-mono text-xs text-muted-foreground">{child.source_branch}</span>
                  </li>
                ))}
              </ul>
            </Card>
          )}

          {mr.coordinated_change && mr.coordinated_change.repositories.length > 0 && (
            <Card className="mb-4 p-3">
              <p className="mb-2 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                <Network className="size-3" />
                {t("mr_detail_page.coordinated_change", { slug: mr.coordinated_change.title ?? mr.coordinated_change.slug })}
              </p>
              <ul className="flex flex-col gap-1.5">
                {mr.coordinated_change.repositories.map((sibling) => (
                  <li key={sibling.repo_id} className="flex items-center gap-2 text-sm">
                    <span className="font-mono text-xs text-muted-foreground">{sibling.repo_path}</span>
                    {sibling.merge_request_id ? (
                      <>
                        <Link
                          to={`/repos/${sibling.repo_id}/merge-requests/${sibling.merge_request_id}`}
                          state={{ repoPath: sibling.repo_path }}
                          className="font-medium underline underline-offset-2"
                        >
                          {sibling.merge_request_title}
                        </Link>
                        {sibling.merge_request_status && (
                          <Badge variant={STATUS_VARIANT[sibling.merge_request_status] ?? "outline"} className="text-[10px]">
                            {statusLabel(t, sibling.merge_request_status)}
                          </Badge>
                        )}
                      </>
                    ) : (
                      <span className="text-xs text-muted-foreground">{t("mr_detail_page.coordinated_change_no_mr_yet")}</span>
                    )}
                  </li>
                ))}
              </ul>
            </Card>
          )}

          {actionError && (
            <Alert variant="destructive" className="mb-4">
              <AlertDescription>{actionError}</AlertDescription>
            </Alert>
          )}

          {mr.status === "open" && !mr.is_draft && mr.mergeability?.status === "CONFLICT" && (
            <Alert variant="destructive" className="mb-4">
              <AlertCircle className="size-4" />
              <AlertTitle>{t("mr_detail_page.mergeability_conflict_title")}</AlertTitle>
              <AlertDescription>
                <ul className="mt-1 list-disc pl-4 font-mono text-xs">
                  {mr.mergeability.conflicting_paths.map((path) => (
                    <li key={path}>{path}</li>
                  ))}
                </ul>
              </AlertDescription>
            </Alert>
          )}
          {mr.status === "open" && !mr.is_draft && mr.mergeability?.status === "GATE_BLOCKED" && (
            <Alert variant="destructive" className="mb-4">
              <AlertCircle className="size-4" />
              <AlertTitle>{t("mr_detail_page.mergeability_gate_blocked_title")}</AlertTitle>
              <AlertDescription>
                <ul className="mt-1 list-disc pl-4 text-xs">
                  {(mr.mergeability.gate_reasons ?? []).map((reason) => (
                    <li key={reason}>{reason}</li>
                  ))}
                </ul>
              </AlertDescription>
            </Alert>
          )}
          {mr.status === "open" && !mr.is_draft && mr.mergeability?.blocked_by_base && (
            <Alert className="mb-4">
              <AlertCircle className="size-4" />
              <AlertTitle>
                {t("mr_detail_page.mergeability_blocked_title", {
                  status: mr.mergeability.blocked_by_base.status,
                })}
              </AlertTitle>
              <AlertDescription>
                {mr.stacked_on ? (
                  <>
                    {t("mr_detail_page.mergeability_blocked_description")}{" "}
                    <Link to={`/repos/${repoId}/merge-requests/${mr.stacked_on.id}`} className="font-medium underline underline-offset-2">
                      {mr.stacked_on.title}
                    </Link>{" "}
                    <span className="font-mono text-xs">({mr.stacked_on.source_branch})</span>
                  </>
                ) : (
                  <span className="font-mono text-xs">{mr.mergeability.blocked_by_base.merge_request_id}</span>
                )}
              </AlertDescription>
            </Alert>
          )}

          {mr.status === "open" && (
            <div className="mb-4 flex flex-wrap items-center gap-x-3 gap-y-2">
              {mr.is_draft && (
                <Button size="sm" variant="outline" disabled={actionPending} onClick={() => void runAction(() => markMergeRequestReady(repoId, mrId))}>
                  {t("mr_detail_page.mark_ready")}
                </Button>
              )}
              <Button
                size="sm"
                disabled={actionPending || mr.is_draft || mr.mergeability?.status === "CONFLICT" || mr.mergeability?.status === "GATE_BLOCKED" || !!mr.mergeability?.blocked_by_base}
                onClick={() =>
                  void runAction(async () => {
                    // The server deletes the source branch after the merge in
                    // the same request, so a closed tab or a second client
                    // cannot leave it behind. Same-repository sources only.
                    await mergeMergeRequest(repoId, mrId, deleteBranchOnMerge);
                  })
                }
              >
                <GitMerge className="size-3.5" />
                {t("mr_detail_page.merge")}
              </Button>
              <Button size="sm" variant="outline" disabled={actionPending} onClick={() => void runAction(() => closeMergeRequest(repoId, mrId))}>
                {t("mr_detail_page.close")}
              </Button>
              <label className="flex items-center gap-2 text-sm text-muted-foreground">
                <Checkbox checked={deleteBranchOnMerge} onCheckedChange={(v) => setDeleteBranchPref(v === true)} />
                {t("mr_detail_page.delete_branch_on_merge")}
              </label>
            </div>
          )}

          {/* User-reported: a merge request closed by mistake had no way
              back anywhere in the platform -- not REST, not MCP, not
              here. `closed` is the one non-terminal status
              (`MergeRequestRepository::reopen`'s own doc has the full
              "why merged is different" reasoning); `merged` gets no such
              button, on purpose. */}
          {mr.status === "closed" && (
            <div className="mb-4">
              <Button size="sm" variant="outline" disabled={actionPending} onClick={() => void runAction(() => reopenMergeRequest(repoId, mrId))}>
                <RotateCcw className="size-3.5" />
                {t("mr_detail_page.reopen")}
              </Button>
            </div>
          )}

          <Tabs value={activeTab} onValueChange={(v) => selectTab(v as Tab)}>
            <TabsList variant="line" className="mb-4 border-b">
              <TabsTrigger value="overview">{t("mr_detail_page.tab_overview")}</TabsTrigger>
              <TabsTrigger value="diff">
                {t("mr_detail_page.tab_diff")}
                {diff && diff.files.length > 0 ? ` (${diff.files.length})` : ""}
              </TabsTrigger>
              <TabsTrigger value="commits">
                {t("mr_detail_page.tab_commits")}
                {commits && commits.length > 0 ? ` (${commits.length})` : ""}
              </TabsTrigger>
              <TabsTrigger value="builds">
                {t("mr_detail_page.tab_builds")}
                {checkRuns && checkRuns.length > 0 ? ` (${checkRuns.length})` : ""}
              </TabsTrigger>
              <TabsTrigger value="tasks">
                {t("mr_detail_page.tab_tasks")}
                {tasks && tasks.length > 0 ? ` (${tasks.length})` : ""}
              </TabsTrigger>
            </TabsList>

            <TabsContent value="overview">
              <OverviewTab
                repoId={repoId}
                mrId={mrId}
                mr={mr}
                reviews={reviews}
                commits={commits}
                comments={comments}
                checkRuns={checkRuns}
                tasks={allTasks}
                reviewPending={reviewPending}
                onReview={(state) => void submit(state)}
                onReplied={() => void load()}
                onLoadMoreReplies={async (rootId) => setComments(await loadMoreReplies(repoId, rootId, comments ?? []))}
                onConvertToTask={(comment) =>
                  openCreateTaskDialog({
                    title: firstLine(comment.body).slice(0, 120),
                    description: comment.file_path ? `${comment.file_path}:${comment.line}\n\n${comment.body}` : comment.body,
                  })
                }
              />
            </TabsContent>

            <TabsContent value="diff">
              {diff === null && !error && (
                <div className="flex flex-col gap-2">
                  {[...Array(2)].map((_, i) => (
                    <Skeleton key={i} className="h-24 w-full rounded-lg" />
                  ))}
                </div>
              )}
              {diff && <DiffView diff={diff} repoId={repoId} mrId={mrId} mrOpen={mr.status === "open"} sha={diff.source_oid} checkRuns={checkRuns} />}
            </TabsContent>

            <TabsContent value="commits">
              <CommitsTab repoId={repoId} commits={commits} />
            </TabsContent>

            <TabsContent value="builds">
              <CheckRunsPanel repoId={repoId} checkRuns={checkRuns} onRerun={() => rerunVerification()} />
              <MrValidationsPanel repoId={repoId} mrId={mrId} />
            </TabsContent>

            <TabsContent value="tasks">
              <TasksTab
                repoId={repoId}
                tasks={tasks}
                statusFilter={taskStatusFilter}
                onStatusFilterChange={(next) => void changeTaskStatusFilter(next)}
                onReload={reloadTasks}
                onNewTask={() => openCreateTaskDialog()}
              />
            </TabsContent>
          </Tabs>

          <CreateMrTaskDialog
            repoId={repoId}
            mrId={mrId}
            open={createTaskOpen}
            initial={createTaskPrefill}
            onOpenChange={setCreateTaskOpen}
            onCreated={reloadTasks}
          />
        </>
      )}
    </div>
  );
}

/// One event in the unified Activity feed (UI-4i) -- a commit pushed, a
/// comment left, a check-run reported, or a review submitted. Every
/// event already has a real timestamp of its own; this just tags each
/// with a common `at` so the four real data sources (`getMrCommits`,
/// `getMrComments`, `listCheckRuns`, `listReviews` -- every one an
/// existing UI-4/UI-5 primitive) can be merged into one chronological
/// list, oldest first, the same reading order GitHub's own PR
/// "Conversation" timeline uses -- rather than split across separate
/// tabs by kind, with no way to see how they actually interleaved.
type ActivityEvent =
  | { kind: "commit"; at: string; commit: CommitInfo }
  | { kind: "comment"; at: string; comment: CommitComment }
  | { kind: "check"; at: string; check: CheckRunInfo }
  | { kind: "review"; at: string; review: MrReviewInfo };

function buildActivity(
  commits: CommitInfo[] | null,
  comments: CommitComment[] | null,
  checkRuns: CheckRunInfo[] | null,
  reviews: MrReviewInfo[] | null,
): ActivityEvent[] | null {
  if (commits === null || comments === null || checkRuns === null || reviews === null) return null;
  const events: ActivityEvent[] = [
    ...commits.map((commit): ActivityEvent => ({ kind: "commit", at: commit.author_time, commit })),
    ...comments.map((comment): ActivityEvent => ({ kind: "comment", at: comment.created_at, comment })),
    ...checkRuns.map((check): ActivityEvent => ({ kind: "check", at: check.updated_at, check })),
    ...reviews.map((review): ActivityEvent => ({ kind: "review", at: review.submitted_at, review })),
  ];
  events.sort((a, b) => new Date(a.at).getTime() - new Date(b.at).getTime());
  return events;
}

function OverviewTab({
  repoId,
  mrId,
  mr,
  reviews,
  commits,
  comments,
  checkRuns,
  tasks,
  reviewPending,
  onReview,
  onConvertToTask,
  onReplied,
  onLoadMoreReplies,
}: {
  repoId: string;
  mrId: string;
  mr: MergeRequestDetail;
  reviews: MrReviewInfo[] | null;
  commits: CommitInfo[] | null;
  comments: CommitComment[] | null;
  checkRuns: CheckRunInfo[] | null;
  tasks: AgentTaskInfo[] | null;
  reviewPending: boolean;
  onReview: (state: "approved" | "changes_requested") => void;
  onConvertToTask: (comment: CommitComment) => void;
  onReplied: () => void;
  onLoadMoreReplies: (rootId: string) => Promise<void>;
}) {
  const { t } = useTranslation();
  const activity = buildActivity(commits, comments, checkRuns, reviews);

  return (
    <div className="flex flex-col gap-4">
      <Card className="p-4">
        <h2 className="mb-2 text-sm font-medium">{t("mr_detail_page.description")}</h2>
        {mr.description ? <p className="whitespace-pre-wrap text-sm">{mr.description}</p> : <p className="text-sm text-muted-foreground">{t("mr_detail_page.no_description")}</p>}
      </Card>

      <MrReviewersPanel repoId={repoId} mrId={mrId} reviews={reviews ?? []} />
      <MrAiReviewProcessPanel repoId={repoId} mrId={mrId} />

      {/* REQ-UVE-012 (EE-1 task 3.3): the merge gate's per-obligation
          explanation on the existing MR page — no separate dashboard. */}
      {(mr.mergeability?.obligations?.length ?? 0) > 0 && (
        <Card className="p-4" data-testid="verification-obligations">
          <h2 className="mb-2 text-sm font-medium">{t("mr_detail_page.verification_obligations")}</h2>
          <ul className="flex flex-col gap-2">
            {mr.mergeability!.obligations!.map((obligation, index) => (
              <li key={`${obligation.kind}-${obligation.name}-${index}`} className="flex items-start gap-2 text-sm" data-testid="verification-obligation">
                <Badge
                  variant="outline"
                  className="shrink-0 text-[10px]"
                  data-testid={obligation.state === "satisfied" ? "obligation-satisfied" : `obligation-${obligation.state}`}
                >
                  {t(`mr_detail_page.obligation_state_${obligation.state}`)}
                </Badge>
                <div className="min-w-0">
                  <span className="font-mono text-xs">{obligation.name}</span>
                  <p className="text-xs text-muted-foreground">{obligation.detail}</p>
                </div>
              </li>
            ))}
          </ul>
        </Card>
      )}

      {tasks && tasks.length > 0 && (
        <Card className="p-4">
          <h2 className="mb-2 text-sm font-medium">{t("mr_detail_page.linked_tasks")}</h2>
          <ul className="flex flex-col gap-2">
            {tasks.map((task) => (
              <li key={task.id} id={`task-${task.id}`} className="flex items-center gap-2 text-sm">
                <TaskStatusIcon status={task.status} />
                <Link to={`/repos/${repoId}/merge-requests/${mrId}?tab=tasks#task-${task.id}`} className="min-w-0 flex-1 truncate hover:underline">
                  {task.title}
                </Link>
                <Badge variant="outline" className="shrink-0 text-[10px]">
                  {t(`mr_detail_page.task_status_${task.status}`)}
                </Badge>
              </li>
            ))}
          </ul>
        </Card>
      )}


      <Card className="p-4">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="text-sm font-medium">{t("mr_detail_page.activity")}</h2>
          {mr.status === "open" && (
            <div className="flex gap-2">
              <Button size="sm" variant="outline" disabled={reviewPending} onClick={() => onReview("approved")}>
                <CheckCircle2 className="size-3.5 text-green-600" />
                {t("mr_detail_page.approve")}
              </Button>
              <Button size="sm" variant="outline" disabled={reviewPending} onClick={() => onReview("changes_requested")}>
                <XCircle className="size-3.5 text-amber-600" />
                {t("mr_detail_page.request_changes")}
              </Button>
            </div>
          )}
        </div>
        {activity === null && <Skeleton className="h-6 w-full" />}
        {activity && activity.length === 0 && <p className="text-sm text-muted-foreground">{t("mr_detail_page.no_activity_yet")}</p>}
        {activity && activity.length > 0 && (
          <ul className="flex flex-col gap-3">
            {activity.map((event) => (
              <ActivityRow key={`${event.kind}-${activityKey(event)}`} repoId={repoId} mrId={mrId} event={event} onConvertToTask={onConvertToTask} onReplied={onReplied} moreReplies={event.kind === "comment" && hasMoreReplies(event.comment, comments ?? [])} onLoadMoreReplies={onLoadMoreReplies} />
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}

function activityKey(event: ActivityEvent): string {
  switch (event.kind) {
    case "commit":
      return event.commit.oid;
    case "comment":
      return event.comment.id;
    case "check":
      return event.check.id;
    case "review":
      return event.review.id;
  }
}

function ActivityRow({
  repoId,
  mrId,
  event,
  onConvertToTask,
  onReplied,
  moreReplies,
  onLoadMoreReplies,
}: {
  repoId: string;
  mrId: string;
  event: ActivityEvent;
  onConvertToTask: (comment: CommitComment) => void;
  onReplied: () => void;
  moreReplies: boolean;
  onLoadMoreReplies: (rootId: string) => Promise<void>;
}) {
  const { t, i18n } = useTranslation();
  const [replying, setReplying] = useState(false);
  const [replyBody, setReplyBody] = useState("");
  const [replyBusy, setReplyBusy] = useState(false);
  const [replyError, setReplyError] = useState<string | null>(null);
  const [transitionBusy, setTransitionBusy] = useState(false);
  const [transitionError, setTransitionError] = useState<string | null>(null);
  const usersBySub = useUserDirectory();
  const at = new Date(event.at);

  if (event.kind === "commit") {
    return (
      <li className="flex items-start gap-2 text-sm">
        <GitCommitHorizontal className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <span>{t("mr_detail_page.pushed")} </span>
          <Link to={`/repos/${repoId}/commits/${event.commit.oid}`} className="font-mono text-xs text-muted-foreground hover:underline">
            {event.commit.oid.slice(0, 7)}
          </Link>
          <span className="text-muted-foreground">
            {" "}
            — <LinkedCommitMessage repoId={repoId} sha={event.commit.oid} text={firstLine(event.commit.message)} linkTo={`/repos/${repoId}/commits/${event.commit.oid}`} />
          </span>
        </div>
        <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
          {at.toLocaleString(i18n.language)}
        </span>
      </li>
    );
  }

  if (event.kind === "comment") {
    return (
      <li id={`comment-${event.comment.id}`} className={`flex items-start gap-2 rounded-md p-1.5 text-sm ${event.comment.parent_id ? "ml-6 border-l-2 border-muted pl-3" : ""} ${event.comment.severity === "blocking" ? "border border-destructive/40 bg-destructive/5" : ""}`}>
        <MessageSquare className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <p className="mb-0.5 flex flex-wrap items-center gap-1.5">
            <span className="text-xs font-medium">{resolveDisplayName(usersBySub, event.comment.author_subject)}</span>
            <CommentAttributionBadge authorKind={event.comment.author_kind} grantName={event.comment.grant_name_snapshot} />
            {event.comment.position?.state === "outdated" && (
              <span className="rounded-sm bg-muted px-1.5 py-0.5 text-xs text-muted-foreground" title={t("mr_detail_page.outdated_position_hint")}>
                {t("mr_detail_page.outdated_position")}
              </span>
            )}
            {event.comment.file_path && (
              <span className="text-xs text-muted-foreground">
                {t("mr_detail_page.commented_on")} <span className="font-mono">{event.comment.file_path}:{event.comment.line}</span>
              </span>
            )}
            <CommentClassificationBadge category={event.comment.category} severity={event.comment.severity} />
            {event.comment.category === "issue" && event.comment.review_state && (
              <Badge variant="outline" className="text-[10px]">
                {t(`mr_detail_page.review_state_${event.comment.review_state}`)}
              </Badge>
            )}
          </p>
          <Markdown className="text-xs text-muted-foreground">{event.comment.body}</Markdown>
          {event.comment.category === "issue" && event.comment.review_state && (
            <div className="mt-1 flex flex-wrap gap-1">
              {event.comment.ai_review_finding && event.comment.ai_review_confirmed && (
                <Badge variant="outline">{t("mr_detail_page.ai_review_finding_confirmed")}</Badge>
              )}
              {event.comment.ai_review_finding && event.comment.ai_review_fix_eligible && !event.comment.ai_review_confirmed && event.comment.review_state === "open" && (
                <Button variant="outline" size="sm" disabled={transitionBusy} onClick={async () => { setTransitionBusy(true); setTransitionError(null); try { await confirmAiReviewFinding(repoId, mrId, event.comment.id); onReplied(); } catch (e) { setTransitionError(String(e)); } finally { setTransitionBusy(false); } }}>
                  {t("mr_detail_page.ai_review_confirm_for_auto_fix")}
                </Button>
              )}
              {event.comment.review_state === "open" && (
                <Button variant="outline" size="sm" disabled={transitionBusy} onClick={async () => { setTransitionBusy(true); setTransitionError(null); try { await transitionReviewTaskApi(repoId, event.comment.id, "addressed"); onReplied(); } catch (e) { setTransitionError(String(e)); } finally { setTransitionBusy(false); } }}>
                  {t("mr_detail_page.review_transition_address")}
                </Button>
              )}
              {event.comment.review_state === "addressed" && (
                <Button variant="outline" size="sm" disabled={transitionBusy} onClick={async () => { setTransitionBusy(true); setTransitionError(null); try { await transitionReviewTaskApi(repoId, event.comment.id, "resolved"); onReplied(); } catch (e) { setTransitionError(String(e)); } finally { setTransitionBusy(false); } }}>
                  {t("mr_detail_page.review_transition_resolve")}
                </Button>
              )}
              {(event.comment.review_state === "open" || event.comment.review_state === "addressed") && (
                <Button variant="outline" size="sm" disabled={transitionBusy} onClick={async () => { const reason = window.prompt(t("mr_detail_page.review_dismiss_reason")); if (!reason?.trim()) return; setTransitionBusy(true); setTransitionError(null); try { await transitionReviewTaskApi(repoId, event.comment.id, "dismissed", reason.trim()); onReplied(); } catch (e) { setTransitionError(String(e)); } finally { setTransitionBusy(false); } }}>
                  {t("mr_detail_page.review_transition_dismiss")}
                </Button>
              )}
              {(event.comment.review_state === "resolved" || event.comment.review_state === "dismissed") && (
                <Button variant="outline" size="sm" disabled={transitionBusy} onClick={async () => { setTransitionBusy(true); setTransitionError(null); try { await transitionReviewTaskApi(repoId, event.comment.id, "open"); onReplied(); } catch (e) { setTransitionError(String(e)); } finally { setTransitionBusy(false); } }}>
                  {t("mr_detail_page.review_transition_reopen")}
                </Button>
              )}
            </div>
          )}
          {transitionError && <p className="mt-1 text-xs text-destructive">{transitionError}</p>}
          {moreReplies && (
            <Button variant="link" size="sm" className="h-auto p-0 text-xs" onClick={() => void onLoadMoreReplies(event.comment.id)}>
              {t("mr_detail_page.load_more_replies")}
            </Button>
          )}
          {!event.comment.mr_id ? null : !replying ? (
            <Button variant="link" size="sm" className="h-auto p-0 text-xs" onClick={() => setReplying(true)}>
              {t("mr_detail_page.reply")}
            </Button>
          ) : (
            <div className="mt-1 flex flex-col gap-1">
              <Textarea value={replyBody} onChange={(e) => setReplyBody(e.target.value)} rows={2} className="text-xs" />
              {replyError && <p className="text-xs text-destructive">{replyError}</p>}
              <div className="flex gap-2">
                <Button
                  size="sm"
                  disabled={replyBusy || replyBody.trim() === ""}
                  onClick={async () => {
                    setReplyBusy(true);
                    setReplyError(null);
                    try {
                      await createMrComment(repoId, mrId, replyBody.trim(), undefined, undefined, undefined, event.comment.id);
                      setReplyBody("");
                      setReplying(false);
                      onReplied();
                    } catch (e) {
                      setReplyError(String(e));
                    } finally {
                      setReplyBusy(false);
                    }
                  }}
                >
                  {t("mr_detail_page.reply_send")}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => setReplying(false)}>
                  {t("mr_detail_page.reply_cancel")}
                </Button>
              </div>
            </div>
          )}
        </div>
        <Button variant="ghost" size="sm" title={t("mr_detail_page.convert_to_task")} onClick={() => onConvertToTask(event.comment)}>
          <ListTodo className="size-3.5" />
        </Button>
        <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
          {at.toLocaleString(i18n.language)}
        </span>
      </li>
    );
  }

  if (event.kind === "check") {
    return (
      <li className="flex items-start gap-2 text-sm">
        {event.check.status !== "completed" ? (
          <Loader2 className="mt-0.5 size-3.5 shrink-0 animate-spin text-muted-foreground" />
        ) : (
          (CHECK_ICON[event.check.conclusion ?? ""] ?? <CircleDot className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />)
        )}
        <div className="min-w-0 flex-1">
          <span className="font-mono text-xs">{event.check.context}</span>
          <span className="text-muted-foreground"> {t("mr_detail_page.reported")} {event.check.status === "completed" ? event.check.conclusion : event.check.status}</span>
        </div>
        <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
          {at.toLocaleString(i18n.language)}
        </span>
      </li>
    );
  }

  return (
    <li className="flex items-start gap-2 text-sm">
      {event.review.state === "approved" ? (
        <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-green-600" />
      ) : (
        <XCircle className="mt-0.5 size-3.5 shrink-0 text-amber-600" />
      )}
      <div className="min-w-0 flex-1">
        <span className="text-xs font-medium">{resolveDisplayName(usersBySub, event.review.reviewer_subject)}</span>
        <span className="text-muted-foreground">{event.review.state === "approved" ? ` ${t("mr_detail_page.approved")}` : ` ${t("mr_detail_page.requested_changes")}`}</span>
      </div>
      <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
        {at.toLocaleString(i18n.language)}
      </span>
    </li>
  );
}

function CommitsTab({ repoId, commits }: { repoId: string; commits: CommitInfo[] | null }) {
  const { t, i18n } = useTranslation();
  if (commits === null) {
    return (
      <div className="flex flex-col gap-2">
        {[...Array(3)].map((_, i) => (
          <Skeleton key={i} className="h-14 w-full rounded-lg" />
        ))}
      </div>
    );
  }

  return (
    <Card className="p-0">
      <ul className="divide-y">
        {commits.map((commit) => (
          // Not a single row-wide `<Link>` (UI-2d's original shape) --
          // `LinkedCommitMessage`'s own `linkTo` makes every non-reference
          // part of the message its own small real link to the commit
          // diff instead, matching `CommitHistoryPage`'s identical fix.
          <li key={commit.oid} className="flex items-start gap-3 px-4 py-3 hover:bg-muted/50">
            <GitCommitHorizontal className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm">
                <LinkedCommitMessage repoId={repoId} sha={commit.oid} text={firstLine(commit.message)} linkTo={`/repos/${repoId}/commits/${commit.oid}`} />
              </p>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {commit.author.name} {t("mr_detail_page.committed")} {new Date(commit.author_time).toLocaleString(i18n.language)}
              </p>
            </div>
            <Link
              to={`/repos/${repoId}/commits/${commit.oid}`}
              aria-label={t("mr_detail_page.view_commit", { sha: commit.oid })}
              className="shrink-0 font-mono text-xs text-muted-foreground hover:underline"
            >
              {commit.oid.slice(0, 7)}
            </Link>
          </li>
        ))}
        {commits.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("mr_detail_page.no_commits_ahead")}</li>}
      </ul>
    </Card>
  );
}

/// Backlog item 10 (tasks/improve_25-08.md): "показывать список таких
/// задач в MR отдельно" -- a dedicated list, separate from the combined
/// Activity feed, of every `agent_task` linked to this merge request.
/// Row actions mirror `RepoTasksPage`'s own claim/complete/release/cancel
/// buttons exactly (same backing store, same state machine); no edit/
/// delete here -- those stay a `RepoTasksPage`-only capability, this tab
/// is about tracking a linked follow-up through to closed, not managing
/// the task queue in general.
function TasksTab({
  repoId,
  tasks,
  statusFilter,
  onStatusFilterChange,
  onReload,
  onNewTask,
}: {
  repoId: string;
  tasks: AgentTaskInfo[] | null;
  statusFilter: TaskStatusFilter;
  onStatusFilterChange: (next: TaskStatusFilter) => void;
  onReload: () => Promise<void>;
  onNewTask: () => void;
}) {
  const { t } = useTranslation();
  const usersBySub = useUserDirectory();
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function run(taskId: string, action: (repoId: string, taskId: string) => Promise<AgentTaskInfo>) {
    setError(null);
    setPending(taskId);
    try {
      await action(repoId, taskId);
      await onReload();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  if (tasks === null) {
    return (
      <div className="flex flex-col gap-2">
        {[...Array(2)].map((_, i) => (
          <Skeleton key={i} className="h-16 w-full rounded-lg" />
        ))}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Select value={statusFilter} onValueChange={(value) => onStatusFilterChange(value as TaskStatusFilter)}>
          <SelectTrigger className="w-52">
            <SelectValue placeholder={t("mr_detail_page.task_status_filter")} />
          </SelectTrigger>
          <SelectContent>
            {TASK_STATUS_FILTERS.map((status) => (
              <SelectItem key={status} value={status}>
                {t(status === "all" ? "mr_detail_page.task_status_all" : `mr_detail_page.task_status_${status}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button size="sm" variant="outline" onClick={onNewTask}>
          <Plus className="size-3.5" />
          {t("mr_detail_page.new_task")}
        </Button>
      </div>

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <Card className="p-0">
        <ul className="divide-y">
          {tasks.map((task) => (
            <li key={task.id} className="flex items-start gap-3 px-4 py-3">
              <TaskStatusIcon status={task.status} />
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-medium">{task.title}</span>
                  {task.claimed_by && (
                    <span className="text-xs text-muted-foreground">
                      {t("mr_detail_page.claimed_by")} {resolveDisplayName(usersBySub, task.claimed_by)}
                    </span>
                  )}
                </div>
                {task.description && <p className="mt-1 whitespace-pre-wrap text-sm text-muted-foreground">{task.description}</p>}
                <div className="mt-1"><TaskHistoryBadge repoId={repoId} taskId={task.id} /></div>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                {task.status === "open" && (
                  <Button variant="ghost" size="sm" title={t("mr_detail_page.claim")} disabled={pending === task.id} onClick={() => void run(task.id, claimTask)}>
                    <Play className="size-3.5" />
                  </Button>
                )}
                {task.status === "in_progress" && (
                  <>
                    <Button variant="ghost" size="sm" title={t("mr_detail_page.complete")} disabled={pending === task.id} onClick={() => void run(task.id, completeTask)}>
                      <CircleCheck className="size-3.5" />
                    </Button>
                    <Button variant="ghost" size="sm" title={t("mr_detail_page.release")} disabled={pending === task.id} onClick={() => void run(task.id, releaseTask)}>
                      <Undo2 className="size-3.5" />
                    </Button>
                  </>
                )}
                {(task.status === "open" || task.status === "in_progress") && (
                  <Button variant="ghost" size="sm" title={t("mr_detail_page.cancel")} disabled={pending === task.id} onClick={() => void run(task.id, cancelTask)}>
                    <CircleX className="size-3.5" />
                  </Button>
                )}
              </div>
            </li>
          ))}
          {tasks.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("mr_detail_page.no_tasks")}</li>}
        </ul>
      </Card>
    </div>
  );
}

function TaskStatusIcon({ status }: { status: AgentTaskInfo["status"] }) {
  switch (status) {
    case "open":
      return <CircleDashed className="mt-0.5 size-4 shrink-0 text-muted-foreground" />;
    case "in_progress":
      return <Loader2 className="mt-0.5 size-4 shrink-0 text-blue-600" />;
    case "blocked":
      // agent-task-orchestration task 1.1 (REQ-AEP-004), same rendering
      // as `RepoTasksPage.tsx`'s own `StatusIcon` -- this switch is the
      // second, easy-to-miss place task 1.4's own named trap warns
      // about (only `RepoTasksPage.tsx` is named there, but the same
      // exhaustive switch exists here, over an MR's own linked tasks).
      return <Lock className="mt-0.5 size-4 shrink-0 text-amber-600" />;
    case "done":
      return <CircleCheck className="mt-0.5 size-4 shrink-0 text-green-600" />;
    case "cancelled":
      return <CircleX className="mt-0.5 size-4 shrink-0 text-muted-foreground" />;
  }
}

/// Shared by the Tasks tab's own "New task" button (empty `initial`) and
/// each comment's "Convert to task" action (`initial` prefilled from that
/// comment's own body) -- see `MergeRequestDetailPage`'s own state comment
/// for why this is one dialog, not two.
function CreateMrTaskDialog({
  repoId,
  mrId,
  open,
  initial,
  onOpenChange,
  onCreated,
}: {
  repoId: string;
  mrId: string;
  open: boolean;
  initial: { title: string; description: string };
  onOpenChange: (open: boolean) => void;
  onCreated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [title, setTitle] = useState(initial.title);
  const [description, setDescription] = useState(initial.description);
  const [priority, setPriority] = useState<AgentTaskInfo["priority"]>("normal");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (open) {
      setTitle(initial.title);
      setDescription(initial.description);
      setPriority("normal");
      setError(null);
    }
    // `initial` is a fresh object per open -- comparing its own fields, not
    // its identity, is what actually matters here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, initial.title, initial.description]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createTask(repoId, title.trim(), description, priority, mrId);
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
          <DialogTitle>{t("mr_detail_page.create_task_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("mr_detail_page.create_task_dialog.title_placeholder")} value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea
            placeholder={t("mr_detail_page.create_task_dialog.description_placeholder")}
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            className="min-h-20"
          />
          <Select value={priority} onValueChange={(v) => setPriority(v as AgentTaskInfo["priority"])}>
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="low">{t("repo_tasks_page.priority_low")}</SelectItem>
              <SelectItem value="normal">{t("repo_tasks_page.priority_normal")}</SelectItem>
              <SelectItem value="high">{t("repo_tasks_page.priority_high")}</SelectItem>
              <SelectItem value="urgent">{t("repo_tasks_page.priority_urgent")}</SelectItem>
            </SelectContent>
          </Select>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !title.trim()}>
            {submitting ? t("mr_detail_page.create_task_dialog.creating") : t("mr_detail_page.create_task_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
