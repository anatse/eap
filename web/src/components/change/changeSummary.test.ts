import assert from "node:assert/strict";
import test from "node:test";
import { countBy, describeCounts, shortId, splitTasks, statusTone } from "./changeSummary.ts";

test("a status gets the tone of what it says", () => {
  assert.equal(statusTone("done"), "ok");
  assert.equal(statusTone("MERGED"), "ok");
  assert.equal(statusTone("in_progress"), "active");
  assert.equal(statusTone("blocked"), "bad");
  assert.equal(statusTone("something-new"), "neutral");
});

test("statuses are counted most frequent first", () => {
  const counts = countBy([{ s: "done" }, { s: "blocked" }, { s: "done" }, { s: "in_progress" }], (x) => x.s);
  assert.deepEqual(counts, [["done", 2], ["blocked", 1], ["in_progress", 1]]);
  assert.equal(describeCounts(counts), "2 done · 1 blocked · 1 in progress");
  assert.deepEqual(countBy([], () => "x"), []);
});

test("open tasks come first, the blocked before the running, and the finished are kept apart", () => {
  const tasks = [
    { id: "a", status: "done" },
    { id: "b", status: "in_progress" },
    { id: "c", status: "todo" },
    { id: "d", status: "blocked" },
    { id: "e", status: "done" },
  ];
  const { open, done } = splitTasks(tasks);
  assert.deepEqual(open.map((t) => t.id), ["d", "b", "c"]);
  assert.deepEqual(done.map((t) => t.id), ["a", "e"]);
});

test("an identifier is cut to its first eight characters", () => {
  assert.equal(shortId("f4dbeb66-bae4-446f-9123-85d9e56a5356"), "f4dbeb66");
  assert.equal(shortId("abc"), "abc");
});
