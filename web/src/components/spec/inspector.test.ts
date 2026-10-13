import assert from "node:assert/strict";
import test from "node:test";
import { type InspectTarget, formatInspect, parseInspect, requirementCard, sameTarget, searchWithInspect, taskCard } from "./inspector.ts";

test("the open target round-trips through the URL; junk means closed", () => {
  const targets: InspectTarget[] = [{ kind: "task", slug: "ai-product-lifecycle-workbench", number: "2.1" }, { kind: "requirement", id: "REQ-SVW-003" }];
  for (const target of targets) assert.deepEqual(parseInspect(formatInspect(target)), target);
  for (const raw of [null, "", "task", "task/x", "task/x/", "task//2.1", "req/", "req", "nope/x/y", "task/a/b/c"]) assert.equal(parseInspect(raw), null, String(raw));
});

test("opening and closing keep the other parameters", () => {
  const opened = new URLSearchParams(searchWithInspect(new URLSearchParams("item=changes/x/tasks&q=a&hide_done=1"), { kind: "requirement", id: "REQ-A-1" }));
  assert.deepEqual([opened.get("item"), opened.get("q"), opened.get("hide_done"), opened.get("inspect")], ["changes/x/tasks", "a", "1", "req/REQ-A-1"]);
  assert.equal(searchWithInspect(new URLSearchParams("inspect=req/REQ-A-1"), null), "");
  assert.equal(searchWithInspect(new URLSearchParams("item=a&inspect=req/B"), null), "?item=a");
});

test("sameTarget compares by what is addressed", () => {
  assert.equal(sameTarget({ kind: "task", slug: "s", number: "1.1" }, { kind: "task", slug: "s", number: "1.1" }), true);
  assert.equal(sameTarget({ kind: "task", slug: "s", number: "1.1" }, { kind: "task", slug: "s", number: "1.2" }), false);
  assert.equal(sameTarget(null, null), false);
});

test("cards are built from what the page holds, never from a request", () => {
  assert.deepEqual(taskCard({ number: "2.1", status: "in_progress", accepted: true, verdict: "none" }), { title: "2.1", taskStatus: "in_progress", accepted: true, verdict: "none" });
  assert.equal(taskCard({ number: "2.2", status: "not_started", accepted: false, verdict: "none" }).accepted, false);
  // What the page does not know stays unknown (a card must not claim "not accepted" from silence).
  assert.deepEqual(taskCard({ number: "2.3", status: "done" }), { title: "2.3", taskStatus: "done" });
  assert.deepEqual(requirementCard({ id: "REQ-A-1", capability: "cap" }), { title: "REQ-A-1", standing: "accepted", where: { kind: "capability", key: "cap" } });
  assert.equal(requirementCard({ id: "PROV-A-X", capability: "cap", isStable: false }).standing, "provisional");
  assert.deepEqual(requirementCard({ id: "REQ-A-2", change: "chg" }), { title: "REQ-A-2", standing: "in_change", where: { kind: "change", key: "chg" } });
  // A bare id knows nothing: it says so instead of guessing a standing.
  assert.deepEqual(requirementCard({ id: "REQ-A-3" }), { title: "REQ-A-3", standing: "unknown", where: null });
});
