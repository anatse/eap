import { useEffect, useState } from "react";
import { AlertCircle, ExternalLink } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { getStatsEntities, type StatsCompareResponse, type StatsDuration, type StatsEntitiesResponse, type StatsFigure, type StatsMetric, type StatsResponse, type StatsScope } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { barRows, caveats, COMPARE_METRICS, costLabel, durationParts, entityHref, headlineTiles, type DurationUnit } from "./statsModel";

function useDurationText() {
  const { t } = useTranslation();
  return (seconds: number | null): string => {
    const parts = durationParts(seconds);
    return parts ? `${parts.value} ${t(`stats_page.unit_${parts.unit satisfies DurationUnit}`)}` : "—";
  };
}

/// The headline numbers of REQ-SDB-001. A number with a list behind it is a button that opens the list (REQ-SDB-008).
export function HeadlineTiles({ stats, onOpen }: { stats: StatsResponse; onOpen: (figure: StatsFigure, label: string) => void }) {
  const { t } = useTranslation();
  return (
    <div className="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6" data-testid="stats-tiles">
      {headlineTiles(stats).map((tile) => {
        const label = t(`stats_page.tile_${tile.id}`);
        const body = (
          <>
            <span className="text-3xl font-semibold tabular-nums" data-testid={`stats-tile-${tile.id}`}>{tile.value}</span>
            <span className="text-xs text-muted-foreground">{label}</span>
          </>
        );
        const figure = tile.figure;
        return figure ? (
          <button
            key={tile.id}
            type="button"
            title={t("stats_page.open_list")}
            onClick={() => onOpen(figure, label)}
            className="flex flex-col items-start gap-1 rounded-xl border bg-card p-4 text-left transition-colors hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          >
            {body}
          </button>
        ) : (
          <div key={tile.id} className="flex flex-col items-start gap-1 rounded-xl border bg-card p-4">
            {body}
          </div>
        );
      })}
    </div>
  );
}

export function CaveatList({ stats }: { stats: StatsResponse }) {
  const { t } = useTranslation();
  const items = caveats(stats);
  if (items.length === 0) return null;
  return (
    <Alert data-testid="stats-caveats">
      <AlertCircle />
      <AlertDescription>
        <p className="font-medium">{t("stats_page.caveats_title")}</p>
        <ul className="mt-1 list-disc pl-5">
          {items.map((c) => (
            <li key={c.kind}>{t(`stats_page.caveat_${c.kind}`, { count: c.count })}</li>
          ))}
        </ul>
      </AlertDescription>
    </Alert>
  );
}

function DurationRow({ label, summary, openList }: { label: string; summary: StatsDuration; openList?: () => void }) {
  const { t } = useTranslation();
  const text = useDurationText();
  return (
    <div className="flex flex-wrap items-baseline gap-x-6 gap-y-1 py-2">
      <span className="w-64 text-sm">{label}</span>
      {summary.samples === 0 ? (
        <span className="text-sm text-muted-foreground">{t("stats_page.no_sample")}</span>
      ) : (
        <>
          <span className="tabular-nums">
            <span className="text-xs text-muted-foreground">{t("stats_page.median")} </span>
            {text(summary.median_seconds)}
          </span>
          <span className="tabular-nums">
            <span className="text-xs text-muted-foreground">{t("stats_page.p90")} </span>
            {text(summary.p90_seconds)}
          </span>
          {openList ? (
            <button type="button" onClick={openList} className="text-xs text-sky-600 hover:underline dark:text-sky-400">
              {t("stats_page.samples", { count: summary.samples })}
            </button>
          ) : (
            <span className="text-xs text-muted-foreground">{t("stats_page.samples", { count: summary.samples })}</span>
          )}
        </>
      )}
    </div>
  );
}

/// Speed and cost: medians and p90, never means (SDB-D1), each with the size of its sample.
export function SpeedPanel({ stats, onOpen }: { stats: StatsResponse; onOpen: (figure: StatsFigure, label: string) => void }) {
  const { t } = useTranslation();
  const cost = stats.cost;
  return (
    <section className="rounded-xl border bg-card p-4" data-testid="stats-speed">
      <h2 className="mb-1 text-sm font-semibold">{t("stats_page.speed_title")}</h2>
      <DurationRow label={t("stats_page.cycle_time")} summary={stats.cycle_time} openList={() => onOpen("tasks_done", t("stats_page.cycle_time"))} />
      <DurationRow label={t("stats_page.run_duration")} summary={stats.run_duration} openList={() => onOpen("run_duration_samples", t("stats_page.run_duration"))} />
      <div className="flex flex-wrap items-baseline gap-x-6 gap-y-1 py-2">
        <span className="w-64 text-sm">{t("stats_page.cost_per_task")}</span>
        {cost.cost_per_task_median_micros === null ? (
          <span className="text-sm text-muted-foreground">{t("stats_page.no_sample")}</span>
        ) : (
          <>
            <span className="tabular-nums">
              <span className="text-xs text-muted-foreground">{t("stats_page.median")} </span>
              {costLabel(cost.cost_per_task_median_micros)}
            </span>
            <span className="tabular-nums">
              <span className="text-xs text-muted-foreground">{t("stats_page.p90")} </span>
              {costLabel(cost.cost_per_task_p90_micros)}
            </span>
          </>
        )}
        <button type="button" onClick={() => onOpen("cost_runs", t("stats_page.cost_per_task"))} className="text-xs text-sky-600 hover:underline dark:text-sky-400">
          {t("stats_page.col_runs")}: {cost.runs}
        </button>
      </div>
      {stats.throughput && (
        <p className="pt-1 text-xs text-muted-foreground">{t("stats_page.per_day", { value: stats.throughput.tasks_done_per_day.toFixed(2) })}</p>
      )}
    </section>
  );
}

