import { listReplies, type CommitComment } from "@/api";

/// Replies of `rootId` already present in `comments` (oldest first).
function loadedReplies(comments: CommitComment[], rootId: string): CommitComment[] {
  return comments.filter((c) => c.root_id === rootId);
}

/// True when the server said this root has more replies than are loaded.
export function hasMoreReplies(root: CommitComment, comments: CommitComment[]): boolean {
  return (root.reply_count ?? 0) > loadedReplies(comments, root.id).length;
}

/// Fetches the next page of `rootId`'s replies after the last loaded one and
/// returns `comments` with them appended (deduplicated).
export async function loadMoreReplies(repoId: string, rootId: string, comments: CommitComment[]): Promise<CommitComment[]> {
  const loaded = loadedReplies(comments, rootId);
  const after = loaded.length > 0 ? loaded[loaded.length - 1].created_at : undefined;
  const page = await listReplies(repoId, rootId, { after, limit: 20 });
  const have = new Set(comments.map((c) => c.id));
  return [...comments, ...page.replies.filter((r) => !have.has(r.id))];
}
