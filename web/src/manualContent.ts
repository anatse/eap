// The user manual, bundled from `src/manual/*.md` (kept in sync with the
// git single source `docs/ru/manual/` by `scripts/sync-manual.mjs`).
//
// Each file is `NN-slug.md`: `NN` orders the table of contents, `slug` is
// the URL segment (`/docs/repositories`), the title is the file's first
// `# ` heading.

const raw = import.meta.glob("./manual/*.md", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

export interface ManualPage {
  slug: string;
  order: number;
  title: string;
  content: string;
}

function titleOf(md: string, fallback: string): string {
  const m = md.match(/^#\s+(.+?)\s*$/m);
  return m ? m[1].replace(/^\d+\.\s*/, "") : fallback;
}

export const MANUAL_PAGES: ManualPage[] = Object.entries(raw)
  .map(([path, content]) => {
    const file = path.split("/").pop() ?? path;
    const match = file.match(/^(\d+)-(.+)\.md$/);
    const order = match ? Number(match[1]) : 999;
    const slug = match ? match[2] : file.replace(/\.md$/, "");
    return { slug, order, title: titleOf(content, slug), content };
  })
  .sort((a, b) => a.order - b.order);

export function manualPageBySlug(slug: string): ManualPage | undefined {
  return MANUAL_PAGES.find((p) => p.slug === slug);
}

/// A link inside a manual file points at a sibling `NN-other.md`
/// (`04-repositories.md#anchor`). Rewrite those to this app's `/docs`
/// routes; leave anything else (`../AGENT_DEMO_SCENARIOS.md`, external
/// URLs) as an ordinary link.
export function resolveManualHref(href: string): string | null {
  const m = href.match(/^(?:\.\/)?(\d+)-([a-z0-9-]+)\.md(#.*)?$/i);
  if (!m) return null;
  return `/docs/${m[2]}${m[3] ?? ""}`;
}