function metricText(metric: StatsMetric, value: number | null, durationText: (s: number | null) => string): string {
  if (value === null) return "—";
  if (metric === "cycle_time_median" || metric === "run_duration_median") return durationText(value);
  if (metric === "cost_per_task_median") return costLabel(value) ?? "—";
  return String(value);
}

/// REQ-SDB-007: the siblings side by side, one metric at a time. One accent for the leader and a muted tone for the rest (emphasis, not
/// a category per node), the value written on every bar, and a node below the threshold marked and never named a leader.
export function CompareBars({ compare, metric, onMetric }: { compare: StatsCompareResponse; metric: StatsMetric; onMetric: (m: StatsMetric) => void }) {
  const { t } = useTranslation();
  const durationText = useDurationText();
  const rows = barRows(compare, metric);
  const lowerIsBetter = compare.leaders.find((l) => l.metric === metric)?.lower_is_better ?? false;
  return (
    <section className="rounded-xl border bg-card p-4" data-testid="stats-compare">
      <h2 className="text-sm font-semibold">{t("stats_page.compare_title")}</h2>
      <p className="mt-1 text-xs text-muted-foreground">{t("stats_page.compare_hint", { count: compare.sample_threshold })}</p>
      <Tabs value={metric} onValueChange={(v) => onMetric(v as StatsMetric)} className="mt-3">
        <TabsList className="h-auto flex-wrap">
          {COMPARE_METRICS.map((m) => (
            <TabsTrigger key={m} value={m}>{t(`stats_page.metric_${m}`)}</TabsTrigger>
          ))}
        </TabsList>
      </Tabs>
      <p className="mt-2 text-xs text-muted-foreground">{lowerIsBetter ? t("stats_page.lower_is_better") : t("stats_page.higher_is_better")}</p>
      {rows.length === 0 ? (
        <p className="mt-3 text-sm text-muted-foreground">{t("stats_page.compare_empty")}</p>
      ) : (
        <ul className="mt-3 flex flex-col gap-2">
          {rows.map((r) => (
            <li key={r.node.org_id} className="grid grid-cols-[10rem_1fr_7rem] items-center gap-3" data-testid={`stats-compare-row-${r.node.name}`}>
              <span className="flex min-w-0 flex-col">
                <Link to={`/stats?org=${r.node.org_id}`} className="truncate text-sm hover:underline">{r.node.name}</Link>
                {!r.node.leadership.may_lead && (
                  <Badge variant="outline" className="mt-0.5 w-fit" title={r.node.leadership.reason ?? undefined}>{t("stats_page.below_threshold")}</Badge>
                )}
              </span>
              <span className="h-3 rounded-sm bg-muted" aria-hidden>
                <span
                  className={`block h-3 rounded-r-sm ${r.leader ? "bg-primary" : "bg-muted-foreground/40"}`}
                  style={{ width: `${Math.round(r.share * 100)}%` }}
                />
              </span>
              <span className="flex items-center justify-end gap-2 text-sm tabular-nums">
                {r.leader && <Badge>{t("stats_page.leader")}</Badge>}
                {r.value === null ? <span className="text-muted-foreground">{t("stats_page.no_value")}</span> : metricText(metric, r.value, durationText)}
              </span>
            </li>
          ))}
        </ul>
      )}
      {compare.nodes_skipped > 0 && <p className="mt-3 text-xs text-muted-foreground">{t("stats_page.compare_skipped", { count: compare.nodes_skipped })}</p>}
    </section>
  );
}

