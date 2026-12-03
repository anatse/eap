import type { StatsCompareResponse, StatsDuration, StatsFigure, StatsMetric, StatsNode, StatsResponse } from "@/api";

/// What the statistics page shows, decided here and not in the components, so a test can pin it without a browser.

export type PeriodKey = "7d" | "30d" | "90d";

export const PERIOD_KEYS: PeriodKey[] = ["7d", "30d", "90d"];

const PERIOD_DAYS: Record<PeriodKey, number> = { "7d": 7, "30d": 30, "90d": 90 };

/// The half-open period `[from, to)` of the last `key` days ending at `now`, as the RFC 3339 strings the API takes.
export function periodFor(key: PeriodKey, now: Date): { from: string; to: string } {
  const to = now.getTime();
  return { from: new Date(to - PERIOD_DAYS[key] * 86_400_000).toISOString(), to: new Date(to).toISOString() };
}

export interface Tile {
  id: "tasks_done" | "tasks_done_by_spec" | "tasks_done_outside_spec" | "specs_implemented" | "merge_requests_merged" | "agents";
  value: number;
  /// The figure that opens this number into its entities; `null` when it has none here (the agents are the rows of the breakdown).
  figure: StatsFigure | null;
}

/// The headline numbers of REQ-SDB-001, in reading order.
export function headlineTiles(stats: StatsResponse): Tile[] {
  const c = stats.counters;
  return [
    { id: "tasks_done", value: c.tasks_done, figure: "tasks_done" },
    { id: "tasks_done_by_spec", value: c.tasks_done_by_spec, figure: "tasks_done_by_spec" },
    { id: "tasks_done_outside_spec", value: c.tasks_done_outside_spec, figure: "tasks_done_outside_spec" },
    { id: "specs_implemented", value: c.specs_implemented, figure: "specs_implemented" },
    { id: "merge_requests_merged", value: c.merge_requests_merged, figure: "merge_requests_merged" },
    { id: "agents", value: stats.agents, figure: null },
  ];
}

/// A period in which nothing was counted: no done task, spec or merge request, and no run. The page says so instead of drawing zeros.
export function hasNoActivity(stats: StatsResponse): boolean {
  const c = stats.counters;
  const runs = stats.breakdown.models.reduce((sum, m) => sum + m.runs, 0);
  return c.tasks_done + c.specs_implemented + c.merge_requests_merged + runs === 0;
}

export interface SpecSplit {
  bySpec: number;
  outside: number;
  /// Whole percent of the tasks done under specifications; the outside share is its complement, so the two always add up to 100. `null` for no task.
  bySpecPercent: number | null;
}

/// How the done tasks divide between planned work (under a specification) and the rest. Both counts are the server's; only the share is derived.
export function specSplit(stats: StatsResponse): SpecSplit {
  const bySpec = stats.counters.tasks_done_by_spec;
  const outside = stats.counters.tasks_done_outside_spec;
  const total = bySpec + outside;
  return { bySpec, outside, bySpecPercent: total === 0 ? null : Math.round((bySpec / total) * 100) };
}

/// How far the typical (median) duration reaches toward the slow end (p90), 0 to 1; `null` when either is missing.
export function medianShare(summary: StatsDuration): number | null {
  const { median_seconds: median, p90_seconds: p90 } = summary;
  if (median === null || p90 === null || p90 <= 0) return null;
  return Math.min(1, median / p90);
}

export interface ModelRow {
  key: string;
  provider: string | null;
  modelId: string | null;
  runs: number;
  /// Bar length as a share of the busiest model, 0 to 1.
  share: number;
}

export interface WorkSummary {
  rows: ModelRow[];
  /// Models left out of `rows`.
  others: number;
  models: number;
  /// Runs of external agents working under a human token, which no agent or model row holds.
  humanTokenRuns: number;
}

/// The models that did the most runs, busiest first, and the totals the page names next to them.
export function workSummary(stats: StatsResponse, limit = 5): WorkSummary {
  const models = [...stats.breakdown.models].sort((a, b) => b.runs - a.runs);
  const busiest = models[0]?.runs ?? 0;
  const rows = models.slice(0, limit).map((m) => ({
    key: `${m.provider}/${m.model_id}`,
    provider: m.provider,
    modelId: m.model_id,
    runs: m.runs,
    share: busiest > 0 ? m.runs / busiest : 0,
  }));
  return {
    rows,
    others: models.length - rows.length,
    models: models.length,
    humanTokenRuns: stats.breakdown.human_token_runs.reduce((sum, h) => sum + h.runs, 0),
  };
}

