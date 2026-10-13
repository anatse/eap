import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, ListChecks } from "lucide-react";
import { useTranslation } from "react-i18next";
import { type SpecCapabilityInfo, type SpecCapabilitySummaryInfo, type SpecRequirementInfo, getSpecCapability, isNotFound } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { highlightMatches } from "./format";

/// `query` is the parent's already-lowercased search string ("" when no
/// search is active). A capability matches on its own summary fields
/// instantly, or on any requirement/scenario body once fetched -- which
/// this card fetches proactively while searching (not only on manual
/// expand) so text search actually reaches requirement/scenario content,
/// not just the capability's own title/purpose. `onMatchChange` reports
/// the verdict up to `SpecProjection` once it's known, so the page can
/// show a single "nothing matched" state once every capability has
/// reported rather than per-card. `startExpanded` opens the card from the
/// start: the page selected this capability in the navigator.
export function CapabilityCard({
  repoId,
  summary,
  query,
  onMatchChange,
  startExpanded = false,
}: {
  repoId: string;
  summary: SpecCapabilitySummaryInfo;
  query: string;
  onMatchChange?: (key: string, matches: boolean) => void;
  startExpanded?: boolean;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(startExpanded);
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
