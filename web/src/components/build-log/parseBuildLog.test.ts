import assert from "node:assert/strict";
import test from "node:test";
import { parseBuildLog } from "./parseBuildLog.ts";

// Real compiler output from validation f1c9bcb9-f0bf-4a06-94d7-6905da80b624
// at 44332355adc588aa28315ac44ba358bf66e5d; levels follow design.md B8.
test("parses real runner error and warning markers as separate highlighted records", () => {
  const records = parseBuildLog([
    "error: unknown start of token: \\u{2026}",
    "warning: build failed, waiting for other jobs to finish...",
  ].join("\n"));

  assert.deepEqual(records, [
    { text: "error: unknown start of token: \\u{2026}", level: "error" },
    { text: "warning: build failed, waiting for other jobs to finish...", level: "warning" },
  ]);
});

test("uses explicit runner markers before content heuristics and never promotes interior words", () => {
  const records = parseBuildLog([
    "INFO: a warning about an error is informational",
    "ordinary output mentions error in the middle",
    "fatal: compiler stopped",
  ].join("\n"));

  assert.deepEqual(records.map(({ level }) => level), ["normal", "normal", "error"]);
});

test("uses the declared channel then the beginning-of-record fallback", () => {
  const records = parseBuildLog("anything failed\nwarning: retrying\nplain output", "stdout");
  assert.deepEqual(records.map(({ level }) => level), ["normal", "warning", "normal"]);
  assert.deepEqual(parseBuildLog("failure appears only here").map(({ level }) => level), ["error"]);
  assert.deepEqual(parseBuildLog("unmarked text", "stderr").map(({ level }) => level), ["error"]);
  assert.deepEqual(parseBuildLog('{"severity":"ERROR","message":"retry"}\n{"level":"warn","message":"again"}').map(({ level }) => level), ["error", "warning"]);
});
