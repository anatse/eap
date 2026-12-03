import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import type { ChangeViewInfo, ProductProcessExecution } from "@/api";
import { cn } from "@/lib/utils";
import { countBy, describeCounts, shortId, splitTasks, statusTone, type Tone } from "./changeSummary";

const TONE_CLASS: Record<Tone, string> = {
  ok: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
  active: "bg-amber-500/15 text-amber-600 dark:text-amber-400",
  bad: "bg-red-500/15 text-red-600 dark:text-red-400",
  neutral: "bg-muted text-muted-foreground",
};

export function StatusChip({ status }: { status: string }) {
  return <span className={cn("inline-flex shrink-0 items-center rounded-md px-2 py-0.5 text-xs", TONE_CLASS[statusTone(status)])}>{status.replace(/_/g, " ")}</span>;
}

export function Id({ value, className }: { value: string; className?: string }) {
  return <span className={cn("font-mono text-[11px] text-muted-foreground", className)} title={value}>{shortId(value)}</span>;
}

function Empty({ children }: { children: ReactNode }) {
  return <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">{children}</p>;
}

/** A strip with one segment per status, widths by count, and the legend under it. */
export function StatusStrip({ counts }: { counts: [string, number][] }) {
  const total = counts.reduce((n, [, c]) => n + c, 0);
  if (total === 0) return null;
  const color: Record<Tone, string> = { ok: "bg-emerald-500", active: "bg-amber-500", bad: "bg-red-500", neutral: "bg-muted-foreground/40" };
  return (
    <div className="space-y-2">
      <div className="flex h-2 gap-0.5 overflow-hidden rounded-full" role="img" aria-label={describeCounts(counts)}>
        {counts.map(([status, count]) => <span key={status} className={color[statusTone(status)]} style={{ flexGrow: count, flexBasis: 0 }} />)}
      </div>
      <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {counts.map(([status, count]) => (
          <li key={status} className="flex items-center gap-1.5"><span className={cn("size-1.5 rounded-full", color[statusTone(status)])} />{status.replace(/_/g, " ")} · {count}</li>
        ))}
      </ul>
    </div>
  );
}

type Task = ChangeViewInfo["tasks"][number];

