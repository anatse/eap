import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getChangeReleaseExplanation, type ChangeReleaseExplanation } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { summarizeRelease } from "@/components/change/releaseSummary";
import { shortId } from "@/components/change/changeSummary";

/// Why the change is merged and allowed: what was merged, what the platform has stated about it and which requirements of the pinned
/// process are still open. One request; the answer is the same one MCP gives an agent.
export function ReleaseExplanationCard({ repoId, changeId }: { repoId: string; changeId: string }) {
  const { t } = useTranslation();
  const [answer, setAnswer] = useState<ChangeReleaseExplanation | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    setAnswer(null);
    setError(null);
    getChangeReleaseExplanation(repoId, changeId).then((value) => { if (live) setAnswer(value); }, (cause: unknown) => { if (live) setError(cause instanceof Error ? cause.message : String(cause)); });
    return () => { live = false; };
  }, [repoId, changeId]);

  return (
    <Card data-testid="release-explanation"><CardHeader><CardTitle>{t("release_explanation.title")}</CardTitle></CardHeader><CardContent className="space-y-3">
      {error && <p className="text-sm text-destructive" role="alert">{error}</p>}
      {!answer && !error && <p className="text-sm text-muted-foreground">{t("release_explanation.loading")}</p>}
      {answer && <Body answer={answer} />}
    </CardContent></Card>
  );
}

function Body({ answer }: { answer: ChangeReleaseExplanation }) {
  const { t } = useTranslation();
  const summary = summarizeRelease(answer);
  return (
    <>
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <Badge variant={summary.merged ? "default" : "secondary"} data-testid="release-merged">{summary.merged ? t("release_explanation.merged") : t("release_explanation.not_merged", { status: answer.status })}</Badge>
        <span className="text-muted-foreground">{t("release_explanation.counts", { commits: summary.commitCount, evidence: summary.evidenceCount, merge_requests: answer.merge_requests.length })}</span>
      </div>
      {((answer.commits_total ?? 0) > answer.commits.length || (answer.merge_requests_total ?? 0) > answer.merge_requests.length) && (
        <p className="text-sm text-muted-foreground" data-testid="release-truncated">{t("release_explanation.truncated", { commits: answer.commits.length, commits_total: answer.commits_total ?? answer.commits.length, merge_requests: answer.merge_requests.length, merge_requests_total: answer.merge_requests_total ?? answer.merge_requests.length })}</p>
      )}
      {answer.executions.length === 0
        ? <p className="text-sm text-muted-foreground" data-testid="release-no-execution">{t("release_explanation.no_execution")}</p>
        : <p className="text-sm" data-testid="release-requirements">{t("release_explanation.requirements", { closed: summary.closedRequirements, open: summary.open.length })}</p>}
      {summary.open.length > 0 && <ul className="space-y-1 text-sm" data-testid="release-open">
        {summary.open.map((item) => <li key={`${item.transition}:${item.requirement}`} className="rounded border p-2"><span className="font-medium">{item.transition}</span> · <code>{item.requirement}</code>{item.reasons.length > 0 && <span className="text-muted-foreground"> — {item.reasons.join(", ")}</span>}</li>)}
      </ul>}
      <ul className="divide-y text-sm" data-testid="release-commits">
        {answer.commits.map((commit) => <li key={commit.commit} className="flex flex-wrap items-center gap-2 py-1.5">
          <code>{commit.commit.slice(0, 8)}</code>
          <span className="text-muted-foreground">{t("release_explanation.evidence_rows", { count: commit.evidence.length })}</span>
          <span className="text-muted-foreground">{commit.origin?.agent_run_id ? t("release_explanation.run", { id: shortId(commit.origin.agent_run_id) }) : t("release_explanation.no_run")}</span>
        </li>)}
      </ul>
    </>
  );
}
