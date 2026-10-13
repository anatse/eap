import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { acceptChange, attachTaskToProductProcessExecution, commandProductProcessExecution, getChangeView, getConversationSession, getProductProcesses, listConversationSessions, listProductProcessExecutions, startProductProcessExecution, type ChangeViewInfo, type ConversationSessionInfo, type ProductProcessDefinition, type ProductProcessExecution } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

function metric(value: number | null, label: string): string {
  return value === null ? `${label}: unknown` : `${label}: ${value}`;
}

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

/// AIP-008: a single human-readable projection of one repository change.
/// Every relationship is rendered from the backend's stable ids, while
/// missing usage remains visibly unknown instead of becoming zero.
export function RepoChangeViewPage() {
  const { t } = useTranslation();
  const { repoId = "", changeId = "" } = useParams<{ repoId: string; changeId: string }>();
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
      setAcceptanceMessage(result.accepted ? "Решение записано: эта версия принята, change архивирован." : `Пока нельзя принять. Не выполнено: ${acceptanceMissing(result.missing)}.`);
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

  return (
    <main className="mx-auto max-w-5xl space-y-4 p-6">
      <div><h1 className="text-2xl font-semibold">Change {view.id}</h1><p className="text-sm text-muted-foreground">{view.kind} · {view.status}</p></div>
      {(processes.length > 0 || executions.length > 0) && <Card><CardHeader><CardTitle>{t("product_processes.execution_title")}</CardTitle></CardHeader><CardContent className="space-y-3">
        <p className="text-sm text-muted-foreground">{t("product_processes.execution_description")}</p>
        {processes.map((process) => <div key={process.slug} className="space-y-2 rounded border p-3">
          <div className="flex flex-wrap items-center justify-between gap-3"><div><p className="font-medium">{process.document.name}</p><p className="text-xs text-muted-foreground">{process.slug} · {t("product_processes.source_sha")}: {process.source_sha}</p></div>
          <div className="flex items-center gap-3"><Link className="text-sm text-primary underline" to={`/repos/${repoId}/product-processes`}>{t("product_processes.open_definition")}</Link><button type="button" className="rounded bg-primary px-3 py-2 text-sm text-primary-foreground disabled:opacity-50" disabled={startingSlug !== null || (process.document.execution_mode === "controller_driven" && (!view.spec_change_id || !launchInstructions[process.slug]?.trim()))} onClick={() => void startProcess(process.slug)}>{startingSlug === process.slug ? t("product_processes.starting") : t("product_processes.start")}</button></div></div>
          {process.document.execution_mode === "controller_driven" && <label className="block text-sm">Исходный диалог (необязательно; последнее сообщение не используется как поручение)
            <select className="mt-1 w-full rounded border bg-background p-2" value={sourceConversationId} onChange={(event) => setSourceConversationId(event.target.value)}>
              <option value="">Только выбранная Git-спецификация</option>
              {conversationSessions.map((session) => <option key={session.id} value={session.id}>{session.title || `Беседа ${session.id.slice(0, 8)}`} · {session.mode}</option>)}
            </select>
          </label>}
          {process.document.execution_mode === "controller_driven" && <label className="block text-sm">Поручение для Discovery · {process.document.entry_stage}<textarea className="mt-1 w-full rounded border bg-background p-2" value={launchInstructions[process.slug] ?? ""} onChange={(event) => setLaunchInstructions((current) => ({ ...current, [process.slug]: event.target.value }))} placeholder="Что исследовать в выбранной Git-спецификации?" /></label>}
        </div>)}
        {processMessage && <p role="status" className="text-sm">{processMessage}</p>}
        {executions.length === 0 && <p className="text-sm text-muted-foreground">{t("product_processes.no_executions")}</p>}
        {executions.map((execution) => <div key={execution.id} className="rounded border p-3 text-sm">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1"><Badge variant="outline">{execution.status}</Badge><span>{execution.process_slug} · {t("product_processes.current_stage")}: {execution.current_stage_id}</span>
            {execution.status === "active" && <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={commandingId === execution.id} onClick={() => void commandExecution(execution, "pause")}>Пауза</button>}
            {execution.status === "pausing" && <span role="status" className="text-muted-foreground">Ожидается безопасная граница работающего шага</span>}
            {execution.status === "paused" && <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={commandingId === execution.id} onClick={() => void commandExecution(execution, "resume")}>Продолжить</button>}
            {["active", "pausing", "paused"].includes(execution.status) && <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={commandingId === execution.id} onClick={() => void commandExecution(execution, "cancel")}>Отменить</button>}
          </div>
          <p className="mt-2 break-all text-xs text-muted-foreground">{t("product_processes.execution_id")}: {execution.id}</p>
          {execution.git_source_sha && <p className="break-all text-xs text-muted-foreground">Git Discovery: <code>openspec/changes/{execution.git_change_slug}</code> · <code>{execution.git_source_sha}</code> · {execution.source_conversation_session_id && <Link className="underline" to={`/repos/${repoId}/conversations/${execution.source_conversation_session_id}`}>Исходный диалог</Link>} · {execution.conversation_session_id && <Link className="underline" to={`/repos/${repoId}/conversations/${execution.conversation_session_id}`}>Рабочая Explore-сессия</Link>} · task <code>{execution.explore_task_id}</code></p>}
          {execution.resolved_profile_id && execution.resolved_profile_version !== null && <p className="text-xs text-muted-foreground">Agent profile: {execution.resolved_profile_id}@{execution.resolved_profile_version}</p>}
          <p className="break-all text-xs text-muted-foreground">{t("product_processes.pinned_version")}: {execution.definition_sha} · {execution.content_sha}</p>
          <p className="text-xs text-muted-foreground">{t("product_processes.execution_mode")}: {t(`product_processes.execution_modes.${execution.execution_mode}`)}</p>
          {execution.phase_invocations.map((phase) => <section key={phase.id} className="mt-2 rounded border p-2" aria-label={`${phase.phase} invocation ${phase.stage_id} visit ${phase.visit_number}`}>
            <div className="flex flex-wrap items-center gap-2"><Badge variant={phase.status === "failed" || phase.status === "cancelled" ? "destructive" : "outline"}>{phase.status}</Badge><span>{phase.phase} · {phase.stage_id} · visit {phase.visit_number} · attempt {phase.attempt_number}</span>
              {phase.resolved_profile_id && phase.resolved_profile_version !== null && <span className="text-xs text-muted-foreground">{phase.resolved_profile_id}@{phase.resolved_profile_version}</span>}
            </div>
            {phase.resolved_skillsets.length > 0 && <ul className="mt-1 list-disc pl-5 text-xs">{phase.resolved_skillsets.map((skillset) => <li key={`${skillset.entity_id}-${skillset.version}`}>{skillset.skillset}@{skillset.version} · sha256:{skillset.content_hash}</li>)}</ul>}
            <p className="mt-1 break-all text-xs text-muted-foreground">{phase.agent_task_id && <>task <Link className="underline" to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(phase.agent_task_id)}`}>{phase.agent_task_id}</Link></>}{phase.agent_run_id && <> · Run <Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(phase.agent_run_id)}`}>{phase.agent_run_id}</Link></>}</p>
            {phase.reason && <p className="text-xs text-muted-foreground">{phase.reason}</p>}
            {phase.result !== null && <details className="mt-1"><summary className="cursor-pointer text-xs">Результат фазы</summary><pre className="overflow-x-auto text-xs">{JSON.stringify(phase.result, null, 2)}</pre></details>}
          </section>)}
          {execution.discovery_results.map((result) => <section key={result.id} className="mt-3 rounded border p-3" aria-label={`Discovery ${result.output}`}>
            <div className="flex flex-wrap items-center gap-2"><Badge variant={result.outcome === "negative" ? "destructive" : "secondary"}>Discovery · {result.outcome}</Badge><span>{result.stage_id} · {result.output}</span></div>
            <p className="mt-2">{result.summary}</p>
            {result.reason && <p className="text-muted-foreground">Причина: {result.reason}</p>}
            <p className="mt-2 break-all text-xs text-muted-foreground">{result.intent_sha ? `Intent ${result.intent_sha}` : "Intent отсутствует"} · Spec {result.spec_sha}</p>
            {result.source_run_id && <p className="mt-1 text-xs text-muted-foreground">Explore Run <Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(result.source_run_id)}`}>{result.source_run_id}</Link> · посещение {result.visit_number}</p>}
            <ul className="mt-2 space-y-1 text-xs">
              {result.sources.map((source) => source.kind === "git_document"
                ? <li key={`${source.kind}-${source.sha}-${source.path}`}><a className="underline" href={`/repos/${repoId}/blob?ref=${encodeURIComponent(source.sha)}&path=${encodeURIComponent(source.path)}`}>Git · {source.path} · {source.sha}</a></li>
                : source.kind === "conversation_event"
                  ? <li key={`${source.kind}-${source.event_id}`}><Link className="underline" to={`/repos/${repoId}/conversations/${source.session_id}`}>Беседа · событие {source.event_id}</Link></li>
                  : <li key={`${source.kind}-${source.session_id}`}><Link className="underline" to={`/repos/${repoId}/changes/${changeId}#dev-evidence-${source.session_id}`}>Dev evidence · {source.session_id}</Link></li>)}
            </ul>
          </section>)}
          {execution.delivery_stages.map((stage) => <section key={stage.stage_id} className="mt-3 rounded border p-3" aria-label={`Delivery ${stage.stage_id}`}>
            <div className="flex flex-wrap items-center gap-2"><Badge variant={stage.state === "failed" ? "destructive" : "secondary"}>{stage.state}</Badge><span className="font-medium">{stage.stage_id}</span><span className="text-xs text-muted-foreground">{stage.adapter}</span></div>
            <p className="mt-1 text-muted-foreground">{stage.reason}</p>
            {stage.tasks.length > 0 && <div className="mt-2"><p className="font-medium">Задачи</p><ul className="list-disc pl-5">{stage.tasks.map((task) => <li key={task.id}><Link className="underline" to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(task.id)}`}>{task.title} · {task.status} · {task.id}</Link></li>)}</ul></div>}
            {stage.attempts.length > 0 && <div className="mt-2"><p className="font-medium">Coding attempts</p><ul className="list-disc pl-5">{stage.attempts.map((attempt) => <li key={attempt.id}><Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(attempt.id)}`}>{attempt.status} · {attempt.id}</Link>{attempt.parent_run_id && <> · parent <Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(attempt.parent_run_id)}`}>{attempt.parent_run_id}</Link></>}{attempt.outcome && <> · {attempt.outcome}</>}{attempt.failure_class && <> · {attempt.failure_class}</>}</li>)}</ul></div>}
            {stage.checkpoints.length > 0 && <div className="mt-2"><p className="font-medium">Checkpoints</p><ul className="list-disc pl-5">{stage.checkpoints.map((checkpoint) => <li key={checkpoint.id}><Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(checkpoint.run_id)}`}>{checkpoint.state} · {checkpoint.id}</Link> · {checkpoint.manifest_hash}</li>)}</ul></div>}
            {stage.artifacts.length > 0 && <div className="mt-2"><p className="font-medium">Артефакты</p><ul className="list-disc pl-5">{stage.artifacts.map((artifact) => <li key={artifact.id}>{artifact.action}{artifact.commit_sha && <> · <a className="underline" href={`/repos/${repoId}/blob?ref=${encodeURIComponent(artifact.commit_sha)}`}>commit {artifact.commit_sha}</a></>}{artifact.merge_request_id && <> · <Link className="underline" to={`/repos/${repoId}/merge-requests/${artifact.merge_request_id}`}>Merge Request {artifact.merge_request_id}</Link></>}</li>)}</ul></div>}
            {stage.checks.length > 0 && <div className="mt-2"><p className="font-medium">Checks</p><ul className="list-disc pl-5">{stage.checks.map((check) => <li key={check.id}><a className="underline" href={check.target_url ?? `/repos/${repoId}/blob?ref=${encodeURIComponent(check.sha)}`}>{check.context} · {check.status}{check.conclusion && ` · ${check.conclusion}`}</a> · {check.sha}</li>)}</ul></div>}
            {stage.dev_verifications.length > 0 && <div className="mt-2"><p className="font-medium">Dev verification</p><ul className="list-disc pl-5">{stage.dev_verifications.map((dev) => <li key={dev.id}><Link className="underline" to={`/repos/${repoId}/changes/${changeId}#dev-evidence-${dev.id}`}>{dev.environment} · {dev.status} · {dev.id}</Link><pre className="overflow-x-auto text-xs">Ожидалось: {JSON.stringify(dev.desired_versions)} · Получено: {JSON.stringify(dev.actual_versions)}</pre></li>)}</ul></div>}
            {stage.visits.length > 0 && <details className="mt-2"><summary className="cursor-pointer">История посещений ({stage.visits.length})</summary><ol className="list-decimal pl-5">{stage.visits.map((visit) => <li key={`${visit.visit_number}-${visit.event_number}`}>{visit.state} · {visit.reason} · {visit.source_kind}{visit.source_kind === "mr_review" && visit.source_ref ? <> · <Link className="underline" to={`/repos/${repoId}/merge-requests/${visit.source_ref}`}>Merge Request {visit.source_ref}</Link></> : visit.source_ref && ` ${visit.source_ref}`} · {visit.occurred_at}</li>)}</ol></details>}
          </section>)}
          {execution.history.length > 0 && <details className="mt-3"><summary className="cursor-pointer">История команд ({execution.history.length})</summary><ol className="mt-1 list-decimal pl-5">{execution.history.map((event, index) => <li key={`${event.event_type}-${index}`}>{event.from_status} → {event.to_status} · {event.reason} · {event.actor_subject} · {event.created_at}</li>)}</ol></details>}
        </div>)}
      </CardContent></Card>}
      <Card><CardHeader><CardTitle>Приёмка результата</CardTitle></CardHeader><CardContent className="space-y-2">
        <p className="text-sm text-muted-foreground">Подтверждение проверит, что работа по change подтверждена реальными данными, и запишет ваше решение для конкретной версии кода. При успешной приёмке change будет архивирован.</p>
        {view.conversations.length > 0 && <p className="text-sm">Беседа: {view.conversations[0].title ?? "Без названия"}</p>}
        {view.artifacts.filter((item) => item.commit_sha && item.merge_request_id).at(-1)?.commit_sha
          ? <p className="break-all text-sm">Проверяемая версия кода: <code>{view.artifacts.filter((item) => item.commit_sha && item.merge_request_id).at(-1)?.commit_sha}</code></p>
          : <p className="text-sm text-muted-foreground">Версия кода пока не связана с provenance и Merge Request; приёмка станет доступна, когда агент опубликует такую связь.</p>}
        {view.conversations.length === 0 && <p className="text-sm text-muted-foreground">Этот change принят напрямую, без беседы. Решение будет записано для выбранного SHA.</p>}
        <button type="button" className="rounded bg-primary px-3 py-2 text-sm text-primary-foreground disabled:opacity-50" disabled={accepting || !view.artifacts.some((item) => item.commit_sha && item.merge_request_id)} onClick={() => void accept()}>
          {accepting ? "Проверяем результат…" : "Подтвердить приёмку этой версии"}
        </button>
        {acceptanceMessage && <p className="text-sm">{acceptanceMessage}</p>}
      </CardContent></Card>
      {view.blockers.length > 0 && <Alert variant="destructive"><AlertTitle>Текущие блокеры</AlertTitle><AlertDescription><ul className="list-disc pl-5">{view.blockers.map((blocker) => <li key={`${blocker.kind}-${blocker.id}`}>{blocker.reason} ({blocker.id}) · ждёт: {waitingLabel(blocker.waiting_on)} · дальше: {blocker.next_action}{blocker.run_id && <> · <Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(blocker.run_id)}`}>попытка {blocker.run_id}</Link></>}</li>)}</ul></AlertDescription></Alert>}
      <Card><CardHeader><CardTitle>Usage и стоимость</CardTitle></CardHeader><CardContent className="flex flex-wrap gap-2"><Badge variant="secondary">attempts: {view.usage.attempts}</Badge><Badge variant="secondary">{metric(view.usage.input_tokens, "input")}</Badge><Badge variant="secondary">{metric(view.usage.output_tokens, "output")}</Badge><Badge variant="secondary">{metric(view.usage.reported_cost_micros, "cost micros")}</Badge></CardContent></Card>
      <div className="grid gap-4 md:grid-cols-2">
        <Card><CardHeader><CardTitle>Задачи и DAG</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.tasks.map((task) => <li key={task.id} className="text-sm"><Badge variant="outline">{task.status}</Badge> <span>{task.title}</span><div className="text-xs text-muted-foreground">{task.id}{task.product_process_execution_id ? ` · execution ${task.product_process_execution_id}` : " · вне execution"}</div>{!task.product_process_execution_id && executions.map((execution) => <button key={execution.id} type="button" className="mr-2 mt-1 rounded border px-2 py-1 text-xs disabled:opacity-50" disabled={commandingId === task.id || execution.status !== "active"} onClick={() => void attachTask(task.id, execution.id)}>Связать с {execution.process_slug}</button>)}</li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>Agent Runs</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.runs.map((run) => <li key={run.id} className="text-sm"><Badge variant="outline">{run.status}</Badge> {run.harness}{run.model_id ? ` · ${run.model_id}` : ""}<div className="text-xs text-muted-foreground">{run.id}</div></li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>MR / checks / Dev evidence</CardTitle></CardHeader><CardContent><p className="text-sm">MR: {view.merge_requests.length}; артефактов: {view.artifacts.length}; checks: {view.checks.length}; Dev sessions: {view.dev_evidence.length}</p><ul className="mt-2 space-y-2 text-xs">{view.merge_requests.map((mr) => <li key={mr.id}><Badge variant="outline">{mr.status}</Badge> {mr.title}<div className="text-muted-foreground">{mr.source_branch} → {mr.target_branch} · {mr.id}</div></li>)}{view.checks.map((check) => <li key={check.id}>{check.context}: {check.conclusion ?? check.status} · {check.sha}{check.target_url && <> · <a className="underline" href={check.target_url} target="_blank" rel="noreferrer">сборка</a></>}</li>)}{view.dev_evidence.map((session) => <li id={`dev-evidence-${session.id}`} key={session.id}><Badge variant="outline">{session.status}</Badge> Dev {session.environment}: {JSON.stringify(session.actual_versions ?? "версии не сообщены")} (ожидалось {JSON.stringify(session.desired_versions)}){session.evidence?.status_url && <> · <a className="underline" href={session.evidence.status_url} target="_blank" rel="noreferrer">сборка</a></>}{session.evidence?.logs_url && <> · <a className="underline" href={session.evidence.logs_url} target="_blank" rel="noreferrer">лог</a></>}</li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>Checkpoints</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.checkpoints.map((checkpoint) => <li key={checkpoint.id} className="text-sm"><Badge variant="outline">{checkpoint.state}</Badge> {checkpoint.manifest_hash}<div className="text-xs text-muted-foreground">run {checkpoint.run_id} · {checkpoint.created_at}</div></li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>Conversation</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.conversations.map((session) => <li key={session.id} className="text-sm">{session.title ?? "Без названия"}<div className="text-xs text-muted-foreground">{session.id} · {session.status}</div></li>)}</ul></CardContent></Card>
      </div>
    </main>
  );
}
