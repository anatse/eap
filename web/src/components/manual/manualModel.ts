/// What the manual page shows around the markdown, decided here and not in the component, so a test can pin it without a browser.
/// Pure functions over the bundled pages; the markdown files themselves are the single source in `docs/ru/manual/` and stay as they are.

export interface ManualPageLike {
  slug: string;
  order: number;
  title: string;
  content: string;
}

export const INDEX_SLUG = "index";

export type GroupId = "start" | "code" | "architecture" | "agents" | "operations" | "other";

/// The reading order of the groups and the sections each holds. A section not listed lands in `other`, so a new manual file shows up in the
/// navigation before anyone files it.
export const MANUAL_GROUPS: Array<{ id: Exclude<GroupId, "other">; slugs: string[] }> = [
  { id: "start", slugs: ["overview", "getting-started", "orgs-and-access"] },
  { id: "code", slugs: ["repositories", "code-browsing", "merge-requests", "branch-protection-and-merge-gate", "cicd-and-webhooks"] },
  { id: "architecture", slugs: ["architecture-model", "code-intelligence"] },
  { id: "agents", slugs: ["mcp-and-agents", "ai-programming", "agent-setup", "managed-agent-faq"] },
  { id: "operations", slugs: ["admin-and-observability", "devops-and-deployment"] },
];

