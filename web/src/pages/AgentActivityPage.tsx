import { useEffect, useMemo, useState } from "react";
import { AlertCircle, Bot, CheckCircle2, ChevronDown, CircleDot, Clock, GitBranch, GitPullRequest, Lightbulb, Search, ShieldCheck, User, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router";
import { approveAgentRunPolicy, getAgentRun, getCurrentUser, listAgentActivity, listAgentRunFeedback, listAgentRunPolicyEvaluations, listAgentRuns, type AgentActivityEntry, type AgentRunFeedbackEvent, type AgentRunInfo, type AgentRunPolicyEvaluation, type CurrentUser, type UserInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { RunJournal } from "@/components/RunJournal";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

const RUN_STATUSES = ["created", "running", "waiting_feedback", "waiting_human", "waiting_external", "completed", "failed", "cancelled", "timed_out"] as const;

/// Phase 7, 7E -- the web UI's own view over `GET /repos/{id}/agent-activity`
/// (`agent_activity.rs`), the same `agent_provenance` rows the MCP tool
/// `list_agent_activity` reads. Found live, 2026-08-16: the whole Agent
/// Gateway (7A-7F) had no web UI surface at all before this page --
/// every real action an AI agent takes against a repository (propose a
/// change, open an MR, record why) was only ever visible through a raw
/// MCP client. This page is that missing visibility, for a human.
///
/// **User-reported (2026-09), rebuilt as a master-detail split**: the
/// original layout stacked a grid of run cards (each with its own inline
/// timeline) above a second, separately-scrolling flat activity list --
/// "hard to read, unclear how things relate", and clicking "show run
/// activity" just re-filtered that same flat list below, invisibly, with
/// no indication anything had happened. The left pane now lists
/// selectable items (runs, then anything not tied to a run); the right
/// pane shows exactly the selected item's own detail -- one place that
/// visibly changes on click, nothing to scroll past to find it.
type Selection = { kind: "run"; id: string } | { kind: "entry"; key: string } | null;

export function AgentActivityPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = useRepoDisplayName(repoId);
  const usersBySub = useUserDirectory();

  const [entries, setEntries] = useState<AgentActivityEntry[] | null>(null);
  const [runs, setRuns] = useState<AgentRunInfo[] | null>(null);
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selection, setSelection] = useState<Selection>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<string>("all");

  const query = new URLSearchParams(location.search);
  const focusAction = query.get("action");
  const focusResourceRef = query.get("resource_ref");
  const focusRun = query.get("run");
  const focusTask = query.get("task");
  const hasFocus = Boolean(focusAction && focusResourceRef);

  useEffect(() => {
    listAgentActivity(repoId)
      .then(setEntries)
      .catch((e: unknown) => setError(String(e)));
  }, [repoId]);

  async function loadRuns() {
    try {
      setRuns(await listAgentRuns(repoId));
    } catch {
      setRuns([]);
    }
  }

  useEffect(() => {
    void loadRuns();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  useEffect(() => {
    // This is only used to put a friendly name on human activity rows
    // for the *current* user without waiting on the user directory fetch
    // (`useUserDirectory` above) -- every other human actor resolves
    // through that directory instead (`actorForRun`/`actorLabel`). Agent
    // rows use their token kind/model and never expose a UUID as the
    // actor headline; the raw subject remains available in technical
    // details.
    getCurrentUser().then(setCurrentUser).catch(() => setCurrentUser(null));
  }, []);

  const filteredEntries = useMemo(
    () =>
      entries
        ? hasFocus
          ? entries.filter((entry) => entry.action === focusAction && entry.resource_ref === focusResourceRef)
          : focusTask
            ? entries.filter((entry) => entry.agent_task_id === focusTask)
            : focusRun
              ? entries.filter((entry) => entry.agent_run_id === focusRun)
              : entries
        : null,
    [entries, hasFocus, focusAction, focusResourceRef, focusTask, focusRun],
  );
  const filteredRuns = useMemo(
    () =>
      runs
        ? focusTask
          ? runs.filter((run) => run.agent_task_id === focusTask)
          : focusRun
            ? runs.filter((run) => run.id === focusRun)
            : hasFocus
              ? []
              : runs
        : null,
    [runs, focusTask, focusRun, hasFocus],
  );
  const otherEntries = useMemo(() => (filteredEntries ?? []).filter((entry) => !entry.agent_run_id), [filteredEntries]);

  // User-reported: the list "grows and it's already hard to find
  // something" -- a free-text search plus a run-status filter, applied
  // only to what the left pane renders (never to `selection` itself, so
  // typing a query that would hide the currently open item doesn't blank
  // the right pane).
  const normalizedQuery = searchQuery.trim().toLowerCase();
  const searchedRuns = useMemo(
    () =>
      (filteredRuns ?? []).filter(
        (run) => (statusFilter === "all" || run.status === statusFilter) && (normalizedQuery === "" || runSearchText(run, currentUser, t, usersBySub).includes(normalizedQuery)),
      ),
    [filteredRuns, statusFilter, normalizedQuery, currentUser, t, usersBySub],
  );
  const searchedOtherEntries = useMemo(
    () => otherEntries.filter((entry) => normalizedQuery === "" || entrySearchText(entry, currentUser, t, usersBySub).includes(normalizedQuery)),
    [otherEntries, normalizedQuery, currentUser, t, usersBySub],
  );
  const hasAnyToSearch = (filteredRuns?.length ?? 0) > 0 || otherEntries.length > 0;
  const hasSearchResults = searchedRuns.length > 0 || searchedOtherEntries.length > 0;

  // Auto-select something as soon as data + any URL filter are known, so
  // the right pane is never blank on a first load -- but only once, and
  // only if nothing has been explicitly clicked yet (a real click always
  // wins over this).
  useEffect(() => {
    if (selection !== null) return;
    if (filteredRuns && filteredRuns.length > 0) {
      setSelection({ kind: "run", id: filteredRuns[0].id });
    } else if (filteredEntries && otherEntries.length > 0) {
      setSelection({ kind: "entry", key: entryKey(otherEntries[0]) });
    }
  }, [filteredRuns, filteredEntries, otherEntries, selection]);

  const selectedRun = selection?.kind === "run" ? (filteredRuns ?? []).find((run) => run.id === selection.id) : undefined;
  const selectedEntry = selection?.kind === "entry" ? otherEntries.find((entry) => entryKey(entry) === selection.key) : undefined;

  return (
    <div className="mx-auto max-w-6xl px-4 py-8">
      <div className="mb-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>{t("repo_nav.agent_activity")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        {/* AEP 2.0 mockup header: the page is a dispatcher view, so the
            title carries a live count of what is running right now --
            the same real run list the pane below renders, never a
            second diverging source. */}
        <div className="mt-2 flex items-center gap-2.5">
          <h1 className="font-heading text-xl font-semibold">{t("agent_activity_page.title", { defaultValue: "Запуски агентов" })}</h1>
          {runs && (
            <span className="flex items-center gap-1.5 rounded-full bg-green-500/10 px-2.5 py-0.5 font-mono text-[11px] tabular-nums text-green-500 dark:text-green-400">
              <span className="size-1.5 rounded-full bg-green-500" />
              {(runs ?? []).filter((r) => r.status === "running").length} {t("agent_activity_page.running_now", { defaultValue: "работают" })}
            </span>
          )}
        </div>
        <p className="mt-1 text-sm text-muted-foreground">{t("agent_activity_page.description")}</p>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {entries === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {entries && (
        <>
          {(hasFocus || focusTask || focusRun) && (
            <Alert className="mb-4">
              <Bot />
              <AlertTitle>{t("agent_activity_page.focused_activity")}</AlertTitle>
              <AlertDescription className="flex flex-wrap items-center gap-2">
                {hasFocus && (
                  <>
                    <span>{focusAction}</span>
                    <span className="font-mono">{focusResourceRef}</span>
                  </>
                )}
                {focusTask && <span>{t("agent_activity_page.filtered_by_task")}</span>}
                {focusRun && !focusTask && !hasFocus && <span>{t("agent_activity_page.filtered_by_run")}</span>}
                <Link to={`/repos/${repoId}/agent-activity`} className="text-primary hover:underline">
                  {t("agent_activity_page.show_all_activity")}
                </Link>
              </AlertDescription>
            </Alert>
          )}

          <div className="flex flex-col gap-4 lg:flex-row lg:items-start">
            {/* Left pane: everything selectable. `lg:sticky` + its own
                `max-h`/`overflow-y-auto` (RepoBrowsePage's own tree-pane
                precedent) is what makes this scroll independently of the
                right pane -- found live: without a height constraint on
                both sides, the taller pane just grew the whole row, and
                scrolling carried both away from each other, in opposite
                directions, with nothing to anchor either. */}
            <div className="flex w-full shrink-0 flex-col gap-4 lg:w-80 lg:sticky lg:top-4 lg:max-h-[calc(100vh-2rem)] lg:self-start lg:overflow-y-auto">
              {hasAnyToSearch && (
                <div className="flex flex-col gap-2">
                  <div className="relative">
                    <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
                    <Input
                      value={searchQuery}
                      onChange={(e) => setSearchQuery(e.target.value)}
                      placeholder={t("agent_activity_page.search_placeholder")}
                      className="pl-8"
                      aria-label={t("agent_activity_page.search_placeholder")}
                    />
                  </div>
                  {filteredRuns && filteredRuns.length > 0 && (
                    <Select value={statusFilter} onValueChange={setStatusFilter}>
                      <SelectTrigger className="w-full" aria-label={t("agent_activity_page.all_statuses")}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="all">{t("agent_activity_page.all_statuses")}</SelectItem>
                        {RUN_STATUSES.map((status) => (
                          <SelectItem key={status} value={status}>
                            {t(`agent_activity_page.statuses.${status}`)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </div>
              )}
              {searchedRuns.length > 0 && (
                <section aria-labelledby="agent-runs-heading">
                  <h2 id="agent-runs-heading" className="mb-2 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                    {t("agent_activity_page.runs_title")}
                  </h2>
                  <Card className="divide-y p-0">
                    {searchedRuns.map((run) => (
                      <RunListItem
                        key={run.id}
                        run={run}
                        entries={entries}
                        selected={selection?.kind === "run" && selection.id === run.id}
                        currentUser={currentUser}
                        t={t}
                        onSelect={() => setSelection({ kind: "run", id: run.id })}
                      />
                    ))}
                  </Card>
                </section>
              )}
              {searchedOtherEntries.length > 0 && (
                <section aria-labelledby="other-activity-heading">
                  <h2 id="other-activity-heading" className="mb-2 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                    {t("agent_activity_page.other_activity")}
                  </h2>
                  <Card className="divide-y p-0">
                    {searchedOtherEntries.map((entry) => (
                      <EntryListItem
                        key={entryKey(entry)}
                        entry={entry}
                        selected={selection?.kind === "entry" && selection.key === entryKey(entry)}
                        currentUser={currentUser}
                        t={t}
                        onSelect={() => setSelection({ kind: "entry", key: entryKey(entry) })}
                      />
                    ))}
                  </Card>
                </section>
              )}
              {!hasAnyToSearch && (
                <p className="px-1 py-6 text-center text-sm text-muted-foreground">
                  {hasFocus || focusTask || focusRun ? t("agent_activity_page.focused_activity_not_found") : t("agent_activity_page.no_activity_yet")}
                </p>
              )}
              {hasAnyToSearch && !hasSearchResults && (
                <p className="px-1 py-6 text-center text-sm text-muted-foreground">{t("agent_activity_page.no_search_results")}</p>
              )}
            </div>

            {/* Right pane: detail for whatever is selected on the left --
                independently scrollable for the same reason as the left
                pane above (a long run timeline must not carry the run
                list away with it). */}
            <div className="min-w-0 flex-1 lg:sticky lg:top-4 lg:max-h-[calc(100vh-2rem)] lg:self-start lg:overflow-y-auto">
              {selectedRun && (
                <RunDetail
                  run={selectedRun}
                  entries={entries}
                  t={t}
                  repoId={repoId}
                  onRunsChanged={loadRuns}
                  hasRun={(id) => (runs ?? []).some((candidate) => candidate.id === id)}
                  onSelectRun={(id) => setSelection({ kind: "run", id })}
                />
              )}
              {selectedEntry && <ActivityEntryDetail entry={selectedEntry} currentUser={currentUser} t={t} i18n={i18n} repoId={repoId} />}
              {!selectedRun && !selectedEntry && hasAnyToSearch && (
                <Card className="p-6 text-center text-sm text-muted-foreground">{t("agent_activity_page.select_hint")}</Card>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
}

function entryKey(entry: AgentActivityEntry): string {
  return `${entry.action}-${entry.resource_ref}-${entry.created_at}`;
}

/// Free-text search fields for one run/entry, lowercased and joined --
/// covers everything a person would plausibly type to relocate a specific
/// item in a growing list: who acted, what they did, and the real
/// artifacts (commit/MR/model) it's linked to.
function runSearchText(run: AgentRunInfo, currentUser: CurrentUser | null, t: (key: string, options?: Record<string, unknown>) => string, usersBySub: Map<string, UserInfo>): string {
  return [actorForRun(run, currentUser, usersBySub), run.summary, run.harness, run.model_id, run.id, t(`agent_activity_page.statuses.${run.status}`)]
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
}

function entrySearchText(entry: AgentActivityEntry, currentUser: CurrentUser | null, t: (key: string, options?: Record<string, unknown>) => string, usersBySub: Map<string, UserInfo>): string {
  return [actionTitle(t, entry.action), actorLabel(t, entry, currentUser, usersBySub), entry.model_id, entry.commit_sha, entry.merge_request_id, entry.outcome, entry.resource_ref]
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
}

/// Most runs never get an explicit `transition_agent_run(summary=...)`
/// call before finishing -- `propose_file_change`/`open_merge_request`/
/// `complete_task` don't set it either, so `run.summary` is NULL far more
/// often than not. User-reported (2026-09-11): every such run showed the
/// same uninformative placeholder even though real, descriptive data
/// already exists for it elsewhere (a recorded decision's own title, or
/// simply which actions it took). Prefer that real data over the generic
/// placeholder, which is now reserved for the genuinely-empty case: a run
/// with no summary and no actions yet.
function synthesizeRunSummary(run: AgentRunInfo, entries: AgentActivityEntry[], t: (key: string, options?: Record<string, unknown>) => string): string {
  if (run.summary) return run.summary;
  const ownEntries = entries.filter((entry) => entry.agent_run_id === run.id);
  const latestDecision = [...ownEntries].reverse().find((entry) => entry.decision_title);
  if (latestDecision?.decision_title) return latestDecision.decision_title;
  if (ownEntries.length > 0) {
    const distinctActions = [...new Set(ownEntries.map((entry) => actionTitle(t, entry.action)))];
    return t("agent_activity_page.run_summary_from_actions", { actions: distinctActions.join(", ") });
  }
  return t("agent_activity_page.run_without_summary");
}

function RunListItem({
  run,
  entries,
  selected,
  currentUser,
  t,
  onSelect,
}: {
  run: AgentRunInfo;
  entries: AgentActivityEntry[];
  selected: boolean;
  currentUser: CurrentUser | null;
  t: (key: string, options?: Record<string, unknown>) => string;
  onSelect: () => void;
}) {
  const usersBySub = useUserDirectory();
  const actor = actorForRun(run, currentUser, usersBySub);
  return (
    <button
      type="button"
      onClick={onSelect}
      aria-current={selected}
      className={`flex w-full items-start gap-2 px-3 py-3 text-left text-sm transition-colors hover:bg-muted/50 ${selected ? "bg-primary/5" : ""}`}
    >
      <CircleDot className={`mt-0.5 size-3.5 shrink-0 ${selected ? "text-primary" : "text-muted-foreground"}`} />
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="truncate font-medium">{actor}</span>
          <Badge variant="outline" className="shrink-0 text-[10px]">{t(`agent_activity_page.statuses.${run.status}`)}</Badge>
        </div>
        <p className="mt-0.5 truncate text-xs text-muted-foreground">{synthesizeRunSummary(run, entries, t)}</p>
      </div>
    </button>
  );
}

function EntryListItem({
  entry,
  selected,
  currentUser,
  t,
  onSelect,
}: {
  entry: AgentActivityEntry;
  selected: boolean;
  currentUser: CurrentUser | null;
  t: (key: string, options?: Record<string, unknown>) => string;
  onSelect: () => void;
}) {
  const usersBySub = useUserDirectory();
  return (
    <button
      type="button"
      onClick={onSelect}
      aria-current={selected}
      className={`flex w-full items-start gap-2 px-3 py-3 text-left text-sm transition-colors hover:bg-muted/50 ${selected ? "bg-primary/5" : ""}`}
    >
      <ActionIcon action={entry.action} selected={selected} />
      <div className="min-w-0 flex-1">
        <span className="block truncate font-medium">{actionTitle(t, entry.action)}</span>
        <span className="mt-0.5 block truncate text-xs text-muted-foreground">{actorLabel(t, entry, currentUser, usersBySub)}</span>
      </div>
    </button>
  );
}

function actorForRun(run: AgentRunInfo, currentUser: CurrentUser | null, usersBySub: Map<string, UserInfo>): string {
  if (run.token_kind === "agent") return run.model_id ? `${run.harness} · ${run.model_id}` : run.harness;
  if (currentUser?.subject === run.subject) return currentUser.display_name;
  return resolveDisplayName(usersBySub, run.subject);
}

function RunDetail({
  run,
  entries,
  t,
  repoId,
  onRunsChanged,
  hasRun,
  onSelectRun,
}: {
  run: AgentRunInfo;
  entries: AgentActivityEntry[];
  t: (key: string, options?: Record<string, unknown>) => string;
  repoId: string;
  onRunsChanged: () => Promise<void>;
  /// The parent-run reference below is only ever a clickable jump within
  /// this same loaded list -- `listAgentRuns` has no per-id lookup, so a
  /// parent trimmed by pagination/filtering is shown as plain text
  /// instead of a link that would silently do nothing.
  hasRun: (id: string) => boolean;
  onSelectRun: (id: string) => void;
}) {
  const [feedback, setFeedback] = useState<AgentRunFeedbackEvent[] | null>(null);
  const [policyEvaluations, setPolicyEvaluations] = useState<AgentRunPolicyEvaluation[] | null>(null);
  const [evidenceError, setEvidenceError] = useState(false);
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);
  const [diagnosticRun, setDiagnosticRun] = useState<AgentRunInfo | null>(null);

  async function loadEvidence() {
    try {
      const [nextFeedback, nextPolicyEvaluations] = await Promise.all([listAgentRunFeedback(repoId, run.id), listAgentRunPolicyEvaluations(repoId, run.id)]);
      setFeedback(nextFeedback);
      setPolicyEvaluations(nextPolicyEvaluations);
    } catch {
      setEvidenceError(true);
    }
  }

  useEffect(() => {
    setFeedback(null);
    setPolicyEvaluations(null);
    setEvidenceError(false);
    setDiagnosticRun(null);
    void loadEvidence();
    getAgentRun(repoId, run.id).then(setDiagnosticRun).catch(() => setDiagnosticRun(null));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, run.id]);

  /// Approving a gate here should also update the run's own status in the
  /// left pane (`waiting_human` -> `running`, once the retried action
  /// resumes it) and this pane's own timeline -- both are otherwise stale
  /// snapshots taken before the approval.
  async function handleApproved() {
    await loadEvidence();
    await onRunsChanged();
  }

  useEffect(() => {
    getCurrentUser().then(setCurrentUser).catch(() => setCurrentUser(null));
  }, []);

  const usersBySub = useUserDirectory();
  const actor = actorForRun(run, currentUser, usersBySub);

  return (
    <Card className="p-4">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="font-medium">{actor}</h3>
        <TokenKindBadge kind={run.token_kind} />
        <Badge variant="outline">{t(`agent_activity_page.statuses.${run.status}`)}</Badge>
      </div>
      <p className="mt-1 text-sm text-muted-foreground">{synthesizeRunSummary(run, entries, t)}</p>
      {diagnosticRun?.diagnostics && (
        <div className="mt-2 rounded-md border p-2 text-xs" data-testid="agent-run-diagnostics">
          <div className="font-medium">{t("task_history.diagnostics_title")}</div>
          {diagnosticRun.diagnostics.status === "manual" ? <p>{t("task_history.diagnostic_manual")}</p> : diagnosticRun.diagnostics.events.length === 0 ? (
            <p className="mt-1 text-muted-foreground">{t(`task_history.diagnostics_${diagnosticRun.diagnostics.status}`)}</p>
          ) : diagnosticRun.diagnostics.events.map((event) => (
            <div key={event.seq} className="mt-1 border-t pt-1">
              <p>{event.code} · {event.stage}</p>
              <p>{t("task_history.diagnostic_progress")}: {event.last_progress_at ? new Date(event.last_progress_at).toLocaleString() : t("task_history.diagnostic_unknown")}</p>
              <p>{t("task_history.diagnostic_next_action")}: {event.next_action}</p>
              {event.retry_at && <p>{t("task_history.diagnostic_retry_at")}: {new Date(event.retry_at).toLocaleString()}</p>}
            </div>
          ))}
        </div>
      )}
      <p className="mt-2 text-xs text-muted-foreground">{t("agent_activity_page.run_started", { date: new Date(run.created_at).toLocaleString() })}</p>
      {run.parent_run_id && (
        <p className="mt-1 text-xs text-muted-foreground">
          {t("agent_activity_page.continues_run")}{" "}
          {hasRun(run.parent_run_id) ? (
            <button type="button" className="font-mono underline hover:text-foreground" onClick={() => onSelectRun(run.parent_run_id!)}>
              {run.parent_run_id}
            </button>
          ) : (
            <span className="font-mono">{run.parent_run_id}</span>
          )}
        </p>
      )}
      <div className="mt-3 rounded-md border bg-muted/20 p-2 text-xs">
        <div className="font-medium">{t("agent_activity_page.usage_title")}</div>
        <div className="mt-1 flex flex-wrap gap-x-3 gap-y-1 text-muted-foreground">
          {/* A missing report is unknown, never zero: `null` from the API is not a number to print. */}
          <span>{run.input_tokens != null ? t("agent_activity_page.usage_input_tokens", { count: run.input_tokens }) : t("agent_activity_page.usage_not_reported")}</span>
          <span>{run.output_tokens != null ? t("agent_activity_page.usage_output_tokens", { count: run.output_tokens }) : t("agent_activity_page.usage_not_reported")}</span>
          {run.reported_cost_micros != null && <span>{t("agent_activity_page.usage_cost", { amount: (run.reported_cost_micros / 1_000_000).toFixed(4) })}</span>}
        </div>
        {/* Run totals are an external self-report: the deployment quota does not enforce or guarantee them. */}
        <div className="mt-1 text-muted-foreground">{t("agent_activity_page.usage_external_note")}</div>
        {run.usage_source && <div className="mt-1 text-muted-foreground">{t("agent_activity_page.usage_source", { source: run.usage_source })}</div>}
      </div>
      <RunJournal repoId={repoId} run={run} />
      {run.context_pack_id && (
        <div className="mt-3 rounded-md border border-primary/20 bg-primary/5 p-2 text-xs">
          <div className="font-medium">{t("agent_activity_page.context_pack")}</div>
          <div className="mt-1 break-all font-mono text-muted-foreground">{run.context_pack_id}</div>
          {run.context_pack_manifest_hash && (
            <div className="mt-1 break-all font-mono text-muted-foreground">
              {t("agent_activity_page.context_pack_hash")}: {run.context_pack_manifest_hash}
            </div>
          )}
          <div className="mt-1 text-muted-foreground">{t("agent_activity_page.context_pack_hint")}</div>
        </div>
      )}
      {run.waiting_external_operation && (
        <div className="mt-3 rounded-md border border-amber-500/30 bg-amber-500/5 p-2 text-xs" data-testid="waiting-external-operation">
          <div className="font-medium">{t("agent_activity_page.waiting_external_operation")}</div>
          <div className="mt-1 flex flex-wrap items-center gap-2">
            <span className="font-mono">{run.waiting_external_operation.operation_id}</span>
            <Badge variant="outline">{t(`agent_activity_page.external_operation_statuses.${run.waiting_external_operation.status}`)}</Badge>
          </div>
          <div className="mt-1 text-muted-foreground">
            {t("agent_activity_page.external_operation_scope", { scope: run.waiting_external_operation.scope, permission: run.waiting_external_operation.permission })}
          </div>
          <div className="mt-1 text-muted-foreground">
            {t("agent_activity_page.external_operation_attempts", { count: run.waiting_external_operation.reconcile_attempts })}
            {run.waiting_external_operation.next_reconcile_at && (
              <> · {t("agent_activity_page.external_operation_next_reconcile", { date: new Date(run.waiting_external_operation.next_reconcile_at).toLocaleString() })}</>
            )}
          </div>
          {run.waiting_external_operation.reconcile_deadline_at && (
            <div className="mt-1 text-muted-foreground">
              {t("agent_activity_page.external_operation_deadline", { date: new Date(run.waiting_external_operation.reconcile_deadline_at).toLocaleString() })}
            </div>
          )}
        </div>
      )}
      <p className="mt-3 font-mono text-xs text-muted-foreground">{run.id}</p>
      <AgentRunTimeline run={run} entries={entries} feedback={feedback} policyEvaluations={policyEvaluations} error={evidenceError} t={t} repoId={repoId} onApproved={handleApproved} />
    </Card>
  );
}

type TimelineItem =
  | { kind: "run" | "action" | "feedback" | "policy" | "finish"; at: string; entry?: AgentActivityEntry; feedback?: AgentRunFeedbackEvent; policy?: AgentRunPolicyEvaluation };

function AgentRunTimeline({
  run,
  entries,
  feedback,
  policyEvaluations,
  error,
  t,
  repoId,
  onApproved,
}: {
  run: AgentRunInfo;
  entries: AgentActivityEntry[];
  feedback: AgentRunFeedbackEvent[] | null;
  policyEvaluations: AgentRunPolicyEvaluation[] | null;
  error: boolean;
  t: (key: string, options?: Record<string, unknown>) => string;
  repoId: string;
  onApproved: () => Promise<void>;
}) {
  const items: TimelineItem[] = [
    { kind: "run" as const, at: run.created_at },
    ...entries
      .filter((entry) => entry.agent_run_id === run.id)
      .map((entry) => ({ kind: "action" as const, at: entry.created_at, entry })),
    ...(feedback ?? []).map((event) => ({ kind: "feedback" as const, at: event.created_at, feedback: event })),
    ...(policyEvaluations ?? []).map((evaluation) => ({ kind: "policy" as const, at: evaluation.created_at, policy: evaluation })),
    ...(run.finished_at ? [{ kind: "finish" as const, at: run.finished_at }] : []),
  ].sort((left, right) => left.at.localeCompare(right.at));

  // A run only ever has one *currently* blocking gate: the most recent
  // gated evaluation, and only while the run itself still reports
  // `waiting_human`. Earlier gated evaluations in the same timeline were
  // already resolved (the run couldn't have progressed past them
  // otherwise) -- showing "Approve" on every one of them, including
  // stale/already-decided ones, would be misleading, not just noisy.
  const lastGatedPolicy = [...items].reverse().find((item) => item.kind === "policy" && isGatedVerdict(item.policy?.verdict));
  const blockingItem = run.status === "waiting_human" ? lastGatedPolicy : undefined;

  return (
    <div className="mt-4 border-t pt-3" data-testid={`agent-run-timeline-${run.id}`}>
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">{t("agent_activity_page.timeline_title")}</p>
        <span className="text-xs text-muted-foreground">
          {t("agent_activity_page.timeline_events", { count: items.length })}
        </span>
      </div>
      {error ? (
        <p className="mt-2 text-xs text-amber-700">{t("agent_activity_page.timeline_unavailable")}</p>
      ) : (
        <ol className="mt-3 space-y-3 border-l pl-4">
          {items.map((item, index) => (
            <li key={`${item.kind}-${item.at}-${index}`} className="relative text-xs">
              <span className="absolute -left-[1.22rem] top-0.5 size-2 rounded-full border-2 border-background bg-primary" />
              <div className="flex flex-wrap items-baseline justify-between gap-x-2 gap-y-1">
                <span className="font-medium">{timelineTitle(t, item)}</span>
                <time className="text-muted-foreground" dateTime={item.at}>{new Date(item.at).toLocaleString()}</time>
              </div>
              <TimelineDetails item={item} t={t} repoId={repoId} runId={run.id} canApprove={item === blockingItem} onApproved={onApproved} />
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

function isGatedVerdict(verdict: string | undefined): boolean {
  return verdict === "human_gate" || verdict === "escalate";
}

function timelineTitle(t: (key: string, options?: Record<string, unknown>) => string, item: TimelineItem) {
  if (item.kind === "run") return t("agent_activity_page.timeline_run_created");
  if (item.kind === "finish") return t("agent_activity_page.timeline_run_finished");
  if (item.kind === "feedback") return t("agent_activity_page.timeline_feedback");
  if (item.kind === "policy") return t("agent_activity_page.timeline_policy", { verdict: item.policy?.verdict, risk: item.policy?.risk_class });
  return item.entry ? actionTitle(t, item.entry.action) : t("agent_activity_page.generic_action");
}

function TimelineDetails({
  item,
  t,
  repoId,
  runId,
  canApprove,
  onApproved,
}: {
  item: TimelineItem;
  t: (key: string, options?: Record<string, unknown>) => string;
  repoId: string;
  runId: string;
  canApprove: boolean;
  onApproved: () => Promise<void>;
}) {
  const [approving, setApproving] = useState(false);
  const [approveError, setApproveError] = useState<string | null>(null);

  async function approve(policyEvaluationId: string) {
    setApproveError(null);
    setApproving(true);
    try {
      await approveAgentRunPolicy(repoId, runId, policyEvaluationId);
      await onApproved();
    } catch (e) {
      setApproveError(String(e));
    } finally {
      setApproving(false);
    }
  }
  if (item.kind === "action" && item.entry) {
    const entry = item.entry;
    return (
      <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-muted-foreground">
        <span>{entry.token_kind === "agent" ? t("agent_activity_page.agent") : t("agent_activity_page.human")}</span>
        {entry.model_id && <span>{entry.model_id}</span>}
        {entry.commit_sha && <Link className="font-mono text-primary hover:underline" to={`/repos/${repoId}/commits/${entry.commit_sha}`}>{t("agent_activity_page.open_commit")} {entry.commit_sha.slice(0, 10)}</Link>}
        {entry.merge_request_id && <Link className="text-primary hover:underline" to={`/repos/${repoId}/merge-requests/${entry.merge_request_id}`}>{t("agent_activity_page.open_artifact_mr")}</Link>}
      </div>
    );
  }
  if (item.kind === "feedback" && item.feedback) {
    const event = item.feedback;
    return (
      <div className="mt-1 space-y-1 text-muted-foreground">
        <p>{event.topic} · {event.event_key}{event.conclusion ? ` · ${event.conclusion}` : ""}</p>
        {event.context && <p className="break-words">{event.context}</p>}
        <div className="flex flex-wrap gap-x-2">
          {event.sha && <Link className="font-mono text-primary hover:underline" to={`/repos/${repoId}/commits/${event.sha}`}>{t("agent_activity_page.open_commit")} {event.sha.slice(0, 10)}</Link>}
          {event.merge_request_id && <Link className="text-primary hover:underline" to={`/repos/${repoId}/merge-requests/${event.merge_request_id}`}>{t("agent_activity_page.open_artifact_mr")}</Link>}
        </div>
      </div>
    );
  }
  if (item.kind === "policy" && item.policy) {
    const evaluationId = item.policy.id;
    return (
      <div className="mt-1 space-y-1 text-muted-foreground">
        <p>{item.policy.action} · {item.policy.policy_version}</p>
        <p className="break-words">{item.policy.reason}</p>
        {item.policy.requested_paths.length > 0 && <p className="break-words font-mono">{item.policy.requested_paths.join(", ")}</p>}
        {canApprove && (
          <div className="pt-1">
            <Button size="sm" disabled={approving} onClick={() => void approve(evaluationId)}>
              {approving ? t("agent_activity_page.approving") : t("agent_activity_page.approve")}
            </Button>
            {approveError && <p className="mt-1 text-xs text-destructive">{approveError}</p>}
          </div>
        )}
      </div>
    );
  }
  return null;
}

/// The single-entry detail view, moved to the right pane for an entry not
/// tied to any run -- identical content to what the old flat list rendered
/// inline per row, just now shown for exactly one selected entry at a time.
function ActivityEntryDetail({
  entry,
  currentUser,
  t,
  i18n,
  repoId,
}: {
  entry: AgentActivityEntry;
  currentUser: CurrentUser | null;
  t: (key: string, options?: Record<string, unknown>) => string;
  i18n: { language: string };
  repoId: string;
}) {
  const usersBySub = useUserDirectory();
  return (
    <Card className="p-4">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <span className="font-medium">{actionTitle(t, entry.action)}</span>
        <TokenKindBadge kind={entry.token_kind} />
        <span className="text-xs text-muted-foreground">{t("agent_activity_page.via_mcp")}</span>
        <OutcomeBadge outcome={entry.outcome} />
      </div>
      <p className="mt-2 flex items-center gap-1.5 text-sm font-medium">
        {entry.token_kind === "agent" ? <Bot className="size-3.5 text-muted-foreground" /> : <User className="size-3.5 text-muted-foreground" />}
        {actorLabel(t, entry, currentUser, usersBySub)}
      </p>
      <p className="mt-1 text-sm text-muted-foreground">{actionDescription(t, entry.action)}</p>

      {entry.decision_body ? (
        <div className="mt-3 rounded-lg border bg-muted/20 p-3">
          <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">{t("agent_activity_page.decision_record")}</p>
          <p className="mt-1 font-medium">{entry.decision_title}</p>
          <p className="mt-1 whitespace-pre-wrap text-sm text-muted-foreground">{entry.decision_body}</p>
          {entry.decision_commit_sha && (
            <Link to={`/repos/${repoId}/commits/${entry.decision_commit_sha}`} className="mt-2 inline-flex font-mono text-xs text-primary hover:underline">
              {t("agent_activity_page.open_commit")} {entry.decision_commit_sha.slice(0, 12)}
            </Link>
          )}
        </div>
      ) : null}

      {entry.commit_sha || entry.merge_request_id || entry.repository_change_id || entry.agent_task_id ? (
        <div className="mt-3 rounded-lg border border-primary/20 bg-primary/5 p-3">
          <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">{t("agent_activity_page.traceability")}</p>
          <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
            {entry.commit_sha && (
              <Link to={`/repos/${repoId}/commits/${entry.commit_sha}`} className="font-mono text-primary hover:underline">
                {t("agent_activity_page.open_artifact_commit")} {entry.commit_sha.slice(0, 12)}
              </Link>
            )}
            {entry.merge_request_id && (
              <Link to={`/repos/${repoId}/merge-requests/${entry.merge_request_id}`} className="text-primary hover:underline">
                {t("agent_activity_page.open_artifact_mr")}
              </Link>
            )}
            {entry.agent_run_id && (
              <Link to={`/repos/${repoId}/agent-activity?run=${entry.agent_run_id}`} className="text-primary hover:underline">
                {t("agent_activity_page.open_agent_run")}
              </Link>
            )}
          </div>
          <div className="mt-2 grid gap-1 text-xs text-muted-foreground sm:grid-cols-[auto_1fr] sm:gap-x-3">
            {entry.repository_change_id && <><span>{t("agent_activity_page.repository_change")}</span><Link to={`/repos/${repoId}/changes/${entry.repository_change_id}/view`} title={entry.repository_change_id} className="text-primary hover:underline">{t("agent_activity_page.open_change_view")}</Link></>}
            {entry.agent_task_id && <><span>{t("agent_activity_page.agent_task")}</span><span className="break-all font-mono">{entry.agent_task_id}</span></>}
          </div>
        </div>
      ) : null}

      <details className="group mt-3 text-xs text-muted-foreground">
        <summary className="flex cursor-pointer list-none items-center gap-1 hover:text-foreground">
          <ChevronDown className="size-3 transition-transform group-open:rotate-180" />
          {t("agent_activity_page.technical_details")}
        </summary>
        <dl className="mt-2 grid gap-1 rounded-md bg-muted/40 p-2 sm:grid-cols-[auto_1fr] sm:gap-x-3">
          <dt>{t("agent_activity_page.action")}</dt>
          <dd className="font-mono">{entry.action}</dd>
          <dt>{t("agent_activity_page.subject")}</dt>
          <dd className="break-all font-mono">{entry.subject}</dd>
          <dt>{t("agent_activity_page.resource")}</dt>
          <dd className="break-all font-mono">{entry.resource_ref}</dd>
          {entry.model_id && <><dt>{t("agent_activity_page.model")}</dt><dd>{entry.model_id}</dd></>}
          {entry.session_id && <><dt>{t("agent_activity_page.session")}</dt><dd className="break-all font-mono">{entry.session_id}</dd></>}
          {entry.agent_run_id && <><dt>{t("agent_activity_page.agent_run")}</dt><dd className="break-all font-mono">{entry.agent_run_id}</dd></>}
        </dl>
      </details>
      <p className="mt-2 text-xs text-muted-foreground">{t("agent_activity_page.performed_at", { date: new Date(entry.created_at).toLocaleString(i18n.language) })}</p>
    </Card>
  );
}

/// A small, deliberately non-exhaustive map from real MCP tool names to
/// an icon -- unrecognized/future tool names fall back to a generic
/// dot rather than failing to render, since `action` is free text on
/// the backend (`agent_provenance.action`, whatever tool name recorded
/// it), not a closed enum this page can assume it has seen every value of.
function ActionIcon({ action, selected }: { action: string; selected?: boolean }) {
  const className = `size-4 shrink-0 mt-0.5 ${selected ? "text-primary" : "text-muted-foreground"}`;
  if (action === "propose_file_change") return <GitBranch className={className} />;
  if (action === "open_merge_request") return <GitPullRequest className={className} />;
  if (action === "record_decision") return <Lightbulb className={className} />;
  if (action === "validate_proposed_change") return <ShieldCheck className={className} />;
  return <Bot className={className} />;
}

function actionTitle(t: (key: string, options?: Record<string, unknown>) => string, action: string) {
  return t(`agent_activity_page.actions.${action}.title`, { defaultValue: action });
}

function actionDescription(t: (key: string, options?: Record<string, unknown>) => string, action: string) {
  return t(`agent_activity_page.actions.${action}.description`, { defaultValue: t("agent_activity_page.generic_action") });
}

function actorLabel(
  t: (key: string, options?: Record<string, unknown>) => string,
  entry: AgentActivityEntry,
  currentUser: CurrentUser | null,
  usersBySub: Map<string, UserInfo>,
) {
  if (entry.token_kind === "agent") {
    return entry.model_id
      ? t("agent_activity_page.agent_actor_with_model", { model: entry.model_id })
      : t("agent_activity_page.agent_actor");
  }
  if (currentUser?.subject === entry.subject) return currentUser.display_name;
  return resolveDisplayName(usersBySub, entry.subject);
}

function TokenKindBadge({ kind }: { kind: string }) {
  const { t } = useTranslation();
  return (
    <Badge variant="outline" className="gap-1">
      {kind === "agent" ? <Bot className="size-3" /> : <User className="size-3" />}
      {kind === "agent" ? t("agent_activity_page.agent") : t("agent_activity_page.human")}
    </Badge>
  );
}

/// Only `validate_proposed_change` sets a real outcome today (it knows
/// its own result synchronously, unlike propose_file_change/
/// open_merge_request/record_decision, whose eventual merged/closed/
/// reverted outcome is real, deferred scope) -- "completed" reads as a
/// pass, "timed out"/"job failed"/an "error: ..." string as a real
/// failure. Free text on the backend (`agent_provenance.outcome`, no
/// closed enum on this page's own end either), so an unrecognized
/// future value still renders, just without a color opinion.
function OutcomeBadge({ outcome }: { outcome?: string }) {
  const { t } = useTranslation();
  if (!outcome) return null;
  if (outcome === "completed") {
    return (
      <Badge variant="outline" className="gap-1 text-green-700">
        <CheckCircle2 className="size-3" />
        {t("agent_activity_page.outcomes.completed")}
      </Badge>
    );
  }
  if (outcome === "timed out") {
    return (
      <Badge variant="outline" className="gap-1 text-amber-700">
        <Clock className="size-3" />
        {t("agent_activity_page.outcomes.timed_out")}
      </Badge>
    );
  }
  if (outcome === "job failed" || outcome.startsWith("error:")) {
    return (
      <Badge variant="outline" title={outcome} className="max-w-60 gap-1 text-ellipsis text-red-700">
        <XCircle className="size-3 shrink-0" />
        <span className="truncate">{outcome === "job failed" ? t("agent_activity_page.outcomes.job_failed") : outcome}</span>
      </Badge>
    );
  }
  return <Badge variant="outline">{outcome}</Badge>;
}
