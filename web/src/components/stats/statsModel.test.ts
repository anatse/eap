import assert from "node:assert/strict";
import test from "node:test";
import type { StatsCompareResponse, StatsNode, StatsResponse } from "@/api";
import { barRows, caveats, costLabel, durationParts, entityHref, hasNoActivity, headlineTiles, medianShare, periodFor, specSplit, workSummary } from "./statsModel.ts";

const duration = (median: number | null) => ({ samples: median === null ? 0 : 3, median_seconds: median, p90_seconds: median });
const costOf = (over: Partial<StatsResponse["cost"]> = {}): StatsResponse["cost"] => ({
  tasks: 0, tasks_without_runs: 0, tasks_with_incomplete_cost: 0, runs: 0, runs_without_tokens: 0, runs_without_cost: 0,
  input_tokens: 0, output_tokens: 0, cost_micros: 0, cost_per_task_median_micros: null, cost_per_task_p90_micros: null, ...over,
});
const stats = (over: Partial<StatsResponse> = {}): StatsResponse => ({
  definitions_version: 1,
  scope: { kind: "organization", id: "o" },
  from: "2026-10-01T00:00:00Z",
  to: "2026-10-08T00:00:00Z",
  repositories_counted: 2,
  repositories_skipped: 0,
  repositories_outside_tree: 0,
  counters: { tasks_done: 5, tasks_done_by_spec: 3, tasks_done_outside_spec: 2, specs_implemented: 1, merge_requests_merged: 4 },
  agents: 2,
  cycle_time: duration(600),
  run_duration: duration(300),
  cost: costOf(),
  throughput: null,
  breakdown: { agents: [], models: [{ provider: "p", model_id: "m", runs: 7 } as StatsResponse["breakdown"]["models"][number]], human_token_runs: [] },
  ...over,
});

test("the headline tiles carry the counters in reading order and each opens into its own figure", () => {
  const tiles = headlineTiles(stats());
  assert.deepEqual(
    tiles.map((t) => [t.id, t.value, t.figure]),
    [
      ["tasks_done", 5, "tasks_done"],
      ["tasks_done_by_spec", 3, "tasks_done_by_spec"],
      ["tasks_done_outside_spec", 2, "tasks_done_outside_spec"],
      ["specs_implemented", 1, "specs_implemented"],
      ["merge_requests_merged", 4, "merge_requests_merged"],
      ["agents", 2, null],
    ],
  );
});

test("a period with no tasks, specs, merge requests or runs is no activity; one run is activity", () => {
  const empty = stats({
    counters: { tasks_done: 0, tasks_done_by_spec: 0, tasks_done_outside_spec: 0, specs_implemented: 0, merge_requests_merged: 0 },
    breakdown: { agents: [], models: [], human_token_runs: [] },
  });
  assert.equal(hasNoActivity(empty), true);
  assert.equal(hasNoActivity(stats()), false);
  assert.equal(hasNoActivity({ ...empty, breakdown: { ...empty.breakdown, models: [{ provider: null, model_id: null, runs: 1 } as StatsResponse["breakdown"]["models"][number]] } }), false);
});

test("a duration is shown in the largest unit at or above one, and no sample is not zero", () => {
  assert.deepEqual(durationParts(null), null);
  assert.deepEqual(durationParts(0), { value: 0, unit: "s" });
  assert.deepEqual(durationParts(59), { value: 59, unit: "s" });
  assert.deepEqual(durationParts(60), { value: 1, unit: "min" });
  assert.deepEqual(durationParts(5400), { value: 1.5, unit: "h" });
  assert.deepEqual(durationParts(86_400 * 2), { value: 2, unit: "d" });
});

test("a cost is dollars from micros, and no value is not free", () => {
  assert.equal(costLabel(null), null);
  assert.equal(costLabel(0), "$0.0000");
  assert.equal(costLabel(12_345), "$0.0123");
  assert.equal(costLabel(2_500_000), "$2.50");
});

test("the period ends at now and runs back the named number of days", () => {
  const now = new Date("2026-10-30T12:00:00.000Z");
  assert.deepEqual(periodFor("7d", now), { from: "2026-10-23T12:00:00.000Z", to: "2026-10-30T12:00:00.000Z" });
  assert.equal(periodFor("30d", now).from, "2026-09-30T12:00:00.000Z");
});

