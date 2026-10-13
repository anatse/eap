import type { ReactNode } from "react";

export function shortSha(sha: string): string {
  return sha.slice(0, 10);
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/// A plain client-side substring highlight for the search box -- unlike
/// `SearchPage`'s `HighlightedSnippet`, there are no backend-supplied byte
/// ranges here (this filters already-loaded projection data, not a ranked
/// search-index hit), so this just wraps every case-insensitive occurrence of
/// `query` in `<mark>`.
export function highlightMatches(text: string, query: string): ReactNode {
  if (!query) return text;
  const parts = text.split(new RegExp(`(${escapeRegExp(query)})`, "gi"));
  if (parts.length === 1) return text;
  return (
    <>
      {parts.map((part, i) =>
        part.toLowerCase() === query.toLowerCase() ? (
          <mark key={i} className="rounded-sm bg-yellow-200 px-0.5 text-foreground dark:bg-yellow-500/40">
            {part}
          </mark>
        ) : (
          <span key={i}>{part}</span>
        )
      )}
    </>
  );
}
