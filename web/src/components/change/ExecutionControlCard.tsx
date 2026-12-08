import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  holdChangeExecution,
  holdTaskExecution,
  releaseChangeExecution,
  releaseTaskExecution,
  type ChangeViewInfo,
} from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

/// SDEL L4 (REQ-SDEL-004/005, REQ-ECU-001): the Owner's Execution Control over the durable execution hold of one change and
/// its tasks. The card only displays the server's effective state and blockers (no eligibility is recomputed here) and calls
/// the existing person-only REST routes. After every action it asks the page to re-read the durable state, so a failed or
/// conflicting call never turns into a false "released" on screen.
export function ExecutionControlCard({
  repoId,
  changeId,
  view,
  onRefresh,
}: {
  repoId: string;
  changeId: string;
  view: ChangeViewInfo;
  onRefresh: () => void;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async (key: string, action: () => Promise<unknown>) => {
    setBusy(key);
    setError(null);
    try {
      await action();
      onRefresh();
    } catch (cause) {
      // A 403 / state conflict / network error keeps the displayed state as-is; only a re-read may change it.
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(null);
    }
  };

  const changeHeld = view.execution_release === "held";
  const adopted = view.spec_change_id !== null && view.tasks.length > 0;
  const willRun = view.tasks.filter((task) => task.status === "open" && task.execution_release !== "held");
  const taskHeld = view.tasks.filter((task) => task.effective_execution_release === "held");
  const ownerActions = view.blockers.filter((blocker) => blocker.waiting_on === "person");

  const releaseChange = () => {
    if (!window.confirm(t("execution_control.confirm_release"))) return;
    void run("change-release", () => releaseChangeExecution(repoId, changeId, t("execution_control.reason_release")));
  };
  const holdChange = () => void run("change-hold", () => holdChangeExecution(repoId, changeId, t("execution_control.reason_hold")));

  return (
    <Card data-testid="execution-control">
      <CardHeader>
        <CardTitle>{t("execution_control.title")}</CardTitle>
      </CardHeader>
      <CardContent className="space-y-3 text-sm">
        {error && (
          <p className="text-destructive" role="alert" data-testid="execution-control-error">
            {error}
          </p>
        )}
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant={adopted ? "default" : "secondary"} data-testid="execution-control-adopted">
            {adopted ? t("execution_control.adopted") : t("execution_control.not_adopted")}
          </Badge>
          <Badge variant={changeHeld ? "secondary" : "default"} data-testid="execution-control-state">
            {changeHeld ? t("execution_control.held") : t("execution_control.released")}
          </Badge>
          <span className="text-muted-foreground">{t("execution_control.task_count", { count: view.tasks.length })}</span>
          {taskHeld.length > 0 && (
            <span className="text-muted-foreground" data-testid="execution-control-task-held">
              {t("execution_control.task_held_count", { count: taskHeld.length })}
            </span>
          )}
        </div>

        {changeHeld && view.execution_release_reason && (
          <p className="text-muted-foreground" data-testid="execution-control-reason">
            {t("execution_control.reason", { reason: view.execution_release_reason })}
          </p>
        )}

        {changeHeld && willRun.length > 0 && (
          <p data-testid="execution-control-will-run">
            {t("execution_control.will_run", { tasks: willRun.map((task) => task.title).join(", ") })}
          </p>
        )}

        {ownerActions.length > 0 && (
          <ul className="space-y-1" data-testid="execution-control-owner-actions">
            {ownerActions.map((blocker) => (
              <li key={`${blocker.kind}:${blocker.id}`} className="rounded border p-2">
                <span className="font-medium">{blocker.next_action}</span>
                <span className="text-muted-foreground"> — {blocker.reason}</span>
              </li>
            ))}
          </ul>
        )}

        <div className="flex flex-wrap gap-2">
          {changeHeld ? (
            <Button size="sm" disabled={busy !== null} onClick={releaseChange} data-testid="execution-control-release">
              {t("execution_control.release")}
            </Button>
          ) : (
            <Button size="sm" variant="outline" disabled={busy !== null} onClick={holdChange} data-testid="execution-control-hold">
              {t("execution_control.hold")}
            </Button>
          )}
        </div>
        <p className="text-xs text-muted-foreground" data-testid="execution-control-warning">
          {t("execution_control.warning")}
        </p>

        {view.tasks.length > 0 && (
          <ul className="divide-y" data-testid="execution-control-tasks">
            {view.tasks.map((task) => {
              const held = task.effective_execution_release === "held";
              return (
                <li key={task.id} className="flex flex-wrap items-center gap-2 py-1.5">
                  <Badge variant={held ? "secondary" : "default"} data-testid={`task-state-${task.id}`}>
                    {held ? t("execution_control.held") : t("execution_control.released")}
                  </Badge>
                  <span className="min-w-0 flex-1 truncate" title={task.title}>
                    {task.title}
                  </span>
                  {task.blocked_reason && <span className="text-muted-foreground">{t("execution_control.blocked", { reason: task.blocked_reason })}</span>}
                  {task.execution_release === "held" ? (
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={busy !== null}
                      onClick={() => void run(`task-${task.id}-release`, () => releaseTaskExecution(repoId, task.id, t("execution_control.reason_release")))}
                      data-testid={`task-release-${task.id}`}
                    >
                      {t("execution_control.task_release")}
                    </Button>
                  ) : (
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={busy !== null}
                      onClick={() => void run(`task-${task.id}-hold`, () => holdTaskExecution(repoId, task.id, t("execution_control.reason_hold")))}
                      data-testid={`task-hold-${task.id}`}
                    >
                      {t("execution_control.task_hold")}
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
