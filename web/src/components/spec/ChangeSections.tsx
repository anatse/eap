import { Bot, CheckCircle2, GitCommit } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import type { AgentActivityEntry, SpecChangeAdoptedTask, SpecChangeInfo, SpecChangeTasks } from "@/api";
import { Markdown } from "@/components/Markdown";
import { Badge } from "@/components/ui/badge";
import { AdoptedTaskStatusIcon, ChangeTaskProgressIcon } from "./ChangeProgress";
import { getChangeTaskProgress } from "./taskProgress";

/// Sections of one change, each a block of its own so the navigator can open a
/// single artifact (proposal, tasks, one capability's deltas) and the history
/// list can still show them all in a row (`SpecChangeDetail`).

function taskProgressOf(detail: SpecChangeInfo) {
  const done = detail.tasks.filter((task) => task.done).length;
  return { done, progress: getChangeTaskProgress({ task_count: detail.tasks.length, completed_task_count: done }) };
}

/// What the platform recorded for the change's source commit: shown only when
/// there is something, an empty "0 actions" box is noise.
export function AgentActions({ detail, agentActivity }: { detail: SpecChangeInfo; agentActivity: AgentActivityEntry[] }) {
  const { t } = useTranslation();
  if (agentActivity.length === 0) return null;
  return (
    <div className="rounded-lg border bg-muted/20 p-3">
      <div className="flex flex-wrap items-center gap-2 font-medium">
        <Bot className="size-4 text-muted-foreground" />
        {t("repo_spec_page.agent_traceability")}
        <Badge variant="outline" className="text-[10px]">{agentActivity.length}</Badge>
      </div>
      <p className="mt-1 text-muted-foreground">{t("repo_spec_page.agent_traceability_note")}</p>
      <ul className="mt-2 flex flex-col gap-1.5">
        {agentActivity.map((entry) => (
          <li key={`${entry.action}-${entry.resource_ref}`} className="flex flex-wrap items-center gap-2">
            <CheckCircle2 className="size-3.5 text-green-700" />
            <span>{t(`agent_activity_page.actions.${entry.action}.title`, { defaultValue: entry.action })}</span>
            {entry.outcome && <Badge variant="outline" className="text-[10px]">{entry.outcome}</Badge>}
            {entry.decision_title && <span className="text-muted-foreground">— {entry.decision_title}</span>}
            <Link
              to={`/repos/${detail.source_repo_id}/agent-activity?action=${encodeURIComponent(entry.action)}&resource_ref=${encodeURIComponent(entry.resource_ref)}`}
              className="text-primary hover:underline"
            >
              {t("repo_spec_page.open_in_agent_activity")}
            </Link>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function ChangeSummary({ detail, agentActivity }: { detail: SpecChangeInfo; agentActivity: AgentActivityEntry[] }) {
  const { t } = useTranslation();
  const { done, progress } = taskProgressOf(detail);
  return (
    <>
      <div className="flex flex-wrap gap-x-5 gap-y-1 text-muted-foreground">
        <span>{t("repo_spec_page.created_from")}: <Link to={`/repos/${detail.source_repo_id}/commits/${detail.created_from_sha}`} className="font-mono text-primary hover:underline">{detail.created_from_sha.slice(0, 10)}</Link></span>
        <span>{t("repo_spec_page.affected_repositories")}: {detail.scope.length}</span>
        <span className="inline-flex items-center gap-1.5">
          {progress.kind === "completed" && <CheckCircle2 className="size-3.5 text-emerald-600" aria-hidden="true" />}
          {t("repo_spec_page.tasks_progress", { done, total: detail.tasks.length })}
        </span>
      </div>
      <AgentActions detail={detail} agentActivity={agentActivity} />
    </>
  );
}

export function ChangeProposal({ detail }: { detail: SpecChangeInfo }) {
  const { t } = useTranslation();
  if (!detail.proposal) return null;
  return (
    <div>
      <div className="mb-1 font-medium">{t("repo_spec_page.proposal")}</div>
      <Markdown className="text-sm" repoId={detail.source_repo_id}>
        {detail.proposal}
      </Markdown>
    </div>
  );
}

/// `capability` limits the list to one capability's deltas (the navigator's
/// `changes/<slug>/specs/<capability>` node); without it all deltas show.
export function ChangeDeltas({ detail, capability }: { detail: SpecChangeInfo; capability?: string }) {
  const { t } = useTranslation();
  const { progress } = taskProgressOf(detail);
  const deltas = capability ? detail.deltas.filter((d) => d.capability_key === capability) : detail.deltas;
  if (deltas.length === 0) return null;
  return (
    <div>
      <div className="mb-1 font-medium">{t("repo_spec_page.deltas")}</div>
      <p className="mb-2 text-muted-foreground">{t("repo_spec_page.requirement_progress_note")}</p>
      <div className="flex flex-col gap-1.5">
        {deltas.map((delta, index) => (
          <div key={`${delta.requirement_key}-${index}`} className="rounded border p-2">
            <div className="flex flex-wrap items-center gap-2">
              {progress.kind !== "unknown" && progress.kind !== "no_tasks" && (
                <span className="inline-flex items-center gap-1" title={progress.kind === "completed" ? t("repo_spec_page.requirement_completed_title") : t("repo_spec_page.requirement_in_progress_title")}>
                  <ChangeTaskProgressIcon progress={progress} />
                </span>
              )}
              <Badge variant="outline" className="text-[10px]">{delta.operation}</Badge>
              <code className="font-mono text-[11px]">{delta.requirement_key}</code>
              <span className="font-medium">{delta.name}</span>
            </div>
            {delta.text && <p className="mt-1 whitespace-pre-wrap text-muted-foreground">{delta.text}</p>}
          </div>
        ))}
      </div>
    </div>
  );
}

export function ChangeTasks({ detail, adoptedTasks }: { detail: SpecChangeInfo; adoptedTasks: SpecChangeTasks | null }) {
  const { t } = useTranslation();
  if (detail.tasks.length === 0) return null;
  // User-reported: "restore the history from a spec task -- agent actions,
  // the list of MRs" -- but a separate "Adopted tasks" box next to this
  // same checklist went unnoticed ("не понял где находится adopted
  // tasks? Задачи реализации в спеке - это просто список"). Fold the real
  // per-repository queue (`adoptedTasks`, real `agent_task` rows) straight
  // into the "Задачи реализации" list itself instead, joined by the real
  // `spec_change_task` id both sides carry.
  const adoptedByTaskId = new Map<string, { repoId: string; repositoryChangeId: string; task: SpecChangeAdoptedTask }[]>();
  for (const repo of adoptedTasks?.repositories ?? []) {
    for (const task of repo.tasks) {
      if (!task.spec_change_task_id) continue;
      const existing = adoptedByTaskId.get(task.spec_change_task_id);
      const entry = { repoId: repo.repo_id, repositoryChangeId: repo.repository_change_id, task };
      if (existing) existing.push(entry);
      else adoptedByTaskId.set(task.spec_change_task_id, [entry]);
    }
  }
  return (
    <div>
      <div className="mb-1 font-medium">{t("repo_spec_page.implementation_tasks")}</div>
      <p className="mb-2 text-muted-foreground">{t("repo_spec_page.implementation_tasks_note")}</p>
      <ul className="flex flex-col gap-1.5">
        {detail.tasks.map((task, index) => {
          const adopted = task.id ? adoptedByTaskId.get(task.id) : undefined;
          return (
            <li key={`${task.number ?? "task"}-${index}`} className="flex flex-col gap-1">
              <div className="flex items-start gap-1.5">
                {task.done ? <CheckCircle2 className="mt-0.5 size-3.5 text-emerald-600" /> : <GitCommit className="mt-0.5 size-3.5 text-muted-foreground" />}
                <span className={task.done ? "text-muted-foreground line-through" : ""}>{task.number && `${task.number} `}{task.text}</span>
              </div>
              {adopted && adopted.length > 0 && (
                <ul className="ml-5 flex flex-col gap-1">
                  {adopted.map(({ repoId, repositoryChangeId, task: adoptedTask }) => (
                    <li key={adoptedTask.id} className="flex flex-wrap items-center gap-2 text-muted-foreground">
                      <AdoptedTaskStatusIcon status={adoptedTask.status} />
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
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export function ChangeWorkspaces({ detail }: { detail: SpecChangeInfo }) {
  const { t } = useTranslation();
  if ((detail.workspaces?.length ?? 0) === 0) return null;
  return (
    <div>
      <div className="mb-1 font-medium">{t("repo_spec_page.workspaces")}</div>
      <p className="mb-2 text-muted-foreground">{t("repo_spec_page.workspaces_note")}</p>
      <div className="flex flex-col gap-2">
        {(detail.workspaces ?? []).map((workspace) => (
          <div key={workspace.id} className="rounded border p-2">
            <div className="flex flex-wrap items-center gap-2">
              <code className="font-mono text-[11px]">{workspace.workspace_key}</code>
              <Badge variant="outline" className="text-[10px]">{workspace.status}</Badge>
              {workspace.readiness && (
                <Badge variant={workspace.readiness === "MERGED" ? "default" : "outline"} className="text-[10px]">
                  {t("repo_spec_page.readiness")}: {workspace.readiness}
                </Badge>
              )}
            </div>
            <ul className="mt-1.5 flex flex-col gap-1">
              {workspace.repositories.map((repo) => (
                <li key={repo.repo_id} className="flex flex-wrap items-center gap-2">
                  <Link to={`/repos/${repo.repo_id}/tree`} className="font-mono text-primary hover:underline">
                    {repo.branch_name}
                  </Link>
                  <Badge variant="outline" className="text-[10px]">{repo.branch_status}</Badge>
                  {repo.branch_error && <span className="text-destructive">{repo.branch_error}</span>}
                  {repo.merge_request_id ? (
                    <>
                      <Badge variant="outline" className="text-[10px]">{t("repo_spec_page.merge_request")}: {repo.mr_status}</Badge>
                      {repo.merge_request_status && (
                        <Link to={`/repos/${repo.merge_request_target_repo_id}/merge-requests/${repo.merge_request_id}`} className="text-primary hover:underline">
                          {repo.merge_request_status} → {repo.merge_request_target_branch}
                        </Link>
                      )}
                      {repo.mr_error && <span className="text-destructive">{repo.mr_error}</span>}
                    </>
                  ) : (
                    <span className="text-muted-foreground">{t("repo_spec_page.no_merge_request_yet")}</span>
                  )}
                </li>
              ))}
            </ul>
            {workspace.outstanding && workspace.outstanding.length > 0 && (
              <ul className="mt-1.5 flex flex-col gap-1 border-t pt-1.5">
                {workspace.outstanding.map((entry) => (
                  <li key={entry.repo_id} className="flex flex-wrap items-start gap-2">
                    <Link to={`/repos/${entry.repo_id}/tree`} className="font-mono text-primary hover:underline">
                      {entry.repo_id.slice(0, 8)}…
                    </Link>
                    <Badge variant="outline" className="text-[10px]">{entry.state}</Badge>
                    {entry.reasons.length > 0 && <span className="text-muted-foreground">{entry.reasons.join("; ")}</span>}
                  </li>
                ))}
              </ul>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}

/// Everything about one change in a single column -- what the history rows
/// show when expanded.
export function SpecChangeDetail({
  detail,
  agentActivity,
  adoptedTasks,
}: {
  detail: SpecChangeInfo;
  agentActivity: AgentActivityEntry[];
  adoptedTasks: SpecChangeTasks | null;
}) {
  return (
    <div className="flex flex-col gap-3 text-xs">
      <ChangeSummary detail={detail} agentActivity={agentActivity} />
      <ChangeProposal detail={detail} />
      <ChangeDeltas detail={detail} />
      <ChangeTasks detail={detail} adoptedTasks={adoptedTasks} />
      <ChangeWorkspaces detail={detail} />
    </div>
  );
}
