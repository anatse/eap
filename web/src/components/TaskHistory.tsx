import { useEffect, useState } from "react";
import { History } from "lucide-react";
import { useTranslation } from "react-i18next";
import { getTaskHistory, type TaskHistoryEvent } from "@/api";
import { RunJournal } from "@/components/RunJournal";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/// REQ-ATH-002: the history of a task in time order, over all its runs. The history comes from the task; the detailed journal of a run is
/// opened from its event and is read through the run, so the rights to read the run decide who sees a prompt.
function detail(event: TaskHistoryEvent, t: (key: string, options?: Record<string, unknown>) => string): string {
  const data = event.data;
  const text = (key: string) => (typeof data[key] === "string" ? (data[key] as string) : null);
  const parts: string[] = [];
  const reason = text("reason");
  if (reason) parts.push(reason);
  const profile = text("profile_id");
  if (profile) parts.push(t("task_history.profile", { profile }));
  const failure = text("failure_class");
  if (failure) parts.push(failure);
  const outcome = text("outcome") ?? text("status");
  if (outcome && event.kind === "run_finished") parts.push(outcome);
  return parts.join(" · ");
}

function RunEventJournal({ repoId, event }: { repoId: string; event: TaskHistoryEvent }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const mark = event.journal;
  if (!event.run_id || !mark) return null;
  if (mark.state === "not_written") {
    return <p className="mt-0.5 text-muted-foreground" data-testid={`history-no-journal-${event.seq}`}>{mark.enabled ? t("task_history.journal_gone") : t("task_history.journal_off")}</p>;
  }
  return (
    <div className="mt-0.5">
      <Button type="button" variant="outline" size="sm" onClick={() => setOpen((value) => !value)} data-testid={`history-journal-toggle-${event.seq}`}>
        {open ? t("task_history.hide_journal") : t("task_history.show_journal", { count: mark.entries })}
      </Button>
      {open && <RunJournal repoId={repoId} run={{ id: event.run_id }} />}
    </div>
  );
}

function DiagnosticDetails({ event }: { event: NonNullable<TaskHistoryEvent["diagnostic"]> }) {
  const { t } = useTranslation();
  return (
    <dl className="mt-1 grid gap-x-3 gap-y-0.5 sm:grid-cols-[auto_1fr]" data-testid={`history-diagnostic-${event.seq}`}>
      <dt className="text-muted-foreground">{t("task_history.diagnostic_code")}</dt><dd>{event.code}</dd>
      <dt className="text-muted-foreground">{t("task_history.diagnostic_stage")}</dt><dd>{event.stage}</dd>
      <dt className="text-muted-foreground">{t("task_history.diagnostic_progress")}</dt>
      <dd>{event.last_progress_at ? new Date(event.last_progress_at).toLocaleString() : t("task_history.diagnostic_unknown")}</dd>
      <dt className="text-muted-foreground">{t("task_history.diagnostic_next_action")}</dt><dd>{event.next_action}</dd>
      {event.retry_at && <><dt className="text-muted-foreground">{t("task_history.diagnostic_retry_at")}</dt><dd>{new Date(event.retry_at).toLocaleString()}</dd></>}
      <dt className="text-muted-foreground">{t("task_history.diagnostic_retryable")}</dt><dd>{t(event.retryable ? "task_history.yes" : "task_history.no")}</dd>
    </dl>
  );
}

export function TaskHistoryPanel({ repoId, taskId }: { repoId: string; taskId: string }) {
  const { t } = useTranslation();
  const [events, setEvents] = useState<TaskHistoryEvent[]>([]);
  const [dispatchEvaluation, setDispatchEvaluation] = useState<Awaited<ReturnType<typeof getTaskHistory>>["dispatch_evaluation"]>(null);
  const [next, setNext] = useState<number | null>(null);
  const [error, setError] = useState(false);
  const [loading, setLoading] = useState(true);

  async function load(after: number) {
    setLoading(true);
    try {
      const page = await getTaskHistory(repoId, taskId, after);
      setEvents((previous) => (after === 0 ? page.events : [...previous, ...page.events]));
      setDispatchEvaluation(page.dispatch_evaluation ?? null);
      setNext(page.next_after_seq);
      setError(false);
    } catch {
      setError(true);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    setEvents([]);
    void load(0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, taskId]);

  return (
    <div className="text-xs" data-testid="task-history">
      {error && <p className="text-destructive">{t("task_history.load_error")}</p>}
      {!error && loading && events.length === 0 && <p className="text-muted-foreground">{t("task_history.loading")}</p>}
      {!error && !loading && events.length === 0 && <p className="text-muted-foreground">{t("task_history.empty")}</p>}
      {!error && dispatchEvaluation && <section className="mb-2 rounded border p-2" data-testid="task-dispatch-evaluation">
        <p className="font-medium">{t("task_history.dispatch_reason")}: {t(`task_history.dispatch_reasons.${dispatchEvaluation.reason}`, dispatchEvaluation.reason)}</p>
        {dispatchEvaluation.excluded_candidates.length > 0 && <ul className="mt-1 list-disc pl-5">
          {dispatchEvaluation.excluded_candidates.map(({ reason, count }) => <li key={reason}>{t(`task_history.excluded_reasons.${reason}`, reason)}: {count}</li>)}
        </ul>}
      </section>}
      <ol className="flex flex-col gap-2">
        {events.map((event) => (
          <li key={event.seq} className="rounded border p-1.5" data-testid={`history-event-${event.seq}`}>
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant={event.kind === "run_finished" && event.data.status === "failed" ? "destructive" : "secondary"}>{t(`task_history.kinds.${event.kind}`, event.kind)}</Badge>
              <span className="text-muted-foreground">{new Date(event.recorded_at).toLocaleString()}</span>
              {event.actor && <span className="text-muted-foreground">{event.actor}</span>}
            </div>
            {detail(event, t) && <p className="mt-0.5 break-words">{detail(event, t)}</p>}
            {event.diagnostic && <DiagnosticDetails event={event.diagnostic} />}
            <RunEventJournal repoId={repoId} event={event} />
          </li>
        ))}
      </ol>
      {next !== null && (
        <Button type="button" variant="outline" size="sm" className="mt-2" disabled={loading} onClick={() => void load(next)}>
          {t("task_history.more")}
        </Button>
      )}
    </div>
  );
}

/// The «History» entry of a task row: opens the history in a wide dialog, because a round of a run is wider than a popover.
export function TaskHistoryBadge({ repoId, taskId }: { repoId: string; taskId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Badge variant="outline" className="cursor-pointer gap-1 text-xs" role="button" tabIndex={0} onClick={() => setOpen(true)} onKeyDown={(e) => e.key === "Enter" && setOpen(true)} data-testid={`task-history-open-${taskId}`}>
        <History className="size-3" />
        {t("task_history.badge")}
      </Badge>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="max-h-[85vh] max-w-3xl overflow-y-auto">
          <DialogHeader>
            <DialogTitle>{t("task_history.title")}</DialogTitle>
          </DialogHeader>
          {open && <TaskHistoryPanel repoId={repoId} taskId={taskId} />}
        </DialogContent>
      </Dialog>
    </>
  );
}