export function TaskRow({ task, repoId, executions, commandingId, onAttach }: { task: Task; repoId: string; executions: ProductProcessExecution[]; commandingId: string | null; onAttach: (taskId: string, executionId: string) => void }) {
  const { t } = useTranslation();
  return (
    <li className="flex items-start gap-3 py-2.5" data-testid="task-row">
      <StatusChip status={task.status} />
      <div className="min-w-0 flex-1">
        <Link to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(task.id)}`} className="line-clamp-2 text-sm hover:underline" title={task.title}>{task.title}</Link>
        <p className="mt-0.5 flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
          <Id value={task.id} />
          <span>{task.product_process_execution_id ? t("change_view.in_process") : t("change_view.outside_process")}</span>
          {task.blocked_reason && <span className="text-amber-600 dark:text-amber-400">{task.blocked_reason}</span>}
        </p>
      </div>
      {!task.product_process_execution_id && executions.map((execution) => (
        <button key={execution.id} type="button" className="shrink-0 rounded-md border px-2 py-1 text-xs hover:bg-muted disabled:opacity-50" disabled={commandingId === task.id || execution.status !== "active"} onClick={() => onAttach(task.id, execution.id)}>
          Связать с {execution.process_slug}
        </button>
      ))}
    </li>
  );
}

export function TasksTab({ tasks, repoId, executions, commandingId, onAttach }: { tasks: Task[]; repoId: string; executions: ProductProcessExecution[]; commandingId: string | null; onAttach: (taskId: string, executionId: string) => void }) {
  const { t } = useTranslation();
  const { open, done } = splitTasks(tasks);
  if (tasks.length === 0) return <Empty>{t("change_view.no_tasks")}</Empty>;
  const row = (task: Task) => <TaskRow key={task.id} task={task} repoId={repoId} executions={executions} commandingId={commandingId} onAttach={onAttach} />;
  return (
    <div className="space-y-4">
      <StatusStrip counts={countBy(tasks, (task) => task.status)} />
      {open.length > 0 && <ul className="divide-y rounded-xl border px-4" data-testid="open-tasks">{open.map(row)}</ul>}
      {done.length > 0 && (
        <details className="rounded-xl border px-4 py-3" data-testid="done-tasks">
          <summary className="cursor-pointer text-sm text-muted-foreground select-none">{t("change_view.done_tasks", { count: done.length })}</summary>
          <ul className="mt-2 divide-y">{done.map(row)}</ul>
        </details>
      )}
    </div>
  );
}

export function RunsTab({ runs, repoId }: { runs: ChangeViewInfo["runs"]; repoId: string }) {
  const { t } = useTranslation();
  if (runs.length === 0) return <Empty>{t("change_view.no_runs")}</Empty>;
  const unknown = (value: number | null) => (value === null ? <span title={t("change_view.not_reported")}>—</span> : value);
  return (
    <div className="space-y-4">
      <StatusStrip counts={countBy(runs, (run) => run.status)} />
      <div className="overflow-x-auto rounded-xl border">
        <table className="w-full text-sm">
          <thead className="bg-muted/40 text-left text-[11px] tracking-wider text-muted-foreground uppercase">
            <tr><th className="px-4 py-2 font-semibold">{t("change_view.col_status")}</th><th className="px-4 py-2 font-semibold">{t("change_view.col_model")}</th><th className="px-4 py-2 text-right font-semibold">{t("change_view.col_in")}</th><th className="px-4 py-2 text-right font-semibold">{t("change_view.col_out")}</th><th className="px-4 py-2 font-semibold">{t("change_view.col_run")}</th></tr>
          </thead>
          <tbody className="divide-y">
            {runs.map((run) => (
              <tr key={run.id}>
                <td className="px-4 py-2"><StatusChip status={run.status} /></td>
                <td className="px-4 py-2">{run.harness}{run.model_id ? <span className="text-muted-foreground"> · {run.model_id}</span> : ""}</td>
                <td className="px-4 py-2 text-right tabular-nums">{unknown(run.input_tokens)}</td>
                <td className="px-4 py-2 text-right tabular-nums">{unknown(run.output_tokens)}</td>
                <td className="px-4 py-2"><Link className="hover:underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(run.id)}`}><Id value={run.id} /></Link>{run.parent_run_id && <span className="text-[11px] text-muted-foreground"> ← <Id value={run.parent_run_id} /></span>}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function Section({ title, count, children }: { title: string; count?: number; children: ReactNode }) {
  return (
    <section className="space-y-2">
      <h3 className="flex items-center gap-2 text-sm font-semibold">{title}{count !== undefined && <span className="rounded-md bg-muted px-1.5 text-[11px] font-normal text-muted-foreground">{count}</span>}</h3>
      {children}
    </section>
  );
}

