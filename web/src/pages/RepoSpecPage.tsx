import { useEffect, useMemo, useState, type ReactNode } from "react";
import { AlertCircle, AlertTriangle, Bot, CheckCircle2, ChevronDown, ChevronRight, Circle, FileWarning, GitCommit, History, Layers, ListChecks, LoaderCircle, ScrollText, Search as SearchIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams, useSearchParams } from "react-router";
import {
  type SpecCapabilityInfo,
  type SpecCapabilitySummaryInfo,
  type SpecFindingInfo,
  type SpecInfo,
  type SpecRequirementInfo,
  type SpecChangeInfo,
  type SpecChangeSummaryInfo,
  type SpecChangeTasks,
  type SpecChangeAdoptedTask,
  type AgentActivityEntry,
  getSpec,
  getSpecStatus,
  getSpecChange,
  getSpecChangeTasks,
  getSpecCapability,
  getSpecChanges,
  isNotFound,
  listAgentActivity,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// Task 9a-8: the first (and, for a repo carrying no specs, only) view of
/// the OpenSpec projection built by 9a's own import/store slices --
/// `GET /repos/{id}/spec` and `GET /repos/{id}/spec/capabilities/{key}`
/// (`apps/server/src/spec_api.rs`, read-only, unchanged here). Follows
/// `RepoArchitecturePage`'s own shape (breadcrumb, `not-found` as an
/// ordinary empty state, a health/parse-error banner ahead of the real
/// content) rather than inventing a new one.
export function RepoSpecPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

  const [spec, setSpec] = useState<SpecInfo | null | "not-found" | "pending">(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setSpec(null);
    setError(null);
    void (async () => {
      try {
        const result = await getSpec(repoId);
        if (cancelled) return;
        if (!isNotFound(result)) {
          setSpec(result);
          return;
        }

        // A push and the OpenSpec importer are intentionally decoupled. A
        // missing projection is therefore followed by a status probe, then
        // briefly polled so the page does not make a successful push look
        // like an empty repository.
        let status = await getSpecStatus(repoId);
        if (cancelled) return;
        if (status.status !== "pending") {
          setSpec("not-found");
          return;
        }
        setSpec("pending");
        for (let attempt = 0; attempt < 30 && status.status === "pending"; attempt += 1) {
          await new Promise((resolve) => window.setTimeout(resolve, 1000));
          if (cancelled) return;
          status = await getSpecStatus(repoId);
          if (cancelled) return;
          if (status.status === "ready" || status.status === "error") {
            const refreshed = await getSpec(repoId);
            if (!cancelled && !isNotFound(refreshed)) setSpec(refreshed);
            return;
          }
        }
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repoId]);

  return (
    <div className="mx-auto max-w-4xl px-4 py-8">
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
              <BreadcrumbPage>{t("repo_nav.specifications")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {spec === null && !error && (
        <div className="flex flex-col gap-3">
          <Skeleton className="h-24 w-full rounded-lg" />
          <Skeleton className="h-40 w-full rounded-lg" />
        </div>
      )}

      {spec === "not-found" && <NoSpecsGuide />}

      {spec === "pending" && (
        <Card className="flex flex-col items-center gap-2 px-4 py-12 text-center">
          <LoaderCircle className="size-8 animate-spin text-muted-foreground" />
          <p className="text-sm font-medium">{t("repo_spec_page.projection_pending_title")}</p>
          <p className="max-w-sm text-sm text-muted-foreground">{t("repo_spec_page.projection_pending_desc")}</p>
        </Card>
      )}

      {spec && spec !== "not-found" && spec !== "pending" && <SpecProjection repoId={repoId} spec={spec} />}
    </div>
  );
}

function shortSha(sha: string): string {
  return sha.slice(0, 10);
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/// A plain client-side substring highlight for the search box below --
/// unlike `SearchPage`'s `HighlightedSnippet`, there are no backend-supplied
/// byte ranges here (this filters already-loaded projection data, not a
/// ranked search-index hit), so this just wraps every case-insensitive
/// occurrence of `query` in `<mark>`.
function highlightMatches(text: string, query: string): ReactNode {
  if (!query) return text;
  const parts = text.split(new RegExp(`(${escapeRegExp(query)})`, "gi"));
  if (parts.length === 1) return text;
  return (
    <>
      {parts.map((part, i) =>
        part.toLowerCase() === query.toLowerCase() ? (
          <mark key={i} className="rounded-sm bg-yellow-200 px-0.5 text-foreground dark:bg-yellow-500/40">
            {part}
          </mark>
        ) : (
          <span key={i}>{part}</span>
        )
      )}
    </>
  );
}

/// Task 9a-8 follow-up (user-reported, 2026-09-08): an external agent hit
/// this exact empty state via MCP and had no way to tell what a spec even
/// is, let alone how to add one -- the "not-found" state used to be a bare
/// two-line message. These two layouts mirror `apps/server/src/spec_import.rs`'s
/// own `SPECS_DIR_PATH`/`CHANGES_DIR_PATH` conventions and its "## ADDED
/// Requirements" delta format exactly, not an invented simplification.
const SPEC_LAYOUT_EXAMPLE = `openspec/specs/<capability>/spec.md

## Purpose
<why this capability exists>

## Requirements

### Requirement: <name>
<!-- id: REQ-<CAP>-001 -->
The system MUST ...

#### Scenario: <name>
- **WHEN** ...
- **THEN** ...`;

const SPEC_CHANGE_LAYOUT_EXAMPLE = `openspec/changes/<slug>/
  proposal.md                        # why this change
  tasks.md                           # implementation checklist
  specs/<capability>/spec.md         # delta only:

## ADDED Requirements

### Requirement: <name>
<!-- id: REQ-<CAP>-002 -->
...`;

function NoSpecsGuide() {
  const { t } = useTranslation();
  return (
    <Card className="flex flex-col gap-5 px-4 py-8 sm:px-8">
      <div className="flex flex-col items-center gap-2 text-center">
        <ScrollText className="size-8 text-muted-foreground" />
        <p className="text-sm font-medium">{t("repo_spec_page.no_specs_title")}</p>
        <p className="max-w-sm text-sm text-muted-foreground">
          {t("repo_spec_page.no_specs_desc_prefix")} <code className="font-mono">openspec/specs/</code> {t("repo_spec_page.no_specs_desc_suffix")}
        </p>
      </div>

      <div className="flex flex-col gap-4 border-t pt-4 text-left text-sm">
        <div>
          <p className="font-medium">{t("repo_spec_page.no_specs_howto_title")}</p>
          <p className="mt-1 text-muted-foreground">{t("repo_spec_page.no_specs_howto_desc")}</p>
          <pre className="mt-2 overflow-x-auto rounded bg-muted/50 p-3 font-mono text-[11px] leading-relaxed">{SPEC_LAYOUT_EXAMPLE}</pre>
        </div>

        <div>
          <p className="font-medium">{t("repo_spec_page.no_specs_change_title")}</p>
          <p className="mt-1 text-muted-foreground">{t("repo_spec_page.no_specs_change_desc")}</p>
          <pre className="mt-2 overflow-x-auto rounded bg-muted/50 p-3 font-mono text-[11px] leading-relaxed">{SPEC_CHANGE_LAYOUT_EXAMPLE}</pre>
        </div>

        <div>
          <p className="font-medium">{t("repo_spec_page.no_specs_mcp_title")}</p>
          <p className="mt-1 text-muted-foreground">
            {t("repo_spec_page.no_specs_mcp_desc_prefix")} <code className="font-mono">ensure_system_for_repository</code>{" "}
            {t("repo_spec_page.no_specs_mcp_desc_mid")} <code className="font-mono">propose_file_change</code>{" "}
            {t("repo_spec_page.no_specs_mcp_desc_suffix")}
          </p>
        </div>
      </div>
    </Card>
  );
}

/// The health banner is the whole point of showing `parse_error` at all
/// (task brief §2): a broken push records the error *and* keeps serving
/// the last good projection, so both the failure and the fact that
/// something older is still on screen must be visible together, not
/// either alone.
function HealthBanner({ spec }: { spec: SpecInfo }) {
  const { t } = useTranslation();
  const sourceIsGood = spec.parse_error === null;

  return (
    <div className="flex flex-col gap-3">
      {spec.parse_error && (
        <Alert variant="destructive">
          <AlertTriangle />
          <AlertTitle>{t("repo_spec_page.parse_error_title")}</AlertTitle>
          <AlertDescription>
            <p>
              {spec.last_good_sha
                ? t("repo_spec_page.parse_error_desc_with_last_good", { sha: shortSha(spec.last_good_sha) })
                : t("repo_spec_page.parse_error_desc_never_parsed")}
            </p>
            <pre className="mt-1 overflow-x-auto rounded bg-destructive/10 p-2 text-xs">{spec.parse_error}</pre>
          </AlertDescription>
        </Alert>
      )}

      {/* User-reported (2026-09-10): system_id/scope are a snapshot from the
          last push, not a live join -- a repository re-registered to a
          different System with no push since reads real content here with
          no error and no "no spec" state, silently associated with a
          System it may no longer belong to. This is the visible warning
          that state used to have none. */}
      {spec.system_registration_out_of_date && (
        <Alert className="border-amber-500/60 bg-amber-500/5">
          <AlertTriangle className="text-amber-600" />
          <AlertTitle>{t("repo_spec_page.stale_system_title")}</AlertTitle>
          <AlertDescription>{t("repo_spec_page.stale_system_desc")}</AlertDescription>
        </Alert>
      )}

      <Card className="p-4">
        <div className="flex flex-wrap items-center gap-x-6 gap-y-2 text-xs">
          <div className="flex items-center gap-1.5">
            <span className="text-muted-foreground">{t("repo_spec_page.source_sha")}</span>
            <span className="font-mono" title={spec.source_sha}>
              {shortSha(spec.source_sha)}
            </span>
            {!sourceIsGood && (
              <Badge variant="destructive" className="text-[10px]">
                {t("repo_spec_page.failed_to_parse")}
              </Badge>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            <span className="text-muted-foreground">{t("repo_spec_page.last_good_sha")}</span>
            {spec.last_good_sha ? (
              <>
                <span className="font-mono" title={spec.last_good_sha}>
                  {shortSha(spec.last_good_sha)}
                </span>
                <Badge variant={sourceIsGood ? "outline" : "secondary"} className="text-[10px]">
                  {sourceIsGood ? t("repo_spec_page.up_to_date") : t("repo_spec_page.currently_displayed")}
                </Badge>
              </>
            ) : (
              <span className="italic text-muted-foreground">{t("repo_spec_page.never_parsed")}</span>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            <span className="text-muted-foreground">{t("repo_spec_page.scope")}</span>
            <Badge variant="outline" className="text-[10px]">
              {spec.scope === "SYSTEM" ? t("repo_spec_page.scope_system") : t("repo_spec_page.scope_repository")}
            </Badge>
          </div>
        </div>
      </Card>
    </div>
  );
}

function FindingsSection({ findings }: { findings: SpecFindingInfo[] }) {
  const { t } = useTranslation();
  if (findings.length === 0) return null;

  const kindLabel: Record<SpecFindingInfo["kind"], string> = {
    missing_id: t("repo_spec_page.findings.kind_missing_id"),
    misplaced_id: t("repo_spec_page.findings.kind_misplaced_id"),
    malformed_id: t("repo_spec_page.findings.kind_malformed_id"),
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-1.5 text-sm font-medium">
        <FileWarning className="size-4 text-muted-foreground" />
        {t("repo_spec_page.findings.title", { count: findings.length })}
      </div>
      <Card className="p-4">
        <ul className="flex flex-col gap-2">
          {findings.map((finding, i) => (
            <li key={i} className="flex flex-wrap items-start gap-1.5 border-b pb-2 text-xs last:border-b-0 last:pb-0">
              <Badge variant="secondary" className="text-[10px]">
                {kindLabel[finding.kind]}
              </Badge>
              {finding.requirement && <span className="font-mono text-muted-foreground">{finding.requirement}</span>}
              <span>{finding.detail}</span>
            </li>
          ))}
        </ul>
      </Card>
    </div>
  );
}

/// User-reported (2026-09-09): a repo with several capabilities and a long
/// change history had no way to jump straight to what matters -- only
/// scrolling. `q` searches both sections at once (capability/requirement/
/// scenario text below, change slug/title in `SpecChangeHistory`); the
/// status filters live inside `SpecChangeHistory` itself since neither axis
/// (archived vs. active, task progress) applies to capabilities, which are
/// always "current".
function SpecProjection({ repoId, spec }: { repoId: string; spec: SpecInfo }) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const query = searchParams.get("q") ?? "";
  const normalizedQuery = query.trim().toLowerCase();

  function setQuery(next: string) {
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (next.trim()) params.set("q", next);
        else params.delete("q");
        return params;
      },
      { replace: true }
    );
  }

  // Each `CapabilityCard` decides for itself whether it matches `query`
  // (its own summary fields instantly, its lazily-fetched requirement/
  // scenario bodies once loaded) and reports the verdict back here, since
  // a real full-text match needs the requirement bodies this page
  // otherwise only loads on manual expand. Reset on every new query so a
  // stale "no match" from the previous search doesn't linger.
  const [capabilityMatch, setCapabilityMatch] = useState<Record<string, boolean>>({});
  useEffect(() => setCapabilityMatch({}), [normalizedQuery]);
  const allCapabilitiesResolved = normalizedQuery.length === 0 || Object.keys(capabilityMatch).length === spec.capabilities.length;
  const noCapabilityMatches = normalizedQuery.length > 0 && allCapabilitiesResolved && !Object.values(capabilityMatch).some(Boolean);

  return (
    <div className="flex flex-col gap-4">
      <HealthBanner spec={spec} />

      <FindingsSection findings={spec.findings} />

      <div className="relative">
        <SearchIcon className="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
        <Input
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("repo_spec_page.search_placeholder")}
          className="pl-8"
        />
      </div>

      <SpecChangeHistory systemId={spec.system_id} query={normalizedQuery} />

      <div className="flex flex-col gap-2">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <Layers className="size-4 text-muted-foreground" />
          {t("repo_spec_page.capabilities")}
        </div>
        {spec.capabilities.length === 0 ? (
          <Card className="px-4 py-12 text-center text-sm text-muted-foreground">
            {spec.parse_error ? t("repo_spec_page.no_capabilities_ever_parsed") : t("repo_spec_page.no_capabilities_declared")}
          </Card>
        ) : (
          <div className="flex flex-col gap-3">
            {spec.capabilities.map((capability) => (
              <CapabilityCard
                key={capability.key}
                repoId={repoId}
                summary={capability}
                query={normalizedQuery}
                onMatchChange={(key, matches) => setCapabilityMatch((prev) => (prev[key] === matches ? prev : { ...prev, [key]: matches }))}
              />
            ))}
            {noCapabilityMatches && <NoSearchMatches query={query} />}
          </div>
        )}
      </div>
    </div>
  );
}

function NoSearchMatches({ query }: { query: string }) {
  const { t } = useTranslation();
  return (
    <Card className="px-4 py-8 text-center text-sm text-muted-foreground">
      {t("repo_spec_page.no_search_matches", { query })}
    </Card>
  );
}

const ARCHIVED_FILTERS = ["all", "active", "archived"] as const;
type ArchivedFilter = (typeof ARCHIVED_FILTERS)[number];

const TASK_STATUS_FILTERS = ["all", "not_started", "in_progress", "completed"] as const;
type TaskStatusFilter = (typeof TASK_STATUS_FILTERS)[number];

/// The first UI surface for the System-level change projection. A repository
/// may show the current requirements while the history belongs to its System,
/// so absence of `system_id` is an explicit repository-scoped state rather
/// than a failed request.
///
/// `query` comes from `SpecProjection`'s single search box (already
/// lowercased) and matches against slug/title only -- the summary fields
/// this list already has loaded, not a change's full proposal/tasks/deltas
/// text (those load lazily per row on expand; deep-searching every change
/// in a long, growing archive up front would be a much heavier fetch than
/// the small, fairly static capability list `CapabilityCard` does this
/// for). The two status filters (archived vs. active, task progress) are
/// the ones this row already renders a badge for -- both are plain
/// client-side filters since `getSpecChanges` already returns the whole
/// history in one call.
function SpecChangeHistory({ systemId, query }: { systemId: string | null; query: string }) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const archivedParam = searchParams.get("status");
  const archivedFilter: ArchivedFilter = (ARCHIVED_FILTERS as readonly string[]).includes(archivedParam ?? "") ? (archivedParam as ArchivedFilter) : "all";
  const taskStatusParam = searchParams.get("task_status");
  const taskStatusFilter: TaskStatusFilter = (TASK_STATUS_FILTERS as readonly string[]).includes(taskStatusParam ?? "") ? (taskStatusParam as TaskStatusFilter) : "all";

  function setArchivedFilter(next: ArchivedFilter) {
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (next === "all") params.delete("status");
        else params.set("status", next);
        return params;
      },
      { replace: true }
    );
  }

  function setTaskStatusFilter(next: TaskStatusFilter) {
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (next === "all") params.delete("task_status");
        else params.set("task_status", next);
        return params;
      },
      { replace: true }
    );
  }

  const [changes, setChanges] = useState<SpecChangeSummaryInfo[] | null>(null);
  const [agentActivity, setAgentActivity] = useState<AgentActivityEntry[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!systemId) {
      setChanges([]);
      setAgentActivity([]);
      return;
    }
    let cancelled = false;
    setChanges(null);
    setError(null);
    void (async () => {
      try {
        const result = await getSpecChanges(systemId);
        if (cancelled) return;
        setChanges(result);

        // A System change is authored in its SPEC repository. Fetching the
        // activity from that repository lets the UI connect a change to real
        // MCP actions while preserving ACLs: a 403 simply means the caller
        // can read the System projection but not the SPEC repo's activity.
        const sourceRepoId = result[0]?.source_repo_id;
        if (sourceRepoId) {
          try {
            const activity = await listAgentActivity(sourceRepoId);
            if (!cancelled) setAgentActivity(activity);
          } catch {
            if (!cancelled) setAgentActivity([]);
          }
        }
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [systemId]);

  const filteredChanges = useMemo(() => {
    if (!changes) return null;
    return changes.filter((change) => {
      if (archivedFilter === "active" && change.archived_at) return false;
      if (archivedFilter === "archived" && !change.archived_at) return false;
      if (taskStatusFilter !== "all" && getChangeTaskProgress(change).kind !== taskStatusFilter) return false;
      if (query && !change.slug.toLowerCase().includes(query) && !(change.title ?? "").toLowerCase().includes(query)) return false;
      return true;
    });
  }, [changes, archivedFilter, taskStatusFilter, query]);

  const filtersActive = archivedFilter !== "all" || taskStatusFilter !== "all" || query.length > 0;

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <History className="size-4 text-muted-foreground" />
          {t("repo_spec_page.change_history")}
        </div>
        {changes !== null && changes.length > 0 && (
          <div className="ml-auto flex flex-wrap items-center gap-2">
            <Tabs value={archivedFilter} onValueChange={(v) => setArchivedFilter(v as ArchivedFilter)}>
              <TabsList>
                <TabsTrigger value="all">{t("repo_spec_page.filter_status_all")}</TabsTrigger>
                <TabsTrigger value="active">{t("repo_spec_page.active")}</TabsTrigger>
                <TabsTrigger value="archived">{t("repo_spec_page.archived")}</TabsTrigger>
              </TabsList>
            </Tabs>
            <Select value={taskStatusFilter} onValueChange={(v) => setTaskStatusFilter(v as TaskStatusFilter)}>
              <SelectTrigger size="sm" className="w-auto text-xs">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t("repo_spec_page.filter_task_status_all")}</SelectItem>
                <SelectItem value="not_started">{t("repo_spec_page.tasks_not_started")}</SelectItem>
                <SelectItem value="in_progress">{t("repo_spec_page.tasks_in_progress")}</SelectItem>
                <SelectItem value="completed">{t("repo_spec_page.tasks_completed")}</SelectItem>
              </SelectContent>
            </Select>
          </div>
        )}
      </div>
      {!systemId ? (
        <Card className="px-4 py-5 text-sm text-muted-foreground">{t("repo_spec_page.no_system_history")}</Card>
      ) : error ? (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : changes === null ? (
        <Card className="flex flex-col gap-2 p-4">
          <Skeleton className="h-6 w-2/3 rounded-lg" />
          <Skeleton className="h-10 w-full rounded-lg" />
        </Card>
      ) : changes.length === 0 ? (
        <Card className="px-4 py-5 text-sm text-muted-foreground">{t("repo_spec_page.no_changes")}</Card>
      ) : filteredChanges && filteredChanges.length === 0 && filtersActive ? (
        query ? <NoSearchMatches query={query} /> : <Card className="px-4 py-5 text-sm text-muted-foreground">{t("repo_spec_page.no_filtered_changes")}</Card>
      ) : (
        <div className="flex flex-col gap-2">
          {(filteredChanges ?? changes).map((change) => (
            <SpecChangeRow key={change.slug} systemId={systemId} change={change} agentActivity={agentActivity} query={query} />
          ))}
        </div>
      )}
    </div>
  );
}

