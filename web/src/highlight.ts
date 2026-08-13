// UI-1c: blob syntax highlighting via shiki (VS Code's own highlighting
// engine, real TextMate grammars -- not a regex-based highlighter).
// `codeToHtml` lazy-loads each language/theme grammar on first use, so
// this stays cheap even though shiki ships grammars for a huge number
// of languages.

import { codeToHtml } from "shiki";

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
    theme: "github-dark",
  });
}
