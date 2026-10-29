import { useEffect, useMemo, useState } from "react";
import { AlertCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { compareStats, getStats, listOrgs, listRepos, type OrgSummary, type RepoSummary, type StatsCompareResponse, type StatsFigure, type StatsMetric, type StatsResponse, type StatsScope } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { BreakdownTables, CaveatList, CompareBars, EntitiesDialog, HeadlineTiles, SpeedPanel } from "@/components/stats/StatsPanels";
import { hasNoActivity, PERIOD_KEYS, periodFor, type PeriodKey } from "@/components/stats/statsModel";

/// `stats-dashboard` (REQ-SDB-001/007/008): what got done in a period for a node of the organization tree or one repository, the child
/// nodes side by side with a leader per metric, and every number opened into the entities it is made of. The server decides every
/// number, what it leaves out and who leads; this page draws that answer and names what it does not cover.
export function StatsPage() {
  const { t } = useTranslation();
  const [params, setParams] = useSearchParams();
  const orgId = params.get("org");
  const repoId = params.get("repo");
  const periodKey: PeriodKey = PERIOD_KEYS.find((k) => k === params.get("period")) ?? "30d";

  const [orgs, setOrgs] = useState<OrgSummary[]>([]);
  const [repos, setRepos] = useState<RepoSummary[]>([]);
  const [stats, setStats] = useState<StatsResponse | null>(null);
  const [compare, setCompare] = useState<StatsCompareResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [metric, setMetric] = useState<StatsMetric>("tasks_done");
  const [opened, setOpened] = useState<{ figure: StatsFigure; title: string } | null>(null);

  useEffect(() => {
    listOrgs({ flat: true }).then(setOrgs).catch(() => setOrgs([]));
    listRepos().then(setRepos).catch(() => setRepos([]));
  }, []);

  const scope = useMemo<StatsScope | null>(() => (repoId ? { repo: repoId } : orgId ? { org: orgId } : null), [orgId, repoId]);
  // The period ends when it was chosen, so the lists opened from the tiles are cut by the same instants as the numbers.
  const period = useMemo(() => periodFor(periodKey, new Date()), [periodKey]);

  useEffect(() => {
    if (!scope) return;
    let cancelled = false;
    setStats(null);
    setCompare(null);
    setError(null);
    const whole = Promise.all([getStats(scope, period.from, period.to), "org" in scope ? compareStats(scope.org, period.from, period.to) : Promise.resolve(null)]);
    whole
      .then(([s, c]) => {
        if (cancelled) return;
        setStats(s);
        setCompare(c);
      })
      .catch((e: unknown) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [scope, period]);

  function update(next: Record<string, string | null>) {
    const p = new URLSearchParams(params);
    for (const [k, v] of Object.entries(next)) {
      if (v === null) p.delete(k);
      else p.set(k, v);
    }
    setParams(p, { replace: true });
  }

  const kind = repoId ? "repo" : "org";
  return (
    <div className="flex flex-col gap-4 p-6" data-testid="stats-page">
      <header className="flex flex-col gap-1">
        <h1 className="text-xl font-semibold">{t("stats_page.title")}</h1>
        <p className="text-sm text-muted-foreground">{t("stats_page.subtitle")}</p>
      </header>

      <div className="flex flex-wrap items-end gap-4">
        <Tabs value={kind} onValueChange={(v) => update(v === "repo" ? { org: null, repo: repos[0]?.id ?? null } : { repo: null, org: orgs[0]?.id ?? null })}>
          <TabsList>
            <TabsTrigger value="org">{t("stats_page.scope_org")}</TabsTrigger>
            <TabsTrigger value="repo">{t("stats_page.scope_repo")}</TabsTrigger>
          </TabsList>
        </Tabs>
        {kind === "org" ? (
          <Select value={orgId ?? ""} onValueChange={(v) => update({ org: v })}>
            <SelectTrigger className="w-72" aria-label={t("stats_page.pick_org")} data-testid="stats-pick-org">
              <SelectValue placeholder={t("stats_page.pick_org")} />
            </SelectTrigger>
            <SelectContent>
              {orgs.map((o) => (
                <SelectItem key={o.id} value={o.id}>{o.path || o.name}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : (
          <Select value={repoId ?? ""} onValueChange={(v) => update({ repo: v })}>
            <SelectTrigger className="w-72" aria-label={t("stats_page.pick_repo")} data-testid="stats-pick-repo">
              <SelectValue placeholder={t("stats_page.pick_repo")} />
            </SelectTrigger>
            <SelectContent>
              {repos.map((r) => (
                <SelectItem key={r.id} value={r.id}>{r.path}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
        <Tabs value={periodKey} onValueChange={(v) => update({ period: v })}>
          <TabsList aria-label={t("stats_page.period")}>
            {PERIOD_KEYS.map((k) => (
              <TabsTrigger key={k} value={k}>{t(`stats_page.period_${k}`)}</TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
        {stats && <Badge variant="outline" data-testid="stats-version">{t("stats_page.definitions_version", { version: stats.definitions_version })}</Badge>}
      </div>

      {!scope && <p className="text-sm text-muted-foreground">{t("stats_page.nothing_picked")}</p>}
      {scope && !stats && !error && (
        <div className="flex flex-col gap-3" aria-busy>
          <span className="sr-only">{t("stats_page.loading")}</span>
          <Skeleton className="h-24 w-full" />
          <Skeleton className="h-40 w-full" />
        </div>
      )}
      {error && (
        <Alert variant="destructive">
          <AlertCircle />
          <AlertTitle>{t("stats_page.error_title")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {scope && stats && (
        <>
          <p className="text-xs text-muted-foreground">{t("stats_page.counted", { count: stats.repositories_counted })}</p>
          <CaveatList stats={stats} />
          {hasNoActivity(stats) ? (
            <p className="rounded-xl border bg-card p-4 text-sm text-muted-foreground" data-testid="stats-empty">{t("stats_page.empty")}</p>
          ) : (
            <>
              <HeadlineTiles stats={stats} onOpen={(figure, title) => setOpened({ figure, title })} />
              <SpeedPanel stats={stats} onOpen={(figure, title) => setOpened({ figure, title })} />
            </>
          )}
          {compare && <CompareBars compare={compare} metric={metric} onMetric={setMetric} />}
          {!hasNoActivity(stats) && <BreakdownTables stats={stats} />}
          <EntitiesDialog
            open={opened !== null}
            onClose={() => setOpened(null)}
            scope={scope}
            from={period.from}
            to={period.to}
            figure={opened?.figure ?? null}
            title={opened?.title ?? ""}
          />
        </>
      )}
    </div>
  );
}
