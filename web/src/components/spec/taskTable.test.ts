import assert from "node:assert/strict";
import test from "node:test";
import { type RowInput, type TaskView, dependencyIsRow, matchesShow, parseTaskView, searchWithTaskView, taskDomId, visibleRows } from "./taskTable.ts";

const rows: RowInput[] = [
  { number: "1.1", status: "done", verdict: "green" },
  { number: "1.2", status: "done", verdict: "red" },
  { number: "2.1", status: "in_progress", verdict: "none" },
  { number: "2.2", status: "not_started", verdict: "none" },
  { number: "3.1", status: "not_started", verdict: "red" },
  { number: "3.2", status: "cancelled", verdict: "none" },
];
const view = (patch: Partial<TaskView> = {}): TaskView => ({ hideDone: false, show: "all", focus: null, ...patch });
const numbers = (r: { rows: { number: string | null }[] }) => r.rows.map((x) => x.number);

test("view state round-trips through the URL, defaults stay out of it, junk falls back", () => {
  assert.deepEqual(parseTaskView(new URLSearchParams("")), view());
  assert.deepEqual(parseTaskView(new URLSearchParams("hide_done=1&show=red&focus=1.2")), view({ hideDone: true, show: "red", focus: "1.2" }));
  assert.deepEqual(parseTaskView(new URLSearchParams("show=nope&hide_done=yes")), view());
  assert.equal(searchWithTaskView(new URLSearchParams("item=changes/x/tasks&q=a"), view()), "?item=changes%2Fx%2Ftasks&q=a");
  const next = new URLSearchParams(searchWithTaskView(new URLSearchParams("item=changes/x/tasks"), view({ hideDone: true, show: "green", focus: "2.1" })));
  assert.deepEqual([next.get("item"), next.get("hide_done"), next.get("show"), next.get("focus")], ["changes/x/tasks", "1", "green", "2.1"]);
});

test("filters: active, done, and red/green only from the check verdict", () => {
  assert.deepEqual(numbers(visibleRows(rows, view({ show: "active" }))), ["2.1", "2.2", "3.1"]);
  assert.deepEqual(numbers(visibleRows(rows, view({ show: "done" }))), ["1.1", "1.2"]);
  assert.deepEqual(numbers(visibleRows(rows, view({ show: "red" }))), ["1.2", "3.1"]);
  assert.deepEqual(numbers(visibleRows(rows, view({ show: "green" }))), ["1.1"]);
  // A task with no checks is in neither red nor green.
  assert.equal(matchesShow("red", { status: "not_started", verdict: "none" }), false);
  assert.equal(matchesShow("green", { status: "done", verdict: "none" }), false);
});

test("hide done: rows leave, the counter says how many", () => {
  const r = visibleRows(rows, view({ hideDone: true }));
  assert.deepEqual(numbers(r), ["2.1", "2.2", "3.1", "3.2"]);
  assert.equal(r.hidden, 2);
  // Both controls together: hidden counts the union.
  const both = visibleRows(rows, view({ hideDone: true, show: "red" }));
  assert.deepEqual(numbers(both), ["3.1"]);
  assert.equal(both.hidden, 5);
});

test("a jump to a hidden parent keeps that row, found by number, and the counter drops by it", () => {
  const hiding = view({ hideDone: true, focus: "1.2" });
  const r = visibleRows(rows, hiding);
  assert.deepEqual(numbers(r), ["1.2", "2.1", "2.2", "3.1", "3.2"], "1.2 is kept in its place in file order");
  assert.deepEqual(r.rows.map((x) => x.outsideFilter), [true, false, false, false, false]);
  assert.equal(r.hidden, 1, "only 1.1 stays hidden");
  // The row is chosen by its number, not by position: with earlier rows hidden, position 1 is a different task.
  const focusedByNumber = r.rows.find((x) => x.number === "1.2");
  assert.equal(focusedByNumber?.status, "done");
  assert.notEqual(r.rows[1]?.number, "1.2");
  // Focus on a row the filter lets through is not marked as outside it.
  assert.equal(visibleRows(rows, view({ focus: "2.1" })).rows.find((x) => x.number === "2.1")?.outsideFilter, false);
  // Focus on a number that is not a task changes nothing.
  assert.equal(visibleRows(rows, view({ hideDone: true, focus: "9.9" })).hidden, 2);
});

test("a dependency is a link only for a task of this table", () => {
  assert.equal(dependencyIsRow("1.2", rows), true);
  assert.equal(dependencyIsRow("2.1–4.4", rows), false);
  assert.equal(dependencyIsRow("9.9", rows), false);
});

test("the DOM id of a row comes from the task number", () => {
  assert.equal(taskDomId("2.1"), "task-2.1");
  assert.notEqual(taskDomId("2.1"), taskDomId("2.2"));
  assert.equal(taskDomId("a b/c"), "task-a_b_c");
});
