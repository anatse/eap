import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { type AgentActivityEntry, type SpecChangeInfo, type SpecChangeSummaryInfo, type SpecChangeTasks, getBlob, getSpecChangeTasks, isNotFound } from "@/api";
import { Link } from "react-router";
import { Markdown } from "@/components/Markdown";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { ChangeCard } from "./ChangeCard";
import { AdoptionPreview } from "./AdoptionPreview";
import { ChangeDeltas, ChangeProposal, ChangeTasks } from "./ChangeSections";
import { relatedAgentActions } from "./taskProgress";
import { type SpecItem, designFileHref, designFilePath } from "./specNav";
import { useTaskVerdicts } from "./useSpecData";
import { shortSha } from "./format";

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
  const [reloadTick, setReloadTick] = useState(0);
  const wantsTasks = item.kind === "change_artifact" && item.artifact === "tasks";
  const lineRead = Boolean(detail?.line_ref);
  const verdicts = useTaskVerdicts(systemId, change.slug, wantsTasks && !lineRead);

  useEffect(() => {
    if (!wantsTasks || !detail || lineRead) return;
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
  }, [wantsTasks, systemId, change.slug, reloadTick, detail, lineRead]);

  return (
    <Card className="p-4">
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <span className="font-mono text-xs text-muted-foreground">{change.slug}</span>
        <span className="font-medium">{change.title ?? change.slug}</span>
        <Badge variant={change.archived_at ? "secondary" : "outline"} className="text-[10px]">
          {change.archived_at ? t("repo_spec_page.archived") : t("repo_spec_page.active")}
        </Badge>
        {detail?.source_sha && <Badge variant="secondary" title={detail.source_sha} className="font-mono text-[10px]">{detail.line_ref} · {shortSha(detail.source_sha)}</Badge>}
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
            <ChangeCard detail={detail} agentActivity={relatedAgentActions(agentActivity, change)} />
          )}
          {item.kind === "change_artifact" && item.artifact === "design" && <DesignDoc change={change} />}
          {item.kind === "change_artifact" && item.artifact === "proposal" && (detail.proposal ? <ChangeProposal detail={detail} /> : <Missing />)}
          {item.kind === "change_artifact" && item.artifact === "tasks" && (detail.tasks.length > 0 ? (
            <div className="flex flex-col gap-3">
              <AdoptionPreview
                systemId={systemId}
                change={change}
                adoptedTasks={adoptedTasks}
                reloadAdoptedTasks={(refresh) => {
                  if (refresh) setReloadTick((tick) => tick + 1);
                }}
              />
              <ChangeTasks detail={detail} adoptedTasks={adoptedTasks} verdicts={verdicts} />
            </div>
          ) : <Missing />)}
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

/// `design.md` is not part of the projection (design.md D5), so the page reads
/// the file itself and renders it in place: the navigator never leaves the screen.
function DesignDoc({ change }: { change: SpecChangeSummaryInfo }) {
  const { t } = useTranslation();
  const path = designFilePath(change);
  const [state, setState] = useState<{ kind: "loading" } | { kind: "missing" } | { kind: "error"; message: string } | { kind: "text"; text: string }>({ kind: "loading" });

  useEffect(() => {
    let cancelled = false;
    setState({ kind: "loading" });
    void getBlob(change.source_repo_id, path)
      .then((result) => {
        if (cancelled) return;
        if (isNotFound(result) || result.is_binary || result.content === undefined) setState({ kind: "missing" });
        else setState({ kind: "text", text: result.content });
      })
      .catch((e) => {
        if (!cancelled) setState({ kind: "error", message: String(e) });
      });
    return () => {
      cancelled = true;
    };
  }, [change.source_repo_id, path]);

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <code className="font-mono text-[11px] text-muted-foreground">{path}</code>
        <Link to={designFileHref(change)} className="ml-auto text-primary hover:underline">
          {t("repo_spec_page.nav.opens_file")}
        </Link>
      </div>
      {state.kind === "loading" && <Skeleton className="h-40 w-full rounded-lg" />}
      {state.kind === "missing" && <p className="text-sm text-muted-foreground">{t("repo_spec_page.nav.design_missing")}</p>}
      {state.kind === "error" && (
        <Alert variant="destructive">
          <AlertDescription>{state.message}</AlertDescription>
        </Alert>
      )}
      {state.kind === "text" && (
        <Markdown className="text-sm" repoId={change.source_repo_id} basePath={path.slice(0, path.lastIndexOf("/"))}>
          {state.text}
        </Markdown>
      )}
    </div>
  );
}
