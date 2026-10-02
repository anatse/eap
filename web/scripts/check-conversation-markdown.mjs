// Renders the real ConversationEventRow (not a copy) through Vite's SSR loader and checks that an agent's text
// comes out as Markdown elements, a person's own text stays plain, and raw HTML never becomes an element.
// Run: node scripts/check-conversation-markdown.mjs
import { createServer } from "vite";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";

// The page reads window.location while loading its config; a bare stub is enough for rendering one row.
globalThis.window ??= { location: { protocol: "https:", origin: "https://localhost", host: "localhost", hostname: "localhost" }, matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) };

const server = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "error" });
let failures = 0;
const check = (name, ok, html) => {
  if (!ok) failures += 1;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n     ${html}`}`);
};
try {
  const { ConversationEventRow } = await server.ssrLoadModule("/src/pages/RepoConversationPage.tsx");
  const text = "Result: **bold**\n\n- first\n- second\n\n```rust\nfn main() {}\n```\n\n<script>alert(1)</script>";
  const render = (payload, isMine) =>
    renderToStaticMarkup(
      React.createElement(
        MemoryRouter,
        null,
        React.createElement(ConversationEventRow, {
          event: { id: "1", kind: "message", payload, created_at: "2026-10-02T00:00:00Z" },
          isMine,
          actorName: "agent",
          locale: "en",
        }),
      ),
    );

  const explorer = render({ role: "agent", agent_run_id: "run-1", text, grounded: true }, false);
  check("explorer answer: bold is <strong>", explorer.includes("<strong>bold</strong>"), explorer);
  check("explorer answer: list is <li>", explorer.includes("<li>first</li>") && explorer.includes("<li>second</li>"), explorer);
  check("explorer answer: fenced code is a code element", /<code[^>]*>[^]*fn main/.test(explorer), explorer);
  check("explorer answer: <script> is not an element", !explorer.includes("<script>"), explorer);
  check("explorer answer: no literal ** left", !explorer.includes("**bold**"), explorer);

  const other = render({ text }, false);
  check("another actor's message: bold is <strong>", other.includes("<strong>bold</strong>"), other);

  const mine = render({ text }, true);
  check("own message stays plain text", mine.includes("**bold**") && !mine.includes("<strong>"), mine);
} finally {
  await server.close();
}
process.exit(failures ? 1 : 0);
