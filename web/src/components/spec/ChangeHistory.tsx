import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronRight, GitCommit, History } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { type AgentActivityEntry, type SpecChangeInfo, type SpecChangeSummaryInfo, type SpecChangeTasks, getSpecChangeTasks } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { ChangeTaskProgressBadge, ChangeTaskProgressIcon } from "./ChangeProgress";
import { getChangeTaskProgress, relatedAgentActions } from "./taskProgress";
import { SpecChangeDetail } from "./ChangeSections";
import { highlightMatches, shortSha } from "./format";
import { type SpecFilter, changeMatches, searchWithItem } from "./specNav";

export function NoSearchMatches({ query }: { query: string }) {
  const { t } = useTranslation();
  return (
    <Card className="px-4 py-8 text-center text-sm text-muted-foreground">
      {t("repo_spec_page.no_search_matches", { query })}
    </Card>
  );
}

/// The overview's list of the System's change history. A repository may show
/// the current requirements while the history belongs to its System, so absence
/// of `system_id` is an explicit repository-scoped state rather than a failed
/// request.
///
/// `filter` is the page's one filter (the navigator's bar): the list shows the
/// same changes the tree does -- code or title, active/archived, task progress.
export function SpecChangeHistory({
  systemId,
  changes,
  agentActivity,
  error,
  filter,
  details,
  detailErrors,
  loadDetail,
}: {
  systemId: string | null;
  changes: SpecChangeSummaryInfo[] | null;
  agentActivity: AgentActivityEntry[];
  error: string | null;
  filter: SpecFilter;
  details: ReadonlyMap<string, SpecChangeInfo>;
  detailErrors: ReadonlyMap<string, string>;
  loadDetail: (slug: string) => void;
}) {
  const { t } = useTranslation();
  const query = filter.query;
  const filteredChanges = useMemo(() => (changes ? changes.filter((change) => changeMatches(change, filter)) : null), [changes, filter]);
  const filtersActive = filter.status !== "all" || filter.taskStatus !== "all" || query.length > 0;

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <History className="size-4 text-muted-foreground" />
          {t("repo_spec_page.change_history")}
        </div>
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
            <SpecChangeRow
              key={change.slug}
              systemId={systemId}
              change={change}
              agentActivity={agentActivity}
              query={query}
              detail={details.get(change.slug) ?? null}
              detailError={detailErrors.get(change.slug) ?? null}
              loadDetail={loadDetail}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function SpecChangeRow({
  systemId,
  change,
  agentActivity,
  query = "",
  detail,
  detailError,
  loadDetail,
}: {
  systemId: string;
  change: SpecChangeSummaryInfo;
  agentActivity: AgentActivityEntry[];
  query?: string;
  detail: SpecChangeInfo | null;
  detailError: string | null;
  loadDetail: (slug: string) => void;
}) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const [expanded, setExpanded] = useState(false);
  const [adoptedTasks, setAdoptedTasks] = useState<SpecChangeTasks | null>(null);

  // User-reported: "restore the history from a spec task" -- the real
  // adopted queue (agent_task rows, with their own runs/commits/MRs),
  // loaded lazily only once this row is actually opened.
  useEffect(() => {
    if (!expanded || adoptedTasks !== null) return;
    let cancelled = false;
    void getSpecChangeTasks(systemId, change.slug).then((result) => {
      if (!cancelled) setAdoptedTasks(result);
    }).catch(() => {
      // Non-fatal: the tasks.md checklist above already renders without
      // this. A silently empty section is preferable to a second error
      // banner competing with the detail's own.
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
    if (change.completed_task_count === undefined || expanded) loadDetail(change.slug);
  }, [change.completed_task_count, expanded, change.slug, loadDetail]);

  const statusLabel = change.archived_at ? t("repo_spec_page.archived") : t("repo_spec_page.active");
  const taskProgress = detail
    ? getChangeTaskProgress({ task_count: detail.tasks.length, completed_task_count: detail.tasks.filter((task) => task.done).length })
    : getChangeTaskProgress(change);
  const related = relatedAgentActions(agentActivity, change);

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
        <span>{t("repo_spec_page.agent_actions_count", { count: related.length })}</span>
        <Link
          to={{ search: searchWithItem(searchParams, { kind: "change", slug: change.slug }) }}
          className="ml-auto text-primary hover:underline"
        >
          {t("repo_spec_page.open_in_navigator")}
        </Link>
      </div>

      {expanded && (
        <div className="mt-3 flex flex-col gap-3 border-t pt-3">
          {detailError && <Alert variant="destructive"><AlertDescription>{detailError}</AlertDescription></Alert>}
          {detail === null && !detailError && <Skeleton className="h-24 w-full rounded-lg" />}
          {detail && <SpecChangeDetail detail={detail} agentActivity={related} adoptedTasks={adoptedTasks} />}
        </div>
      )}
    </Card>
  );
}
