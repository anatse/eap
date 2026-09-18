import { Bot } from "lucide-react";

/// `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012): a
/// comment's own real attribution, made visible wherever a comment is
/// shown -- the Activity feed (`MergeRequestDetailPage.tsx`) and inline
/// diff threads (`DiffView.tsx`), the same two places
/// `CommentClassificationBadge` already renders.
///
/// Deliberately additive, never a replacement: the author's own display
/// name (`resolveDisplayName(author_subject)`) is always shown as-is
/// right next to this badge, never swapped out for the grant name --
/// this only ever adds the grant identity, since `author_subject` alone
/// cannot tell two agent grants of the same human apart (the "two
/// agents, one owner" scenario this task exists for). Renders nothing
/// for a human comment (its own name is already the whole story) or a
/// comment with no recorded attribution at all (every comment from
/// before this task, or a system-generated one) -- an absent badge is
/// the honest "we don't know," never a guessed one.
export function CommentAttributionBadge({ authorKind, grantName }: { authorKind?: string; grantName?: string }) {
  if (authorKind !== "agent" || !grantName) return null;
  return (
    <span className="inline-flex items-center gap-1 rounded-sm bg-muted px-1.5 py-0.5 text-xs text-muted-foreground" title="Agent grant">
      <Bot className="size-3" />
      {grantName}
    </span>
  );
}
