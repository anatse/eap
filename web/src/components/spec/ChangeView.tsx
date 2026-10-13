import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { type AgentActivityEntry, type SpecChangeInfo, type SpecChangeSummaryInfo, type SpecChangeTasks, getSpecChangeTasks } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { ChangeDeltas, ChangeProposal, ChangeSummary, ChangeTasks, ChangeWorkspaces } from "./ChangeSections";
import { relatedAgentActions } from "./taskProgress";
import type { SpecItem } from "./specNav";

/// The content pane for one change selected in the navigator: the change itself
/// or one of its artifacts (proposal, tasks, one capability's deltas).
export function ChangeView({
  systemId,
  change,
  item,
  detail,
  error,
  agentActivity,
}: {
  systemId: string;
  change: SpecChangeSummaryInfo;
  item: Extract<SpecItem, { kind: "change" | "change_artifact" | "change_delta" }>;
  detail: SpecChangeInfo | null;
  error: string | null;
  agentActivity: AgentActivityEntry[];
}) {
  const { t } = useTranslation();
  const [adoptedTasks, setAdoptedTasks] = useState<SpecChangeTasks | null>(null);
  const wantsTasks = item.kind === "change_artifact" && item.artifact === "tasks";

  useEffect(() => {
    if (!wantsTasks) return;
    let cancelled = false;
    void getSpecChangeTasks(systemId, change.slug)
      .then((result) => {
        if (!cancelled) setAdoptedTasks(result);
      })
      .catch(() => {
        // Non-fatal: the tasks.md checklist renders without the adopted queue.
      });
    return () => {
      cancelled = true;
    };
  }, [wantsTasks, systemId, change.slug]);

  return (
    <Card className="p-4">
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <span className="font-mono text-xs text-muted-foreground">{change.slug}</span>
        <span className="font-medium">{change.title ?? change.slug}</span>
        <Badge variant={change.archived_at ? "secondary" : "outline"} className="text-[10px]">
          {change.archived_at ? t("repo_spec_page.archived") : t("repo_spec_page.active")}
        </Badge>
      </div>
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      {!error && detail === null && <Skeleton className="h-24 w-full rounded-lg" />}
      {detail && (
        <div className="flex flex-col gap-3 text-xs">
          {item.kind === "change" && (
            <>
              <ChangeSummary detail={detail} agentActivity={relatedAgentActions(agentActivity, change)} />
              <ChangeWorkspaces detail={detail} />
            </>
          )}
          {item.kind === "change_artifact" && item.artifact === "proposal" && (detail.proposal ? <ChangeProposal detail={detail} /> : <Missing />)}
          {item.kind === "change_artifact" && item.artifact === "tasks" && (detail.tasks.length > 0 ? <ChangeTasks detail={detail} adoptedTasks={adoptedTasks} /> : <Missing />)}
          {item.kind === "change_delta" &&
            (detail.deltas.some((d) => d.capability_key === item.capability) ? <ChangeDeltas detail={detail} capability={item.capability} /> : <Missing />)}
        </div>
      )}
    </Card>
  );
}

/// A URL named an artifact the projection does not have (an old link, a change
/// that lost its tasks): say so instead of an empty card.
function Missing() {
  const { t } = useTranslation();
  return <p className="text-sm text-muted-foreground">{t("repo_spec_page.nav.artifact_missing")}</p>;
}
