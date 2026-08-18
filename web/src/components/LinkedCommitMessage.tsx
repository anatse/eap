import { useEffect, useState } from "react";
import { Link } from "react-router";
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
/// ...).
///
/// Every other, non-matched segment renders as its own real `<Link>` to
/// `linkTo` (the commit's own diff page) when given -- not one `<Link>`
/// wrapping the whole message (an `<a>` can't nest inside another `<a>`,
/// and a task-reference match needs to be its own distinct anchor to a
/// *different* destination) but several small sibling anchors that, side
/// by side, make the entire message row clickable exactly the way it
/// looked before any reference existed. Found live: an earlier version
/// only made the row's own sha badge clickable to avoid the nesting
/// problem, which silently broke the "click the message to see the
/// diff" affordance every row had before -- this restores it without
/// reintroducing invalid HTML.
function linkify(text: string, refs: TaskReference[], linkTo: string | undefined, linkState: unknown) {
  const plain = (part: string, key: string | number) =>
    linkTo ? (
      <Link key={key} to={linkTo} state={linkState}>
        {part}
      </Link>
    ) : (
      part
    );

  if (refs.length === 0) return plain(text, "text");

  const byText = new Map(refs.map((r) => [r.reference_text, r]));
  const pattern = [...byText.keys()]
    .sort((a, b) => b.length - a.length)
    .map(escapeRegExp)
    .join("|");
  const parts = text.split(new RegExp(`(${pattern})`, "g"));
  return parts.map((part, i) => {
    const ref = byText.get(part);
    if (!ref) return plain(part, i);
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
///
/// `linkTo`/`linkState` are optional: when given, the non-reference
/// parts of the message become real links to the commit's own page too
/// (see `linkify`'s own doc for why several small links, not one
/// wrapping anchor). Omit them for a context that already provides its
/// own separate link to the commit (nothing here forces a caller to
/// have one).
///
/// No wrapping element of its own -- callers already have their own
/// container (`<p className="truncate ...">`, an `<li>`, ...) and an
/// extra inline `<span>` around variable-width link/text runs would
/// only complicate that container's own truncation/layout.
export function LinkedCommitMessage({
  repoId,
  sha,
  text,
  linkTo,
  linkState,
}: {
  repoId: string;
  sha: string;
  text: string;
  linkTo?: string;
  linkState?: unknown;
}) {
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

  return <>{linkify(text, refs, linkTo, linkState)}</>;
}
