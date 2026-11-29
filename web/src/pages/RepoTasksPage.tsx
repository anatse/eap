import { useDeferredValue, useEffect, useMemo, useState } from "react";
import { Activity, AlertCircle, Bot, CircleCheck, CircleDashed, CircleX, FileText, Loader2, Lock, Pencil, Play, Plus, RefreshCw, RotateCcw, Search, Trash2, Undo2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import {
  type AgentTaskInfo,
  type AgentRunInfo,
  type DispatchWait,
  type DependencyTaskInfo,
  type ModelLimitWait,
  type TaskAttempt,
  type TaskDiagnostics,
  cancelTask,
  claimTask,
  completeTask,
  createTask,
  deleteTask,
  getTaskDiagnostics,
  requestRecovery,
  listTaskAttempts,
  listTaskBlocked,
  listTaskBlockers,
  listAgentRuns,
  listTasks,
  releaseTask,
  reopenTask,
  resumeWait,
  updateTask,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { StartTimeFields } from "@/components/StartTimeFields";
import { TaskHistoryBadge } from "@/components/TaskHistory";
import { Textarea } from "@/components/ui/textarea";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { TASK_KINDS, type TaskKind, taskKind } from "@/lib/taskKind";
import { localStamp, toApiTime, utcClock } from "@/lib/startTime";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

/// How often a page that shows a waiting task reads the task list again.
const WAIT_REFRESH_MS = 15_000;

const STATUS_FILTERS = ["all", "open", "in_progress", "blocked", "done", "cancelled"] as const;
type StatusFilter = (typeof STATUS_FILTERS)[number];
/// `without_explore` is the default: explore tasks are many and bury the rest, so they are shown only when asked for.
type KindFilter = "all" | "without_explore" | TaskKind;

const KIND_FILTER_KEY = "repo_tasks_kind_filter";
/// How many task rows one page of the list renders before "show more". Fifty keeps the first paint and the
/// per-row reverse-dependency lookups bounded by the browser's own connection pool.
const PAGE_TASKS = 50;
/// Reverse-dependency answers, shared by every mount of a task row: the list re-renders on each filter change,
/// and a row must not ask the same question again. Cleared only by a full page load.
const blockingCache = new Map<string, DependencyTaskInfo[]>();

/// The chosen kind is a per-viewer convenience: kept in the browser, and the page works the same when the browser refuses it.
function readKindFilter(): KindFilter {
  try {
    const stored = window.localStorage.getItem(KIND_FILTER_KEY);
    if (stored === "all" || stored === "without_explore") return stored;
    return stored && (TASK_KINDS as readonly string[]).includes(stored) ? (stored as TaskKind) : "without_explore";
  } catch {
    return "without_explore";
  }
}

const PRIORITY_VARIANT: Record<AgentTaskInfo["priority"], "outline" | "secondary" | "default" | "destructive"> = {
  low: "outline",
  normal: "secondary",
  high: "default",
  urgent: "destructive",
};

/// Backlog item 9: a flat, repo-scoped agent task queue -- the
/// human/UI-facing view onto the exact same `agent_task` rows
/// `crates/agentgw`'s own list_open_tasks/claim_task/release_task/
/// complete_task MCP tools work against, so a task an agent claims here
/// shows up here too and vice versa. Structure mirrors
/// `RepoReleasesPage`/`RepoBranchesPage` (centered max-w-3xl, breadcrumb,
/// header Plus button, Card p-0 + ul.divide-y, immediate action buttons,
/// no confirm dialogs).
export function RepoTasksPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const usersBySub = useUserDirectory();

  const [tasks, setTasks] = useState<AgentTaskInfo[] | null>(null);
  const [agentRuns, setAgentRuns] = useState<AgentRunInfo[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<StatusFilter>("all");
  const [kindFilter, setKindFilterState] = useState<KindFilter>(readKindFilter);
  const [refreshing, setRefreshing] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [createOpen, setCreateOpen] = useState(false);
  const [editing, setEditing] = useState<AgentTaskInfo | null>(null);
  const [pending, setPending] = useState<string | null>(null);

  function statusLabel(s: StatusFilter): string {
    switch (s) {
      case "all":
        return t("repo_tasks_page.all_statuses");
      case "open":
        return t("repo_tasks_page.status_open");
      case "in_progress":
        return t("repo_tasks_page.status_in_progress");
      case "blocked":
        return t("repo_tasks_page.status_blocked");
      case "done":
        return t("repo_tasks_page.status_done");
      case "cancelled":
        return t("repo_tasks_page.status_cancelled");
    }
  }

  function priorityLabel(p: AgentTaskInfo["priority"]): string {
    return t(`repo_tasks_page.priority_${p}`);
  }

  async function load() {
    try {
      const [nextTasks, nextRuns] = await Promise.all([
        listTasks(repoId, filter === "all" ? undefined : filter),
        listAgentRuns(repoId),
      ]);
      setTasks(nextTasks);
      setAgentRuns(nextRuns);
    } catch (e) {
      setError(String(e));
    }
  }

  function setKindFilter(next: KindFilter) {
    setKindFilterState(next);
    try {
      window.localStorage.setItem(KIND_FILTER_KEY, next);
    } catch {
      // The choice then lasts until the page closes.
    }
  }

  async function refresh() {
    setRefreshing(true);
    setError(null);
    try {
      await load();
    } finally {
      setRefreshing(false);
    }
  }

  useEffect(() => {
    setTasks(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, filter]);

  // A wait ends by itself, with no action on the page, so while any task waits the list is read again: the line must not stay
  // after the attempt has started, nor the button offer a "continue now" that the server would refuse.
  const anyTaskWaits = tasks?.some((task) => task.model_limit_wait || task.dispatch_wait) ?? false;
  useEffect(() => {
    if (!anyTaskWaits) return;
    const timer = window.setInterval(() => void load(), WAIT_REFRESH_MS);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [anyTaskWaits, repoId, filter]);

  // Several tasks taken out of the queue at once: a queue grows stale (old ratifications, leftovers of earlier
  // runs), and every task with no tag is picked up by a coding agent when the controller restarts.
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [cancellingMany, setCancellingMany] = useState(false);

  function toggleSelected(taskId: string) {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(taskId)) next.delete(taskId);
      else next.add(taskId);
      return next;
    });
  }

  async function cancelSelected() {
    const ids = [...selected];
    if (ids.length === 0 || !window.confirm(t("repo_tasks_page.cancel_selected_confirm", { count: ids.length }))) return;
    setError(null);
    setCancellingMany(true);
    const failed: string[] = [];
    for (const id of ids) {
      try {
        await cancelTask(repoId, id);
      } catch (e) {
        failed.push(`${id.slice(0, 8)}: ${String(e)}`);
      }
    }
    setSelected(new Set());
    setCancellingMany(false);
    if (failed.length > 0) setError(failed.join("\n"));
    await load();
  }

  // The same time for every selected task. One that the platform refuses (a run is under way, the task is done) does not stop the
  // others: the rest are set, and the page names the ones that were not.
  const [batchTime, setBatchTime] = useState("");
  const [batchTimeOpen, setBatchTimeOpen] = useState(false);

  async function setTimeOfSelected(startNotBefore: string | null) {
    const ids = [...selected];
    if (ids.length === 0) return;
    setError(null);
    setCancellingMany(true);
    const failed: string[] = [];
    for (const id of ids) {
      try {
        await updateTask(repoId, id, { startNotBefore });
      } catch (e) {
        failed.push(`${id.slice(0, 8)}: ${String(e)}`);
      }
    }
    setCancellingMany(false);
    setBatchTimeOpen(false);
    setSelected(new Set(failed.length > 0 ? ids.filter((id) => failed.some((line) => line.startsWith(id.slice(0, 8)))) : []));
    if (failed.length > 0) setError(t("repo_tasks_page.start_time.batch_failed", { list: failed.join("\n") }));
    await load();
  }

  async function run(taskId: string, action: (repoId: string, taskId: string) => Promise<AgentTaskInfo>) {
    setError(null);
    setPending(taskId);
    try {
      await action(repoId, taskId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  async function remove(taskId: string) {
    setError(null);
    setPending(taskId);
    try {
      await deleteTask(repoId, taskId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  // User-requested: a free-text filter for a queue that grows over time --
  // matches title, description and who claimed it, case-insensitive.
  // Client-side, on top of whatever `filter` (status) already narrowed
  // server-side, so switching status and typing a query compose rather
  // than fight each other.
  const normalizedQuery = searchQuery.trim().toLowerCase();
  // The input updates immediately; the (1875-row) filter runs on the deferred value, so a keystroke is never
  // blocked by the list work. The browser keeps what was typed even when the filter is still catching up.
  const deferredQuery = useDeferredValue(normalizedQuery);
  // How many of the tasks the status filter returned are of each kind, so the choice shows what it hides.
  const kindCounts = useMemo(() => {
    const counts: Record<TaskKind, number> = { explore: 0, propose: 0, review: 0, spec: 0, other: 0 };
    for (const task of tasks ?? []) counts[taskKind(task)] += 1;
    return counts;
  }, [tasks]);
  const filteredTasks = useMemo(
    () =>
      (tasks ?? []).filter((task) => {
        const kind = taskKind(task);
        if (kindFilter === "without_explore" ? kind === "explore" : kindFilter !== "all" && kind !== kindFilter) return false;
        if (!deferredQuery) return true;
        const haystack = [task.title, task.description, task.claimed_by].filter(Boolean).join(" ").toLowerCase();
        return haystack.includes(deferredQuery);
      }),
    [tasks, deferredQuery, kindFilter],
  );

  // A queue of 1800+ tasks must not render as 1800+ rows: every row is a card with several badges, and
  // reverse-dependency lookups hang off it. The filter still reads every task, so `show more` only reveals
  // matches already found -- it never narrows the search.
  const [visibleTasks, setVisibleTasks] = useState(PAGE_TASKS);
  useEffect(() => {
    setVisibleTasks(PAGE_TASKS);
  }, [filter, kindFilter, deferredQuery]);
  const shownTasks = filteredTasks.slice(0, visibleTasks);

  const latestRunByTask = useMemo(() => {
    const byTask = new Map<string, AgentRunInfo>();
    for (const run of agentRuns) {
      if (!run.agent_task_id || byTask.has(run.agent_task_id)) continue;
      byTask.set(run.agent_task_id, run);
    }
    return byTask;
  }, [agentRuns]);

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
              <BreadcrumbPage>{t("repo_nav.tasks")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <div className="flex items-center gap-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t("repo_tasks_page.search_placeholder")}
              className="h-8 w-48 pl-8"
              aria-label={t("repo_tasks_page.search_placeholder")}
            />
          </div>
          <Select value={kindFilter} onValueChange={(v) => setKindFilter(v as KindFilter)}>
            <SelectTrigger className="h-8 w-44" aria-label={t("repo_tasks_page.kind_filter")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="without_explore">{t("repo_tasks_page.kind_without_explore", { count: (tasks?.length ?? 0) - kindCounts.explore })}</SelectItem>
              <SelectItem value="all">{t("repo_tasks_page.kind_all", { count: tasks?.length ?? 0 })}</SelectItem>
              {TASK_KINDS.map((kind) => (
                <SelectItem key={kind} value={kind}>
                  {t(`repo_tasks_page.kinds.${kind}`, { count: kindCounts[kind] })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={filter} onValueChange={(v) => setFilter(v as StatusFilter)}>
            <SelectTrigger className="h-8 w-36">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {STATUS_FILTERS.map((s) => (
                <SelectItem key={s} value={s} className="capitalize">
                  {statusLabel(s)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button variant="outline" size="sm" title={t("repo_tasks_page.refresh")} aria-label={t("repo_tasks_page.refresh")} disabled={refreshing} onClick={() => void refresh()}>
            <RefreshCw className={refreshing ? "size-3.5 animate-spin" : "size-3.5"} />
          </Button>
          <Button variant="outline" size="sm" asChild>
            <Link to={`/repos/${repoId}/intents/new`}>
              <FileText className="size-3.5" />
              {t("repo_tasks_page.new_intent")}
            </Link>
          </Button>
          <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="size-3.5" />
            {t("repo_tasks_page.new_task")}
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

      {tasks === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {tasks && (
        <Card className="p-0">
          {filteredTasks.some((task) => task.status === "open" || task.status === "in_progress") && (
            <div className="flex items-center gap-3 border-b px-4 py-2 text-sm" data-testid="task-selection-bar">
              <input
                type="checkbox"
                aria-label={t("repo_tasks_page.select_all_shown")}
                checked={filteredTasks.filter((task) => task.status === "open" || task.status === "in_progress").every((task) => selected.has(task.id))}
                onChange={(e) => setSelected(e.target.checked ? new Set(filteredTasks.filter((task) => task.status === "open" || task.status === "in_progress").map((task) => task.id)) : new Set())}
              />
              <span className="text-muted-foreground">{t("repo_tasks_page.select_all_shown")}</span>
              <Popover open={batchTimeOpen} onOpenChange={setBatchTimeOpen}>
                <PopoverTrigger asChild>
                  <Button variant="outline" size="sm" className="ml-auto" disabled={selected.size === 0 || cancellingMany}>
                    {t("repo_tasks_page.start_time.set_selected", { count: selected.size })}
                  </Button>
                </PopoverTrigger>
                <PopoverContent className="w-auto">
                  <StartTimeFields value={batchTime} onChange={setBatchTime} />
                  <Button size="sm" className="mt-3" disabled={!toApiTime(batchTime) || cancellingMany} onClick={() => void setTimeOfSelected(toApiTime(batchTime))}>
                    {t("repo_tasks_page.start_time.apply")}
                  </Button>
                </PopoverContent>
              </Popover>
              <Button variant="outline" size="sm" disabled={selected.size === 0 || cancellingMany} onClick={() => void setTimeOfSelected(null)}>
                {t("repo_tasks_page.start_time.run_now_selected", { count: selected.size })}
              </Button>
              <Button variant="outline" size="sm" disabled={selected.size === 0 || cancellingMany} onClick={() => void cancelSelected()}>
                {t("repo_tasks_page.cancel_selected", { count: selected.size })}
              </Button>
            </div>
          )}
          <ul className="divide-y">
            {shownTasks.map((task) => (
              <li key={task.id} className="flex items-start gap-3 px-4 py-3">
                {task.status === "open" || task.status === "in_progress" ? (
                  <input type="checkbox" className="mt-1" aria-label={t("repo_tasks_page.select_task")} checked={selected.has(task.id)} onChange={() => toggleSelected(task.id)} />
                ) : (
                  <span className="w-4" />
                )}
                <StatusIcon status={task.status} />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{task.title}</span>
                    <Badge variant={PRIORITY_VARIANT[task.priority]} className="capitalize">
                      {priorityLabel(task.priority)}
                    </Badge>
                    {task.openspec && (
                      <Link
                        to={`/repos/${repoId}/spec?q=${encodeURIComponent(task.openspec.change_slug)}`}
                        title={t("repo_tasks_page.openspec_linkage_title", { slug: task.openspec.change_slug })}
                      >
                        <Badge variant="outline" className="gap-1 font-mono">
                          <FileText className="size-3" />
                          {task.openspec.change_slug}
                          {task.openspec.number ? ` · ${task.openspec.number}` : ""}
                        </Badge>
                      </Link>
                    )}
                    {task.status === "blocked" && task.blocked_reason === "decomposition" && (
                      <Badge variant="outline" title={t("repo_tasks_page.needs_decomposition_title")}>{t("repo_tasks_page.needs_decomposition")}</Badge>
                    )}
                    {task.status === "blocked" && task.blocked_reason !== "decomposition" && <BlockedByBadge repoId={repoId} taskId={task.id} />}
                    {(task.status === "open" || task.status === "in_progress" || task.status === "blocked") && <BlockingBadge repoId={repoId} taskId={task.id} />}
                    {task.claimed_by && (
                      <span className="text-xs text-muted-foreground">
                        {t("repo_tasks_page.claimed_by")} {resolveDisplayName(usersBySub, task.claimed_by)}
                      </span>
                    )}
                    <AgentRunBadge repoId={repoId} task={task} run={latestRunByTask.get(task.id)} />
                    {latestRunByTask.has(task.id) && <AttemptsBadge repoId={repoId} taskId={task.id} />}
                    <TaskHistoryBadge repoId={repoId} taskId={task.id} />
                    <DiagnosticsBadge repoId={repoId} task={task} />
                  </div>
                  {task.description && <p className="mt-1 whitespace-pre-wrap text-sm text-muted-foreground">{task.description}</p>}
                  {task.dispatch_wait && (
                    <DispatchWaitLine
                      wait={task.dispatch_wait}
                      startNotBefore={task.start_not_before}
                      pending={pending === task.id}
                      onRunNow={() => void run(task.id, (repo, id) => updateTask(repo, id, { startNotBefore: null }))}
                    />
                  )}
                  {task.model_limit_wait && (
                    <ModelLimitWaitLine
                      wait={task.model_limit_wait}
                      pending={pending === task.id}
                      onContinue={async () => {
                        setError(null);
                        setPending(task.id);
                        try {
                          await resumeWait(repoId, task.id);
                          await load();
                        } catch (e) {
                          setError(String(e));
                        } finally {
                          setPending(null);
                        }
                      }}
                    />
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  {task.status === "open" && (
                    <Button variant="ghost" size="sm" title={t("repo_tasks_page.claim")} disabled={pending === task.id} onClick={() => void run(task.id, claimTask)}>
                      <Play className="size-3.5" />
                    </Button>
                  )}
                  {task.status === "in_progress" && (
                    <>
                      <Button variant="ghost" size="sm" title={t("repo_tasks_page.complete")} disabled={pending === task.id} onClick={() => void run(task.id, completeTask)}>
                        <CircleCheck className="size-3.5" />
                      </Button>
                      <Button variant="ghost" size="sm" title={t("repo_tasks_page.release")} disabled={pending === task.id} onClick={() => void run(task.id, releaseTask)}>
                        <Undo2 className="size-3.5" />
                      </Button>
                    </>
                  )}
                  {task.status === "blocked" && (task.blocked_reason === "decomposition" || task.blocked_reason === "clarification") && (
                    <Button variant="ghost" size="sm" title={t("repo_tasks_page.reopen")} disabled={pending === task.id} onClick={() => void run(task.id, reopenTask)}>
                      <RotateCcw className="size-3.5" />
                    </Button>
                  )}
                  {task.status === "cancelled" && (
                    <Button variant="ghost" size="sm" title={t("repo_tasks_page.reopen_cancelled")} disabled={pending === task.id} onClick={() => void run(task.id, reopenTask)}>
                      <RotateCcw className="size-3.5" />
                    </Button>
                  )}
                  {(task.status === "open" || task.status === "in_progress" || task.status === "blocked") && (
                    <Button variant="ghost" size="sm" title={t("repo_tasks_page.cancel")} disabled={pending === task.id} onClick={() => void run(task.id, cancelTask)}>
                      <CircleX className="size-3.5" />
                    </Button>
                  )}
                  <Button variant="ghost" size="sm" title={t("repo_tasks_page.view_activity")} asChild>
                    <Link to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(task.id)}`}>
                      <Activity className="size-3.5" />
                    </Link>
                  </Button>
                  <Button variant="ghost" size="sm" title={t("repo_tasks_page.edit")} onClick={() => setEditing(task)}>
                    <Pencil className="size-3.5" />
                  </Button>
                  <Button variant="ghost" size="sm" title={t("repo_tasks_page.delete")} disabled={pending === task.id} onClick={() => void remove(task.id)}>
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
              </li>
            ))}
            {tasks.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_tasks_page.no_tasks")}</li>}
            {tasks.length > 0 && filteredTasks.length === 0 && (
              <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_tasks_page.no_search_results")}</li>
            )}
            {filteredTasks.length > shownTasks.length && (
              <li className="flex flex-wrap items-center justify-center gap-3 px-4 py-3 text-sm">
                <span className="text-muted-foreground">{t("repo_tasks_page.shown_of", { shown: shownTasks.length, total: filteredTasks.length })}</span>
                <Button variant="outline" size="sm" onClick={() => setVisibleTasks((count) => count + PAGE_TASKS)}>
                  {t("repo_tasks_page.show_more")}
                </Button>
              </li>
            )}
          </ul>
        </Card>
      )}

      <CreateTaskDialog repoId={repoId} open={createOpen} onOpenChange={setCreateOpen} onCreated={load} />
      {editing && <EditTaskDialog repoId={repoId} task={editing} onOpenChange={(open) => !open && setEditing(null)} onUpdated={load} />}
    </div>
  );
}

/// "Ждёт лимит модели": the one line a waiting task shows, with the way to stop waiting. Hours when the figure is an hour or
/// more, minutes below it, so a wait of a few minutes does not read as "0 ч".
function formatWaitSpan(t: (key: string, options?: Record<string, unknown>) => string, seconds: number): string {
  if (seconds >= 3600) return t("repo_tasks_page.wait_hours", { n: Math.round((seconds / 3600) * 10) / 10 });
  return t("repo_tasks_page.wait_minutes", { n: Math.max(1, Math.round(seconds / 60)) });
}

function ModelLimitWaitLine({ wait, pending, onContinue }: { wait: ModelLimitWait; pending: boolean; onContinue: () => void }) {
  const { t } = useTranslation();
  const at = new Date(wait.resumes_at).toISOString().slice(11, 16);
  return (
    <div className="mt-1 flex flex-wrap items-center gap-2 text-sm" role="status">
      <Badge variant="outline" className="gap-1 border-amber-500 text-amber-700" title={t(`repo_tasks_page.wait_source.${wait.limit_source}`, t("repo_tasks_page.wait_source.unknown"))}>
        <Loader2 className="size-3" />
        {t("repo_tasks_page.wait_line", {
          deployment: wait.deployment ?? wait.deployment_id ?? "?",
          at,
          waited: formatWaitSpan(t, wait.waited_seconds),
          limit: formatWaitSpan(t, wait.limit_seconds),
        })}
      </Badge>
      <Button variant="outline" size="sm" disabled={pending} onClick={onContinue}>
        {t("repo_tasks_page.wait_continue_now")}
      </Button>
    </div>
  );
}

/// REQ-STS-005: what an open task waits for. A task with a time ahead says when it starts -- on the viewer's clock and in UTC --
/// and offers to start it now; a task whose time has come says what holds it in the queue.
/// The reason a task is queued, in words. `no_profile_for_stack: <tag>` carries its tag, which a fixed key cannot.
function waitReasonText(t: (key: string, options?: Record<string, unknown>) => string, reason: DispatchWait["reason"]): string {
  const stack = reason.startsWith("no_profile_for_stack:") ? reason.slice("no_profile_for_stack:".length).trim() : null;
  return stack !== null ? t("repo_tasks_page.start_time.reasons.no_profile_for_stack", { stack }) : t(`repo_tasks_page.start_time.reasons.${reason}`, { defaultValue: reason });
}

function DispatchWaitLine({ wait, startNotBefore, pending, onRunNow }: { wait: DispatchWait; startNotBefore?: string; pending: boolean; onRunNow: () => void }) {
  const { t } = useTranslation();
  const at = wait.until ?? startNotBefore;
  return (
    <div className="mt-1 flex flex-wrap items-center gap-2 text-sm" role="status" data-testid="dispatch-wait">
      {wait.kind === "scheduled" && at ? (
        <>
          <Badge variant="outline" className="gap-1 border-sky-500 text-sky-700">
            <CircleDashed className="size-3" />
            {t("repo_tasks_page.start_time.scheduled_line", { local: localStamp(at), utc: utcClock(at) })}
          </Badge>
          <Button variant="outline" size="sm" disabled={pending} onClick={onRunNow}>
            {t("repo_tasks_page.start_time.run_now")}
          </Button>
        </>
      ) : (
        <Badge variant="outline" className="gap-1 text-muted-foreground">
          <CircleDashed className="size-3" />
          {t("repo_tasks_page.start_time.queued_line", { reason: waitReasonText(t, wait.reason) })}
        </Badge>
      )}
    </div>
  );
}

function StatusIcon({ status }: { status: AgentTaskInfo["status"] }) {
  switch (status) {
    case "open":
      return <CircleDashed className="mt-0.5 size-4 shrink-0 text-muted-foreground" />;
    case "in_progress":
      return <Loader2 className="mt-0.5 size-4 shrink-0 text-blue-600" />;
    case "blocked":
      // agent-task-orchestration task 1.1 (REQ-AEP-004): distinct from
      // `open`'s empty circle -- this task cannot be claimed yet, not
      // merely hasn't been claimed.
      return <Lock className="mt-0.5 size-4 shrink-0 text-amber-600" />;
    case "done":
      return <CircleCheck className="mt-0.5 size-4 shrink-0 text-green-600" />;
    case "cancelled":
      return <CircleX className="mt-0.5 size-4 shrink-0 text-muted-foreground" />;
  }
}

/// The queue and Agent Run are separate durable lifecycles. This badge joins
/// them by the task's real `agent_task_id`, so a human can distinguish
/// "queued but not dispatched yet" from a run that is actually executing.
function AgentRunBadge({ repoId, task, run }: { repoId: string; task: AgentTaskInfo; run?: AgentRunInfo }) {
  const { t } = useTranslation();
  if (!run) {
    if (task.status !== "open") return null;
    return (
      <Badge variant="outline" className="gap-1 text-xs text-muted-foreground">
        <CircleDashed className="size-3" />
        {t("repo_tasks_page.agent_run_pending")}
      </Badge>
    );
  }

  return (
    <Link to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(run.id)}`} title={t("repo_tasks_page.open_agent_run")}>
      <Badge variant={run.status === "failed" || run.status === "timed_out" ? "destructive" : run.status === "completed" ? "secondary" : "outline"} className="cursor-pointer gap-1 text-xs">
        <Bot className="size-3" />
        {t("repo_tasks_page.agent_run")}: {t(`agent_activity_page.statuses.${run.status}`)}
      </Badge>
    </Link>
  );
}

/// task 1.4 (REQ-AEP-004)'s own "чем именно задача заблокирована": a
/// `blocked` task's own row shows *that* it's blocked (`StatusIcon`
/// above); this badge is what shows *what for*, fetched lazily on open
/// rather than eagerly for every row in the list -- a task list can
/// have many blocked tasks, and nobody reads all their blockers at
/// once. A blocker in a repository this caller cannot read is simply
/// absent from what the server returns (REQ-AEP-004's own "видно с
/// обеих сторон... чужой репозиторий не читается в обход ACL"), so an
/// empty result here is a real, visible gap, not silently treated as
/// "no blockers" -- distinguished by its own message.
/// REQ-ACI-005: every attempt of the task as one chain in `parent_run_id` order -- how each
/// ended and the class the next attempt was taught from -- instead of unrelated run cards.
/// Fetched on open, like the blockers.
function AttemptsBadge({ repoId, taskId }: { repoId: string; taskId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [chains, setChains] = useState<TaskAttempt[][] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open || chains !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await listTaskAttempts(repoId, taskId);
        if (!cancelled) setChains(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, chains, error, repoId, taskId]);

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Badge variant="outline" className="cursor-pointer gap-1 text-xs">
          <Activity className="size-3" />
          {t("repo_tasks_page.attempts_badge")}
        </Badge>
      </PopoverTrigger>
      <PopoverContent className="w-96">
        <p className="mb-2 text-xs font-medium text-muted-foreground">{t("repo_tasks_page.attempts_title")}</p>
        {error && <p className="text-xs text-destructive">{t("repo_tasks_page.attempts_load_error")}</p>}
        {!error && chains === null && <p className="text-xs text-muted-foreground">{t("repo_tasks_page.attempts_loading")}</p>}
        {!error && chains !== null && chains.length === 0 && <p className="text-xs text-muted-foreground">{t("repo_tasks_page.attempts_none")}</p>}
        {!error &&
          chains?.map((chain, chainIndex) => (
            <div key={chain[0]?.id ?? chainIndex} className="mb-2 last:mb-0">
              {chains.length > 1 && <p className="mb-1 text-xs text-muted-foreground">{t("repo_tasks_page.attempts_chain", { n: chainIndex + 1 })}</p>}
              <ol className="flex flex-col gap-1.5">
                {chain.map((attempt, index) => (
                  <li key={attempt.id} className="text-xs">
                    <div className="flex flex-wrap items-center gap-1">
                      <span className="font-medium">{index + 1}.</span>
                      <Badge variant={attempt.status === "failed" || attempt.status === "timed_out" ? "destructive" : "secondary"}>{t(`agent_activity_page.statuses.${attempt.status}`, attempt.status)}</Badge>
                      {attempt.outcome && <span className="font-mono">{attempt.outcome}</span>}
                      {attempt.failure && <Badge variant="outline" className="font-mono" title={JSON.stringify(attempt.failure.data)}>{attempt.failure.class}</Badge>}
                      {attempt.after_model_limit_wait && <Badge variant="outline" title={t("repo_tasks_page.attempt_after_wait_title")}>{t("repo_tasks_page.attempt_after_wait")}</Badge>}
                      <Link className="ml-auto underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(attempt.id)}`}>{t("repo_tasks_page.open_agent_run")}</Link>
                    </div>
                    <div className="text-muted-foreground">
                      {[attempt.profile_id && `${attempt.profile_id} v${attempt.profile_version ?? "?"}`, attempt.model_id].filter(Boolean).join(" · ")}
                    </div>
                    {attempt.summary && <p className="line-clamp-3 whitespace-pre-wrap text-muted-foreground">{attempt.summary}</p>}
                    {attempt.events.length > 0 && (
                      <details className="mt-0.5">
                        <summary className="cursor-pointer text-muted-foreground">{t("repo_tasks_page.attempts_stages", { n: attempt.events.length })}</summary>
                        <ol className="mt-0.5 flex flex-col gap-0.5">
                          {attempt.events.map((event) => (
                            <li key={event.seq} className="flex flex-wrap gap-1">
                              <span className="font-mono">{event.event}</span>
                              <span className="break-all text-muted-foreground">{summarizeEvent(event.data)}</span>
                            </li>
                          ))}
                        </ol>
                      </details>
                    )}
                    {attempt.lesson && (
                      <details className="mt-0.5">
                        <summary className="cursor-pointer text-muted-foreground">{t("repo_tasks_page.attempts_lesson")}</summary>
                        <p className="whitespace-pre-wrap">{attempt.lesson}</p>
                      </details>
                    )}
                  </li>
                ))}
              </ol>
            </div>
          ))}
      </PopoverContent>
    </Popover>
  );
}

/// managed-agent-operability 2.2 (REQ-MAR-001): the task's whole current diagnostic picture --
/// fetched lazily on open, like the attempts. The browser reads the same projection the REST
/// route and the get_task_diagnostics MCP tool serve, so what a person sees here cannot drift
/// from what the API answers. A manual run is marked as one; a `created` run stays `created`
/// however old it is -- the projection never invents an outcome from age.
function DiagnosticsBadge({ repoId, task }: { repoId: string; task: AgentTaskInfo }) {
  const taskId = task.id;
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [diagnostics, setDiagnostics] = useState<TaskDiagnostics | null>(null);
  const [error, setError] = useState<string | null>(null);
  // managed-agent-operability 3.2 (REQ-MAR-002): the stop-and-requeue form. Its idempotency key is
  // made once when the form opens, so a repeated click -- a lost response, a nervous hand -- is the
  // same request to the server; a new form is a new decision.
  const [recoveryForm, setRecoveryForm] = useState<{ runId: string; reason: string; key: string } | null>(null);
  const [recoveryPending, setRecoveryPending] = useState(false);
  const [recoveryError, setRecoveryError] = useState<string | null>(null);

  useEffect(() => {
    if (!open || diagnostics !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await getTaskDiagnostics(repoId, taskId);
        if (!cancelled) setDiagnostics(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, diagnostics, error, repoId, taskId]);

  const when = (value: string | null) => (value ? localStamp(value) : null);
  const utc = (value: string | null) => (value ? utcClock(value) : null);

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Badge variant="outline" data-testid={`diagnostics-open-${taskId}`} className="cursor-pointer gap-1 text-xs">
          <Activity className="size-3" />
          {t("repo_tasks_page.diagnostics_badge")}
        </Badge>
      </PopoverTrigger>
      <PopoverContent className="w-96" data-testid="task-diagnostics">
        <p className="mb-2 text-xs font-medium text-muted-foreground">{t("repo_tasks_page.diagnostics_title")}</p>
        {error && <p className="text-xs text-destructive">{t("repo_tasks_page.diagnostics_load_error")}</p>}
        {!error && diagnostics === null && <p className="text-xs text-muted-foreground">{t("repo_tasks_page.diagnostics_loading")}</p>}
        {diagnostics && (
          <div className="flex flex-col gap-2">
            <div className="text-xs" data-testid="diagnostics-chain">
              <p className="font-medium">
                {t("repo_tasks_page.diagnostics_chain")}
                <Badge variant="outline" className="ml-1 font-mono">{diagnostics.chain ? diagnostics.chain.state : t("repo_tasks_page.diagnostics_no_chain")}</Badge>
              </p>
              {diagnostics.chain?.last_error && <p className="whitespace-pre-wrap text-muted-foreground">{diagnostics.chain.last_error}</p>}
              {diagnostics.chain?.retry_at && (
                <p className="text-muted-foreground">
                  {t("repo_tasks_page.diagnostics_retry_at", { local: when(diagnostics.chain.retry_at) ?? "", utc: utc(diagnostics.chain.retry_at) ?? "" })}
                </p>
              )}
              {diagnostics.chain?.profile_id && (
                <p className="font-mono text-muted-foreground">{diagnostics.chain.profile_id}@{diagnostics.chain.profile_version}</p>
              )}
            </div>
            <div className="text-xs">
              <p className="font-medium">{t("repo_tasks_page.diagnostics_facts_title")}</p>
              {diagnostics.facts.length === 0 && <p className="text-muted-foreground">{t("repo_tasks_page.diagnostics_facts_none")}</p>}
              <ol className="flex flex-col gap-1">
                {diagnostics.facts.map((fact) => (
                  <li key={fact.seq} data-testid={`diagnostics-fact-${fact.seq}`} className="font-mono">
                    <span className="font-medium">{fact.code}</span>
                    <span className="text-muted-foreground"> · {fact.stage} · {fact.next_action}</span>
                    <p className="text-muted-foreground">
                      {t("repo_tasks_page.diagnostics_observed_at", { local: when(fact.observed_at) ?? "" })}
                      {fact.retry_at && ` · ${t("repo_tasks_page.diagnostics_retry_at", { local: when(fact.retry_at) ?? "", utc: utc(fact.retry_at) ?? "" })}`}
                    </p>
                  </li>
                ))}
              </ol>
            </div>
            <div className="text-xs">
              <p className="font-medium">{t("repo_tasks_page.diagnostics_runs_title")}</p>
              {diagnostics.runs.length === 0 && <p className="text-muted-foreground">{t("repo_tasks_page.diagnostics_runs_none")}</p>}
              <ol className="flex flex-col gap-1">
                {diagnostics.runs.map((run) => (
                  <li key={run.id} data-testid={`diagnostics-run-${run.id}`} className="flex flex-wrap items-center gap-1">
                    <Badge variant={run.status === "failed" || run.status === "timed_out" ? "destructive" : "secondary"}>
                      {t(`agent_activity_page.statuses.${run.status}`, run.status)}
                    </Badge>
                    <span className="text-muted-foreground">{when(run.created_at)}</span>
                    {run.manual && <Badge variant="outline" data-testid={`diagnostics-manual-${run.id}`}>{t("repo_tasks_page.diagnostics_manual_run")}</Badge>}
                  </li>
                ))}
              </ol>
            </div>
            <RecoverySection
              repoId={repoId}
              task={task}
              diagnostics={diagnostics}
              form={recoveryForm}
              setForm={setRecoveryForm}
              pending={recoveryPending}
              setPending={setRecoveryPending}
              error={recoveryError}
              setError={setRecoveryError}
              onRefetch={() => {
                setDiagnostics(null);
                setError(null);
              }}
              when={when}
            />
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}

/// managed-agent-operability 3.2 (REQ-MAR-002): explainable stop-and-requeue. The state the person
/// sees is the recovery ledger's own word -- `requested` (the ask landed), `stopping` (the controller
/// is stopping the operation), `unknown` (no infrastructure confirmation yet -- never shown as
/// stopped), `confirmed` (stopped and requeued). The action is a person's: the server refuses an
/// agent token. A conflict with the task's own revision is shown with the API's message, not
/// papered over -- the UI never switches the status itself.
function RecoverySection({ repoId, task, diagnostics, form, setForm, pending, setPending, error, setError, onRefetch, when }: {
  repoId: string;
  task: AgentTaskInfo;
  diagnostics: TaskDiagnostics;
  form: { runId: string; reason: string; key: string } | null;
  setForm: (form: { runId: string; reason: string; key: string } | null) => void;
  pending: boolean;
  setPending: (pending: boolean) => void;
  error: string | null;
  setError: (error: string | null) => void;
  onRefetch: () => void;
  when: (value: string | null) => string | null;
}) {
  const { t } = useTranslation();
  const active = diagnostics.recovery && diagnostics.recovery.status !== "confirmed" ? diagnostics.recovery : null;
  const managedRuns = diagnostics.runs.filter((run) => !run.manual && ["created", "running", "waiting_human", "waiting_feedback", "waiting_external"].includes(run.status));

  async function submit() {
    if (!form || pending) return;
    if (!form.reason.trim()) {
      setError(t("repo_tasks_page.recovery_reason_required"));
      return;
    }
    setPending(true);
    setError(null);
    try {
      await requestRecovery(repoId, task.id, {
        expected_revision: task.revision,
        run_id: form.runId,
        idempotency_key: form.key,
        reason: form.reason.trim(),
      });
      setForm(null);
      onRefetch();
    } catch (e) {
      // The API's own words: a 409 names the moved revision, a refusal names the boundary.
      setError(String(e));
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="text-xs" data-testid="task-recovery">
      <p className="font-medium">{t("repo_tasks_page.recovery_title")}</p>
      {diagnostics.recovery ? (
        <div data-testid="recovery-state" className="flex flex-col gap-1">
          <div className="flex flex-wrap items-center gap-1">
            <Badge variant={diagnostics.recovery.status === "confirmed" ? "secondary" : "outline"} data-testid="recovery-status">
              {t(`repo_tasks_page.recovery_status.${diagnostics.recovery.status}`, diagnostics.recovery.status)}
            </Badge>
            <span className="text-muted-foreground">{when(diagnostics.recovery.requested_at)}</span>
          </div>
          <p className="whitespace-pre-wrap text-muted-foreground">{diagnostics.recovery.reason}</p>
          <p className="text-muted-foreground">{t("repo_tasks_page.recovery_requester", { who: diagnostics.recovery.requester })}</p>
          {active && <p className="text-muted-foreground">{t(`repo_tasks_page.recovery_explain.${diagnostics.recovery.status}`, "")}</p>}
        </div>
      ) : (
        <p className="text-muted-foreground" data-testid="recovery-none">{t("repo_tasks_page.recovery_none")}</p>
      )}
      {!active && managedRuns.length > 0 && !form && (
        <Button
          size="sm"
          variant="outline"
          className="mt-1"
          data-testid="recovery-open"
          onClick={() => setForm({ runId: managedRuns[managedRuns.length - 1].id, reason: "", key: crypto.randomUUID() })}
        >
          {t("repo_tasks_page.recovery_open")}
        </Button>
      )}
      {form && (
        <div className="mt-1 flex flex-col gap-1" data-testid="recovery-form">
          <label className="text-muted-foreground">{t("repo_tasks_page.recovery_run")}</label>
          <select
            className="rounded-md border bg-background px-2 py-1"
            value={form.runId}
            onChange={(event) => setForm({ ...form, runId: event.target.value })}
          >
            {managedRuns.map((run) => (
              <option key={run.id} value={run.id}>{run.id.slice(0, 8)} · {run.status}</option>
            ))}
          </select>
          <label className="text-muted-foreground">{t("repo_tasks_page.recovery_reason")}</label>
          <textarea
            className="rounded-md border bg-background px-2 py-1"
            rows={2}
            value={form.reason}
            onChange={(event) => setForm({ ...form, reason: event.target.value })}
          />
          <div className="flex gap-1">
            <Button size="sm" disabled={pending} data-testid="recovery-submit" onClick={() => void submit()}>
              {t("repo_tasks_page.recovery_submit")}
            </Button>
            <Button size="sm" variant="ghost" disabled={pending} onClick={() => { setForm(null); setError(null); }}>
              {t("repo_tasks_page.recovery_cancel")}
            </Button>
          </div>
        </div>
      )}
      {error && <p className="mt-1 text-destructive" data-testid="recovery-error">{error}</p>}
    </div>
  );
}

/// One line of what a milestone carries: its small fields, not the whole object.
function summarizeEvent(data: Record<string, unknown>): string {
  return Object.entries(data)
    .map(([key, value]) => `${key}=${typeof value === "string" ? value : JSON.stringify(value)}`)
    .join(" ")
    .slice(0, 160);
}

function BlockedByBadge({ repoId, taskId }: { repoId: string; taskId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [blockers, setBlockers] = useState<DependencyTaskInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open || blockers !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await listTaskBlockers(repoId, taskId);
        if (!cancelled) setBlockers(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, blockers, error, repoId, taskId]);

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Badge variant="outline" className="cursor-pointer gap-1 border-amber-300 text-amber-700 dark:border-amber-800 dark:text-amber-500">
          <Lock className="size-3" />
          {t("repo_tasks_page.blocked_badge")}
        </Badge>
      </PopoverTrigger>
      <PopoverContent className="w-72">
        <p className="mb-2 text-xs font-medium text-muted-foreground">{t("repo_tasks_page.blocked_by_title")}</p>
        {error && <p className="text-xs text-destructive">{t("repo_tasks_page.blockers_load_error")}</p>}
        {!error && blockers === null && <p className="text-xs text-muted-foreground">{t("repo_tasks_page.blockers_loading")}</p>}
        {!error && blockers !== null && blockers.length === 0 && <p className="text-xs text-muted-foreground">{t("repo_tasks_page.blockers_none_visible")}</p>}
        {!error && blockers && blockers.length > 0 && (
          <ul className="flex flex-col gap-1.5">
            {blockers.map((b) => (
              <li key={b.id} className="flex items-center justify-between gap-2 text-xs">
                <span className="min-w-0 truncate">{b.title}</span>
                <Badge variant="secondary" className="shrink-0 capitalize">
                  {b.status}
                </Badge>
              </li>
            ))}
          </ul>
        )}
      </PopoverContent>
    </Popover>
  );
}

/// The reverse dependency view: a task may be the blocker even while it is
/// not itself `blocked`, so this is rendered for every row. The badge is
/// rendered only after the API confirms at least one dependent, so ordinary
/// tasks do not look like blockers while the lookup is loading or empty.
function BlockingBadge({ repoId, taskId }: { repoId: string; taskId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const cacheKey = `${repoId}:${taskId}`;
  const [blockedTasks, setBlockedTasks] = useState<DependencyTaskInfo[] | null>(() => blockingCache.get(cacheKey) ?? null);
  const [error, setError] = useState<string | null>(null);
  // The reverse endpoint exposes the durable dependency edge, including
  // dependents that are no longer waiting. Only an actually blocked
  // dependent means this task is an active blocker.
  const activeBlockedTasks = blockedTasks?.filter((task) => task.status === "blocked") ?? null;

  useEffect(() => {
    if (blockedTasks !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await listTaskBlocked(repoId, taskId);
        blockingCache.set(cacheKey, result);
        if (!cancelled) setBlockedTasks(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [blockedTasks, error, repoId, taskId, cacheKey]);

  if (activeBlockedTasks === null || activeBlockedTasks.length === 0 || error !== null) return null;

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Badge variant="outline" className="cursor-pointer gap-1">
          <Lock className="size-3" />
          {t("repo_tasks_page.blocking_badge")}
        </Badge>
      </PopoverTrigger>
      <PopoverContent className="w-72">
        <p className="mb-2 text-xs font-medium text-muted-foreground">{t("repo_tasks_page.blocking_title")}</p>
        <ul className="flex flex-col gap-1.5">
          {activeBlockedTasks.map((blocked) => (
            <li key={blocked.id} className="flex items-center justify-between gap-2 text-xs">
              <span className="min-w-0 truncate">{blocked.title}</span>
              <Badge variant="secondary" className="shrink-0 capitalize">
                {blocked.status}
              </Badge>
            </li>
          ))}
        </ul>
      </PopoverContent>
    </Popover>
  );
}

function PriorityOptions() {
  const { t } = useTranslation();
  return (
    <>
      <SelectItem value="low" className="capitalize">
        {t("repo_tasks_page.priority_low")}
      </SelectItem>
      <SelectItem value="normal" className="capitalize">
        {t("repo_tasks_page.priority_normal")}
      </SelectItem>
      <SelectItem value="high" className="capitalize">
        {t("repo_tasks_page.priority_high")}
      </SelectItem>
      <SelectItem value="urgent" className="capitalize">
        {t("repo_tasks_page.priority_urgent")}
      </SelectItem>
    </>
  );
}

function CreateTaskDialog({ repoId, open, onOpenChange, onCreated }: { repoId: string; open: boolean; onOpenChange: (open: boolean) => void; onCreated: () => Promise<void> }) {
  const { t } = useTranslation();
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [priority, setPriority] = useState<AgentTaskInfo["priority"]>("normal");
  const [startTime, setStartTime] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) {
      setTitle("");
      setDescription("");
      setPriority("normal");
      setStartTime("");
      setError(null);
    }
  }, [open]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createTask(repoId, title.trim(), description, priority, undefined, undefined, toApiTime(startTime) ?? undefined);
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
          <DialogTitle>{t("repo_tasks_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_tasks_page.create_dialog.title_placeholder")} value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea placeholder={t("repo_tasks_page.create_dialog.description_placeholder")} value={description} onChange={(e) => setDescription(e.target.value)} className="min-h-20" />
          <Select value={priority} onValueChange={(v) => setPriority(v as AgentTaskInfo["priority"])}>
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <PriorityOptions />
            </SelectContent>
          </Select>
          <StartTimeFields value={startTime} onChange={setStartTime} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !title.trim()}>
            {submitting ? t("repo_tasks_page.create_dialog.creating") : t("repo_tasks_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function EditTaskDialog({ repoId, task, onOpenChange, onUpdated }: { repoId: string; task: AgentTaskInfo; onOpenChange: (open: boolean) => void; onUpdated: () => Promise<void> }) {
  const { t } = useTranslation();
  const [title, setTitle] = useState(task.title);
  const [description, setDescription] = useState(task.description);
  const [priority, setPriority] = useState<AgentTaskInfo["priority"]>(task.priority);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await updateTask(repoId, task.id, { title: title.trim(), description, priority });
      onOpenChange(false);
      await onUpdated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("repo_tasks_page.edit_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_tasks_page.edit_dialog.title_placeholder")} value={title} onChange={(e) => setTitle(e.target.value)} />
          <Textarea placeholder={t("repo_tasks_page.edit_dialog.description_placeholder")} value={description} onChange={(e) => setDescription(e.target.value)} className="min-h-20" />
          <Select value={priority} onValueChange={(v) => setPriority(v as AgentTaskInfo["priority"])}>
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <PriorityOptions />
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
            {submitting ? t("repo_tasks_page.edit_dialog.saving") : t("repo_tasks_page.edit_dialog.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
