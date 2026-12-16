import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams, useSearchParams } from "react-router";
import { acceptChange, attachTaskToProductProcessExecution, commandProductProcessExecution, getChangeView, getConversationSession, getProductProcesses, listConversationSessions, listProductProcessExecutions, startProductProcessExecution, type ChangeViewInfo, type ConversationSessionInfo, type ProductProcessDefinition, type ProductProcessExecution } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { CheckpointsTab, ConversationTab, Id, MergeTab, RunsTab, StatusChip, StatusStrip, TaskRow, TasksTab } from "@/components/change/ChangeLists";
import { countBy, describeCounts, shortId, splitTasks } from "@/components/change/changeSummary";
import { ProcessCard } from "@/components/change/ProcessCard";
import { ReleaseExplanationCard } from "@/components/change/ReleaseExplanationCard";
import { ExecutionControlCard } from "@/components/change/ExecutionControlCard";
import { Card } from "@/components/ui/card";
import { cn } from "@/lib/utils";
import { Skeleton } from "@/components/ui/skeleton";

const WAITING_LABELS: Record<string, string> = { agent: "агента", person: "человека", system: "систему" };

function waitingLabel(waitingOn: string): string {
  return WAITING_LABELS[waitingOn] ?? waitingOn;
}

function acceptanceMissing(items: string[]): string {
  const labels: Record<string, string> = {
    real_code_diff: "реальный diff на выбранном SHA",
    merged_scope: "слитый Merge Request для выбранной версии",
    scenario_checks_passed: "успешные обязательные сценарии на выбранном SHA",
    checks_green: "успешные проверки выбранной версии",
    durable_chat: "сохранённая беседа",
    intent_version: "версия намерения",
    generated_proposal: "версия спецификации",
  };
  return items.map((item) => labels[item] ?? item).join(", ");
}

const TABS = ["process", "tasks", "runs", "mr", "checkpoints", "conversation"] as const;
type ChangeTab = (typeof TABS)[number];

