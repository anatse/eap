import { useEffect, useMemo, useState } from "react";
import { Layers } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { type SpecInfo, listProductProcessExecutions } from "@/api";
import { Card } from "@/components/ui/card";
import { CapabilityCard } from "./CapabilityCard";
import { SpecChangeHistory, NoSearchMatches } from "./ChangeHistory";
import { ChangeView } from "./ChangeView";
import { FindingsSection, HealthBanner, ProjectionSourceBanner } from "./SpecHealth";
import { SpecBreadcrumbs, type ExecutionCrumb } from "./SpecBreadcrumbs";
import { SpecNavigator } from "./SpecNavigator";
import { Inspector } from "./Inspector";
import { SpecShell } from "./SpecShell";
import { parseInspect } from "./inspector";
import { type SpecFilter, buildCrumbs, buildSpecTree, parseFilter, parseItem, searchWithItem } from "./specNav";
import { useChangeDetails, useSpecChanges } from "./useSpecData";
import { shortSha } from "./format";

/// The loaded projection: navigator, breadcrumbs and the content pane for the
/// element named by the `item` query parameter (the overview when absent).
/// One filter (navigator bar: code or title, active/archived, task progress)
/// narrows the tree and the overview together; it and the selection live in
/// the URL, so a link carries the whole view and Back walks through it.
export function SpecProjection({ repoId, repoName, spec }: { repoId: string; repoName: string; spec: SpecInfo }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const item = useMemo(() => parseItem(searchParams.get("item")), [searchParams]);
  const filter = useMemo(() => parseFilter(searchParams), [searchParams]);
  const inspectTarget = useMemo(() => parseInspect(searchParams.get("inspect")), [searchParams]);

  const lineRef = searchParams.get("ref");
  const { changes, agentActivity, error: changesError } = useSpecChanges(spec.system_id, lineRef, spec.source_sha);
  const { details, errors, load } = useChangeDetails(spec.system_id, lineRef, spec.source_sha);

  const changeList = useMemo(() => changes ?? [], [changes]);
  const tree = useMemo(() => buildSpecTree({ capabilities: spec.capabilities, changes: changeList, details, filter }), [spec.capabilities, changeList, details, filter]);
  const crumbs = useMemo(() => buildCrumbs(item, { capabilities: spec.capabilities, changes: changeList }), [item, spec.capabilities, changeList]);

  const selectedChangeSlug = item.kind === "change" || item.kind === "change_artifact" || item.kind === "change_delta" ? item.slug : null;
  const selectedChangeDetail = selectedChangeSlug ? (details.get(selectedChangeSlug) ?? null) : null;
  const execution = useChangeExecution(selectedChangeDetail?.repository_changes ?? []);

  return (
    <SpecShell
      breadcrumbs={<SpecBreadcrumbs repoId={repoId} repoName={repoName} crumbs={crumbs} execution={execution} />}
      inspector={inspectTarget && spec.system_id ? <Inspector systemId={spec.system_id} target={inspectTarget} /> : null}
      navigator={(closeDrawer) => <SpecNavigator tree={tree} filter={filter} selected={item} changes={changeList} loadDetail={load} onNavigate={closeDrawer} />}
    >
      <div className="flex min-w-0 flex-col gap-4">
        <ProjectionSourceBanner spec={spec} />
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground" data-testid="spec-source-version">
          <span>{t("repo_spec_page.source_sha")}</span>
          <code title={spec.source_sha}>{shortSha(spec.source_sha)}</code>
          <span className="font-mono">{spec.source_repo_id ?? repoId}</span>
          {lineRef && <code>{lineRef}</code>}
        </div>
        {item.kind === "overview" && (
          <Overview
            repoId={repoId}
            spec={spec}
            sourceSha={spec.source_sha}
            filter={filter}
            changes={changes}
            changesError={changesError}
            agentActivity={agentActivity}
            details={details}
            detailErrors={errors}
            loadDetail={load}
          />
        )}

        {item.kind === "capability" &&
          (() => {
            const summary = spec.capabilities.find((c) => c.key === item.key);
            if (!summary) {
              return <NotInProjection text={t("repo_spec_page.nav.unknown_capability", { item: item.key })} />;
            }
            return <CapabilityCard key={summary.key} repoId={repoId} sourceSha={spec.source_sha} summary={summary} query="" startExpanded />;
          })()}

        {selectedChangeSlug && spec.system_id && (() => {
          if (changes === null && !changesError) return null;
          const change = changeList.find((c) => c.slug === selectedChangeSlug);
          if (!change) {
            return <NotInProjection text={t("repo_spec_page.nav.unknown_change", { item: selectedChangeSlug })} />;
          }
          if (item.kind === "overview" || item.kind === "capability") return null;
          return (
            <ChangeView
              key={`${item.kind}:${selectedChangeSlug}`}
              systemId={spec.system_id}
              change={change}
              item={item}
              detail={selectedChangeDetail}
              error={errors.get(selectedChangeSlug) ?? null}
              agentActivity={agentActivity}
            />
          );
        })()}
      </div>
    </SpecShell>
  );
}

