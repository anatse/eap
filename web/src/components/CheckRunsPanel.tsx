import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { CheckCircle2, CircleDot, ExternalLink, Loader2, RotateCcw, XCircle } from "lucide-react";
import { getValidationExecution, type CheckRunInfo, type ValidationExecutionDetail } from "@/api";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { Markdown } from "@/components/Markdown";
import { parseBuildLog } from "@/components/build-log/parseBuildLog";
import { isTerminal } from "@/lib/validationLog";

const CHECK_ICON: Record<string, React.ReactNode> = {
  success: <CheckCircle2 className="size-3.5 text-green-600" />,
  failure: <XCircle className="size-3.5 text-red-600" />,
};

/// `details_json` defaults to a bare `null` (see `ReportCheckRunRequest`'s
/// own `#[serde(default)]`) whenever a caller doesn't report any -- worth
/// hiding the "Details" toggle entirely rather than showing an expandable
/// panel for `null` or `{}`.
function hasDetails(v: unknown): boolean {
  if (v === null || v === undefined) return false;
  if (typeof v === "object") return Object.keys(v as object).length > 0;
  return true;
}

/// `details_json.summary` (the short, human-facing line a real reporter
/// sends -- e.g. Jenkinsfile.example's own `"build.sh passed"`/`"build.sh
/// exited non-zero"`, or `xtask clippy-report`'s real Markdown diagnostic
/// list) shown inline for every check, not just failures -- found live:
/// a real successful check-run's own summary was previously only
/// reachable by expanding the raw JSON, and only for failures at that,
/// so a passing build's own "what actually ran" was invisible.
/// `details_json` has no fixed shape (`report_check_run`'s own doc: a
/// reporter's free-form JSON), so this stays defensive rather than
/// assuming the field exists or is a string.
export function isJenkinsTarget(targetUrl: string): boolean {
  try {
    const url = new URL(targetUrl, "https://platform.invalid");
    const hostname = url.hostname.toLowerCase();
    const pathname = url.pathname.toLowerCase();
    return hostname.includes("jenkins") || pathname.includes("/jenkins") || pathname.split("/").includes("job");
  } catch {
    return false;
  }
}

function getSummary(v: unknown): string | undefined {
  if (v !== null && typeof v === "object" && "summary" in v) {
    const s = (v as { summary: unknown }).summary;
    if (typeof s === "string" && s.length > 0) return s;
  }
  return undefined;
}

function getExecutionId(v: unknown): string | null {
  if (v === null || typeof v !== "object" || !("execution_id" in v)) return null;
  const id = (v as { execution_id: unknown }).execution_id;
  return typeof id === "string" && id.length > 0 ? id : null;
}

function getOmittedBuildLogRecords(v: unknown): number {
  if (v === null || typeof v !== "object" || !("truncated" in v) || !("omitted_records" in v)) return 0;
  const details = v as { truncated: unknown; omitted_records: unknown };
  return details.truncated === true && typeof details.omitted_records === "number" &&
    Number.isSafeInteger(details.omitted_records) && details.omitted_records > 0
    ? details.omitted_records
    : 0;
}

