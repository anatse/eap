import assert from "node:assert/strict";
import test from "node:test";
import { groupPages, indexDescriptions, neighbours, readingMinutes, searchManual, shortTitle, slugify, splitIndex, subsectionCount, uniqueSlugs, withoutTitle, type ManualPageLike } from "./manualModel.ts";

const page = (order: number, slug: string, content = ""): ManualPageLike => ({ slug, order, title: slug, content });
const pages = [page(15, "agent-setup"), page(0, "index"), page(6, "merge-requests"), page(1, "overview"), page(99, "brand-new"), page(14, "ai-programming")];

test("a section title is cut at the first colon, dash or bracket", () => {
  assert.equal(shortTitle("Сценарий AI Programming: текущее состояние и границы MVP"), "Сценарий AI Programming");
  assert.equal(shortTitle("ИИ-агенты и MCP (Agent Gateway)"), "ИИ-агенты и MCP");
  assert.equal(shortTitle("Agentic Engineering Platform (AEP) — руководство пользователя"), "Agentic Engineering Platform");
  assert.equal(shortTitle("Merge Requests"), "Merge Requests");
  assert.equal(shortTitle("Managed agent: FAQ"), "Managed agent: FAQ");
});

test("pages are grouped in reading order, the index stays out and an unlisted page is kept", () => {
  const groups = groupPages(pages);
  assert.deepEqual(groups.map((g) => [g.id, g.pages.map((p) => p.slug)]), [
    ["start", ["overview"]],
    ["code", ["merge-requests"]],
    ["agents", ["ai-programming", "agent-setup"]],
    ["other", ["brand-new"]],
  ]);
});

test("neighbours follow the index and then the groups", () => {
  assert.deepEqual([neighbours(pages, "index").prev, neighbours(pages, "index").next?.slug], [null, "overview"]);
  assert.deepEqual([neighbours(pages, "merge-requests").prev?.slug, neighbours(pages, "merge-requests").next?.slug], ["overview", "ai-programming"]);
  assert.equal(neighbours(pages, "brand-new").next, null);
  assert.deepEqual(neighbours(pages, "missing"), { prev: null, next: null });
});

test("reading time counts words outside code blocks and is never below one minute", () => {
  assert.equal(readingMinutes("коротко"), 1);
  const words = Array.from({ length: 540 }, () => "слово").join(" ");
  assert.equal(readingMinutes(words), 3);
  assert.equal(readingMinutes(`${words}\n\n\`\`\`sh\n${words}\n\`\`\`\n`), 3);
});

test("subsections are the level-two headings", () => {
  assert.equal(subsectionCount("# A\n\n## B\n\ntext\n\n### C\n\n## D\n"), 2);
  assert.equal(subsectionCount("```md\n## not a heading\n```\n## real\n"), 1);
});

test("the first heading is dropped from the body and the rest is kept", () => {
  assert.equal(withoutTitle("# 6. Merge Requests\n\nПервый абзац.\n\n## 6.1. Цикл\n"), "Первый абзац.\n\n## 6.1. Цикл\n");
  assert.equal(withoutTitle("Без заголовка\n"), "Без заголовка\n");
});

test("heading fragments keep any alphabet and stay unique", () => {
  assert.equal(slugify("6.1. Жизненный цикл"), "6-1-жизненный-цикл");
  assert.deepEqual(uniqueSlugs(["Пример", "Пример", "Другое", "Пример"]), ["пример", "пример-2", "другое", "пример-3"]);
  assert.equal(slugify("!!!"), "section");
});

test("the index list gives a description per section file, wrapped lines joined", () => {
  const md = "## Разделы\n\n1. [Обзор](01-overview.md) — что это, `из чего`\n   **состоит**.\n2. [Вход](02-getting-started.md) — вход через SSO.\n\nКонец.";
  assert.deepEqual(indexDescriptions(md), { overview: "что это, из чего состоит.", "getting-started": "вход через SSO." });
});

test("the index is split around its list of sections", () => {
  const md = "# T\n\nВступление.\n\n## Разделы\n\n1. [A](01-a.md) — a\n\n## Чего нет\n\nТекст.\n";
  const { before, after } = splitIndex(md);
  assert.equal(before, "# T\n\nВступление.");
  assert.equal(after, "## Чего нет\n\nТекст.\n");
  assert.deepEqual(splitIndex("# T\n\nтекст"), { before: "# T\n\nтекст", after: "" });
});

test("search finds the sections that hold every word, title hits first, with a snippet and the heading above it", () => {
  const found = [
    page(6, "merge-requests", "# 6. Merge Requests\n\nВступление.\n\n## 6.2. Открытие\n\nСлияние требует права write на цели."),
    page(7, "protection", "# 7. Защита веток\n\n## 7.1. Правила\n\nСлияние идёт через gate; право write не хватает."),
    page(8, "cicd", "# 8. CI/CD\n\nСлияние не упоминается вместе со вторым словом."),
  ];
  assert.deepEqual(searchManual(found, "слияние write").map((h) => h.slug), ["merge-requests", "protection"]);
  assert.deepEqual(searchManual(found, "  "), []);
  const [hit] = searchManual(found, "Открытие");
  assert.equal(hit?.slug, "merge-requests");
  const one = searchManual(found, "write")[0]!;
  assert.equal(one.heading, one.slug === "merge-requests" ? "6.2. Открытие" : "7.1. Правила");
  assert.equal(one.snippet!.text.slice(one.snippet!.matchStart, one.snippet!.matchEnd), "write");
  assert.equal(searchManual(found, "слияние", 1).length, 1);
  const marked = [page(1, "m", "# M\n\nСм. [раздел **7**](7.md) и `route` write здесь.")];
  const snip = searchManual(marked, "write")[0]!.snippet!;
  assert.ok(snip.text.endsWith("См. раздел 7 и route write здесь."));
  assert.ok(!/[*`\]\[]/.test(snip.text));
});
