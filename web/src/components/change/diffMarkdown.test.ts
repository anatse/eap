import assert from "node:assert/strict";
import test from "node:test";
import { isMarkdownPath } from "./diffMarkdown.ts";

test("recognizes Markdown extensions without matching their path segments", () => {
  assert.equal(isMarkdownPath("openspec/changes/example/design.md"), true);
  assert.equal(isMarkdownPath("README.MARKDOWN"), true);
  assert.equal(isMarkdownPath("docs/markdown-guide.txt"), false);
  assert.equal(isMarkdownPath("docs/readme.md.bak"), false);
});