/// A section title cut at the first dash, bracket or colon: the navigation needs the name, not the whole sentence. A short tail after a
/// colon (`Managed agent: FAQ`) is part of the name and stays.
export function shortTitle(title: string): string {
  const [head = ""] = title.split(/\s+[—–]\s+|\s\(/);
  const colon = head.match(/^(.+?):\s+(.+)$/);
  const cut = colon && colon[2]!.length > 12 ? colon[1]! : head;
  return cut.trim() || title;
}

/// The pages of the manual by group, each group in the order of the file numbers. The index page is not in a group: it is the table of contents itself.
export function groupPages<T extends ManualPageLike>(pages: T[]): Array<{ id: GroupId; pages: T[] }> {
  const rest = pages.filter((p) => p.slug !== INDEX_SLUG);
  const byOrder = (a: T, b: T) => a.order - b.order;
  const listed = new Set(MANUAL_GROUPS.flatMap((g) => g.slugs));
  const groups: Array<{ id: GroupId; pages: T[] }> = MANUAL_GROUPS.map((g) => ({
    id: g.id,
    pages: rest.filter((p) => g.slugs.includes(p.slug)).sort(byOrder),
  }));
  groups.push({ id: "other", pages: rest.filter((p) => !listed.has(p.slug)).sort(byOrder) });
  return groups.filter((g) => g.pages.length > 0);
}

/// The page before and after `slug` in the order a reader goes through the manual: the index, then the groups top to bottom.
export function neighbours<T extends ManualPageLike>(pages: T[], slug: string): { prev: T | null; next: T | null } {
  const index = pages.find((p) => p.slug === INDEX_SLUG);
  const flat = [...(index ? [index] : []), ...groupPages(pages).flatMap((g) => g.pages)];
  const at = flat.findIndex((p) => p.slug === slug);
  if (at < 0) return { prev: null, next: null };
  return { prev: flat[at - 1] ?? null, next: flat[at + 1] ?? null };
}

/// The markdown without fenced code blocks: the words a reader reads, not the ones they copy.
function proseOf(md: string): string {
  return md.replace(/^(```|~~~)[\s\S]*?^\1/gm, "");
}

const WORDS_PER_MINUTE = 180;

/// Whole minutes to read a section, never below one. Code blocks do not count.
export function readingMinutes(md: string): number {
  const words = proseOf(md).split(/\s+/).filter((w) => /[\p{L}\p{N}]/u.test(w)).length;
  return Math.max(1, Math.round(words / WORDS_PER_MINUTE));
}

/// How many `##` subsections a section has.
export function subsectionCount(md: string): number {
  return (proseOf(md).match(/^##\s+\S/gm) ?? []).length;
}

/// The section markdown without its first `# ` heading, which the page draws itself as the title.
export function withoutTitle(md: string): string {
  return md.replace(/^#\s+.*\r?\n+/, "");
}

/// A heading's text as a URL fragment: lower case, words joined by dashes, letters of any alphabet kept.
export function slugify(text: string): string {
  return text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-+|-+$/g, "") || "section";
}

/// One fragment per heading in a page; a repeated heading gets `-2`, `-3`, so every link lands on its own heading.
export function uniqueSlugs(texts: string[]): string[] {
  const seen = new Map<string, number>();
  return texts.map((text) => {
    const base = slugify(text);
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    return n === 1 ? base : `${base}-${n}`;
  });
}

/// What the table of contents says about each section: the text after the dash in its list entry (`1. [Title](01-file.md) — text`).
export function indexDescriptions(md: string): Record<string, string> {
  const found: Record<string, string> = {};
  const entry = /^\s*\d+\.\s+\[[^\]]+\]\((?:\.\/)?\d+-([a-z0-9-]+)\.md[^)]*\)\s*[—–-]\s+([\s\S]*?)(?=\n\s*\d+\.\s|\n\s*\n|(?![\s\S]))/gim;
  for (const m of md.matchAll(entry)) {
    const text = m[2]!.replace(/[`*]/g, "").replace(/\s+/g, " ").trim();
    if (!(m[1]! in found)) found[m[1]!] = text;
  }
  return found;
}

/// The index split around its `## Разделы` list, which the page draws as cards: what comes before it and what comes after.
export function splitIndex(md: string): { before: string; after: string } {
  const start = md.search(/^##\s+Разделы\s*$/m);
  if (start < 0) return { before: md, after: "" };
  const afterHeading = md.indexOf("\n", start) + 1;
  const next = md.slice(afterHeading).search(/^##\s/m);
  return { before: md.slice(0, start).trimEnd(), after: next < 0 ? "" : md.slice(afterHeading + next) };
}

export interface ManualHit {
  slug: string;
  title: string;
  /// The nearest heading above the match, for a hit inside a section; `null` for a hit in the title.
  heading: string | null;
  /// A line of text around the first match, with the match at `[matchStart, matchEnd)`.
  snippet: { text: string; matchStart: number; matchEnd: number } | null;
  score: number;
}

const SNIPPET_BEFORE = 40;
const SNIPPET_AFTER = 90;

/// Every section that holds all the words of `query` (any order, any case), best first: a title hit weighs most, then headings, then how
/// often the words occur in the text. Fenced code is searched too, since a reader looks for a route or a config key as often as for a word.
export function searchManual<T extends ManualPageLike>(pages: T[], query: string, limit = 12): ManualHit[] {
  const words = query.toLowerCase().split(/\s+/).filter((w) => w.length > 0);
  if (words.length === 0) return [];
  const hits: ManualHit[] = [];
  for (const page of pages) {
    const title = page.title.toLowerCase();
    const text = page.content.toLowerCase();
    if (!words.every((w) => title.includes(w) || text.includes(w))) continue;
    let score = 0;
    for (const w of words) {
      if (title.includes(w)) score += 20;
      const inHeadings = (page.content.match(/^#{2,3}\s+.*$/gm) ?? []).filter((h) => h.toLowerCase().includes(w)).length;
      score += inHeadings * 6 + Math.min(10, text.split(w).length - 1);
    }
    const at = text.indexOf(words[0]!);
    let snippet: ManualHit["snippet"] = null;
    let heading: string | null = null;
    if (at >= 0) {
      const from = Math.max(0, at - SNIPPET_BEFORE);
      const plain = (md: string) => md.replace(/\[([^\]]*)\]\([^)]*\)/g, "$1").replace(/\*\*|__|`/g, "").replace(/\s+/g, " ");
      const before = from > 0 ? plain(page.content.slice(from, at)).trimStart() : plain(page.content.slice(from, at));
      const body = plain(page.content.slice(at, at + SNIPPET_AFTER));
      snippet = { text: `${from > 0 ? "…" : ""}${before}${body}`, matchStart: (from > 0 ? 1 : 0) + before.length, matchEnd: (from > 0 ? 1 : 0) + before.length + words[0]!.length };
      const above = [...page.content.slice(0, at).matchAll(/^#{2,3}\s+(.*)$/gm)].pop();
      heading = above ? above[1]!.replace(/[`*]/g, "").trim() : null;
    }
    hits.push({ slug: page.slug, title: page.title, heading, snippet, score });
  }
  return hits.sort((a, b) => b.score - a.score).slice(0, limit);
}