test("the caveats name only what the numbers do not cover, with counts", () => {
  assert.deepEqual(caveats(stats()), []);
  const c = caveats(stats({ repositories_skipped: 2, repositories_outside_tree: null, cost: costOf({ tasks_without_runs: 1, runs_without_cost: 3 }) }));
  assert.deepEqual(c.map((x) => [x.kind, x.count]), [["repositories_skipped", 2], ["tasks_without_runs", 1], ["runs_without_cost", 3]]);
});

const node = (id: string, tasks: number, cycle: number | null, may = true): StatsNode => ({
  org_id: id, name: id, repositories_counted: 1, repositories_skipped: 0,
  counters: { tasks_done: tasks, tasks_done_by_spec: 0, tasks_done_outside_spec: tasks, specs_implemented: 0, merge_requests_merged: 0 },
  cycle_time: duration(cycle), run_duration: duration(null), cost: costOf(),
  leadership: { may_lead: may, reason: may ? null : "fewer done tasks in the period than the sample threshold" },
});
const compare = (nodes: StatsNode[], leaders: StatsCompareResponse["leaders"]): StatsCompareResponse => ({
  definitions_version: 1, parent: "p", from: "", to: "", sample_threshold: 5, nodes, nodes_skipped: 0, leaders,
});

test("bars run best first: the most for a count, the least for a time, the ones without a value last", () => {
  const c = compare([node("a", 6, 120), node("b", 9, null), node("small", 2, 30, false)], [
    { metric: "tasks_done", lower_is_better: false, value: 9, leaders: ["b"] },
    { metric: "cycle_time_median", lower_is_better: true, value: 120, leaders: ["a"] },
  ]);
  const tasks = barRows(c, "tasks_done");
  assert.deepEqual(tasks.map((r) => r.node.org_id), ["b", "a", "small"]);
  assert.deepEqual(tasks.map((r) => r.leader), [true, false, false]);
  assert.equal(tasks[0].share, 1);
  assert.equal(tasks[1].share, 6 / 9);
  assert.equal(tasks[2].share, 2 / 9);
  const cycle = barRows(c, "cycle_time_median");
  assert.deepEqual(cycle.map((r) => r.node.org_id), ["small", "a", "b"]);
  // The server names the leader; a node below the threshold is shorter-timed but is not marked.
  assert.deepEqual(cycle.map((r) => r.leader), [false, true, false]);
  assert.equal(cycle[2].value, null);
  assert.equal(cycle[2].share, 0);
});

test("an entity opens on the page of its repository, and a specification that spans repositories has none", () => {
  assert.equal(entityHref({ kind: "merge_request", id: "m1", repo_id: "r1" }), "/repos/r1/merge-requests/m1");
  assert.equal(entityHref({ kind: "run", id: "u1", repo_id: "r1" }), "/repos/r1/agent-activity?run=u1");
  assert.equal(entityHref({ kind: "task", id: "t1", repo_id: "r1" }), "/repos/r1/tasks");
  assert.equal(entityHref({ kind: "spec_change", id: "s1", repo_id: null }), null);
  assert.equal(entityHref({ kind: "spec_change", id: "s1", repo_id: "r1" }), null);
});

test("the split of done tasks is a whole percent that adds up to 100", () => {
  assert.deepEqual(specSplit(stats()), { bySpec: 3, outside: 2, bySpecPercent: 60 });
  const none = stats({ counters: { tasks_done: 0, tasks_done_by_spec: 0, tasks_done_outside_spec: 0, specs_implemented: 0, merge_requests_merged: 0 } });
  assert.equal(specSplit(none).bySpecPercent, null);
});

test("the median is placed against the p90 and a missing one has no place", () => {
  assert.equal(medianShare({ samples: 4, median_seconds: 30, p90_seconds: 120 }), 0.25);
  assert.equal(medianShare({ samples: 0, median_seconds: null, p90_seconds: null }), null);
  assert.equal(medianShare({ samples: 1, median_seconds: 0, p90_seconds: 0 }), null);
});

test("the work summary lists the busiest models first and counts what it leaves out", () => {
  const row = (model_id: string, runs: number) => ({ provider: "p", model_id, runs }) as StatsResponse["breakdown"]["models"][number];
  const s = stats({
    breakdown: { agents: [], models: [row("a", 2), row("b", 8), row("c", 4)], human_token_runs: [{ harness: "claude", runs: 3 }, { harness: "codex", runs: 2 }] },
  });
  const w = workSummary(s, 2);
  assert.deepEqual(w.rows.map((r) => [r.modelId, r.runs, r.share]), [["b", 8, 1], ["c", 4, 0.5]]);
  assert.deepEqual([w.others, w.models, w.humanTokenRuns], [1, 3, 5]);
});
