// UI-1c: blob syntax highlighting via shiki (VS Code's own highlighting
// engine, real TextMate grammars -- not a regex-based highlighter).
// `codeToHtml` lazy-loads each language/theme grammar on first use, so
// this stays cheap even though shiki ships grammars for a huge number
// of languages.

import { codeToHtml } from "shiki";

/// The app is dark-first ("AEP 2.0" graphite theme, `main.tsx`'s own
/// `dark` class), so shiki must render the matching dark grammar colors --
/// the light theme's ink-on-paper palette is unreadable on the dark
/// diff/code surfaces. Read live instead of hardcoded, so the promised
/// future light-theme toggle stays one class flip away here too.
function activeShikiTheme(): "github-dark" | "github-light" {
  return document.documentElement.classList.contains("dark") ? "github-dark" : "github-light";
}

const EXTENSION_TO_LANG: Record<string, string> = {
  rs: "rust",
  ts: "typescript",
  tsx: "tsx",
  js: "javascript",
  jsx: "jsx",
  mjs: "javascript",
  py: "python",
  go: "go",
  java: "java",
  rb: "ruby",
  php: "php",
  c: "c",
  h: "c",
  cpp: "cpp",
  hpp: "cpp",
  cs: "csharp",
  json: "json",
  yaml: "yaml",
  yml: "yaml",
  toml: "toml",
  md: "markdown",
  sql: "sql",
  sh: "bash",
  bash: "bash",
  html: "html",
  css: "css",
  xml: "xml",
  dockerfile: "docker",
};

/// A best-effort guess from the file's own name -- no content sniffing,
/// matching every other "cheap, real, not over-engineered" heuristic
/// this project already uses (e.g. `crates/git`'s own NUL-byte binary
/// detection). Unknown extensions fall back to plain text, not an error.
export function languageForPath(path: string): string {
  const name = path.split("/").pop() ?? path;
  if (name.toLowerCase() === "dockerfile") return "docker";
  const ext = name.includes(".") ? name.split(".").pop()!.toLowerCase() : "";
  return EXTENSION_TO_LANG[ext] ?? "text";
}

export async function highlight(code: string, path: string): Promise<string> {
  return codeToHtml(code, {
    lang: languageForPath(path),
    theme: activeShikiTheme(),
  });
}

/// A fenced markdown code block already names its own language directly
/// (the ```rust/```ts info string), unlike a blob view's own
/// `languageForPath` guess-from-extension -- this just hands that
/// straight to shiki, falling back to plain `"text"` for a language
/// shiki doesn't recognize (an unknown/typo'd fence tag, e.g. ```mermaid
/// itself before `Markdown.tsx`'s own `PreWithMermaid` intercepts it,
/// or a real language shiki's bundled grammar set doesn't cover) rather
/// than surfacing a thrown error as a broken code block.
export async function highlightCode(code: string, lang: string): Promise<string> {
  const theme = activeShikiTheme();
  try {
    return await codeToHtml(code, { lang, theme });
  } catch {
    return codeToHtml(code, { lang: "text", theme });
  }
}

/// UI-4b: per-line highlighted HTML for a real code snippet -- shiki's
/// own HTML renderer wraps each source line in its own `<span
/// class="line">`, so highlighting the *whole* snippet at once (real
/// multi-line context, e.g. a block comment spanning several lines
/// highlights correctly) and then splitting by line afterward is both
/// more correct and far cheaper than highlighting each line in
/// isolation would be. `DiffView`'s own hunk renderer is the first
/// caller: it reconstructs a hunk's old-side and new-side snippets
/// (context+removed, context+added) and highlights each once, then
/// looks up each diff row's own highlighted line by index.
export async function highlightLines(code: string, path: string): Promise<string[]> {
  const html = await codeToHtml(code, {
    lang: languageForPath(path),
    theme: activeShikiTheme(),
  });
  const doc = new DOMParser().parseFromString(html, "text/html");
  const lineSpans = doc.querySelectorAll("code > .line");
  return Array.from(lineSpans).map((el) => el.innerHTML);
}