/// UI-10 (`tasks/new_features_plan.md`): extracted from
/// `MergeRequestDetailPage`'s own `BuildsTab` on this component's second
/// real call site (`CommitDiffPage`, NF-6's own check-run wiring made
/// this visible for the first time on a bare commit, not just an MR's
/// source tip) -- the same "second call site earns an extraction"
/// discipline UI-9 follow-up 3 already used for `CopyButton`.
/// `expandedCheck` is owned internally now rather than lifted to each
/// caller, since neither real call site needs to observe it.
export function CheckRunsPanel({ repoId, checkRuns, onRerun }: { repoId: string; checkRuns: CheckRunInfo[] | null; onRerun?: () => Promise<void> }) {
  const { t } = useTranslation();
  const [expandedCheck, setExpandedCheck] = useState<string | null>(null);
  const [rerunning, setRerunning] = useState(false);

  if (checkRuns === null) {
    return <Skeleton className="h-6 w-full" />;
  }
  if (checkRuns.length === 0) {
    return <p className="text-sm text-muted-foreground">No checks reported for this commit.</p>;
  }

  return (
    <Card className="p-4">
      <ul className="flex flex-col gap-3">
        {checkRuns.map((run) => {
          const summary = getSummary(run.details_json);
          const buildLogs =
            run.context.startsWith("build-task/") &&
            run.details_json !== null &&
            typeof run.details_json === "object" &&
            "logs" in run.details_json &&
            typeof (run.details_json as { logs?: unknown }).logs === "string"
              ? parseBuildLog((run.details_json as { logs: string }).logs)
              : null;
          const executionId = getExecutionId(run.details_json);
          const hasBuildLogs = buildLogs !== null;
          const hasExecutionLog = !hasBuildLogs && executionId !== null;
          const hasLog = hasBuildLogs || hasExecutionLog;
          const omittedBuildLogRecords = hasBuildLogs ? getOmittedBuildLogRecords(run.details_json) : 0;
          const hasRawDetails = hasDetails(run.details_json);
          const expanded = expandedCheck === run.id;
          return (
            <li key={run.id} className="flex flex-col gap-1 text-sm">
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                {run.status !== "completed" ? (
                  <Loader2 className="size-3.5 animate-spin text-muted-foreground" />
                ) : (
                  (CHECK_ICON[run.conclusion ?? ""] ?? <CircleDot className="size-3.5 text-muted-foreground" />)
                )}
                <span className="font-mono">{run.context}</span>
                <span className="text-xs text-muted-foreground">{run.status === "completed" ? run.conclusion : run.status}</span>
                {/* `created_at` is the only real timestamp this row has -- a reporter
                    posts once, at completion (`report_check_run`'s own doc), so there
                    is no real "started at" to compute an actual duration from. Shown
                    as-is rather than fabricating a duration from nothing. */}
                <span className="text-xs text-muted-foreground" title={new Date(run.created_at).toISOString()}>
                  {new Date(run.created_at).toLocaleString()}
                </span>
                <div className="ml-auto flex items-center gap-3">
                  {run.target_url && (
                    <a
                      href={run.target_url}
                      target="_blank"
                      rel="noreferrer"
                      className="inline-flex items-center gap-1 text-xs text-muted-foreground underline hover:text-foreground"
                    >
                      {isJenkinsTarget(run.target_url) ? t("check_runs_panel.view_in_jenkins") : t("check_runs_panel.view_result")}
                      <ExternalLink className="size-3" />
                    </a>
                  )}
                  {(hasLog || hasRawDetails) && (
                    <button
                      type="button"
                      className="text-xs text-muted-foreground underline hover:text-foreground"
                      onClick={() => setExpandedCheck((prev) => (prev === run.id ? null : run.id))}
                    >
                      {expanded ? (hasLog ? "Hide build log" : "Hide raw details") : hasLog ? "View build log" : "Raw details"}
                    </button>
                  )}
                  {hasBuildLogs && !expanded && omittedBuildLogRecords > 0 && (
                    <span className="text-xs text-muted-foreground">
                      {t("check_runs_panel.omitted_records", { count: omittedBuildLogRecords })}
                    </span>
                  )}
                  {hasBuildLogs && !expanded && (
                    <span className="text-xs text-muted-foreground">
                      {t("check_runs_panel.build_log_records", { count: buildLogs.length })}
                    </span>
                  )}
                  {onRerun && run.context === "agent/validate" && (
                    <button
                      type="button"
                      className="inline-flex items-center gap-1 text-xs text-muted-foreground underline hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50"
                      disabled={rerunning || run.status !== "completed"}
                      onClick={async () => {
                        setRerunning(true);
                        try {
                          await onRerun();
                        } finally {
                          setRerunning(false);
                        }
                      }}
                    >
                      <RotateCcw className="size-3" />
                      {rerunning ? t("check_runs_panel.rerunning") : t("check_runs_panel.rerun")}
                    </button>
                  )}
                </div>
              </div>
              {summary && <Markdown className="pl-[1.375rem] text-xs text-muted-foreground">{summary}</Markdown>}
              {expanded && hasExecutionLog && executionId !== null ? (
                <ExecutionLog repoId={repoId} executionId={executionId} />
              ) : hasRawDetails && expanded && hasBuildLogs ? (
                <ol aria-label="Build log records" className="ml-[1.375rem] flex max-h-[32rem] flex-col gap-0.5 overflow-auto rounded-md border bg-muted/30 p-2 font-mono text-xs">
                  {buildLogs.map((record, index) => (
                    <li
                      key={index}
                      data-level={record.level}
                      className={record.level === "error"
                        ? "whitespace-pre-wrap rounded bg-red-500/10 px-2 py-0.5 text-red-700 dark:text-red-300"
                        : record.level === "warning"
                          ? "whitespace-pre-wrap rounded bg-yellow-500/10 px-2 py-0.5 text-yellow-800 dark:text-yellow-300"
                          : "whitespace-pre-wrap px-2 py-0.5"}
                    >
                      {record.text}
                    </li>
                  ))}
                </ol>
              ) : hasRawDetails && expanded ? (
                <pre className="overflow-x-auto rounded-md border bg-muted/30 p-2 text-xs">{JSON.stringify(run.details_json, null, 2)}</pre>
              ) : null}
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

/// REQ-VAL-002/REQ-VAL-007: the log of a validation execution, read from the moment its Job starts and
/// polled while it runs -- the builds tab shows the live tail instead of waiting for the terminal check.
function ExecutionLog({ repoId, executionId }: { repoId: string; executionId: string }) {
  const [detail, setDetail] = useState<ValidationExecutionDetail | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setInterval> | undefined;
    const load = async () => {
      try {
        const next = await getValidationExecution(repoId, executionId);
        if (cancelled) return;
        setDetail(next);
        if (isTerminal(next.status) && timer !== undefined) clearInterval(timer);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    };
    void load();
    timer = setInterval(() => void load(), 5_000);
    return () => {
      cancelled = true;
      if (timer !== undefined) clearInterval(timer);
    };
  }, [repoId, executionId]);

  if (error !== null) return <p className="ml-[1.375rem] text-xs text-destructive">{error}</p>;
  if (detail === null) return <p className="ml-[1.375rem] text-xs text-muted-foreground">Loading build log…</p>;
  return (
    <div className="ml-[1.375rem] flex flex-col gap-1">
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <span className="font-mono">{detail.status}</span>
        <span>{detail.stage}</span>
        {!isTerminal(detail.status) && <span className="inline-flex items-center gap-1"><Loader2 className="size-3 animate-spin" />live</span>}
      </div>
      <pre className="max-h-[32rem] overflow-auto rounded-md border bg-muted/30 p-2 font-mono text-xs whitespace-pre-wrap">{detail.logs || "The Job has not written a log line yet."}</pre>
      {detail.logs_truncated && <p className="text-xs text-muted-foreground">The middle of the log was cut; task markers are kept.</p>}
    </div>
  );
}