export function MergeTab({ view, repoId }: { view: ChangeViewInfo; repoId: string }) {
  const { t } = useTranslation();
  const checksByContext = countBy(view.checks, (check) => check.context).map(([context]) => [context, view.checks.filter((check) => check.context === context)] as const);
  if (view.merge_requests.length + view.checks.length + view.dev_evidence.length + view.artifacts.length === 0) return <Empty>{t("change_view.no_mr")}</Empty>;
  return (
    <div className="space-y-6">
      <p className="text-xs text-muted-foreground">{t("change_view.artifacts_count", { count: view.artifacts.length })}</p>
      <Section title={t("change_view.merge_requests")} count={view.merge_requests.length}>
        <StatusStrip counts={countBy(view.merge_requests, (mr) => mr.status)} />
        <ul className="divide-y rounded-xl border px-4">
          {view.merge_requests.map((mr) => (
            <li key={mr.id} className="flex items-start gap-3 py-2.5">
              <StatusChip status={mr.status} />
              <div className="min-w-0 flex-1">
                <Link to={`/repos/${repoId}/merge-requests/${mr.id}`} className="line-clamp-2 text-sm hover:underline" title={mr.title}>{mr.title}</Link>
                <p className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground" title={`${mr.source_branch} → ${mr.target_branch}`}>{mr.source_branch} → {mr.target_branch}</p>
              </div>
              {mr.merge_commit_oid && <span className="font-mono text-[11px] text-muted-foreground" title={mr.merge_commit_oid}>{mr.merge_commit_oid.slice(0, 7)}</span>}
            </li>
          ))}
        </ul>
      </Section>
      {view.checks.length > 0 && (
        <Section title={t("change_view.checks")} count={view.checks.length}>
          <ul className="divide-y rounded-xl border px-4">
            {checksByContext.map(([context, checks]) => (
              <li key={context} className="py-2.5">
                <details>
                  <summary className="flex cursor-pointer flex-wrap items-center gap-2 text-sm select-none">
                    <span className="font-mono text-xs">{context}</span>
                    {countBy(checks, (check) => check.conclusion ?? check.status).map(([status, count]) => <span key={status} className={cn("rounded-md px-2 py-0.5 text-xs", TONE_CLASS[statusTone(status)])}>{status} × {count}</span>)}
                  </summary>
                  <ul className="mt-2 space-y-1 text-xs text-muted-foreground">
                    {checks.map((check) => (
                      <li key={check.id} className="flex items-center gap-2"><StatusChip status={check.conclusion ?? check.status} /><span className="font-mono" title={check.sha}>{check.sha.slice(0, 7)}</span>{check.target_url && <a className="underline" href={check.target_url} target="_blank" rel="noreferrer">{t("change_view.build")}</a>}</li>
                    ))}
                  </ul>
                </details>
              </li>
            ))}
          </ul>
        </Section>
      )}
      {view.dev_evidence.length > 0 && (
        <Section title={t("change_view.dev_evidence")} count={view.dev_evidence.length}>
          <ul className="divide-y rounded-xl border px-4 text-sm">
            {view.dev_evidence.map((session) => (
              <li id={`dev-evidence-${session.id}`} key={session.id} className="space-y-1 py-2.5">
                <p className="flex items-center gap-2"><StatusChip status={session.status} />Dev {session.environment}</p>
                <p className="font-mono text-xs break-all text-muted-foreground">{JSON.stringify(session.actual_versions ?? t("change_view.versions_unknown"))} ({t("change_view.expected")} {JSON.stringify(session.desired_versions)})</p>
                <p className="flex gap-3 text-xs">
                  {session.evidence?.status_url && <a className="underline" href={session.evidence.status_url} target="_blank" rel="noreferrer">{t("change_view.build")}</a>}
                  {session.evidence?.logs_url && <a className="underline" href={session.evidence.logs_url} target="_blank" rel="noreferrer">{t("change_view.log")}</a>}
                </p>
              </li>
            ))}
          </ul>
        </Section>
      )}
    </div>
  );
}

export function CheckpointsTab({ checkpoints, repoId }: { checkpoints: ChangeViewInfo["checkpoints"]; repoId: string }) {
  const { t } = useTranslation();
  if (checkpoints.length === 0) return <Empty>{t("change_view.no_checkpoints")}</Empty>;
  return (
    <div className="space-y-4">
      <StatusStrip counts={countBy(checkpoints, (checkpoint) => checkpoint.state)} />
      <ul className="divide-y rounded-xl border px-4">
        {checkpoints.map((checkpoint) => (
          <li key={checkpoint.id} className="flex flex-wrap items-center gap-3 py-2.5 text-sm">
            <StatusChip status={checkpoint.state} />
            <span className="font-mono text-xs" title={checkpoint.manifest_hash}>{checkpoint.manifest_hash.slice(0, 16)}</span>
            <Link className="text-xs hover:underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(checkpoint.run_id)}`}>{t("change_view.run")} <Id value={checkpoint.run_id} /></Link>
            <time className="ml-auto text-xs text-muted-foreground" dateTime={checkpoint.created_at}>{new Date(checkpoint.created_at).toLocaleString()}</time>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function ConversationTab({ conversations, repoId }: { conversations: ChangeViewInfo["conversations"]; repoId: string }) {
  const { t } = useTranslation();
  if (conversations.length === 0) return <Empty>{t("change_view.no_conversations")}</Empty>;
  return (
    <ul className="divide-y rounded-xl border px-4">
      {conversations.map((session) => (
        <li key={session.id} className="flex items-center gap-3 py-2.5 text-sm">
          <StatusChip status={session.status} />
          <Link className="hover:underline" to={`/repos/${repoId}/conversations/${session.id}`}>{session.title ?? t("change_view.untitled")}</Link>
          <time className="ml-auto text-xs text-muted-foreground" dateTime={session.updated_at}>{new Date(session.updated_at).toLocaleString()}</time>
        </li>
      ))}
    </ul>
  );
}
