import assert from "node:assert/strict";
import test from "node:test";
import { gapText, requirementLabel, summarizeRelease, type ChangeReleaseExplanation } from "./releaseSummary.ts";

const origin = (run: string | null) => ({ subject: "agent", token_kind: "agent", action: "propose_file_change", agent_run_id: run, agent_task_id: "task-1" });
const answer: ChangeReleaseExplanation = {
  repository_change_id: "change-1",
  status: "MERGED",
  merged: true,
  merge_requests: [{ id: "mr-1", status: "merged", merged_at: "2026-10-28T18:00:00Z", merge_commit_oid: "abc" }],
  commits: [
    { commit: "aaaaaaaa11111111", origin: origin("run-1"), evidence: [{ evidence_id: "e1", predicate_type: "check.completed", predicate: {}, produced_at: "2026-10-28T18:00:00Z" }, { evidence_id: "e2", predicate_type: "check.completed", predicate: {}, produced_at: "2026-10-28T18:00:01Z" }] },
    { commit: "bbbbbbbb22222222", origin: origin(null), evidence: [{ evidence_id: "e3", predicate_type: "check.completed", predicate: {}, produced_at: "2026-10-28T18:00:02Z" }] },
  ],
  executions: [{
    execution_id: "x1", process_slug: "ai-product-lifecycle", current_stage_id: "checks",
    transitions: [
      { transition_id: "problem_to_hypothesis", from: "problem", to: "hypothesis", requirements_met: true, requirements: [] },
      {
        transition_id: "checks_to_dev_verification", from: "checks", to: "dev_verification", requirements_met: false,
        requirements: [
          { requirement: { kind: "check_passed", context: "architecture/conformance" }, closed: true, closed_by: [{ evidence_id: "e1", commit: "aaaaaaaa11111111", predicate_type: "check.completed" }], gaps: [] },
          { requirement: { kind: "check_passed", context: "spec/traceability" }, closed: false, closed_by: [], gaps: [{ gap: "no_statement", commit: "bbbbbbbb22222222" }] },
        ],
      },
    ],
  }],
};

test("the summary counts commits and Evidence and names the commits written without a Run", () => {
  const summary = summarizeRelease(answer);
  assert.equal(summary.merged, true);
  assert.equal(summary.commitCount, 2);
  assert.equal(summary.evidenceCount, 3);
  assert.deepEqual(summary.commitsWithoutRun, ["bbbbbbbb22222222"]);
});

test("an open requirement is named with its transition and the reason it is open", () => {
  const summary = summarizeRelease(answer);
  assert.equal(summary.closedRequirements, 1);
  assert.deepEqual(summary.open, [{ transition: "checks_to_dev_verification", requirement: "check_passed · spec/traceability", reasons: ["no statement on bbbbbbbb"] }]);
});

test("a change without an execution has nothing open and nothing closed", () => {
  const summary = summarizeRelease({ ...answer, merged: false, executions: [] });
  assert.equal(summary.merged, false);
  assert.deepEqual(summary.open, []);
  assert.equal(summary.closedRequirements, 0);
});

test("labels and reasons read the way the platform words them", () => {
  assert.equal(requirementLabel({ kind: "dev_verified" }), "dev_verified");
  assert.equal(gapText({ gap: "no_commits" }), "no commit is linked to the change");
  assert.equal(gapText({ gap: "not_passed", commit: "cccccccc33333333" }), "not passed on cccccccc");
});