function SpecChangeRow({ systemId, change, agentActivity, query = "" }: { systemId: string; change: SpecChangeSummaryInfo; agentActivity: AgentActivityEntry[]; query?: string }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [detail, setDetail] = useState<SpecChangeInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [adoptedTasks, setAdoptedTasks] = useState<SpecChangeTasks | null>(null);

  // User-reported: "restore the history from a spec task" -- the real
  // adopted queue (agent_task rows, with their own runs/commits/MRs),
  // loaded lazily alongside `detail` only once this row is actually
  // opened, same reasoning as `detail`'s own lazy load below.
  useEffect(() => {
    if (!expanded || adoptedTasks !== null) return;
    let cancelled = false;
    void getSpecChangeTasks(systemId, change.slug).then((result) => {
      if (!cancelled) setAdoptedTasks(result);
    }).catch(() => {
      // Non-fatal: the tasks.md checklist above already renders without
      // this. A silently empty section is preferable to a second error
      // banner competing with `detail`'s own.
    });
    return () => {
      cancelled = true;
    };
  }, [expanded, systemId, change.slug, adoptedTasks]);

  // Newer servers include completed_task_count in the compact history
  // response. During a rolling deployment an older server does not; load
  // that row's detail in the background so the UI still shows a real status
  // instead of making every change look identical.
  useEffect(() => {
    if (change.completed_task_count !== undefined || detail !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await getSpecChange(systemId, change.slug);
        if (!cancelled) setDetail(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
    // `detail` and `error` are populated by this lazy compatibility effect.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [change.completed_task_count, expanded, systemId, change.slug]);

  useEffect(() => {
    if (!expanded || detail !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await getSpecChange(systemId, change.slug);
        if (!cancelled) setDetail(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
    // `detail` and `error` are populated by this lazy-loading effect.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [expanded, systemId, change.slug]);

  const statusLabel = change.archived_at ? t("repo_spec_page.archived") : t("repo_spec_page.active");
  const taskProgress = detail
    ? getChangeTaskProgress({ task_count: detail.tasks.length, completed_task_count: detail.tasks.filter((task) => task.done).length })
    : getChangeTaskProgress(change);

  return (
    <Card className="p-4">
      <button type="button" onClick={() => setExpanded((value) => !value)} className="flex w-full flex-wrap items-center gap-2 text-left">
        {expanded ? <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" /> : <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />}
        <ChangeTaskProgressIcon progress={taskProgress} />
        <span className="font-mono text-xs text-muted-foreground">{highlightMatches(change.slug, query)}</span>
        <span className="font-medium">{highlightMatches(change.title ?? change.slug, query)}</span>
        <Badge variant={change.archived_at ? "secondary" : "outline"} className="ml-auto text-[10px]">{statusLabel}</Badge>
        <ChangeTaskProgressBadge progress={taskProgress} />
        <span className="text-xs text-muted-foreground">{t("repo_spec_page.change_counts", { deltas: change.delta_count, tasks: change.task_count })}</span>
      </button>

      <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 border-t pt-2 text-xs text-muted-foreground">
        <GitCommit className="size-3.5" />
        <span>{t("repo_spec_page.source_commit")}</span>
        <Link to={`/repos/${change.source_repo_id}/commits/${change.created_from_sha}`} className="font-mono text-primary hover:underline">
          {shortSha(change.created_from_sha)}
        </Link>
        <span>·</span>
        <span>{t("repo_spec_page.agent_actions_count", { count: relatedAgentActions(agentActivity, change).length })}</span>
      </div>

      {expanded && (
        <div className="mt-3 flex flex-col gap-3 border-t pt-3">
          {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
          {!error && detail === null && <Skeleton className="h-24 w-full rounded-lg" />}
          {detail && <SpecChangeDetail detail={detail} agentActivity={relatedAgentActions(agentActivity, change)} adoptedTasks={adoptedTasks} />}
        </div>
      )}
    </Card>
  );
}

type ChangeTaskProgress =
  | { kind: "completed"; done: number; total: number }
  | { kind: "in_progress"; done: number; total: number }
  | { kind: "not_started"; done: 0; total: number }
  | { kind: "unknown"; done: 0; total: number }
  | { kind: "no_tasks"; done: 0; total: 0 };

function getChangeTaskProgress(change: Pick<SpecChangeSummaryInfo, "task_count" | "completed_task_count">): ChangeTaskProgress {
  if (change.task_count === 0) return { kind: "no_tasks", done: 0, total: 0 };
  if (change.completed_task_count === undefined) return { kind: "unknown", done: 0, total: change.task_count };
  if (change.completed_task_count === change.task_count) {
    return { kind: "completed", done: change.completed_task_count, total: change.task_count };
  }
  if (change.completed_task_count === 0) return { kind: "not_started", done: 0, total: change.task_count };
  return { kind: "in_progress", done: change.completed_task_count, total: change.task_count };
}

function ChangeTaskProgressIcon({ progress }: { progress: ChangeTaskProgress }) {
  const { t } = useTranslation();
  if (progress.kind === "completed") {
    return <CheckCircle2 className="size-4 shrink-0 text-emerald-600" aria-label={t("repo_spec_page.tasks_completed")} />;
  }
  if (progress.kind === "in_progress") {
    return <ListChecks className="size-4 shrink-0 text-amber-600" aria-label={t("repo_spec_page.tasks_in_progress")} />;
  }
  if (progress.kind === "not_started") {
    return <Circle className="size-4 shrink-0 text-muted-foreground" aria-label={t("repo_spec_page.tasks_not_started")} />;
  }
  if (progress.kind === "unknown") {
    return <LoaderCircle className="size-4 shrink-0 animate-spin text-muted-foreground" aria-label={t("repo_spec_page.tasks_status_unavailable")} />;
  }
  return <Circle className="size-4 shrink-0 text-muted-foreground" aria-label={t("repo_spec_page.no_tasks")} />;
}

function ChangeTaskProgressBadge({ progress }: { progress: ChangeTaskProgress }) {
  const { t } = useTranslation();
  if (progress.kind === "completed") {
    return (
      <Badge variant="secondary" className="gap-1 text-[10px] text-emerald-700 dark:text-emerald-400">
        <CheckCircle2 className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_completed")}
      </Badge>
    );
  }
  if (progress.kind === "in_progress") {
    return (
      <Badge variant="outline" className="gap-1 text-[10px] text-amber-700 dark:text-amber-400">
        <ListChecks className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_in_progress_short", { done: progress.done, total: progress.total })}
      </Badge>
    );
  }
  if (progress.kind === "not_started") {
    return (
      <Badge variant="secondary" className="gap-1 text-[10px] text-muted-foreground">
        <Circle className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_not_started_short", { total: progress.total })}
      </Badge>
    );
  }
  if (progress.kind === "unknown") {
    return (
      <Badge variant="secondary" className="text-[10px]">
        {t("repo_spec_page.tasks_status_unavailable")}
      </Badge>
    );
  }
  return (
    <Badge variant="secondary" className="text-[10px]">
      {t("repo_spec_page.no_tasks")}
    </Badge>
  );
}

function relatedAgentActions(activity: AgentActivityEntry[], change: SpecChangeSummaryInfo): AgentActivityEntry[] {
  return activity.filter((entry) => entry.resource_ref === change.created_from_sha || entry.decision_commit_sha === change.created_from_sha);
}

function AdoptedTaskStatusIcon({ status }: { status: string }) {
  if (status === "done") return <CheckCircle2 className="size-3.5 shrink-0 text-emerald-600" />;
  if (status === "in_progress") return <LoaderCircle className="size-3.5 shrink-0 text-amber-600" />;
  if (status === "cancelled") return <AlertTriangle className="size-3.5 shrink-0 text-muted-foreground" />;
  return <Circle className="size-3.5 shrink-0 text-muted-foreground" />;
}

function SpecChangeDetail({
  detail,
  agentActivity,
  adoptedTasks,
}: {
  detail: SpecChangeInfo;
  agentActivity: AgentActivityEntry[];
  adoptedTasks: SpecChangeTasks | null;
}) {
  const { t } = useTranslation();
  const doneTasks = detail.tasks.filter((task) => task.done).length;
  const taskProgress = getChangeTaskProgress({ task_count: detail.tasks.length, completed_task_count: doneTasks });
  // User-reported: "restore the history from a spec task -- agent actions,
  // the list of MRs" -- but a separate "Adopted tasks" box next to this
  // same checklist went unnoticed ("не понял где находится adopted
  // tasks? Задачи реализации в спеке - это просто список"). Fold the real
  // per-repository queue (`adoptedTasks`, real `agent_task` rows) straight
  // into the "Задачи реализации" list itself instead, joined by the real
  // `spec_change_task` id both sides carry.
  const adoptedByTaskId = new Map<string, { repoId: string; repositoryChangeId: string; task: SpecChangeAdoptedTask }[]>();
  for (const repo of adoptedTasks?.repositories ?? []) {
    for (const task of repo.tasks) {
      if (!task.spec_change_task_id) continue;
      const existing = adoptedByTaskId.get(task.spec_change_task_id);
      const entry = { repoId: repo.repo_id, repositoryChangeId: repo.repository_change_id, task };
      if (existing) existing.push(entry);
      else adoptedByTaskId.set(task.spec_change_task_id, [entry]);
    }
  }
  return (
    <div className="flex flex-col gap-3 text-xs">
      <div className="flex flex-wrap gap-x-5 gap-y-1 text-muted-foreground">
        <span>{t("repo_spec_page.created_from")}: <Link to={`/repos/${detail.source_repo_id}/commits/${detail.created_from_sha}`} className="font-mono text-primary hover:underline">{detail.created_from_sha.slice(0, 10)}</Link></span>
        <span>{t("repo_spec_page.affected_repositories")}: {detail.scope.length}</span>
        <span className="inline-flex items-center gap-1.5">
          {taskProgress.kind === "completed" && <CheckCircle2 className="size-3.5 text-emerald-600" aria-hidden="true" />}
          {t("repo_spec_page.tasks_progress", { done: doneTasks, total: detail.tasks.length })}
        </span>
      </div>

      <div className="rounded-lg border bg-muted/20 p-3">
        <div className="flex flex-wrap items-center gap-2 font-medium">
          <Bot className="size-4 text-muted-foreground" />
          {t("repo_spec_page.agent_traceability")}
          <Badge variant="outline" className="text-[10px]">{agentActivity.length}</Badge>
        </div>
        <p className="mt-1 text-muted-foreground">{t("repo_spec_page.agent_traceability_note")}</p>
        {agentActivity.length > 0 ? (
          <ul className="mt-2 flex flex-col gap-1.5">
            {agentActivity.map((entry) => (
              <li key={`${entry.action}-${entry.resource_ref}`} className="flex flex-wrap items-center gap-2">
                <CheckCircle2 className="size-3.5 text-green-700" />
                <span>{t(`agent_activity_page.actions.${entry.action}.title`, { defaultValue: entry.action })}</span>
                {entry.outcome && <Badge variant="outline" className="text-[10px]">{entry.outcome}</Badge>}
                {entry.decision_title && <span className="text-muted-foreground">— {entry.decision_title}</span>}
                <Link
                  to={`/repos/${detail.source_repo_id}/agent-activity?action=${encodeURIComponent(entry.action)}&resource_ref=${encodeURIComponent(entry.resource_ref)}`}
                  className="text-primary hover:underline"
                >
                  {t("repo_spec_page.open_in_agent_activity")}
                </Link>
              </li>
            ))}
          </ul>
        ) : <p className="mt-2 text-muted-foreground">{t("repo_spec_page.no_agent_actions")}</p>}
      </div>

      {detail.proposal && (
        <div>
          <div className="mb-1 font-medium">{t("repo_spec_page.proposal")}</div>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded bg-muted/50 p-2 font-mono text-[11px]">{detail.proposal}</pre>
        </div>
      )}

      {detail.deltas.length > 0 && (
        <div>
          <div className="mb-1 font-medium">{t("repo_spec_page.deltas")}</div>
          <p className="mb-2 text-muted-foreground">{t("repo_spec_page.requirement_progress_note")}</p>
          <div className="flex flex-col gap-1.5">
            {detail.deltas.map((delta, index) => (
              <div key={`${delta.requirement_key}-${index}`} className="rounded border p-2">
                <div className="flex flex-wrap items-center gap-2">
                  {taskProgress.kind !== "unknown" && taskProgress.kind !== "no_tasks" && (
                    <span className="inline-flex items-center gap-1" title={taskProgress.kind === "completed" ? t("repo_spec_page.requirement_completed_title") : t("repo_spec_page.requirement_in_progress_title")}>
                      <ChangeTaskProgressIcon progress={taskProgress} />
                    </span>
                  )}
                  <Badge variant="outline" className="text-[10px]">{delta.operation}</Badge>
                  <code className="font-mono text-[11px]">{delta.requirement_key}</code>
                  <span className="font-medium">{delta.name}</span>
                </div>
                {delta.text && <p className="mt-1 whitespace-pre-wrap text-muted-foreground">{delta.text}</p>}
              </div>
            ))}
          </div>
        </div>
      )}

      {detail.tasks.length > 0 && (
        <div>
          <div className="mb-1 font-medium">{t("repo_spec_page.implementation_tasks")}</div>
          <p className="mb-2 text-muted-foreground">{t("repo_spec_page.implementation_tasks_note")}</p>
          <ul className="flex flex-col gap-1.5">
            {detail.tasks.map((task, index) => {
              const adopted = task.id ? adoptedByTaskId.get(task.id) : undefined;
              return (
                <li key={`${task.number ?? "task"}-${index}`} className="flex flex-col gap-1">
                  <div className="flex items-start gap-1.5">
                    {task.done ? <CheckCircle2 className="mt-0.5 size-3.5 text-emerald-600" /> : <GitCommit className="mt-0.5 size-3.5 text-muted-foreground" />}
                    <span className={task.done ? "text-muted-foreground line-through" : ""}>{task.number && `${task.number} `}{task.text}</span>
                  </div>
                  {adopted && adopted.length > 0 && (
                    <ul className="ml-5 flex flex-col gap-1">
                      {adopted.map(({ repoId, repositoryChangeId, task: adoptedTask }) => (
                        <li key={adoptedTask.id} className="flex flex-wrap items-center gap-2 text-muted-foreground">
                          <AdoptedTaskStatusIcon status={adoptedTask.status} />
                          <Badge variant="outline" className="text-[10px]">{adoptedTask.status}</Badge>
                          <Link to={`/repos/${repoId}/agent-activity?task=${encodeURIComponent(adoptedTask.id)}`} className="text-primary hover:underline">
                            {t("repo_spec_page.open_in_agent_activity")}
                          </Link>
                          <Link to={`/repos/${repoId}/changes/${repositoryChangeId}/view`} className="text-primary hover:underline">
                            {t("repo_spec_page.open_change_view")}
                          </Link>
                        </li>
                      ))}
                    </ul>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {(detail.workspaces?.length ?? 0) > 0 && (
        <div>
          <div className="mb-1 font-medium">{t("repo_spec_page.workspaces")}</div>
          <p className="mb-2 text-muted-foreground">{t("repo_spec_page.workspaces_note")}</p>
          <div className="flex flex-col gap-2">
            {(detail.workspaces ?? []).map((workspace) => (
              <div key={workspace.id} className="rounded border p-2">
                <div className="flex flex-wrap items-center gap-2">
                  <code className="font-mono text-[11px]">{workspace.workspace_key}</code>
                  <Badge variant="outline" className="text-[10px]">{workspace.status}</Badge>
                  {workspace.readiness && (
                    <Badge variant={workspace.readiness === "MERGED" ? "default" : "outline"} className="text-[10px]">
                      {t("repo_spec_page.readiness")}: {workspace.readiness}
                    </Badge>
                  )}
                </div>
                <ul className="mt-1.5 flex flex-col gap-1">
                  {workspace.repositories.map((repo) => (
                    <li key={repo.repo_id} className="flex flex-wrap items-center gap-2">
                      <Link to={`/repos/${repo.repo_id}/tree`} className="font-mono text-primary hover:underline">
                        {repo.branch_name}
                      </Link>
                      <Badge variant="outline" className="text-[10px]">{repo.branch_status}</Badge>
                      {repo.branch_error && <span className="text-destructive">{repo.branch_error}</span>}
                      {repo.merge_request_id ? (
                        <>
                          <Badge variant="outline" className="text-[10px]">{t("repo_spec_page.merge_request")}: {repo.mr_status}</Badge>
                          {repo.merge_request_status && (
                            <Link to={`/repos/${repo.merge_request_target_repo_id}/merge-requests/${repo.merge_request_id}`} className="text-primary hover:underline">
                              {repo.merge_request_status} → {repo.merge_request_target_branch}
                            </Link>
                          )}
                          {repo.mr_error && <span className="text-destructive">{repo.mr_error}</span>}
                        </>
                      ) : (
                        <span className="text-muted-foreground">{t("repo_spec_page.no_merge_request_yet")}</span>
                      )}
                    </li>
                  ))}
                </ul>
                {workspace.outstanding && workspace.outstanding.length > 0 && (
                  <ul className="mt-1.5 flex flex-col gap-1 border-t pt-1.5">
                    {workspace.outstanding.map((entry) => (
                      <li key={entry.repo_id} className="flex flex-wrap items-start gap-2">
                        <Link to={`/repos/${entry.repo_id}/tree`} className="font-mono text-primary hover:underline">
                          {entry.repo_id.slice(0, 8)}…
                        </Link>
                        <Badge variant="outline" className="text-[10px]">{entry.state}</Badge>
                        {entry.reasons.length > 0 && <span className="text-muted-foreground">{entry.reasons.join("; ")}</span>}
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

/// `query` is the parent's already-lowercased search string ("" when no
/// search is active). A capability matches on its own summary fields
/// instantly, or on any requirement/scenario body once fetched -- which
/// this card fetches proactively while searching (not only on manual
/// expand) so text search actually reaches requirement/scenario content,
/// not just the capability's own title/purpose. `onMatchChange` reports
/// the verdict up to `SpecProjection` once it's known, so the page can
/// show a single "nothing matched" state once every capability has
/// reported rather than per-card.
function CapabilityCard({
  repoId,
  summary,
  query,
  onMatchChange,
}: {
  repoId: string;
  summary: SpecCapabilitySummaryInfo;
  query: string;
  onMatchChange?: (key: string, matches: boolean) => void;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [detail, setDetail] = useState<SpecCapabilityInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  const summaryMatches =
    query.length > 0 &&
    (summary.key.toLowerCase().includes(query) || (summary.title ?? "").toLowerCase().includes(query) || (summary.purpose ?? "").toLowerCase().includes(query));
  const searching = query.length > 0 && !summaryMatches;

  useEffect(() => {
    if ((!expanded && !searching) || detail !== null || error !== null) return;
    let cancelled = false;
    void (async () => {
      try {
        const result = await getSpecCapability(repoId, summary.key);
        if (cancelled) return;
        if (isNotFound(result)) {
          setError(result.reason);
          return;
        }
        setDetail(result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
    // Deliberately keyed only by `expanded`/`searching`/`repoId`/`summary.key`:
    // `detail`/`error` are set *by* this effect, so including them would
    // either do nothing (checked in the guard above) or, if the guard were
    // dropped, would refetch forever the moment either one is set.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [expanded, searching, repoId, summary.key]);

  const detailMatches =
    query.length > 0 &&
    (detail?.requirements.some(
      (r) => r.id.toLowerCase().includes(query) || r.name.toLowerCase().includes(query) || r.text.toLowerCase().includes(query) || r.scenarios.some((s) => s.name.toLowerCase().includes(query) || s.text.toLowerCase().includes(query))
    ) ??
      false);
  const matches = query.length === 0 || summaryMatches || detailMatches;
  const pending = searching && detail === null && error === null;

  useEffect(() => {
    if (query.length === 0 || pending) return;
    onMatchChange?.(summary.key, matches);
    // `onMatchChange` is a fresh closure from the parent every render;
    // including it would re-report (harmlessly, but pointlessly) on every
    // unrelated parent re-render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, pending, matches, summary.key]);

  if (query.length > 0 && pending) return <Skeleton className="h-16 w-full rounded-lg" />;
  if (query.length > 0 && !matches) return null;

  const effectiveExpanded = expanded || (query.length > 0 && matches);

  return (
    <Card className="p-4">
      <button
        type="button"
        onClick={() => setExpanded((v) => !v)}
        className="flex w-full flex-wrap items-center gap-2 text-left"
      >
        {effectiveExpanded ? <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" /> : <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />}
        <span className="font-mono text-xs text-muted-foreground" title={t("repo_spec_page.code")}>
          {highlightMatches(summary.key, query)}
        </span>
        <span className="font-medium">{highlightMatches(summary.title ?? summary.key, query)}</span>
        <Badge variant="outline" className="ml-auto text-[10px]">
          {t("repo_spec_page.requirement_count", { count: summary.requirement_count })}
        </Badge>
      </button>
      {summary.purpose && <p className="mt-2 text-xs text-muted-foreground">{highlightMatches(summary.purpose, query)}</p>}

      {effectiveExpanded && (
        <div className="mt-3 flex flex-col gap-2 border-t pt-3">
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          {!error && detail === null && (
            <div className="flex flex-col gap-2">
              <Skeleton className="h-12 w-full rounded-lg" />
              <Skeleton className="h-12 w-full rounded-lg" />
            </div>
          )}
          {detail &&
            (detail.requirements.length === 0 ? (
              <p className="text-xs text-muted-foreground">{t("repo_spec_page.no_requirements_declared")}</p>
            ) : (
              detail.requirements.map((requirement) => <RequirementRow key={requirement.id} requirement={requirement} query={query} />)
            ))}
        </div>
      )}
    </Card>
  );
}

/// `is_stable: false` means `requirement.id` is a synthesized
/// `PROV-<CAPABILITY>-<NAME>` placeholder, not a real allocated id (task
/// brief §3) -- rendered with a visibly distinct badge/border rather than
/// as though it were an ordinary `REQ-...` id, so nobody mistakes a
/// provisional key for a stable one worth referencing elsewhere.
function RequirementRow({ requirement, query = "" }: { requirement: SpecRequirementInfo; query?: string }) {
  const { t } = useTranslation();
  return (
    <div className={`rounded-lg border p-3 ${requirement.is_stable ? "" : "border-dashed border-amber-500/60 bg-amber-500/5"}`}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono text-xs" title={requirement.id}>
          {highlightMatches(requirement.id, query)}
        </span>
        {!requirement.is_stable && (
          <Badge variant="secondary" className="border-amber-500/40 bg-amber-500/15 text-[10px] text-amber-700 dark:text-amber-400">
            {t("repo_spec_page.provisional_id")}
          </Badge>
        )}
        <span className="font-medium">{highlightMatches(requirement.name, query)}</span>
      </div>
      <p className="mt-1 text-xs text-muted-foreground">{highlightMatches(requirement.text, query)}</p>

      {requirement.scenarios.length > 0 && (
        <div className="mt-2 flex flex-col gap-1.5 border-t pt-2">
          <div className="flex items-center gap-1 text-[10px] font-medium text-muted-foreground">
            <ListChecks className="size-3" />
            {t("repo_spec_page.scenarios", { count: requirement.scenarios.length })}
          </div>
          <ul className="flex flex-col gap-1.5">
            {requirement.scenarios.map((scenario, i) => (
              <li key={i} className="text-xs">
                <span className="font-medium">{highlightMatches(scenario.name, query)}</span>
                <pre className="mt-0.5 overflow-x-auto whitespace-pre-wrap rounded bg-muted/50 p-1.5 font-mono text-[11px]">{highlightMatches(scenario.text, query)}</pre>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
