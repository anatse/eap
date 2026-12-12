import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { getMrAiReviewProcess, retryMrAiReviewStage, type AiReviewBlock, type MrAiReviewProcess } from "@/api";
import { RunJournal } from "@/components/RunJournal";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";

export function MrAiReviewProcessPanel({ repoId, mrId }: { repoId: string; mrId: string }) {
  const { t, i18n } = useTranslation();
  const [process, setProcess] = useState<MrAiReviewProcess | null>(null);
  const [journal, setJournal] = useState<string | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [retryBusy, setRetryBusy] = useState(false);
  const [retryError, setRetryError] = useState<string | null>(null);
  const retryKeys = useRef(new Map<string, string>());

  useEffect(() => {
    let active = true;
    setProcess(null);
    setJournal(null);
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function load() {
      try {
        const data = await getMrAiReviewProcess(repoId, mrId);
        if (!active) return;
        setProcess(data);
        if (data?.state === "queued" || data?.state === "running") {
          timer = setTimeout(() => void load(), 5000);
        }
      } catch {
        if (active) timer = setTimeout(() => void load(), 5000);
      }
    }
    void load();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [repoId, mrId, refresh]);

  if (!process) return null;
  const blocks = new Map(process.blocks.map((block) => [block.path.join("."), block]));
  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 6 });
  const date = new Intl.DateTimeFormat(i18n.language, { dateStyle: "short", timeStyle: "short" });
  async function retry(runId: string, stageId: string) {
    const attempt = `${runId}/${stageId}`;
    const key = retryKeys.current.get(attempt) ?? crypto.randomUUID();
    retryKeys.current.set(attempt, key);
    setRetryBusy(true);
    setRetryError(null);
    try {
      await retryMrAiReviewStage(repoId, mrId, runId, stageId, key);
      retryKeys.current.delete(attempt);
      setRefresh((current) => current + 1);
    } catch (error) {
      setRetryError(String(error));
    } finally {
      setRetryBusy(false);
    }
  }

  let stageIndex = 0;

  function graph(node: AiReviewBlock, path: number[]) {
    const key = path.join(".");
    const status = blocks.get(key)?.status ?? "pending";
    const children = node.type === "branch"
      ? [...node.cases.map((entry) => entry.block), node.default]
      : node.type === "stage" ? [] : node.blocks;
    const index = node.type === "stage" ? stageIndex++ : null;
    const attempts = node.type === "stage"
      ? process?.attempts.filter((attempt) => attempt.stage_id === node.id || (attempt.stage_id === null && attempt.stage === index)) ?? []
      : [];
    const profiles = node.type === "stage" ? [...node.reviewers.profiles, node.supervisor_profile_id] : [];
    return (
      <li key={key} className="min-w-0 rounded-md border bg-background p-2">
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <span>{node.type === "stage" || node.type === "sequence" ? t(`mr_ai_review.${node.type}`) : t(`org_ai_review.${node.type}`)}</span>
          <Badge variant="secondary">{t(`mr_ai_review.state.${status}`, { defaultValue: status })}</Badge>
          {node.type === "stage" && status === "failed" && process?.state === "failed" &&
            <Button variant="outline" size="sm" disabled={retryBusy} onClick={() => void retry(process.run_id, node.id)}>{t("mr_ai_review.retry")}</Button>}
        </div>
        {node.type === "stage" && (
          <ul className="mt-2 space-y-2 text-xs">
            {attempts.map((attempt, i) => (
              <li key={attempt.run_id ?? `${attempt.kind}-${i}`}>
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                  <span className="font-medium">{attempt.profile}</span>
                  <span>{t(`mr_ai_review.${attempt.kind}`)}</span>
                  <span>{t(`mr_ai_review.state.${attempt.run_status ?? attempt.task_status}`, { defaultValue: attempt.run_status ?? attempt.task_status })}</span>
                  {attempt.started_at && <time dateTime={attempt.started_at}>{date.format(new Date(attempt.started_at))}</time>}
                  {attempt.finished_at && <time dateTime={attempt.finished_at}>{date.format(new Date(attempt.finished_at))}</time>}
                  <span>{attempt.cost_micros === null ? t("mr_ai_review.cost_pending") : t("mr_ai_review.cost", { value: number.format(attempt.cost_micros / 1_000_000) })}</span>
                  {attempt.run_id && <Button size="sm" variant="ghost" aria-expanded={journal === attempt.run_id} onClick={() => setJournal(journal === attempt.run_id ? null : attempt.run_id)}>{t("run_journal.title")}</Button>}
                </div>
                {attempt.run_id && journal === attempt.run_id && <RunJournal repoId={repoId} run={{ id: attempt.run_id }} />}
              </li>
            ))}
            {attempts.length === 0 && profiles.map((profile, i) => <li className="font-mono text-muted-foreground" key={`${profile}-${i}`}>{profile}</li>)}
          </ul>
        )}
        {children.length > 0 && (
          <ol className={node.type === "parallel" ? "mt-2 grid gap-2 md:grid-cols-2" : "mt-2 space-y-2"}>
            {children.map((child, i) => graph(child, [...path, i]))}
          </ol>
        )}
      </li>
    );
  }

  return (
    <Card className="p-4">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <h2 className="text-sm font-medium">{t("org_ai_review.process_graph")}</h2>
        <span className="text-xs text-muted-foreground">{process.tag} · v{process.process_version}</span>
        <Badge variant="outline">{t(`mr_ai_review.state.${process.state}`, { defaultValue: process.state })}</Badge>
      </div>
      {retryError && <p className="mb-2 text-sm text-destructive" role="alert">{retryError}</p>}
      <ol aria-label={t("org_ai_review.process_graph")}>{graph(process.tree, [])}</ol>
    </Card>
  );
}
