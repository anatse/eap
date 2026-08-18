import { useEffect, useState } from "react";
import { listTaskReferences, type TaskReference } from "@/api";

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/// Splits `text` on every occurrence of any `refs[].reference_text`,
/// longest match first (so e.g. a tracker whose own pattern nests one
/// match inside another doesn't have the shorter one win by accident),
/// and renders each match as a real link when the reference resolved a
/// `url` (UI-8a), or a plain highlighted span when it matched but has no
/// url (an org-less repo, a pattern with no `url_template` configured,
/// ...). Everything else renders as plain text, unchanged.
function linkify(text: string, refs: TaskReference[]) {
  if (refs.length === 0) return text;
  const byText = new Map(refs.map((r) => [r.reference_text, r]));
  const pattern = [...byText.keys()]
    .sort((a, b) => b.length - a.length)
    .map(escapeRegExp)
    .join("|");
  const parts = text.split(new RegExp(`(${pattern})`, "g"));
  return parts.map((part, i) => {
    const ref = byText.get(part);
    if (!ref) return part;
    if (!ref.url) {
      return (
        <span key={i} className="font-medium">
          {part}
        </span>
      );
    }
    return (
      <a
        key={i}
        href={ref.url}
        target="_blank"
        rel="noreferrer"
        onClick={(e) => e.stopPropagation()}
        className="font-medium text-primary underline underline-offset-2"
      >
        {part}
      </a>
    );
  });
}

/// UI-8b: renders `text` (a commit message's own first line, wherever
/// one is shown -- `CommitHistoryPage`'s rows, the MR Commits tab, the
/// MR Activity feed) with any real, backend-extracted task references
/// (UI-8a) turned into real links, instead of plain text a reader has to
/// copy out and paste into their tracker by hand. Fetches per-`sha`
/// (the only granularity `GET .../task-references` supports; MR
/// titles/descriptions are never extracted from at all -- the indexer
/// only ever runs on real commit messages -- so this is deliberately
/// commit-message-only, not applied to MR text).
/// No wrapping element of its own -- callers already have their own
/// container (`<p className="truncate ...">`, an `<li>`, ...) and an
/// extra inline `<span>` around variable-width link/text runs would
/// only complicate that container's own truncation/layout.
export function LinkedCommitMessage({ repoId, sha, text }: { repoId: string; sha: string; text: string }) {
  const [refs, setRefs] = useState<TaskReference[]>([]);

  useEffect(() => {
    let cancelled = false;
    listTaskReferences(repoId, sha)
      .then((r) => {
        if (!cancelled) setRefs(r);
      })
      .catch(() => {
        // Best-effort enhancement -- a failed lookup just leaves the
        // message as plain text, same as a repo with no references at
        // all, never a broken row.
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, sha]);

  return <>{linkify(text, refs)}</>;
}