/// A URL names something the projection does not have (yet): say so plainly and
/// offer the way back, it is not a failure.
function NotInProjection({ text }: { text: string }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  return (
    <Card className="flex flex-col gap-2 p-4 text-sm">
      <p>{text}</p>
      <Link to={{ search: searchWithItem(searchParams, { kind: "overview" }) }} className="text-primary hover:underline">
        {t("repo_spec_page.nav.back_to_overview")}
      </Link>
    </Card>
  );
}

/// The execution bound to the selected change, if any: the process and its
/// status. Only the change itself counts (design.md D5); a task's own link is
/// shown in its inspector.
function useChangeExecution(repositoryChanges: { id: string; repo_id: string }[]): ExecutionCrumb | null {
  const [crumb, setCrumb] = useState<ExecutionCrumb | null>(null);
  const key = repositoryChanges.map((r) => r.id).join(",");

  useEffect(() => {
    setCrumb(null);
    if (repositoryChanges.length === 0) return;
    let cancelled = false;
    void (async () => {
      for (const repositoryChange of repositoryChanges) {
        try {
          const executions = await listProductProcessExecutions(repositoryChange.repo_id, repositoryChange.id);
          const execution = executions[0];
          if (cancelled) return;
          if (execution) {
            setCrumb({ label: `${execution.process_slug} · ${execution.status}`, to: `/repos/${repositoryChange.repo_id}/product-processes` });
            return;
          }
        } catch {
          // A crumb is an extra: no access to the executions is not an error here.
        }
      }
    })();
    return () => {
      cancelled = true;
    };
    // `key` stands for `repositoryChanges`, a fresh array each render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  return crumb;
}

function Overview({
  repoId,
  spec,
  sourceSha,
  filter,
  changes,
  changesError,
  agentActivity,
  details,
  detailErrors,
  loadDetail,
}: {
  repoId: string;
  spec: SpecInfo;
  sourceSha: string;
  filter: SpecFilter;
  changes: ReturnType<typeof useSpecChanges>["changes"];
  changesError: string | null;
  agentActivity: ReturnType<typeof useSpecChanges>["agentActivity"];
  details: ReturnType<typeof useChangeDetails>["details"];
  detailErrors: ReturnType<typeof useChangeDetails>["errors"];
  loadDetail: (slug: string) => void;
}) {
  const { t } = useTranslation();
  const normalizedQuery = filter.query;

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

      <SpecChangeHistory
        systemId={spec.system_id}
        sourceSha={sourceSha}
        emptyReason={spec.resolution === "own_system_has_no_spec" ? "system_without_spec" : "not_in_system"}
        changes={changes}
        agentActivity={agentActivity}
        error={changesError}
        filter={filter}
        details={details}
        detailErrors={detailErrors}
        loadDetail={loadDetail}
      />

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
                sourceSha={spec.source_sha}
                summary={capability}
                query={normalizedQuery}
                onMatchChange={(key, matches) => setCapabilityMatch((prev) => (prev[key] === matches ? prev : { ...prev, [key]: matches }))}
              />
            ))}
            {noCapabilityMatches && <NoSearchMatches query={normalizedQuery} />}
          </div>
        )}
      </div>
    </div>
  );
}