/// The breakdown of REQ-SDB-006: agents and models are two independent sets of rows, and runs under a human token are named apart.
export function BreakdownTables({ stats }: { stats: StatsResponse }) {
  const { t } = useTranslation();
  const durationText = useDurationText();
  const b = stats.breakdown;
  return (
    <section className="flex flex-col gap-4 rounded-xl border bg-card p-4" data-testid="stats-breakdown">
      <div>
        <h2 className="text-sm font-semibold">{t("stats_page.breakdown_title")}</h2>
        <p className="mt-1 text-xs text-muted-foreground">{t("stats_page.breakdown_hint")}</p>
      </div>
      <RunTable
        title={t("stats_page.agents_title")}
        firstColumn={t("stats_page.col_agent")}
        rows={b.agents.map((a) => ({ key: a.subject, name: a.subject, row: a }))}
        durationText={durationText}
      />
      <RunTable
        title={t("stats_page.models_title")}
        firstColumn={t("stats_page.col_model")}
        rows={b.models.map((m) => ({ key: `${m.provider}/${m.model_id}`, name: m.model_id ? `${m.provider ?? ""} ${m.model_id}`.trim() : t("stats_page.no_model"), row: m }))}
        durationText={durationText}
      />
      {b.human_token_runs.length > 0 && (
        <div>
          <h3 className="text-sm font-medium">{t("stats_page.human_runs_title")}</h3>
          <p className="mb-1 text-xs text-muted-foreground">{t("stats_page.human_runs_hint")}</p>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("stats_page.col_harness")}</TableHead>
                <TableHead className="text-right">{t("stats_page.col_runs")}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {b.human_token_runs.map((h) => (
                <TableRow key={h.harness}>
                  <TableCell>{h.harness}</TableCell>
                  <TableCell className="text-right tabular-nums">{h.runs}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </section>
  );
}

function RunTable({ title, firstColumn, rows, durationText }: { title: string; firstColumn: string; rows: Array<{ key: string; name: string; row: StatsResponse["breakdown"]["agents"][number] | StatsResponse["breakdown"]["models"][number] }>; durationText: (s: number | null) => string }) {
  const { t } = useTranslation();
  return (
    <div>
      <h3 className="text-sm font-medium">{title}</h3>
      {rows.length === 0 ? (
        <p className="py-2 text-sm text-muted-foreground">—</p>
      ) : (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>{firstColumn}</TableHead>
              <TableHead className="text-right">{t("stats_page.col_runs")}</TableHead>
              <TableHead className="text-right">{t("stats_page.col_completed")}</TableHead>
              <TableHead className="text-right">{t("stats_page.col_median")}</TableHead>
              <TableHead className="text-right">{t("stats_page.col_p90")}</TableHead>
              <TableHead className="text-right">{t("stats_page.col_cost")}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map(({ key, name, row }) => (
              <TableRow key={key}>
                <TableCell className="max-w-72 truncate" title={name}>{name}</TableCell>
                <TableCell className="text-right tabular-nums">{row.runs}</TableCell>
                <TableCell className="text-right tabular-nums">{row.completed_runs}</TableCell>
                <TableCell className="text-right tabular-nums">{durationText(row.median_seconds)}</TableCell>
                <TableCell className="text-right tabular-nums">{durationText(row.p90_seconds)}</TableCell>
                <TableCell className="text-right tabular-nums">{row.runs_without_cost === row.runs ? "—" : costLabel(row.cost_micros)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </div>
  );
}

/// REQ-SDB-008: the entities a number is made of. The count printed is the server's and the list is what it sent; the page does not trim it.
export function EntitiesDialog({ open, onClose, scope, from, to, figure, title }: { open: boolean; onClose: () => void; scope: StatsScope; from: string; to: string; figure: StatsFigure | null; title: string }) {
  const { t } = useTranslation();
  const [result, setResult] = useState<StatsEntitiesResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!open || !figure) return;
    let cancelled = false;
    setResult(null);
    setError(null);
    getStatsEntities(scope, from, to, figure)
      .then((r) => !cancelled && setResult(r))
      .catch((e: unknown) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [open, figure, scope, from, to]);
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[80vh] overflow-y-auto sm:max-w-2xl" data-testid="stats-entities">
        <DialogHeader>
          <DialogTitle>{t("stats_page.entities_title", { name: title })}</DialogTitle>
          <DialogDescription>{result ? t("stats_page.entities_count", { count: result.count }) : t("stats_page.entities_loading")}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertCircle />
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        {!result && !error && <Skeleton className="h-24 w-full" />}
        {result && result.entities.length === 0 && <p className="text-sm text-muted-foreground">{t("stats_page.entities_empty")}</p>}
        {result && result.entities.length > 0 && (
          <ul className="flex flex-col divide-y">
            {result.entities.map((e) => {
              const href = entityHref(e);
              return (
                <li key={`${e.kind}-${e.id}`} className="flex items-baseline gap-3 py-2 text-sm">
                  <Badge variant="outline">{t(`stats_page.kind_${e.kind}`)}</Badge>
                  <span className="min-w-0 flex-1 truncate" title={e.label}>{e.label}</span>
                  <time className="text-xs text-muted-foreground tabular-nums" dateTime={e.at}>{new Date(e.at).toLocaleString()}</time>
                  {href && (
                    <Link to={href} onClick={onClose} aria-label={e.label}>
                      <ExternalLink className="size-3.5 text-muted-foreground" />
                    </Link>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  );
}
