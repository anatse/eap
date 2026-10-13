// Runs the real scenario.ts over the real requirement texts of this repository's specs and
// change deltas (REQ-SVW-006: only presentation changes, nothing is lost).
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import { parseScenarioSteps, splitRequirementText } from "./scenario.ts";

const openspec = new URL("../../../../openspec/", import.meta.url);

function specFiles(): string[] {
  const files: string[] = [];
  for (const dir of ["specs", "changes"]) {
    const root = new URL(`${dir}/`, openspec);
    if (!existsSync(root)) continue;
    for (const entry of readdirSync(root, { withFileTypes: true })) {
      if (!entry.isDirectory() || entry.name === "archive") continue;
      const nested = dir === "specs" ? [new URL(`${entry.name}/spec.md`, root)] : existsSync(new URL(`${entry.name}/specs/`, root))
        ? readdirSync(new URL(`${entry.name}/specs/`, root)).map((cap) => new URL(`${entry.name}/specs/${cap}/spec.md`, root))
        : [];
      for (const file of nested) if (existsSync(file)) files.push(file.pathname);
    }
  }
  return files;
}

test("real requirement blocks: scenarios found, every WHEN/THEN/AND line kept as a step", () => {
  let blocks = 0, scenarios = 0, keyworded = 0;
  for (const file of specFiles()) {
    const parts = readFileSync(file, "utf8").split(/^### Requirement:/m).slice(1);
    for (const part of parts) {
      const block = part.split("\n").slice(1).join("\n"); // without the requirement title
      const expectedScenarios = (block.match(/^#{3,5}\s+Scenario:/gm) ?? []).length;
      const expectedStepLines = (block.match(/^\s*[-*]\s+\*\*[A-Z]{2,8}\*\*/gm) ?? []).length;
      const { body, scenarios: found } = splitRequirementText(block);
      assert.equal(found.length, expectedScenarios, `${file}: scenario count`);
      assert.ok(!/^#{3,5}\s+Scenario:/m.test(body), `${file}: a scenario heading stayed in the body`);
      const steps = found.flatMap((s) => parseScenarioSteps(s.text));
      assert.equal(steps.filter((s) => s.keyword !== null).length, expectedStepLines, `${file}: step lines`);
      blocks += 1; scenarios += found.length; keyworded += expectedStepLines;
    }
  }
  assert.ok(blocks > 50 && scenarios > 100 && keyworded > 200, `too little real material: ${blocks}/${scenarios}/${keyworded}`);
});

test("a real scenario keeps its text word for word", () => {
  const text = "- **WHEN** строка задачи содержит модель, `REQ-…`, «зависит от 1.1, 1.2» и путь `evidence/…md`\n- **THEN** каждое из этих значений отдаётся своим полем\n- **AND** описание не содержит ни одного из них";
  const steps = parseScenarioSteps(text);
  assert.deepEqual(steps.map((s) => s.keyword), ["WHEN", "THEN", "AND"]);
  assert.equal(steps[0]!.text, "строка задачи содержит модель, `REQ-…`, «зависит от 1.1, 1.2» и путь `evidence/…md`");
});

test("an unrecognised line is kept: a continuation joins its step, a stray line is a keyword-less step", () => {
  const steps = parseScenarioSteps("Пояснение до шагов\n- **WHEN** первое\n  продолжение строки\n- **THEN** второе");
  assert.deepEqual(steps, [
    { keyword: null, text: "Пояснение до шагов" },
    { keyword: "WHEN", text: "первое\nпродолжение строки" },
    { keyword: "THEN", text: "второе" },
  ]);
});

test("a requirement text splits into prose and scenario blocks; a heading in a code fence is not a scenario", () => {
  const text = "Платформа MUST делать X.\n\n#### Scenario: Первый\n- **WHEN** a\n- **THEN** b\n\n#### Scenario: Второй\n- **WHEN** c\n```\n#### Scenario: not real\n```";
  const { body, scenarios } = splitRequirementText(text);
  assert.equal(body, "Платформа MUST делать X.");
  assert.deepEqual(scenarios.map((s) => s.name), ["Первый", "Второй"]);
  assert.match(scenarios[1]!.text, /not real/);
});