/// AIP-008: a single human-readable projection of one repository change.
/// Every relationship is rendered from the backend's stable ids, while
/// missing usage remains visibly unknown instead of becoming zero.
export function RepoChangeViewPage() {
  const { t } = useTranslation();
  const { repoId = "", changeId = "" } = useParams<{ repoId: string; changeId: string }>();
  const [params, setParams] = useSearchParams();
  const { hash } = useLocation();
  // A link to one Dev session (`#dev-evidence-…`) lands on the tab that lists it.
  const tab: ChangeTab = TABS.find((x) => x === params.get("tab")) ?? (hash.startsWith("#dev-evidence-") ? "mr" : "process");
  const [view, setView] = useState<ChangeViewInfo | null>(null);
  const [processes, setProcesses] = useState<ProductProcessDefinition[]>([]);
  const [conversationSessions, setConversationSessions] = useState<ConversationSessionInfo[]>([]);
  const [sourceConversationId, setSourceConversationId] = useState("");
  const [executions, setExecutions] = useState<ProductProcessExecution[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [acceptanceMessage, setAcceptanceMessage] = useState<string | null>(null);
  const [accepting, setAccepting] = useState(false);
  const [startingSlug, setStartingSlug] = useState<string | null>(null);
  const [launchInstructions, setLaunchInstructions] = useState<Record<string, string>>({});
  const [processMessage, setProcessMessage] = useState<string | null>(null);
  const [commandingId, setCommandingId] = useState<string | null>(null);
  const launchKeys = useRef<Record<string, string>>({});

  useEffect(() => {
    setView(null);
    setError(null);
    setSourceConversationId("");
    void getChangeView(repoId, changeId).then(setView).catch((reason: unknown) => setError(String(reason)));
    void getProductProcesses(repoId).then(setProcesses).catch((reason: unknown) => setProcessMessage(String(reason)));
    void listConversationSessions(repoId).then(setConversationSessions).catch((reason: unknown) => setProcessMessage(String(reason)));
    void listProductProcessExecutions(repoId, changeId).then(setExecutions).catch((reason: unknown) => setProcessMessage(String(reason)));
  }, [repoId, changeId]);

  useEffect(() => {
    if (!executions.some((execution) => execution.status === "pausing" || execution.status === "cancelling")) return;
    const timer = window.setInterval(() => void listProductProcessExecutions(repoId, changeId).then(setExecutions).catch((reason: unknown) => setProcessMessage(String(reason))), 1500);
    return () => window.clearInterval(timer);
  }, [repoId, changeId, executions]);

  const refreshView = () => void getChangeView(repoId, changeId).then(setView).catch((reason: unknown) => setError(String(reason)));

  if (error) {
    return <main className="mx-auto max-w-5xl p-6"><Alert variant="destructive"><AlertTitle>Не удалось загрузить change</AlertTitle><AlertDescription>{error}</AlertDescription></Alert></main>;
  }
  if (!view) return <main className="mx-auto max-w-5xl space-y-4 p-6"><Skeleton className="h-8 w-64" /><Skeleton className="h-48 w-full" /></main>;

  const accept = async () => {
    const session = view.conversations[0];
    const artifact = view.artifacts.filter((item) => item.commit_sha && item.merge_request_id).at(-1);
    if (!artifact?.commit_sha) return;
    setAccepting(true);
    setAcceptanceMessage(null);
    try {
      const conversation = session ? await getConversationSession(repoId, session.id) : null;
      const result = await acceptChange(repoId, changeId, {
        ...(session ? { conversation_session_id: session.id } : {}),
        ...(conversation?.intent_sha ? { intent_sha: conversation.intent_sha } : {}),
        ...(conversation?.spec_sha ? { spec_sha: conversation.spec_sha } : {}),
        commit_sha: artifact.commit_sha,
        client_event_id: crypto.randomUUID(),
      });
      if (result.accepted) {
        setAcceptanceMessage("Решение записано: эта версия принята, change архивирован.");
      } else {
        const updated = await getChangeView(repoId, changeId);
        setView(updated);
        const scenarioFailures = updated.required_scenario_checks.filter((check) => check.status !== "passed");
        const detail = scenarioFailures.length > 0
          ? ` Обязательные сценарии: ${scenarioFailures.map((check) => `${check.requirement_id} — ${check.scenario_name}: ${t(`change_view.scenario_${check.status}`)} (${check.context})`).join("; ")}.`
          : "";
        setAcceptanceMessage(`Пока нельзя принять. Не выполнено: ${acceptanceMissing(result.missing)}.${detail}`);
      }
    } catch (reason) {
      setAcceptanceMessage(String(reason));
    } finally {
      setAccepting(false);
    }
  };

  const startProcess = async (processSlug: string) => {
    const process = processes.find((item) => item.slug === processSlug);
    if (!process) return;
    const idempotencyKey = launchKeys.current[processSlug] ?? crypto.randomUUID();
    launchKeys.current[processSlug] = idempotencyKey;
    setStartingSlug(processSlug);
    setProcessMessage(null);
    try {
      if (process.document.execution_mode === "controller_driven") {
        const instruction = launchInstructions[processSlug]?.trim() ?? "";
        if (!view.spec_change_id || !instruction) {
          throw new Error("Для Git Discovery выберите импортированный change и явно задайте поручение агенту.");
        }
        await startProductProcessExecution(repoId, changeId, processSlug, idempotencyKey, {
          ...(sourceConversationId ? { source_conversation_session_id: sourceConversationId } : {}),
          source_sha: process.source_sha, instruction,
        });
      } else {
        await startProductProcessExecution(repoId, changeId, processSlug, idempotencyKey);
      }
      delete launchKeys.current[processSlug];
      setExecutions(await listProductProcessExecutions(repoId, changeId));
      setProcessMessage(t("product_processes.started"));
    } catch (reason) {
      setProcessMessage(String(reason));
    } finally {
      setStartingSlug(null);
    }
  };

  const commandExecution = async (execution: ProductProcessExecution, action: "pause" | "resume" | "cancel") => {
    setCommandingId(execution.id);
    setProcessMessage(null);
    try {
      const updated = await commandProductProcessExecution(repoId, changeId, execution.id, {
        action,
        idempotency_key: crypto.randomUUID(),
        expected_revision: execution.revision,
        reason: action === "pause" ? "Пауза запрошена из просмотрщика" : action === "resume" ? "Продолжение запрошено из просмотрщика" : "Отмена запрошена из просмотрщика",
      });
      setExecutions((current) => current.map((item) => item.id === updated.id ? updated : item));
    } catch (reason) {
      setProcessMessage(String(reason));
    } finally {
      setCommandingId(null);
    }
  };

  const attachTask = async (taskId: string, executionId: string) => {
    setCommandingId(taskId);
    setProcessMessage(null);
    try {
      await attachTaskToProductProcessExecution(repoId, taskId, executionId);
      const [updatedView, updatedExecutions] = await Promise.all([getChangeView(repoId, changeId), listProductProcessExecutions(repoId, changeId)]);
      setView(updatedView);
      setExecutions(updatedExecutions);
    } catch (reason) {
      setProcessMessage(String(reason));
    } finally {
      setCommandingId(null);
    }
  };

  const tasks = splitTasks(view.tasks);
  const taskCounts = countBy(view.tasks, (task) => task.status);
  const mergeable = view.artifacts.filter((item) => item.commit_sha && item.merge_request_id).at(-1)?.commit_sha ?? null;
  const unmerged = view.merge_requests.filter((mr) => mr.status !== "merged").length;
  const acceptanceReady = mergeable !== null && unmerged === 0 && view.required_scenario_checks.every((check) => check.status === "passed");
  const reported = (value: number | null) => (value === null ? t("change_view.not_reported") : String(value));
  const open = (next: ChangeTab) => setParams(next === "process" ? {} : { tab: next });
  const counts: Partial<Record<ChangeTab, number>> = { tasks: view.tasks.length, runs: view.runs.length, mr: view.merge_requests.length, checkpoints: view.checkpoints.length, conversation: view.conversations.length };
  const tiles: { tab: ChangeTab; title: string; value: string; sub: string; dim?: boolean }[] = [
    { tab: "tasks", title: t("change_view.tab_tasks"), value: String(view.tasks.length), sub: describeCounts(taskCounts) || "—" },
    { tab: "runs", title: t("change_view.tab_runs"), value: String(view.runs.length), sub: describeCounts(countBy(view.runs, (run) => run.status)) || "—" },
    { tab: "mr", title: t("change_view.merge_requests"), value: String(view.merge_requests.length), sub: describeCounts(countBy(view.merge_requests, (mr) => mr.status)) || "—" },
    { tab: "mr", title: t("change_view.checks"), value: String(view.checks.length), sub: describeCounts(countBy(view.checks, (check) => check.conclusion ?? check.status)) || "—" },
    {
      tab: "runs",
      title: t("change_view.usage"),
      value: view.usage.input_tokens === null && view.usage.output_tokens === null ? t("change_view.not_reported") : `${reported(view.usage.input_tokens)} / ${reported(view.usage.output_tokens)}`,
      sub: `${t("change_view.attempts", { count: view.usage.attempts })} · ${t("change_view.cost")}: ${reported(view.usage.reported_cost_micros)}`,
      dim: view.usage.input_tokens === null && view.usage.output_tokens === null,
    },
  ];

  return (
    <main className="mx-auto max-w-6xl space-y-4 p-6">
      <div className="flex flex-wrap items-start gap-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="text-2xl font-semibold" title={view.id}>{t("change_view.title", { id: shortId(view.id) })}</h1>
            <StatusChip status={view.status} />
            <span className="rounded-md bg-muted px-2 py-0.5 text-xs text-muted-foreground">{view.kind}</span>
          </div>
          <p className="mt-1 font-mono text-[11px] text-muted-foreground">{view.id}</p>
        </div>
      </div>

      {view.blockers.length > 0 && (
        <section className="space-y-2 rounded-xl border border-red-500/40 bg-red-500/10 p-4" role="alert" data-testid="blockers">
          <h2 className="text-sm font-semibold text-red-600 dark:text-red-400">{t("change_view.blockers", { count: view.blockers.length })}</h2>
          <ul className="space-y-1.5 text-sm">
            {view.blockers.map((blocker) => (
              <li key={`${blocker.kind}-${blocker.id}`} className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
                <span className="rounded-md bg-red-500/20 px-2 py-0.5 text-xs">{t("change_view.waiting_on", { who: waitingLabel(blocker.waiting_on) })}</span>
                <span>{blocker.reason}</span>
                <Id value={blocker.id} />
                <span className="text-xs text-muted-foreground">→ {blocker.next_action}</span>
                {blocker.run_id && <Link className="text-xs underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(blocker.run_id)}`}>{t("change_view.attempt")} <Id value={blocker.run_id} /></Link>}
              </li>
            ))}
          </ul>
        </section>
      )}

      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-5" data-testid="change-tiles">
        {tiles.map((tile) => (
          <button key={tile.title} type="button" onClick={() => open(tile.tab)} className="rounded-xl border bg-card p-3 text-left transition-colors hover:bg-muted/50">
            <p className="text-[11px] text-muted-foreground">{tile.title}</p>
            <p className={cn("mt-0.5 text-xl font-semibold", tile.dim && "text-base font-normal text-muted-foreground")}>{tile.value}</p>
            <p className="mt-0.5 text-[11px] text-muted-foreground">{tile.sub}</p>
          </button>
        ))}
      </div>

      <nav className="flex flex-wrap gap-6 border-b" aria-label={t("change_view.sections")}>
        {TABS.map((x) => (
          <button key={x} type="button" onClick={() => open(x)} aria-current={tab === x ? "page" : undefined} data-testid={`change-tab-${x}`} className={cn("-mb-px flex items-center gap-1.5 border-b-2 pb-2.5 text-sm transition-colors", tab === x ? "border-emerald-500 font-medium text-foreground" : "border-transparent text-muted-foreground hover:text-foreground")}>
            {t(`change_view.tab_${x}`)}
            {counts[x] !== undefined && <span className="rounded-md bg-muted px-1.5 text-[11px] text-muted-foreground">{counts[x]}</span>}
          </button>
        ))}
      </nav>

      {tab === "process" && (
        <div className="grid gap-4 lg:grid-cols-[1fr_22rem] lg:items-start">
          <div className="min-w-0 space-y-4">
            <ProcessCard
              repoId={repoId}
              changeId={changeId}
              view={view}
              processes={processes}
              executions={executions}
              conversationSessions={conversationSessions}
              sourceConversationId={sourceConversationId}
              onSourceConversation={setSourceConversationId}
              launchInstructions={launchInstructions}
              onInstruction={(slug, value) => setLaunchInstructions((current) => ({ ...current, [slug]: value }))}
              startingSlug={startingSlug}
              onStart={(slug) => void startProcess(slug)}
              commandingId={commandingId}
              onCommand={(execution, action) => void commandExecution(execution, action)}
              message={processMessage}
            />
            <ReleaseExplanationCard repoId={repoId} changeId={changeId} />
            <ExecutionControlCard repoId={repoId} changeId={changeId} view={view} onRefresh={refreshView} />
            <Card className="gap-3 p-4" data-testid="tasks-preview">
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold">{t("change_view.tab_tasks")}</h2>
                <button type="button" className="ml-auto text-xs text-primary hover:underline" onClick={() => open("tasks")}>{t("change_view.all_tasks", { count: view.tasks.length })}</button>
              </div>
              {view.tasks.length === 0 ? <p className="text-sm text-muted-foreground">{t("change_view.no_tasks")}</p> : <StatusStrip counts={taskCounts} />}
              {tasks.open.length > 0 && (
                <ul className="divide-y border-t">
                  {tasks.open.slice(0, 3).map((task) => <TaskRow key={task.id} task={task} repoId={repoId} executions={executions} commandingId={commandingId} onAttach={(taskId, executionId) => void attachTask(taskId, executionId)} />)}
                </ul>
              )}
              {tasks.open.length > 3 && <button type="button" className="w-fit text-xs text-muted-foreground hover:underline" onClick={() => open("tasks")}>{t("change_view.more_open", { count: tasks.open.length - 3 })}</button>}
            </Card>
          </div>
          <Card className="gap-3 p-4" data-testid="acceptance">
            <div className="flex items-center gap-2">
              <h2 className="text-sm font-semibold">{t("change_view.accept_title")}</h2>
              <span className={cn("rounded-md px-2 py-0.5 text-xs", acceptanceReady ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" : "bg-muted text-muted-foreground")}>{acceptanceReady ? t("change_view.accept_ready") : t("change_view.accept_not_ready")}</span>
            </div>
            <p className="text-xs text-muted-foreground">{t("change_view.accept_text")}</p>
            <ul className="space-y-2 text-xs">
              <li className="flex gap-2">
                <span aria-hidden="true">{mergeable ? "✓" : "○"}</span>
                <span>{mergeable ? <>{t("change_view.accept_version")}: <code className="font-mono" title={mergeable}>{mergeable.slice(0, 7)}</code></> : t("change_view.accept_no_version")}</span>
              </li>
              {view.merge_requests.length > 0 && <li className="flex gap-2"><span aria-hidden="true">{unmerged === 0 ? "✓" : "○"}</span><span>{unmerged === 0 ? t("change_view.accept_all_merged", { count: view.merge_requests.length }) : t("change_view.accept_unmerged", { count: unmerged })}</span></li>}
              <li className="flex gap-2"><span aria-hidden="true">{view.conversations.length > 0 ? "✓" : "i"}</span><span>{view.conversations.length > 0 ? `${t("change_view.accept_conversation")}: ${view.conversations[0].title ?? t("change_view.untitled")}` : t("change_view.accept_direct")}</span></li>
            </ul>
            <section className="space-y-1.5 border-t pt-3" aria-label={t("change_view.required_scenarios")}>
              <h3 className="text-xs font-semibold">{t("change_view.required_scenarios")}</h3>
              {view.required_scenario_checks.length === 0
                ? <p className="text-xs text-muted-foreground">{t("change_view.no_required_scenarios")}</p>
                : <ul className="space-y-1.5 text-xs">{view.required_scenario_checks.map((check) => (
                  <li key={check.context} className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span aria-label={t(`change_view.scenario_${check.status}`)}>{check.status === "passed" ? "✓" : "!"}</span>
                    <span className={check.status === "passed" ? "text-emerald-600 dark:text-emerald-400" : "text-red-600 dark:text-red-400"}>{t(`change_view.scenario_${check.status}`)}</span>
                    <span>{check.requirement_id} · {check.scenario_name}</span>
                    <code className="break-all text-muted-foreground">{check.context}</code>
                    {check.sha && <code className="font-mono text-muted-foreground" title={check.sha}>{check.sha.slice(0, 7)}</code>}
                    {check.target_url && <a className="underline" href={check.target_url} target="_blank" rel="noreferrer">{t("change_view.build")}</a>}
                  </li>
                ))}</ul>}
            </section>
            <button type="button" className="rounded bg-primary px-3 py-2 text-sm text-primary-foreground disabled:opacity-50" disabled={accepting || !view.artifacts.some((item) => item.commit_sha && item.merge_request_id)} onClick={() => void accept()}>
              {accepting ? t("change_view.accepting") : t("change_view.accept_button")}
            </button>
            {acceptanceMessage && <p className="text-sm">{acceptanceMessage}</p>}
          </Card>
        </div>
      )}
      {tab === "tasks" && <TasksTab tasks={view.tasks} repoId={repoId} executions={executions} commandingId={commandingId} onAttach={(taskId, executionId) => void attachTask(taskId, executionId)} />}
      {tab === "runs" && <RunsTab runs={view.runs} repoId={repoId} />}
      {tab === "mr" && <MergeTab view={view} repoId={repoId} />}
      {tab === "checkpoints" && <CheckpointsTab checkpoints={view.checkpoints} repoId={repoId} />}
      {tab === "conversation" && <ConversationTab conversations={view.conversations} repoId={repoId} />}
    </main>
  );
}
