import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import type { SpecChangeAdoptedTask, SpecChangeInfo, SpecChangeTasks } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { RefTrigger } from "./RefTrigger";
import { TaskProgressBar, TaskStatusBadge } from "./StatusBadges";
import { requirementCard, taskCard } from "./inspector";
import { type ShowFilter, SHOW_FILTERS, type TaskView, type Verdict, dependencyIsRow, parseTaskView, searchWithTaskView, taskDomId, visibleRows } from "./taskTable";
import { isLongDescription, taskDescription, taskStatus } from "./taskView";
import type { VerdictState } from "./useSpecData";

type Adopted = { repoId: string; repositoryChangeId: string; task: SpecChangeAdoptedTask };
type Task = SpecChangeInfo["tasks"][number];

/// The table of a change's tasks (REQ-SVW-005): number, the description the server cleaned out of the line
/// (REQ-SVW-001), dependencies as links to their rows, the executor as written, evidence, status. Model,
/// requirements, proof, trap and the raw line are service data in the row's own disclosure, nothing is thrown
/// away (the full inspector is a later task). "Hide done", the status filter and the highlighted row live in the URL.
export function TaskList({ detail, adoptedTasks, verdicts }: { detail: SpecChangeInfo; adoptedTasks: SpecChangeTasks | null; verdicts?: VerdictState }) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const view = useMemo(() => parseTaskView(searchParams), [searchParams]);

  const adoptedByTaskId = new Map<string, Adopted[]>();
  for (const repo of adoptedTasks?.repositories ?? []) {
    for (const task of repo.tasks) {
      if (!task.spec_change_task_id) continue;
      const entry = { repoId: repo.repo_id, repositoryChangeId: repo.repository_change_id, task };
      adoptedByTaskId.set(task.spec_change_task_id, [...(adoptedByTaskId.get(task.spec_change_task_id) ?? []), entry]);
    }
  }
  const verdictByNumber = verdicts?.state === "ready" ? verdicts.byNumber : null;
  const rows = detail.tasks.map((task) => {
    const adopted = task.id ? (adoptedByTaskId.get(task.id) ?? []) : [];
    const verdict: Verdict = (task.number ? verdictByNumber?.get(task.number) : undefined) ?? "none";
    return { task, adopted, number: task.number, status: taskStatus(task, adopted.map((a) => a.task)), verdict };
  });
  const { rows: shown, hidden } = visibleRows(rows, view);
  const done = detail.tasks.filter((task) => task.done).length;

  // A jump to a dependency scrolls to its row; the row shows as highlighted.
  useEffect(() => {
    if (!view.focus) return;
    const element = document.getElementById(taskDomId(view.focus));
    if (element) element.scrollIntoView({ block: "center", behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
  }, [view.focus, shown.length]);

  // Filters replace the history entry and drop the highlight; a dependency jump is a new entry, so Back returns.
  function change(patch: Partial<TaskView>) {
    setSearchParams(new URLSearchParams(searchWithTaskView(searchParams, { ...view, focus: null, ...patch }).replace(/^\?/, "")), { replace: true });
  }
  const verdictsUnavailable = verdicts !== undefined && verdicts.state !== "ready";
  const showLabel: Record<ShowFilter, string> = {
    all: t("repo_spec_page.task.show_all"),
    active: t("repo_spec_page.task.show_active"),
    done: t("repo_spec_page.task.show_done"),
    red: t("repo_spec_page.task.show_red"),
    green: t("repo_spec_page.task.show_green"),
  };

  return (
    <div className="flex flex-col gap-3">
      <div>
        <div className="mb-1 font-medium">{t("repo_spec_page.implementation_tasks")}</div>
        <p className="mb-2 text-muted-foreground">{t("repo_spec_page.implementation_tasks_note")}</p>
        <TaskProgressBar done={done} total={detail.tasks.length} />
      </div>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm">
        <label className="inline-flex cursor-pointer items-center gap-2">
          <Checkbox checked={view.hideDone} onCheckedChange={(checked) => change({ hideDone: checked === true })} />
          {t("repo_spec_page.task.hide_done")}
        </label>
        <Select value={view.show} onValueChange={(value) => change({ show: value as ShowFilter })}>
          <SelectTrigger size="sm" className="h-8 w-auto min-w-0 text-xs" aria-label={t("repo_spec_page.task.show_label")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {SHOW_FILTERS.map((show) => (
              <SelectItem key={show} value={show} disabled={verdictsUnavailable && (show === "red" || show === "green")}>
                {showLabel[show]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <span className="text-xs text-muted-foreground" aria-live="polite">
          {hidden > 0 ? t("repo_spec_page.task.hidden_count", { hidden, total: detail.tasks.length }) : ""}
        </span>
        {verdicts?.state === "unavailable" && <span className="text-xs text-muted-foreground">{t("repo_spec_page.task.verdicts_unavailable")}</span>}
      </div>

      {shown.length === 0 ? (
        <p className="rounded-lg border px-3 py-6 text-center text-sm text-muted-foreground">{t("repo_spec_page.task.none_match")}</p>
      ) : (
        <div className="overflow-x-auto rounded-lg border">
          <table className="w-full min-w-[44rem] text-sm">
            <thead className="border-b bg-muted/40 text-left text-xs text-muted-foreground">
              <tr>
                <th className="w-14 px-3 py-2 font-medium">{t("repo_spec_page.task.col_number")}</th>
                <th className="px-3 py-2 font-medium">{t("repo_spec_page.task.col_description")}</th>
                <th className="w-28 px-3 py-2 font-medium">{t("repo_spec_page.task.col_depends")}</th>
                <th className="w-28 px-3 py-2 font-medium">{t("repo_spec_page.task.col_executor")}</th>
                <th className="w-36 px-3 py-2 font-medium">{t("repo_spec_page.task.col_evidence")}</th>
                <th className="w-40 px-3 py-2 font-medium">{t("repo_spec_page.task.col_status")}</th>
              </tr>
            </thead>
            <tbody className="divide-y">
              {shown.map((row, index) => (
                <TaskRow
                  key={`${row.number ?? "task"}-${index}`}
                  detail={detail}
                  task={row.task}
                  adopted={row.adopted}
                  status={row.status}
                  verdict={row.verdict}
                  focused={view.focus !== null && row.number === view.focus}
                  outsideFilter={row.outsideFilter}
                  allRows={rows}
                  accepted={adoptedTasks ? row.adopted.length > 0 : undefined}
                  lineRef={searchParams.get("ref")}
                  dependencyTo={(number) => ({ search: searchWithTaskView(searchParams, { ...view, focus: number }) })}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

function TaskRow({
  detail,
  task,
  adopted,
  status,
  verdict,
  focused,
  outsideFilter,
  allRows,
  accepted,
  dependencyTo,
  lineRef,
}: {
  detail: SpecChangeInfo;
  task: Task;
  adopted: Adopted[];
  status: ReturnType<typeof taskStatus>;
  verdict: Verdict;
  focused: boolean;
  outsideFilter: boolean;
  allRows: readonly { number: string | null }[];
  /// Whether the task is in a repository's queue; `undefined` while the queue has not been read.
  accepted: boolean | undefined;
  dependencyTo: (number: string) => { search: string };
  lineRef: string | null;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const description = taskDescription(task);
  const long = isLongDescription(description);
  const evidence = task.evidence ?? [];
  const dependencies = task.depends_on ?? [];
  return (
    <tr
      id={task.number ? taskDomId(task.number) : undefined}
      data-task-number={task.number ?? undefined}
      aria-current={focused ? "true" : undefined}
      className={`align-top ${focused ? "bg-amber-50 outline outline-1 -outline-offset-1 outline-amber-400 dark:bg-amber-500/10 dark:outline-amber-500/40" : ""}`}
    >
      <td className="px-3 py-2.5 text-xs tabular-nums">
        {task.number ? (
          <RefTrigger target={{ kind: "task", slug: detail.slug, number: task.number }} card={taskCard({ number: task.number, status, accepted, verdict })} className="text-muted-foreground">
            {task.number}
          </RefTrigger>
        ) : null}
      </td>
      <td className="px-3 py-2.5">
        <p className={`whitespace-pre-wrap ${long && !expanded ? "line-clamp-3" : ""}`}>{description}</p>
        {long && (
          <button type="button" onClick={() => setExpanded((v) => !v)} aria-expanded={expanded} className="mt-0.5 text-xs text-primary hover:underline">
            {expanded ? t("repo_spec_page.task.show_less") : t("repo_spec_page.task.show_more")}
          </button>
        )}
        {outsideFilter && (
          <Badge variant="outline" className="mt-1 text-[10px]">
            {t("repo_spec_page.task.outside_filter")}
          </Badge>
        )}
        <ServiceData detail={detail} task={task} adopted={adopted} />
      </td>
      <td className="px-3 py-2.5 text-xs">
        {dependencies.length === 0 ? (
          <span className="text-muted-foreground">—</span>
        ) : (
          <span className="flex flex-wrap gap-x-2 gap-y-0.5">
            {dependencies.map((dependency) =>
              dependencyIsRow(dependency, allRows) ? (
                <Link key={dependency} to={dependencyTo(dependency)} className="font-mono text-primary hover:underline" title={t("repo_spec_page.task.go_to", { number: dependency })}>
                  {dependency}
                </Link>
              ) : (
                <span key={dependency} className="font-mono text-muted-foreground">
                  {dependency}
                </span>
              )
            )}
          </span>
        )}
      </td>
      <td className="px-3 py-2.5 text-xs">
        {task.model ? (
          <span title={t("repo_spec_page.task.executor_hint")}>{task.model}</span>
        ) : (
          <span className="text-muted-foreground">—</span>
        )}
      </td>
      <td className="px-3 py-2.5 text-xs">
        {evidence.length === 0 ? (
          <span className="text-muted-foreground">—</span>
        ) : (
          <span className="flex flex-col gap-0.5">
            {evidence.map((path) => (
              <Link key={path} to={{ pathname: `/repos/${detail.source_repo_id}/blob/${path}`, search: lineRef ? new URLSearchParams({ ref: lineRef }).toString() : "" }} className="truncate font-mono text-primary hover:underline" title={path}>
                {path.slice(path.lastIndexOf("/") + 1)}
              </Link>
            ))}
          </span>
        )}
      </td>
      <td className="px-3 py-2.5">
        <div className="flex flex-col items-start gap-1">
          <TaskStatusBadge status={status} />
          {verdict !== "none" && (
            <Badge variant="outline" className={`text-[10px] ${verdict === "red" ? "border-red-300 text-red-700 dark:border-red-500/40 dark:text-red-300" : "border-emerald-300 text-emerald-700 dark:border-emerald-500/40 dark:text-emerald-300"}`}>
              {verdict === "red" ? t("repo_spec_page.task.verdict_red") : t("repo_spec_page.task.verdict_green")}
            </Badge>
          )}
        </div>
      </td>
    </tr>
  );
}

function ServiceData({ detail, task, adopted }: { detail: SpecChangeInfo; task: Task; adopted: Adopted[] }) {
  const { t } = useTranslation();
  return (
    <details className="mt-1 text-xs text-muted-foreground">
      <summary className="inline-flex cursor-pointer select-none items-center gap-1 hover:text-foreground">
        <ChevronRight className="size-3 [details[open]_&]:hidden" aria-hidden="true" />
        <ChevronDown className="hidden size-3 [details[open]_&]:block" aria-hidden="true" />
        {t("repo_spec_page.task.service_data")}
      </summary>
      {adopted.length > 0 && (
        <ul className="mt-1.5 flex flex-col gap-1">
          {adopted.map(({ repoId, repositoryChangeId, task: adoptedTask }) => (
            <li key={adoptedTask.id} className="flex flex-wrap items-center gap-2">
              <Badge variant="outline" className="text-[10px]">{adoptedTask.status}</Badge>
              <Link to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(adoptedTask.id)}`} className="text-primary hover:underline">
                {t("repo_spec_page.open_in_agent_activity")}
              </Link>
              <Link to={`/repos/${repoId}/changes/${repositoryChangeId}/view`} className="text-primary hover:underline">
                {t("repo_spec_page.open_change_view")}
              </Link>
            </li>
          ))}
        </ul>
      )}
      <dl className="mt-1.5 grid grid-cols-[7rem_minmax(0,1fr)] gap-x-3 gap-y-1">
        {task.model && (
          <>
            <dt>{t("repo_spec_page.task.model_declared")}</dt>
            <dd className="text-foreground">{task.model}{task.model_note ? ` ${task.model_note}` : ""}</dd>
          </>
        )}
        {task.requirements?.length ? (
          <>
            <dt>{t("repo_spec_page.task.requirements")}</dt>
            <dd className="flex flex-wrap gap-x-2 text-foreground">
              {task.requirements.map((id) => (
                <RefTrigger key={id} target={{ kind: "requirement", id }} card={requirementCard({ id, change: detail.deltas.some((d) => d.requirement_key === id) ? detail.slug : undefined })}>
                  {id}
                </RefTrigger>
              ))}
            </dd>
          </>
        ) : null}
        {task.proof && (
          <>
            <dt>{t("repo_spec_page.task.proof")}</dt>
            <dd className="text-foreground">{task.proof}</dd>
          </>
        )}
        {task.trap && (
          <>
            <dt>{t("repo_spec_page.task.trap")}</dt>
            <dd className="text-foreground">{task.trap}</dd>
          </>
        )}
        <dt>{t("repo_spec_page.task.source_line")}</dt>
        <dd className="whitespace-pre-wrap break-words font-mono text-[11px] text-foreground">{task.text}</dd>
      </dl>
    </details>
  );
}
