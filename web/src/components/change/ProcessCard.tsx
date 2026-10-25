import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import type { ChangeViewInfo, ConversationSessionInfo, ProductProcessDefinition, ProductProcessExecution } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

export interface ProcessCardProps {
  repoId: string;
  changeId: string;
  view: ChangeViewInfo;
  processes: ProductProcessDefinition[];
  executions: ProductProcessExecution[];
  conversationSessions: ConversationSessionInfo[];
  sourceConversationId: string;
  onSourceConversation: (id: string) => void;
  launchInstructions: Record<string, string>;
  onInstruction: (slug: string, value: string) => void;
  startingSlug: string | null;
  onStart: (slug: string) => void;
  commandingId: string | null;
  onCommand: (execution: ProductProcessExecution, action: "pause" | "resume" | "cancel") => void;
  message: string | null;
}

/// Starting a product process for this change and following its executions. A process that the controller drives asks for a
/// first-stage instruction, so its form opens on request instead of sitting open on every visit.
export function ProcessCard(props: ProcessCardProps) {
  const { t } = useTranslation();
  const { repoId, changeId, view, processes, executions, conversationSessions, sourceConversationId, launchInstructions, startingSlug, commandingId, message } = props;
  const [launching, setLaunching] = useState<string | null>(null);
  if (processes.length === 0 && executions.length === 0) return null;
  return (
    <Card data-testid="process-card"><CardHeader><CardTitle>{t("product_processes.execution_title")}</CardTitle></CardHeader><CardContent className="space-y-3">
        <p className="text-sm text-muted-foreground">{t("product_processes.execution_description")}</p>
        {processes.map((process) => {
          const driven = process.document.execution_mode === "controller_driven";
          const instruction = launchInstructions[process.slug]?.trim() ?? "";
          const startDisabled = startingSlug !== null || (driven && (!view.spec_change_id || !instruction));
          return <div key={process.slug} className="space-y-2 rounded-lg border p-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div><p className="font-medium">{process.document.name}</p><p className="text-xs text-muted-foreground">{process.slug} · {t("product_processes.source_sha")}: <span className="font-mono" title={process.source_sha}>{process.source_sha.slice(0, 7)}</span></p></div>
              <div className="flex items-center gap-3">
                <Link className="text-sm text-primary underline" to={`/repos/${repoId}/product-processes`}>{t("product_processes.open_definition")}</Link>
                {driven && launching !== process.slug
                  ? <button type="button" className="rounded bg-primary px-3 py-2 text-sm text-primary-foreground" onClick={() => setLaunching(process.slug)}>{t("change_view.launch_open")}</button>
                  : <button type="button" className="rounded bg-primary px-3 py-2 text-sm text-primary-foreground disabled:opacity-50" disabled={startDisabled} onClick={() => props.onStart(process.slug)}>{startingSlug === process.slug ? t("product_processes.starting") : t("product_processes.start")}</button>}
              </div>
            </div>
            {driven && launching === process.slug && <div className="space-y-2" data-testid="launch-form">
              {!view.spec_change_id && <p className="text-xs text-amber-600 dark:text-amber-400">{t("change_view.launch_needs_spec")}</p>}
              <label className="block text-sm">Исходный диалог (необязательно; последнее сообщение не используется как поручение)
                <select className="mt-1 w-full rounded border bg-background p-2" value={sourceConversationId} onChange={(event) => props.onSourceConversation(event.target.value)}>
                  <option value="">Только выбранная Git-спецификация</option>
                  {conversationSessions.map((session) => <option key={session.id} value={session.id}>{session.title || `Беседа ${session.id.slice(0, 8)}`} · {session.mode}</option>)}
                </select>
              </label>
              <label className="block text-sm">Поручение для Discovery · {process.document.entry_stage}<textarea className="mt-1 w-full rounded border bg-background p-2" value={launchInstructions[process.slug] ?? ""} onChange={(event) => props.onInstruction(process.slug, event.target.value)} placeholder="Что исследовать в выбранной Git-спецификации?" /></label>
              <button type="button" className="rounded border px-3 py-1.5 text-sm" onClick={() => setLaunching(null)}>{t("common.cancel")}</button>
            </div>}
          </div>;
        })}
        {message && <p role="status" className="text-sm">{message}</p>}
        {executions.length === 0 && <p className="text-sm text-muted-foreground">{t("product_processes.no_executions")}</p>}
        {executions.map((execution) => <div key={execution.id} className="rounded border p-3 text-sm">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1"><Badge variant="outline">{execution.status}</Badge><span>{execution.process_slug} · {t("product_processes.current_stage")}: {execution.current_stage_id}</span>
            {execution.status === "active" && <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={commandingId === execution.id} onClick={() => void props.onCommand(execution, "pause")}>Пауза</button>}
            {execution.status === "pausing" && <span role="status" className="text-muted-foreground">Ожидается безопасная граница работающего шага</span>}
            {execution.status === "paused" && <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={commandingId === execution.id} onClick={() => void props.onCommand(execution, "resume")}>Продолжить</button>}
            {["active", "pausing", "paused"].includes(execution.status) && <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={commandingId === execution.id} onClick={() => void props.onCommand(execution, "cancel")}>Отменить</button>}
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
    </CardContent></Card>
  );
}