export type DurationUnit = "s" | "min" | "h" | "d";

/// A duration in the largest unit that keeps the number at one or above; `null` for no sample, which is not zero seconds.
export function durationParts(seconds: number | null): { value: number; unit: DurationUnit } | null {
  if (seconds === null) return null;
  const rounded = (n: number) => Math.round(n * 10) / 10;
  if (seconds < 60) return { value: rounded(seconds), unit: "s" };
  if (seconds < 3600) return { value: rounded(seconds / 60), unit: "min" };
  if (seconds < 86_400) return { value: rounded(seconds / 3600), unit: "h" };
  return { value: rounded(seconds / 86_400), unit: "d" };
}

/// Reported cost in dollars (the platform stores micros); `null` for no value, which is not free.
export function costLabel(micros: number | null): string | null {
  if (micros === null) return null;
  return `$${(micros / 1_000_000).toFixed(micros >= 1_000_000 ? 2 : 4)}`;
}

export interface Caveat {
  kind: "repositories_skipped" | "repositories_outside_tree" | "tasks_without_runs" | "tasks_with_incomplete_cost" | "runs_without_cost";
  count: number;
}

/// What the numbers do not cover, each with its count; the page names them next to the numbers (REQ-SDB-002, SDB-D9).
export function caveats(stats: StatsResponse): Caveat[] {
  const all: Caveat[] = [
    { kind: "repositories_skipped", count: stats.repositories_skipped },
    { kind: "repositories_outside_tree", count: stats.repositories_outside_tree ?? 0 },
    { kind: "tasks_without_runs", count: stats.cost.tasks_without_runs },
    { kind: "tasks_with_incomplete_cost", count: stats.cost.tasks_with_incomplete_cost },
    { kind: "runs_without_cost", count: stats.cost.runs_without_cost },
  ];
  return all.filter((c) => c.count > 0);
}

export const COMPARE_METRICS: StatsMetric[] = ["tasks_done", "merge_requests_merged", "specs_implemented", "cycle_time_median", "run_duration_median", "cost_per_task_median"];

/// The value of `metric` for a node; `null` when the node has no sample for it.
export function metricValue(node: StatsNode, metric: StatsMetric): number | null {
  switch (metric) {
    case "tasks_done":
      return node.counters.tasks_done;
    case "merge_requests_merged":
      return node.counters.merge_requests_merged;
    case "specs_implemented":
      return node.counters.specs_implemented;
    case "cycle_time_median":
      return node.cycle_time.median_seconds;
    case "run_duration_median":
      return node.run_duration.median_seconds;
    case "cost_per_task_median":
      return node.cost.cost_per_task_median_micros;
  }
}

export interface BarRow {
  node: StatsNode;
  value: number | null;
  /// Bar length as a share of the longest bar, 0 to 1; 0 for a node with no value.
  share: number;
  /// Named a leader of this metric by the server (REQ-SDB-007); never computed here.
  leader: boolean;
}

/// The siblings for one metric, best first (highest for a count, lowest for a time or a cost), the ones without a value last.
export function barRows(compare: StatsCompareResponse, metric: StatsMetric): BarRow[] {
  const entry = compare.leaders.find((l) => l.metric === metric);
  const lowerIsBetter = entry?.lower_is_better ?? (metric === "cycle_time_median" || metric === "run_duration_median" || metric === "cost_per_task_median");
  const led = new Set(entry?.leaders ?? []);
  const values = compare.nodes.map((node) => ({ node, value: metricValue(node, metric) }));
  const longest = Math.max(0, ...values.map((v) => v.value ?? 0));
  return values
    .map(({ node, value }) => ({ node, value, share: value !== null && longest > 0 ? value / longest : 0, leader: led.has(node.org_id) }))
    .sort((a, b) => {
      if (a.value === null || b.value === null) return a.value === b.value ? 0 : a.value === null ? 1 : -1;
      return lowerIsBetter ? a.value - b.value : b.value - a.value;
    });
}

/// Where an entity of a figure opens in the web UI; `null` when it has no page of its own (a specification spans repositories).
export function entityHref(e: { kind: "task" | "spec_change" | "merge_request" | "run"; id: string; repo_id: string | null }): string | null {
  if (!e.repo_id) return null;
  switch (e.kind) {
    case "task":
      return `/repos/${e.repo_id}/tasks`;
    case "merge_request":
      return `/repos/${e.repo_id}/merge-requests/${e.id}`;
    case "run":
      return `/repos/${e.repo_id}/agent-activity?run=${e.id}`;
    case "spec_change":
      return null;
  }
}
