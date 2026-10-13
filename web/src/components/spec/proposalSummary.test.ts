// Runs the real proposalSummary.ts, also over every real proposal.md of this repository.
import assert from "node:assert/strict";
import { readdirSync, readFileSync, existsSync } from "node:fs";
import test from "node:test";
import { proposalSummary } from "./proposalSummary.ts";

const changesDir = new URL("../../../../openspec/changes/", import.meta.url);

test("takes the first section after the title, not later sections", () => {
  const md = "# Title\n\n## Why\n\nFirst paragraph.\n\nSecond paragraph.\n\n## What changes\n\nNot this.\n";
  assert.equal(proposalSummary(md), "First paragraph.\n\nSecond paragraph.");
});

test("a trailing lead-in paragraph (ends with a colon) is dropped", () => {
  assert.equal(proposalSummary("# T\n\n## Why\n\nThe point.\n\nConfirmed by code:\n\n- a\n- b"), "The point.");
  assert.equal(proposalSummary("# T\n\n## Why\n\nOnly this:\n\n- a"), "Only this:");
  assert.equal(proposalSummary("# T\n\n## Why\n\nThe point. Confirmed by code:\n\n- a"), "The point.");
});

test("no sections: the text under the title", () => {
  assert.equal(proposalSummary("# T\n\nJust text.\n\nMore.\n\n## Later\nx"), "Just text.\n\nMore.");
});

test("a heading inside a code fence does not end the section", () => {
  const md = "# T\n\n## Why\n\nSee:\n\n```\n# not a heading\n```\n\nAfter.\n\n## Next\nno";
  assert.match(proposalSummary(md), /# not a heading/);
  assert.match(proposalSummary(md), /After\./);
});

test("long text stops at a paragraph or a sentence, never mid-word", () => {
  const sentence = "Это предложение довольно длинное и нужно, чтобы проверить обрезку. ";
  const md = `# T\n\n## Why\n\n${sentence.repeat(30)}\n\nВторой абзац.`;
  const out = proposalSummary(md, 300);
  assert.ok(out.length <= 301, `length ${out.length}`);
  assert.ok(out.endsWith("."), out.slice(-20));
  assert.equal(proposalSummary("# T\n"), "");
  assert.equal(proposalSummary(""), "");
});

test("every real proposal gives a non-empty summary without heading markup", () => {
  let checked = 0;
  for (const entry of readdirSync(changesDir, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name === "archive") continue;
    const file = new URL(`${entry.name}/proposal.md`, changesDir);
    if (!existsSync(file)) continue;
    const summary = proposalSummary(readFileSync(file, "utf8"));
    assert.notEqual(summary, "", `${entry.name}: empty summary`);
    assert.ok(!/^#{1,6}\s/m.test(summary), `${entry.name}: heading in summary`);
    assert.ok(summary.length <= 701, `${entry.name}: too long (${summary.length})`);
    checked += 1;
  }
  assert.ok(checked >= 10, `only ${checked} proposals found`);
});
