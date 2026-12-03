import { useEffect, useState } from "react";
import type { ReactNode } from "react";
import { AlertCircle, ArrowDown, Bot, ChevronRight, ExternalLink, Gauge, GitBranch, GitMerge, ListChecks, Timer, Wallet, type LucideIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { getStatsEntities, type StatsCompareResponse, type StatsEntitiesResponse, type StatsFigure, type StatsMetric, type StatsResponse, type StatsScope } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { cn } from "@/lib/utils";
import { barRows, caveats, COMPARE_METRICS, costLabel, durationParts, entityHref, medianShare, specSplit, workSummary, type DurationUnit } from "./statsModel";

function useDurationText() {
  const { t } = useTranslation();
  return (seconds: number | null): string => {
    const parts = durationParts(seconds);
    return parts ? `${parts.value} ${t(`stats_page.unit_${parts.unit satisfies DurationUnit}`)}` : "—";
  };
}

const BAR_TRACK = "h-2 rounded-full bg-muted";

function Panel({ icon: Icon, title, action, testId, className, children }: { icon: LucideIcon; title: string; action?: ReactNode; testId?: string; className?: string; children: ReactNode }) {
  return (
    <section className={cn("flex flex-col gap-4 rounded-xl border bg-card p-4", className)} data-testid={testId}>
      <header className="flex items-center gap-2">
        <Icon className="size-3.5 text-muted-foreground" aria-hidden />
        <h2 className="text-sm font-semibold">{title}</h2>
        {action && <div className="ml-auto">{action}</div>}
      </header>
      {children}
    </section>
  );
}

function useNumberText() {
  const { i18n } = useTranslation();
  return (n: number) => new Intl.NumberFormat(i18n.language).format(n);
}

interface Kpi {
  id: string;
  icon: LucideIcon;
  tone: string;
  label: string;
  value: string;
  muted?: boolean;
  note: string;
  figure: StatsFigure | null;
}

/// The four numbers a reader takes away first: what got done, what went into the code, how long a task takes and what it costs. A number
/// with a list behind it is a button that opens the list (REQ-SDB-008).
export function KpiRow({ stats, onOpen }: { stats: StatsResponse; onOpen: (figure: StatsFigure, label: string) => void }) {
  const { t } = useTranslation();
  const durationText = useDurationText();
  const num = useNumberText();
  const cost = stats.cost;
  const perDay = stats.throughput?.tasks_done_per_day;
  const kpis: Kpi[] = [
    {
      id: "tasks_done",
      icon: ListChecks,
      tone: "text-emerald-500",
      label: t("stats_page.kpi_tasks_done"),
      value: num(stats.counters.tasks_done),
      note: perDay === undefined ? t("stats_page.kpi_tasks_done_note") : t("stats_page.per_day", { value: perDay >= 10 ? Math.round(perDay) : perDay.toFixed(1) }),
      figure: "tasks_done",
    },
    {
      id: "merge_requests_merged",
      icon: GitMerge,
      tone: "text-violet-400",
      label: t("stats_page.kpi_merged"),
      value: num(stats.counters.merge_requests_merged),
      note: t("stats_page.kpi_merged_note"),
      figure: "merge_requests_merged",
    },
    {
      id: "cycle_time",
      icon: Timer,
      tone: "text-sky-500",
      label: t("stats_page.kpi_cycle"),
      value: stats.cycle_time.samples === 0 ? "—" : durationText(stats.cycle_time.median_seconds),
      note: stats.cycle_time.samples === 0 ? t("stats_page.no_sample") : t("stats_page.kpi_cycle_note", { value: durationText(stats.cycle_time.p90_seconds) }),
      figure: stats.cycle_time.samples === 0 ? null : "tasks_done",
    },
    {
      id: "cost",
      icon: Wallet,
      tone: "text-amber-500",
      label: t("stats_page.kpi_cost"),
      value: cost.cost_per_task_median_micros === null ? t("stats_page.no_data") : (costLabel(cost.cost_per_task_median_micros) ?? "—"),
      muted: cost.cost_per_task_median_micros === null,
      note: cost.cost_per_task_median_micros === null ? t("stats_page.kpi_cost_none") : t("stats_page.kpi_cost_note", { value: costLabel(cost.cost_per_task_p90_micros) ?? "—" }),
      figure: cost.runs > 0 ? "cost_runs" : null,
    },
  ];
  return (
    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4" data-testid="stats-tiles">
      {kpis.map((k) => {
        const body = (
          <>
            <span className="flex items-center gap-2 text-[12.5px] text-muted-foreground">
              <k.icon className={cn("size-3.5", k.tone)} aria-hidden />
              {k.label}
            </span>
            <span
              className={cn("font-semibold leading-none tabular-nums", k.muted ? "text-2xl text-amber-500" : "text-4xl")}
              data-testid={`stats-tile-${k.id}`}
            >
              {k.value}
            </span>
            <span className="text-xs leading-snug text-muted-foreground/80">{k.note}</span>
          </>
        );
        const figure = k.figure;
        return figure ? (
          <button
            key={k.id}
            type="button"
            title={t("stats_page.open_list")}
            onClick={() => onOpen(figure, k.label)}
            className="flex flex-col items-start gap-2.5 rounded-xl border bg-card p-4 text-left transition-colors hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          >
            {body}
          </button>
        ) : (
          <div key={k.id} className="flex flex-col items-start gap-2.5 rounded-xl border bg-card p-4">
            {body}
          </div>
        );
      })}
    </div>
  );
}

/// Where the done tasks come from: planned work under a specification against the rest, and how many specifications were finished.
export function SourcePanel({ stats, onOpen }: { stats: StatsResponse; onOpen: (figure: StatsFigure, label: string) => void }) {
  const { t } = useTranslation();
  const num = useNumberText();
  const split = specSplit(stats);
  const parts = [
    { id: "tasks_done_by_spec", figure: "tasks_done_by_spec", count: split.bySpec, percent: split.bySpecPercent, bar: "bg-emerald-500", dot: "bg-emerald-500", label: t("stats_page.tile_tasks_done_by_spec"), hint: t("stats_page.source_by_spec_hint") },
    { id: "tasks_done_outside_spec", figure: "tasks_done_outside_spec", count: split.outside, percent: split.bySpecPercent === null ? null : 100 - split.bySpecPercent, bar: "bg-sky-500", dot: "bg-sky-500", label: t("stats_page.tile_tasks_done_outside_spec"), hint: t("stats_page.source_outside_hint") },
  ] as const;
  return (
    <Panel icon={GitBranch} title={t("stats_page.source_title")} testId="stats-source">
      {split.bySpecPercent !== null && (
        <div className="flex h-3.5 gap-0.5 overflow-hidden rounded-full" aria-hidden>
          {parts.map((p) => p.count > 0 && <span key={p.id} className={cn("block h-full", p.bar)} style={{ flexGrow: p.count, flexBasis: 0 }} />)}
        </div>
      )}
      <div className="grid gap-4 sm:grid-cols-2">
        {parts.map((p) => (
          <button
            key={p.id}
            type="button"
            title={t("stats_page.open_list")}
            onClick={() => onOpen(p.figure, p.label)}
            className="flex items-start gap-2.5 rounded-lg text-left hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          >
            <span className={cn("mt-1.5 size-2 shrink-0 rounded-full", p.dot)} aria-hidden />
            <span className="flex flex-col gap-0.5">
              <span className="text-[15px] font-semibold tabular-nums">
                <span data-testid={`stats-tile-${p.id}`}>{num(p.count)}</span>
                {p.percent !== null && <span className="text-muted-foreground"> · {p.percent}%</span>}
              </span>
              <span className="text-xs leading-snug text-muted-foreground">{p.label} — {p.hint}</span>
            </span>
          </button>
        ))}
      </div>
      <button
        type="button"
        title={t("stats_page.open_list")}
        onClick={() => onOpen("specs_implemented", t("stats_page.tile_specs_implemented"))}
        className="flex items-baseline gap-2 border-t pt-3 text-left text-sm hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring"
      >
        <span className="text-muted-foreground">{t("stats_page.tile_specs_implemented")}</span>
        <span className="font-semibold tabular-nums" data-testid="stats-tile-specs_implemented">{num(stats.counters.specs_implemented)}</span>
      </button>
    </Panel>
  );
}

export function CaveatList({ stats }: { stats: StatsResponse }) {
  const { t } = useTranslation();
  const items = caveats(stats);
  if (items.length === 0) return null;
  return (
    <Alert className="border-amber-500/30 bg-amber-500/10" data-testid="stats-caveats">
      <AlertCircle className="text-amber-500" />
      <AlertDescription>
        <p className="font-medium text-amber-500">{t("stats_page.caveats_title")}</p>
        <ul className="mt-1 list-disc pl-5">
          {items.map((c) => (
            <li key={c.kind}>{t(`stats_page.caveat_${c.kind}`, { count: c.count })}</li>
          ))}
        </ul>
      </AlertDescription>
    </Alert>
  );
}

function SpeedRow({ label, hint, summary, format, openList, listLabel }: { label: string; hint: string; summary: { median: number | null; p90: number | null; share: number | null }; format: (v: number | null) => string; openList?: () => void; listLabel: string }) {
  const { t } = useTranslation();
  const none = summary.median === null;
  return (
    <div className="grid items-center gap-x-4 gap-y-1.5 sm:grid-cols-[11rem_1fr]">
      <div className="flex flex-col">
        <span className="text-[13px]">{label}</span>
        <span className="text-[11.5px] text-muted-foreground/80">{hint}</span>
      </div>
      {none ? (
        <span className="text-sm text-muted-foreground">{t("stats_page.no_sample")}</span>
      ) : (
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center gap-3">
            <span className="w-24 shrink-0 text-[11.5px] text-muted-foreground">{t("stats_page.typical")}</span>
            <span className={cn(BAR_TRACK, "flex-1")} aria-hidden>
              <span className="block h-2 rounded-full bg-sky-500" style={{ width: `${Math.max(2, Math.round((summary.share ?? 1) * 100))}%` }} />
            </span>
            <span className="w-16 text-right text-[13px] font-semibold tabular-nums">{format(summary.median)}</span>
          </div>
          <div className="flex items-center gap-3">
            <span className="w-24 shrink-0 text-[11.5px] text-muted-foreground">{t("stats_page.nine_of_ten")}</span>
            <span className={cn(BAR_TRACK, "flex-1")} aria-hidden>
              <span className="block h-2 w-full rounded-full bg-muted-foreground/40" />
            </span>
            <span className="w-16 text-right text-[13px] font-semibold tabular-nums">{format(summary.p90)}</span>
          </div>
          {openList && (
            <button type="button" onClick={openList} className="w-fit text-xs text-sky-600 hover:underline dark:text-sky-400">
              {listLabel}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/// Speed and cost: the typical value (median) against the slow end (p90), never means (SDB-D1), each with the size of its sample.
export function SpeedPanel({ stats, onOpen }: { stats: StatsResponse; onOpen: (figure: StatsFigure, label: string) => void }) {
  const { t } = useTranslation();
  const durationText = useDurationText();
  const cost = stats.cost;
  const costShare = cost.cost_per_task_median_micros !== null && cost.cost_per_task_p90_micros ? Math.min(1, cost.cost_per_task_median_micros / cost.cost_per_task_p90_micros) : null;
  return (
    <Panel icon={Gauge} title={t("stats_page.speed_title")} testId="stats-speed">
      <SpeedRow
        label={t("stats_page.cycle_time")}
        hint={t("stats_page.cycle_time_hint")}
        summary={{ median: stats.cycle_time.median_seconds, p90: stats.cycle_time.p90_seconds, share: medianShare(stats.cycle_time) }}
        format={durationText}
        openList={() => onOpen("tasks_done", t("stats_page.cycle_time"))}
        listLabel={t("stats_page.samples", { count: stats.cycle_time.samples })}
      />
      <SpeedRow
        label={t("stats_page.run_duration")}
        hint={t("stats_page.run_duration_hint")}
        summary={{ median: stats.run_duration.median_seconds, p90: stats.run_duration.p90_seconds, share: medianShare(stats.run_duration) }}
        format={durationText}
        openList={() => onOpen("run_duration_samples", t("stats_page.run_duration"))}
        listLabel={t("stats_page.samples", { count: stats.run_duration.samples })}
      />
      <SpeedRow
        label={t("stats_page.cost_per_task")}
        hint={t("stats_page.cost_hint")}
        summary={{ median: cost.cost_per_task_median_micros, p90: cost.cost_per_task_p90_micros, share: costShare }}
        format={(v) => (v === null ? "—" : (costLabel(v) ?? "—"))}
        openList={() => onOpen("cost_runs", t("stats_page.cost_per_task"))}
        listLabel={`${t("stats_page.col_runs")}: ${cost.runs}`}
      />
    </Panel>
  );
}

/// Who did the runs: the busiest models, the totals next to them, and a way into the full breakdown.
export function WorkPanel({ stats, onShowAll }: { stats: StatsResponse; onShowAll: () => void }) {
  const { t } = useTranslation();
  const num = useNumberText();
  const work = workSummary(stats);
  return (
    <Panel icon={Bot} title={t("stats_page.work_title")} testId="stats-work">
      <p className="text-xs text-muted-foreground">{t("stats_page.work_hint", { models: work.models, agents: stats.agents })}</p>
      {work.rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">—</p>
      ) : (
        <ul className="flex flex-col gap-2.5">
          {work.rows.map((r) => (
            <li key={r.key} className="flex items-center gap-2.5" title={r.provider ?? undefined}>
              <span className="w-36 shrink-0 truncate font-mono text-[12.5px]">
                {r.modelId || t("stats_page.no_model")}
                {r.modelId && work.rows.some((o) => o !== r && o.modelId === r.modelId) && <span className="text-muted-foreground"> · {r.provider}</span>}
              </span>
              <span className={cn(BAR_TRACK, "flex-1")} aria-hidden>
                <span className="block h-2 rounded-full bg-violet-400" style={{ width: `${Math.max(2, Math.round(r.share * 100))}%` }} />
              </span>
              <span className="w-9 text-right text-[12.5px] font-semibold tabular-nums">{num(r.runs)}</span>
            </li>
          ))}
        </ul>
      )}
      {work.others > 0 && <p className="text-xs text-muted-foreground">{t("stats_page.work_others", { count: work.others })}</p>}
      {work.humanTokenRuns > 0 && <p className="text-xs text-muted-foreground">{t("stats_page.work_external", { count: work.humanTokenRuns })}</p>}
      <button type="button" onClick={onShowAll} className="flex w-fit items-center gap-1 text-xs text-sky-600 hover:underline dark:text-sky-400">
        {t("stats_page.work_all")}
        <ArrowDown className="size-3" aria-hidden />
      </button>
    </Panel>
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
                  className={`block h-3 rounded-r-sm ${r.leader ? "bg-emerald-500" : "bg-muted-foreground/40"}`}
                  style={{ width: `${Math.round(r.share * 100)}%` }}
                />
              </span>
              <span className="flex items-center justify-end gap-2 text-sm tabular-nums">
                {r.leader && <Badge className="bg-emerald-500/15 text-emerald-500 hover:bg-emerald-500/15">{t("stats_page.leader")}</Badge>}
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
export function BreakdownTables({ stats, open, onOpenChange }: { stats: StatsResponse; open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useTranslation();
  const durationText = useDurationText();
  const b = stats.breakdown;
  return (
    <details
      id="stats-breakdown"
      className="group rounded-xl border bg-card"
      data-testid="stats-breakdown"
      open={open}
      onToggle={(e) => onOpenChange(e.currentTarget.open)}
    >
      <summary className="flex cursor-pointer list-none items-center gap-2.5 px-4 py-3.5 [&::-webkit-details-marker]:hidden">
        <ChevronRight className="size-3.5 text-muted-foreground transition-transform group-open:rotate-90" aria-hidden />
        <h2 className="text-sm font-semibold">{t("stats_page.breakdown_title")}</h2>
        <span className="text-xs text-muted-foreground">{t("stats_page.breakdown_summary", { models: b.models.length, agents: b.agents.length })}</span>
      </summary>
      <div className="flex flex-col gap-4 border-t p-4">
        <p className="text-xs text-muted-foreground">{t("stats_page.breakdown_hint")}</p>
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
      </div>
    </details>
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
