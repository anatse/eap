import { useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import type { SpecChangeAdoptedTask, SpecChangeInfo, SpecChangeTasks } from "@/api";
import { Badge } from "@/components/ui/badge";
import { TaskProgressBar, TaskStatusBadge } from "./StatusBadges";
import { isLongDescription, taskDescription, taskStatus } from "./taskView";

type Adopted = { repoId: string; repositoryChangeId: string; task: SpecChangeAdoptedTask };

/// The checklist of a change. A row shows the number, the description the server cleaned out
/// of the line (REQ-SVW-001) and the status. Model, requirements, dependencies, evidence and
/// the raw line are service data: they sit one click away, in the row's own disclosure, so
/// nothing is thrown away (the full inspector is a later task).
export function TaskList({ detail, adoptedTasks }: { detail: SpecChangeInfo; adoptedTasks: SpecChangeTasks | null }) {
  const { t } = useTranslation();
  const adoptedByTaskId = new Map<string, Adopted[]>();
  for (const repo of adoptedTasks?.repositories ?? []) {
    for (const task of repo.tasks) {
      if (!task.spec_change_task_id) continue;
      const entry = { repoId: repo.repo_id, repositoryChangeId: repo.repository_change_id, task };
      adoptedByTaskId.set(task.spec_change_task_id, [...(adoptedByTaskId.get(task.spec_change_task_id) ?? []), entry]);
    }
  }
  const done = detail.tasks.filter((task) => task.done).length;
  return (
    <div className="flex flex-col gap-3">
      <div>
        <div className="mb-1 font-medium">{t("repo_spec_page.implementation_tasks")}</div>
        <p className="mb-2 text-muted-foreground">{t("repo_spec_page.implementation_tasks_note")}</p>
        <TaskProgressBar done={done} total={detail.tasks.length} />
      </div>
      <ul className="flex flex-col divide-y rounded-lg border">
        {detail.tasks.map((task, index) => {
          const adopted = task.id ? (adoptedByTaskId.get(task.id) ?? []) : [];
          return <TaskRow key={`${task.number ?? "task"}-${index}`} task={task} adopted={adopted} />;
        })}
      </ul>
    </div>
  );
}

function TaskRow({ task, adopted }: { task: SpecChangeInfo["tasks"][number]; adopted: Adopted[] }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const description = taskDescription(task);
  const long = isLongDescription(description);
  const status = taskStatus(task, adopted.map((a) => a.task));
  return (
    <li className="flex flex-col gap-1.5 px-3 py-2.5 text-sm">
      <div className="flex items-start gap-3">
        <span className="w-9 shrink-0 pt-0.5 font-mono text-xs tabular-nums text-muted-foreground">{task.number ?? ""}</span>
        <div className="min-w-0 flex-1">
          <p className={`whitespace-pre-wrap ${long && !expanded ? "line-clamp-3" : ""}`}>{description}</p>
          {long && (
            <button type="button" onClick={() => setExpanded((v) => !v)} aria-expanded={expanded} className="mt-0.5 text-xs text-primary hover:underline">
              {expanded ? t("repo_spec_page.task.show_less") : t("repo_spec_page.task.show_more")}
            </button>
          )}
        </div>
        <TaskStatusBadge status={status} />
      </div>
      <details className="ml-12 text-xs text-muted-foreground">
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
        <dl className="mt-1.5 grid grid-cols-[8rem_minmax(0,1fr)] gap-x-3 gap-y-1">
          {task.model && (
            <>
              <dt>{t("repo_spec_page.task.model_declared")}</dt>
              <dd className="text-foreground">{task.model}{task.model_note ? ` ${task.model_note}` : ""}</dd>
            </>
          )}
          {task.requirements?.length ? (
            <>
              <dt>{t("repo_spec_page.task.requirements")}</dt>
              <dd className="font-mono text-foreground">{task.requirements.join(", ")}</dd>
            </>
          ) : null}
          {task.depends_on?.length ? (
            <>
              <dt>{t("repo_spec_page.task.depends_on")}</dt>
              <dd className="font-mono text-foreground">{task.depends_on.join(", ")}</dd>
            </>
          ) : null}
          {task.evidence?.length ? (
            <>
              <dt>{t("repo_spec_page.task.evidence")}</dt>
              <dd className="break-all font-mono text-foreground">{task.evidence.join(", ")}</dd>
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
    </li>
  );
}
