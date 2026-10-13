import { useEffect, useMemo, useState } from "react";
import { Layers, Search as SearchIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { type SpecInfo, listProductProcessExecutions } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { CapabilityCard } from "./CapabilityCard";
import { SpecChangeHistory, NoSearchMatches } from "./ChangeHistory";
import { ChangeView } from "./ChangeView";
import { FindingsSection, HealthBanner } from "./SpecHealth";
import { SpecBreadcrumbs, type ExecutionCrumb } from "./SpecBreadcrumbs";
import { SpecNavigator } from "./SpecNavigator";
import { SpecShell } from "./SpecShell";
import { buildCrumbs, buildSpecTree, parseItem } from "./specNav";
import { useChangeDetails, useSpecChanges } from "./useSpecData";

/// The loaded projection: navigator, breadcrumbs and the content pane for the
/// element named by the `item` query parameter (the overview when absent).
/// Search and the history filters live in the same URL, so a link carries the
/// whole view and the browser's Back walks through it.
export function SpecProjection({ repoId, repoName, spec }: { repoId: string; repoName: string; spec: SpecInfo }) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const item = useMemo(() => parseItem(searchParams.get("item")), [searchParams]);
  const query = searchParams.get("q") ?? "";
  const normalizedQuery = query.trim().toLowerCase();

  const { changes, agentActivity, error: changesError } = useSpecChanges(spec.system_id);
  const { details, errors, load } = useChangeDetails(spec.system_id);

  function setQuery(next: string) {
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (next.trim()) {
          params.set("q", next);
          // The results are the overview's lists: leave a selected item so a
          // search is never typed into a page that cannot show it.
          params.delete("item");
        } else params.delete("q");
        return params;
      },
      { replace: true }
    );
  }

  const changeList = useMemo(() => changes ?? [], [changes]);
  const tree = useMemo(() => buildSpecTree({ capabilities: spec.capabilities, changes: changeList, details }), [spec.capabilities, changeList, details]);
  const crumbs = useMemo(() => buildCrumbs(item, { capabilities: spec.capabilities, changes: changeList }), [item, spec.capabilities, changeList]);

  const selectedChangeSlug = item.kind === "change" || item.kind === "change_artifact" || item.kind === "change_delta" ? item.slug : null;
  const selectedChangeDetail = selectedChangeSlug ? (details.get(selectedChangeSlug) ?? null) : null;
  const execution = useChangeExecution(selectedChangeDetail?.repository_changes ?? []);

  return (
    <SpecShell
      breadcrumbs={<SpecBreadcrumbs repoId={repoId} repoName={repoName} crumbs={crumbs} execution={execution} />}
      navigator={(closeDrawer) => <SpecNavigator tree={tree} selected={item} changes={changeList} loadDetail={load} onNavigate={closeDrawer} />}
    >
      <div className="relative mb-4">
        <SearchIcon className="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
        <Input value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t("repo_spec_page.search_placeholder")} className="pl-8" />
      </div>

      {item.kind === "overview" && (
        <Overview
          repoId={repoId}
          spec={spec}
          query={query}
          normalizedQuery={normalizedQuery}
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
            return (
              <Alert variant="destructive">
                <AlertDescription>{t("repo_spec_page.nav.unknown_item", { item: item.key })}</AlertDescription>
              </Alert>
            );
          }
          return <CapabilityCard key={summary.key} repoId={repoId} summary={summary} query="" startExpanded />;
        })()}

      {selectedChangeSlug && spec.system_id && (() => {
        if (changes === null && !changesError) return null;
        const change = changeList.find((c) => c.slug === selectedChangeSlug);
        if (!change) {
          return (
            <Alert variant="destructive">
              <AlertDescription>{t("repo_spec_page.nav.unknown_item", { item: selectedChangeSlug })}</AlertDescription>
            </Alert>
          );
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
    </SpecShell>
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
  query,
  normalizedQuery,
  changes,
  changesError,
  agentActivity,
  details,
  detailErrors,
  loadDetail,
}: {
  repoId: string;
  spec: SpecInfo;
  query: string;
  normalizedQuery: string;
  changes: ReturnType<typeof useSpecChanges>["changes"];
  changesError: string | null;
  agentActivity: ReturnType<typeof useSpecChanges>["agentActivity"];
  details: ReturnType<typeof useChangeDetails>["details"];
  detailErrors: ReturnType<typeof useChangeDetails>["errors"];
  loadDetail: (slug: string) => void;
}) {
  const { t } = useTranslation();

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
        changes={changes}
        agentActivity={agentActivity}
        error={changesError}
        query={normalizedQuery}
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
