import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { getAgentRunJournal, type AgentRunJournalEntry } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

/// REQ-ARJ-005: the detailed journal of a managed run, round by round. A round shows its tokens and time in the header; the request and the
/// answer are folded and open on a click, so a long run stays readable and the prompt of any round is one click away.
interface Round {
  round: number;
  entries: AgentRunJournalEntry[];
}

function asRecord(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

function roundSummary(entries: AgentRunJournalEntry[]) {
  const response = entries.find((entry) => entry.kind === "model_response");
  const body = asRecord(response?.body);
  const usage = asRecord(body.usage);
  const input = typeof usage.prompt_tokens === "number" ? usage.prompt_tokens : null;
  const output = typeof usage.completion_tokens === "number" ? usage.completion_tokens : null;
  const durationMs = typeof body.duration_ms === "number" ? body.duration_ms : null;
  const origin = typeof body.origin === "string" ? body.origin : null;
  return { input, output, durationMs, origin, tools: entries.filter((entry) => entry.kind === "tool_call").length };
}

export function RunJournal({ repoId, run }: { repoId: string; run: { id: string } }) {
  const { t } = useTranslation();
  const [entries, setEntries] = useState<AgentRunJournalEntry[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [firstMissing, setFirstMissing] = useState<number | null>(null);
  const [error, setError] = useState(false);
  const [loading, setLoading] = useState(false);

  async function load(after: number, replace: boolean) {
    setLoading(true);
    try {
      const page = await getAgentRunJournal(repoId, run.id, after);
      setEnabled(page.run.enabled);
      setFirstMissing(page.run.incomplete ? page.run.first_missing_seq : null);
      setEntries((previous) => (replace ? page.entries : [...previous, ...page.entries]));
      setNext(page.next_after_seq);
      setError(false);
    } catch {
      setError(true);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    setEntries([]);
    setNext(null);
    setEnabled(null);
    void load(0, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, run.id]);

  const rounds = useMemo<Round[]>(() => {
    const byRound = new Map<number, AgentRunJournalEntry[]>();
    for (const entry of entries) {
      const key = entry.round ?? 0;
      byRound.set(key, [...(byRound.get(key) ?? []), entry]);
    }
    return [...byRound.entries()].sort((a, b) => a[0] - b[0]).map(([round, list]) => ({ round, entries: list }));
  }, [entries]);

  return (
    <div className="mt-3 rounded-md border p-2 text-xs" data-testid="run-journal">
      <div className="font-medium">{t("run_journal.title")}</div>
      {error && <p className="mt-1 text-destructive">{t("run_journal.load_error")}</p>}
      {!error && enabled === false && <p className="mt-1 text-muted-foreground">{t("run_journal.not_written")}</p>}
      {firstMissing !== null && (
        <p className="mt-1 rounded border border-amber-500/30 bg-amber-500/5 p-1.5" data-testid="run-journal-incomplete">
          {t("run_journal.incomplete", { seq: firstMissing })}
        </p>
      )}
      {enabled === true && entries.length === 0 && !loading && !error && <p className="mt-1 text-muted-foreground">{t("run_journal.empty")}</p>}
      <ol className="mt-1 flex flex-col gap-1.5">
        {rounds.map(({ round, entries: roundEntries }) => {
          const summary = roundSummary(roundEntries);
          const responses = roundEntries.filter((entry) => entry.kind === "model_response");
          const answeredKeys = new Set(responses.map((entry) => asRecord(entry.body).request_key));
          return (
            <li key={round} className="rounded border bg-muted/20 p-1.5" data-testid={`journal-round-${round}`}>
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-medium">{t("run_journal.round", { n: round })}</span>
                {summary.origin && <Badge variant="outline">{summary.origin}</Badge>}
                <span className="text-muted-foreground">
                  {summary.input !== null && summary.output !== null ? t("run_journal.tokens", { input: summary.input, output: summary.output }) : t("run_journal.tokens_unknown")}
                </span>
                {summary.durationMs !== null && <span className="text-muted-foreground">{t("run_journal.duration", { seconds: (summary.durationMs / 1000).toFixed(1) })}</span>}
                {summary.tools > 0 && <span className="text-muted-foreground">{t("run_journal.tool_calls", { count: summary.tools })}</span>}
              </div>
              <ol className="mt-1 flex flex-col gap-0.5">
                {roundEntries.map((entry) => {
                  const body = asRecord(entry.body);
                  const awaitingOutcome = entry.kind === "model_request" && !answeredKeys.has(body.request_key);
                  return (
                    <li key={entry.seq}>
                      <details>
                        <summary className="cursor-pointer">
                          <span className="font-mono">{t(`run_journal.kinds.${entry.kind}`)}</span>
                          {(entry.kind === "model_response" || awaitingOutcome) && (
                            <span className="ml-2 text-muted-foreground">
                              {t(`run_journal.attempt.${body.provider_contact ?? "unknown"}`)}
                              {" · "}{t(`run_journal.attempt.${body.outcome ?? "outcome_unknown"}`)}
                              {" · "}<span>{t(`run_journal.attempt.usage_${body.usage_state ?? "unknown"}`)}</span>
                            </span>
                          )}
                          {entry.kind === "tool_call" && <span className="ml-1 font-mono text-muted-foreground">{String(asRecord(entry.body).name ?? "")}</span>}
                          {entry.truncated && <Badge variant="outline" className="ml-1">{t("run_journal.truncated", { size: entry.original_size_bytes })}</Badge>}
                          {entry.error && <Badge variant="destructive" className="ml-1">{t("run_journal.unreadable")}</Badge>}
                        </summary>
                        {entry.error ? (
                          <p className="mt-0.5 text-destructive">{entry.error}</p>
                        ) : (
                          <pre className="mt-0.5 max-h-96 overflow-auto whitespace-pre-wrap break-words rounded bg-background p-1.5 font-mono">{JSON.stringify(entry.body, null, 2)}</pre>
                        )}
                      </details>
                    </li>
                  );
                })}
              </ol>
            </li>
          );
        })}
      </ol>
      {next !== null && (
        <Button type="button" variant="outline" size="sm" className="mt-1.5" disabled={loading} onClick={() => void load(next, false)}>
          {t("run_journal.more")}
        </Button>
      )}
    </div>
  );
}
