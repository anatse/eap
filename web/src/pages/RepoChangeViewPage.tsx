import { useEffect, useState } from "react";
import { Link, useParams } from "react-router";
import { acceptChange, getChangeView, getConversationSession, type ChangeViewInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

function metric(value: number | null, label: string): string {
  return value === null ? `${label}: unknown` : `${label}: ${value}`;
}

/// AIP-008: a single human-readable projection of one repository change.
/// Every relationship is rendered from the backend's stable ids, while
/// missing usage remains visibly unknown instead of becoming zero.
export function RepoChangeViewPage() {
  const { repoId = "", changeId = "" } = useParams<{ repoId: string; changeId: string }>();
  const [view, setView] = useState<ChangeViewInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [acceptanceMessage, setAcceptanceMessage] = useState<string | null>(null);
  const [accepting, setAccepting] = useState(false);

  useEffect(() => {
    setView(null);
    setError(null);
    void getChangeView(repoId, changeId).then(setView).catch((reason: unknown) => setError(String(reason)));
  }, [repoId, changeId]);

  if (error) {
    return <main className="mx-auto max-w-5xl p-6"><Alert variant="destructive"><AlertTitle>Не удалось загрузить change</AlertTitle><AlertDescription>{error}</AlertDescription></Alert></main>;
  }
  if (!view) return <main className="mx-auto max-w-5xl space-y-4 p-6"><Skeleton className="h-8 w-64" /><Skeleton className="h-48 w-full" /></main>;

  const accept = async () => {
    const session = view.conversations[0];
    const artifact = view.artifacts.find((item) => item.commit_sha);
    if (!session || !artifact?.commit_sha) {
      setAcceptanceMessage("Нужны conversation session и commit из provenance.");
      return;
    }
    setAccepting(true);
    setAcceptanceMessage(null);
    try {
      const conversation = await getConversationSession(repoId, session.id);
      const result = await acceptChange(repoId, changeId, {
        conversation_session_id: session.id,
        intent_sha: conversation.intent_sha ?? "",
        spec_sha: conversation.spec_sha ?? "",
        commit_sha: artifact.commit_sha,
        client_event_id: crypto.randomUUID(),
      });
      setAcceptanceMessage(result.accepted ? "Acceptance зафиксирован." : `Acceptance заблокирован: ${result.missing.join(", ")}`);
    } catch (reason) {
      setAcceptanceMessage(String(reason));
    } finally {
      setAccepting(false);
    }
  };

  return (
    <main className="mx-auto max-w-5xl space-y-4 p-6">
      <div><h1 className="text-2xl font-semibold">Change {view.id}</h1><p className="text-sm text-muted-foreground">{view.kind} · {view.status}</p></div>
      <Card><CardHeader><CardTitle>Human acceptance</CardTitle></CardHeader><CardContent className="space-y-2">
        <p className="text-sm text-muted-foreground">Кнопка вызывает тот же backend gate, что и прямой REST-запрос.</p>
        <button type="button" className="rounded bg-primary px-3 py-2 text-sm text-primary-foreground disabled:opacity-50" disabled={accepting} onClick={() => void accept()}>
          {accepting ? "Проверяем…" : "Принять точную версию"}
        </button>
        {acceptanceMessage && <p className="text-sm">{acceptanceMessage}</p>}
      </CardContent></Card>
      {view.blockers.length > 0 && <Alert variant="destructive"><AlertTitle>Текущие блокеры</AlertTitle><AlertDescription><ul className="list-disc pl-5">{view.blockers.map((blocker) => <li key={`${blocker.kind}-${blocker.id}`}>{blocker.reason} ({blocker.id}){blocker.run_id && <> · <Link className="underline" to={`/repos/${repoId}/agent-activity?run=${encodeURIComponent(blocker.run_id)}`}>попытка {blocker.run_id}</Link></>}</li>)}</ul></AlertDescription></Alert>}
      <Card><CardHeader><CardTitle>Usage и стоимость</CardTitle></CardHeader><CardContent className="flex flex-wrap gap-2"><Badge variant="secondary">attempts: {view.usage.attempts}</Badge><Badge variant="secondary">{metric(view.usage.input_tokens, "input")}</Badge><Badge variant="secondary">{metric(view.usage.output_tokens, "output")}</Badge><Badge variant="secondary">{metric(view.usage.reported_cost_micros, "cost micros")}</Badge></CardContent></Card>
      <div className="grid gap-4 md:grid-cols-2">
        <Card><CardHeader><CardTitle>Задачи и DAG</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.tasks.map((task) => <li key={task.id} className="text-sm"><Badge variant="outline">{task.status}</Badge> <span>{task.title}</span><div className="text-xs text-muted-foreground">{task.id}</div></li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>Agent Runs</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.runs.map((run) => <li key={run.id} className="text-sm"><Badge variant="outline">{run.status}</Badge> {run.harness}{run.model_id ? ` · ${run.model_id}` : ""}<div className="text-xs text-muted-foreground">{run.id}</div></li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>MR / checks / Dev evidence</CardTitle></CardHeader><CardContent><p className="text-sm">MR: {view.merge_requests.length}; артефактов: {view.artifacts.length}; checks: {view.checks.length}; Dev sessions: {view.dev_evidence.length}</p><ul className="mt-2 space-y-2 text-xs">{view.merge_requests.map((mr) => <li key={mr.id}><Badge variant="outline">{mr.status}</Badge> {mr.title}<div className="text-muted-foreground">{mr.source_branch} → {mr.target_branch} · {mr.id}</div></li>)}{view.checks.map((check) => <li key={check.id}>{check.context}: {check.conclusion ?? check.status} · {check.sha}</li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>Checkpoints</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.checkpoints.map((checkpoint) => <li key={checkpoint.id} className="text-sm"><Badge variant="outline">{checkpoint.state}</Badge> {checkpoint.manifest_hash}<div className="text-xs text-muted-foreground">run {checkpoint.run_id} · {checkpoint.created_at}</div></li>)}</ul></CardContent></Card>
        <Card><CardHeader><CardTitle>Conversation</CardTitle></CardHeader><CardContent><ul className="space-y-2">{view.conversations.map((session) => <li key={session.id} className="text-sm">{session.title ?? "Без названия"}<div className="text-xs text-muted-foreground">{session.id} · {session.status}</div></li>)}</ul></CardContent></Card>
      </div>
    </main>
  );
}
