import { createContext, Fragment, useContext, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, FileDiff as FileDiffIcon, MessageSquarePlus, XCircle } from "lucide-react";
import { highlightLines } from "@/highlight";
import { createComment, createMrComment, getBlobRaw, getMrComments, getMrDiffFilePage, isNotFound, listComments, type CheckRunInfo, type CommitComment, type DiffHunk, type FileChange } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { CommentAttributionBadge } from "@/components/CommentAttributionBadge";
import { CommentClassificationBadge } from "@/components/CommentClassificationBadge";
import { DiffFileTree } from "@/components/DiffFileTree";
import { imageSides, isImagePath } from "@/components/change/diffImages";
import { isMarkdownPath } from "@/components/change/diffMarkdown";
import { Markdown } from "@/components/Markdown";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";
import { hasMoreReplies, loadMoreReplies } from "@/lib/replies";

const KIND_LABEL: Record<FileChange["kind"], string> = {
  added: "added",
  deleted: "deleted",
  modified: "modified",
  renamed: "renamed",
  copied: "copied",
};

/// A diff side, matching the backend's own `DiffSide` 1:1.
type Side = "old" | "new";

/// `review-work-items` task 2.1: a comment being composed now names its
/// own side and a real (possibly single-line) range, not just one line
/// on an implicit new side -- see `HunkRows`'s own doc for why a removed
/// line needs `"old"` to mean anything at all.
interface ActiveCompose {
  filePath: string;
  side: Side;
  startLine: number;
  endLine: number;
}

interface DiffAnnotation {
  context: string;
  message: string;
}

/// A real GitHub/Bitbucket-style diff view over any `{files}`-shaped
/// diff -- UI-4a's own `MrDiff` or UI-2d's single-commit `CommitDiff`,
/// neither field beyond `files` is ever read here. A file tree on the
/// left (`DiffFileTree`), the selected file's real syntax-highlighted
/// hunks on the right (shiki's own real TextMate grammars, the same
/// engine `RepoBrowsePage`'s blob view already uses -- see
/// `highlightLines`'s own doc for how a whole hunk's old-side/new-side
/// snippet is highlighted once and split by line, rather than each line
/// highlighted in isolation), plus UI-4c's own inline comments -- real
/// `commit_comments.rs` rows. When `mrId` is given, comments are fetched
/// across the whole MR's commit range (`getMrComments`, UI-4f) rather
/// than just `sha` (today's source tip) alone, so a comment left on an
/// earlier push doesn't go invisible the moment a later one moves the
/// tip forward; without an `mrId` (a standalone single-commit view,
/// UI-2d), there is no range to aggregate over, so this falls back to
/// `listComments(repoId, sha)` -- exactly right there, since a single
/// historical commit's own comments really are anchored at that one sha
/// and nowhere else. New comments are enabled only when an `mrId` is
/// present: review discussion belongs to a Merge Request, while a
/// standalone commit page remains a read-only historical view. Existing
/// comments are still rendered in either view. User-reported: an MR
/// that's already closed or merged had this same composer still live --
/// nothing gated it on the MR's own status, so review discussion could
/// keep growing on a request that's already resolved one way or the
/// other. `mrOpen` (default `true`, so `CommitDiffPage`'s own call site,
/// which never passes `mrId` in the first place, is unaffected either
/// way) closes that off without touching the read side.
///
/// **`review-work-items` task 2.1: a comment composed here, when `mrId`
/// is set, is now a real MR-anchored comment with a verified diff
/// anchor** (`createMrComment`, `POST .../merge-requests/{mr_id}/comments`)
/// -- not `createComment`'s bare commit anchor. This closes a real named
/// trap: a comment posted from an MR's diff view used to be keyed only by
/// the source tip's sha, which isn't actually scoped to *this* MR --
/// `getMrComments` walks every commit in `target..source`, so any other
/// merge request whose own range happened to include that same sha would
/// show the comment too, wrongly attributed. The anchor's `diffBaseSha`/
/// `diffHeadSha` are `diff.target_oid`/`diff.source_oid` exactly as this
/// specific `diff` prop resolved them -- including a cross-fork MR's own
/// already-imported source tip (`resolve_mr_diff_tips` on the backend),
/// so no special-casing is needed here for that case. A standalone commit
/// view (`CommitDiffPage`, no `mrId`) is entirely unaffected: it still
/// goes through `createComment`, unchanged.
export function DiffView({
  diff,
  repoId,
  mrId,
  mrOpen = true,
  sha,
  checkRuns,
}: {
  diff: { files: FileChange[]; truncated?: boolean; target_oid?: string; source_oid?: string };
  repoId: string;
  mrId?: string;
  mrOpen?: boolean;
  sha: string;
  checkRuns?: CheckRunInfo[] | null;
}) {
  const [comments, setComments] = useState<CommitComment[] | null>(null);
  const [activeCompose, setActiveCompose] = useState<ActiveCompose | null>(null);
  const [files, setFiles] = useState<FileChange[]>(diff.files);
  const [selectedPath, setSelectedPath] = useState<string | null>(diff.files[0]?.path ?? null);
  const [reloadTick, setReloadTick] = useState(0);
  // The file tree is resizable and scrolls independently of the selected
  // file, so a large diff's path list never pushes the content off-screen.
  const [treeWidth, setTreeWidth] = useState(() => {
    if (typeof window === "undefined") return 224;
    const stored = Number(window.localStorage.getItem("mr_diff_tree_width"));
    return Number.isFinite(stored) && stored >= 160 && stored <= 640 ? stored : 224;
  });
  const treeDrag = useRef<{ startX: number; startWidth: number } | null>(null);
  const allowComments = Boolean(mrId) && mrOpen;

  useEffect(() => {
    setFiles(diff.files);
  }, [diff]);

  useEffect(() => {
    try {
      window.localStorage.setItem("mr_diff_tree_width", String(treeWidth));
    } catch {
      // A private-mode browser may refuse storage; the width still works for this view.
    }
  }, [treeWidth]);

  useEffect(() => {
    let cancelled = false;
    (mrId ? getMrComments(repoId, mrId) : listComments(repoId, sha))
      .then((c) => {
        if (!cancelled) setComments(c);
      })
      .catch(() => {
        if (!cancelled) setComments([]);
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, mrId, sha, reloadTick]);

  // A different MR/diff was loaded (navigating between MRs re-mounts
  // this component with a new `diff` prop, but React only resets state
  // on a key/identity change, not a prop value change) -- without this,
  // the tree would keep the previous diff's selection highlighted, or
  // worse, pointing at a path that doesn't exist in the new one.
  useEffect(() => {
    setSelectedPath(diff.files[0]?.path ?? null);
  }, [diff]);

  // A comment's own `side` is only ever set on a real MR-anchored row
  // (`review-work-items` task 2.1) -- a bare commit comment (this
  // component's own `CommitDiffPage` mode, or one created before this
  // task) has none, and was always anchored against the new-side line
  // number (`commit_comments.rs`'s own pre-2.1 contract, no old/new
  // concept at all). Treating an absent side as `"new"` keeps every
  // comment made before this task rendering exactly where it always did.
  // A range comment (`line_end` set) is shown once, at its own last row
  // -- GitHub's own convention for where a multi-line comment thread
  // lives, and the only choice that can't render the same comment twice.
  function commentsFor(filePath: string, side: Side, line: number): CommitComment[] {
    return (comments ?? []).filter((c) => {
      if (c.file_path !== filePath || c.line === undefined) return false;
      if ((c.side ?? "new") !== side) return false;
      return (c.line_end ?? c.line) === line;
    });
  }

  // UI-5: only a *failed* check's own findings are worth flagging inline
  // -- mirrors GitHub's own "Files changed" annotations. `annotations`
  // on `metadata::CheckRun` are keyed the same way inline comments are
  // (file_path + the line as it exists at `sha`), so they thread onto
  // the diff through the exact same new-side `anchorLine` `HunkRows`
  // already computes for comments below.
  function annotationsFor(filePath: string, line: number): DiffAnnotation[] {
    return (checkRuns ?? [])
      .filter((run) => run.conclusion === "failure")
      .flatMap((run) =>
        run.annotations.filter((a) => a.file === filePath && a.line === line).map((a) => ({ context: run.context, message: a.message })),
      );
  }

  async function submitComment(filePath: string, side: Side, startLine: number, endLine: number, body: string, category?: "comment" | "improvement" | "issue", severity?: "minor" | "major" | "blocking") {
    const created =
      mrId && diff.target_oid && diff.source_oid
        ? await createMrComment(repoId, mrId, body, filePath, startLine, {
            diffBaseSha: diff.target_oid,
            diffHeadSha: diff.source_oid,
            side,
            lineEnd: endLine !== startLine ? endLine : undefined,
          },
          undefined,
          category,
          severity)
        : await createComment(repoId, sha, body, filePath, startLine);
    setComments((prev) => [...(prev ?? []), created]);
    setActiveCompose(null);
  }

  // A plain click on an unselected line starts a fresh single-line
  // range. A plain click on the line the composer is already open on
  // closes it again (the original toggle behavior). A shift-click on
  // another line of the *same* file and side extends the existing range
  // to cover both -- real range selection, not a second, separate
  // comment per line. Shift-clicking a different file or side is
  // deliberately treated as starting over, not extending: a range only
  // ever means something within one contiguous side of one file's diff.
  function toggleCompose(filePath: string, side: Side, line: number, extend: boolean) {
    setActiveCompose((prev) => {
      if (extend && prev && prev.filePath === filePath && prev.side === side) {
        return { filePath, side, startLine: Math.min(prev.startLine, line), endLine: Math.max(prev.endLine, line) };
      }
      if (prev && prev.filePath === filePath && prev.side === side && prev.startLine === line && prev.endLine === line) {
        return null;
      }
      return { filePath, side, startLine: line, endLine: line };
    });
  }

  function closeCompose() {
    setActiveCompose(null);
  }

  const threadContext = {
    repliesFor: (rootId: string) => (comments ?? []).filter((c) => c.root_id === rootId),
    hasMore: (root: CommitComment) => hasMoreReplies(root, comments ?? []),
    loadMore: async (rootId: string) => setComments(await loadMoreReplies(repoId, rootId, comments ?? [])),
    reply:
      allowComments && mrId
        ? async (parentId: string, body: string) => {
            await createMrComment(repoId, mrId, body, undefined, undefined, undefined, parentId);
            setReloadTick((n) => n + 1);
          }
        : undefined,
  };
  const selectedFile = files.find((f) => f.path === selectedPath) ?? files[0];
  const truncatedFileCount = files.filter((f) => f.truncated).length;

  if (files.length === 0) {
    return <p className="py-6 text-center text-sm text-muted-foreground">No changes.</p>;
  }

  return (
    <ThreadContext.Provider value={threadContext}>
    <div className="flex flex-col gap-4">
      {truncatedFileCount > 0 && (
        <Alert>
          <AlertTriangle />
          <AlertDescription>
            This diff is large. Select a file to review its content in pages. {truncatedFileCount} of {files.length} changed file
            {truncatedFileCount === 1 ? "" : "s"} {truncatedFileCount === 1 ? "uses" : "use"} paged content.
          </AlertDescription>
        </Alert>
      )}
      <div className="flex min-h-0 gap-2 rounded-md border p-2" style={{ height: "72vh", minHeight: 320 }}>
        <div className="shrink-0 overflow-y-auto border-r pr-2" style={{ width: treeWidth, minWidth: 160, maxWidth: 640 }}>
          <DiffFileTree files={files} selected={selectedFile.path} onSelect={setSelectedPath} />
        </div>
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize file list"
          title="Drag or use the arrow keys to resize the file list"
          tabIndex={0}
          className="w-1.5 shrink-0 cursor-col-resize self-stretch rounded bg-border hover:bg-accent focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          onPointerDown={(event) => {
            treeDrag.current = { startX: event.clientX, startWidth: treeWidth };
            event.currentTarget.setPointerCapture(event.pointerId);
          }}
          onPointerMove={(event) => {
            const drag = treeDrag.current;
            if (!drag) return;
            setTreeWidth(Math.min(640, Math.max(160, drag.startWidth + event.clientX - drag.startX)));
          }}
          onPointerUp={(event) => {
            treeDrag.current = null;
            event.currentTarget.releasePointerCapture(event.pointerId);
          }}
          onPointerCancel={() => {
            treeDrag.current = null;
          }}
          onKeyDown={(event) => {
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
            event.preventDefault();
            setTreeWidth((width) => Math.min(640, Math.max(160, width + (event.key === "ArrowRight" ? 16 : -16))));
          }}
        />
        <div className="min-w-0 flex-1 overflow-y-auto pl-2">
          <FileDiffCard
            key={`${selectedFile.path}:${selectedFile.from ?? ""}`}
            repoId={repoId}
            mrId={mrId}
            oldRef={diff.target_oid ?? sha}
            newRef={diff.source_oid ?? sha}
            file={selectedFile}
            commentsFor={commentsFor}
            annotationsFor={annotationsFor}
            allowComments={allowComments}
            activeCompose={activeCompose?.filePath === selectedFile.path ? activeCompose : null}
            onToggleCompose={(side, line, extend) => toggleCompose(selectedFile.path, side, line, extend)}
            onCancelCompose={closeCompose}
            onSubmitComment={(side, startLine, endLine, body, category, severity) => submitComment(selectedFile.path, side, startLine, endLine, body, category, severity)}
          />
        </div>
      </div>
    </div>
    </ThreadContext.Provider>
  );
}

interface FileDiffCardProps {
  repoId: string;
  mrId?: string;
  oldRef: string;
  newRef: string;
  file: FileChange;
  commentsFor: (filePath: string, side: Side, line: number) => CommitComment[];
  annotationsFor: (filePath: string, line: number) => DiffAnnotation[];
  allowComments: boolean;
  activeCompose: ActiveCompose | null;
  onToggleCompose: (side: Side, line: number, extend: boolean) => void;
  onCancelCompose: () => void;
  onSubmitComment: (side: Side, startLine: number, endLine: number, body: string, category?: "comment" | "improvement" | "issue", severity?: "minor" | "major" | "blocking") => Promise<void>;
}

function FileDiffCard({ repoId, mrId, oldRef, newRef, file, commentsFor, annotationsFor, allowComments, activeCompose, onToggleCompose, onCancelCompose, onSubmitComment }: FileDiffCardProps) {
  const { t } = useTranslation();
  const [showMarkdownPreview, setShowMarkdownPreview] = useState(false);
  const markdownPreview = Boolean(mrId) && isMarkdownPath(file.path);
  const previewRef = file.kind === "deleted" ? oldRef : newRef;
  const title = file.kind === "renamed" || file.kind === "copied" ? `${file.from} → ${file.path}` : file.path;

  return (
    <Card className="overflow-hidden p-0">
      <div className="flex w-full items-center gap-2 border-b bg-muted/30 px-3 py-2 text-sm">
        <FileDiffIcon className="size-4 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate font-mono">{title}</span>
        {file.kind === "renamed" || file.kind === "copied" ? (
          <Badge variant="outline">
            {KIND_LABEL[file.kind]} · {file.similarity_percent}%
          </Badge>
        ) : (
          <Badge variant="outline">{KIND_LABEL[file.kind]}</Badge>
        )}
        {file.truncated && (
          <Badge variant="outline" className="gap-1 border-amber-500/40 text-amber-500 dark:text-amber-400">
            <AlertTriangle className="size-3" />
            paged
          </Badge>
        )}
        {markdownPreview && (
          <Button variant="outline" size="sm" onClick={() => setShowMarkdownPreview((shown) => !shown)}>
            {showMarkdownPreview ? t("mr_detail_page.show_diff") : t("mr_detail_page.preview_markdown")}
          </Button>
        )}
      </div>
      {showMarkdownPreview ? (
        <MarkdownDiffPreview repoId={repoId} path={file.path} refName={previewRef} />
      ) : file.is_binary ? (
        isImagePath(file.path) ? (
          <DiffImageComparison repoId={repoId} file={file} oldRef={oldRef} newRef={newRef} />
        ) : (
          <div className="px-4 py-6 text-center text-sm text-muted-foreground">Binary file not shown.</div>
        )
      ) : file.truncated ? (
        mrId ? <LargeDiffPager repoId={repoId} mrId={mrId} path={file.path} targetOid={oldRef} sourceOid={newRef} /> : <div className="px-4 py-6 text-center text-sm text-muted-foreground">This commit diff is too large to display here.</div>
      ) : file.hunks.length === 0 ? (
        <div className="px-4 py-6 text-center text-sm text-muted-foreground">No content changes.</div>
      ) : (
        <div className="overflow-x-auto">
          <HunkTable
            file={file}
            commentsFor={commentsFor}
            annotationsFor={annotationsFor}
            allowComments={allowComments}
            activeCompose={activeCompose}
            onToggleCompose={onToggleCompose}
            onCancelCompose={onCancelCompose}
            onSubmitComment={onSubmitComment}
          />
        </div>
      )}
    </Card>
  );
}

function MarkdownDiffPreview({ repoId, path, refName }: { repoId: string; path: string; refName: string }) {
  const [content, setContent] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setContent(null);
    setError(null);
    getBlobRaw(repoId, path, refName)
      .then(async (result) => {
        if (cancelled) return;
        if (isNotFound(result)) {
          setError(result.reason);
          return;
        }
        const text = await result.text();
        if (!cancelled) setContent(text);
      })
      .catch((cause: unknown) => {
        if (!cancelled) setError(String(cause));
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, path, refName]);

  if (error) return <p role="alert" className="px-4 py-6 text-center text-sm text-destructive">{error}</p>;
  if (content === null) return <Skeleton className="m-3 h-32 w-auto" />;
  const basePath = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
  return <Markdown className="p-4" repoId={repoId} repoPath={path} basePath={basePath} refName={refName}>{content}</Markdown>;
}

function LargeDiffPager({ repoId, mrId, path, targetOid, sourceOid }: { repoId: string; mrId: string; path: string; targetOid: string; sourceOid: string }) {
  const [offset, setOffset] = useState(0);
  const [previous, setPrevious] = useState<number[]>([]);
  const [content, setContent] = useState<string | null>(null);
  const [next, setNext] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setContent(null);
    setError(null);
    getMrDiffFilePage(repoId, mrId, path, targetOid, sourceOid, offset).then((page) => {
      if (!cancelled) {
        setContent(page.content);
        setNext(page.next_offset ?? null);
      }
    }).catch((cause: unknown) => {
      if (!cancelled) setError(String(cause));
    });
    return () => { cancelled = true; };
  }, [repoId, mrId, path, targetOid, sourceOid, offset]);

  return (
    <div className="space-y-2 p-2">
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <Button variant="outline" size="sm" disabled={!previous.length || content === null} onClick={() => {
          const back = previous[previous.length - 1];
          setPrevious((items) => items.slice(0, -1));
          setOffset(back);
        }}>Previous page</Button>
        <span>Unified diff · byte {offset.toLocaleString()}</span>
        <Button variant="outline" size="sm" disabled={next === null || content === null} onClick={() => {
          if (next === null) return;
          setPrevious((items) => [...items, offset]);
          setOffset(next);
        }}>Next page</Button>
      </div>
      {error ? <p role="alert" className="p-4 text-sm text-destructive">{error}</p> : content === null ? <Skeleton className="h-32 w-full" /> : <pre className="max-h-[65vh] overflow-auto whitespace-pre rounded bg-muted/30 p-3 font-mono text-xs">{content || "No more diff content."}</pre>}
    </div>
  );
}

/// REQ: an image added to a merge request is content a reviewer must see; the diff used to answer every
/// binary file with "not shown", which left a picture change reviewable only by leaving the diff.
function DiffImageComparison({ repoId, file, oldRef, newRef }: { repoId: string; file: FileChange; oldRef: string; newRef: string }) {
  const sides = imageSides(file, oldRef, newRef);
  return (
    <div className={`grid gap-3 p-3 ${sides.length > 1 ? "md:grid-cols-2" : ""}`}>
      {sides.map((side) => (
        <DiffImage key={`${side.label}:${side.path}:${side.ref}`} repoId={repoId} {...side} />
      ))}
    </div>
  );
}

function DiffImage({ repoId, path, ref, label }: { repoId: string; path: string; ref: string; label: string }) {
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    let objectUrl: string | null = null;
    setUrl(null);
    setError(null);
    getBlobRaw(repoId, path, ref)
      .then((result) => {
        if (cancelled) return;
        if (isNotFound(result)) {
          setError(result.reason);
          return;
        }
        objectUrl = URL.createObjectURL(result);
        setUrl(objectUrl);
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(String(e));
      });
    return () => {
      cancelled = true;
      if (objectUrl !== null) URL.revokeObjectURL(objectUrl);
    };
  }, [repoId, path, ref]);

  return (
    <figure className="flex min-w-0 flex-col items-center gap-2 rounded-md border bg-muted/20 p-3">
      {error !== null ? (
        <p className="px-2 py-6 text-center text-xs text-muted-foreground">{error}</p>
      ) : url === null ? (
        <Skeleton className="h-40 w-full rounded-md" />
      ) : (
        <img src={url} alt={`${label}: ${path}`} className="max-h-[70vh] max-w-full rounded-md border bg-[repeating-conic-gradient(#0001_0%_25%,transparent_0%_50%)] bg-[length:16px_16px]" />
      )}
      <figcaption className="max-w-full truncate font-mono text-xs text-muted-foreground">{label} · {path}</figcaption>
    </figure>
  );
}

interface HighlightedHunk {
  oldLines: string[];
  newLines: string[];
}

function HunkTable({ file, commentsFor, annotationsFor, allowComments, activeCompose, onToggleCompose, onCancelCompose, onSubmitComment }: Omit<FileDiffCardProps, "file" | "repoId" | "oldRef" | "newRef"> & { file: FileChange }) {
  const [highlighted, setHighlighted] = useState<HighlightedHunk[] | null>(null);

  useEffect(() => {
    let cancelled = false;
    Promise.all(
      file.hunks.map(async (hunk) => {
        const oldSnippet = hunk.lines.filter((l) => l.kind !== "added").map((l) => l.content).join("\n");
        const newSnippet = hunk.lines.filter((l) => l.kind !== "removed").map((l) => l.content).join("\n");
        const [oldLines, newLines] = await Promise.all([highlightLines(oldSnippet, file.path), highlightLines(newSnippet, file.path)]);
        return { oldLines, newLines };
      }),
    ).then((result) => {
      if (!cancelled) setHighlighted(result);
    });
    return () => {
      cancelled = true;
    };
  }, [file]);

  return (
    <table className="w-full border-collapse font-mono text-xs">
      <tbody>
        {file.hunks.map((hunk, hunkIndex) => (
          <HunkRows
            key={hunkIndex}
            hunk={hunk}
            highlighted={highlighted?.[hunkIndex]}
            filePath={file.path}
            commentsFor={commentsFor}
            annotationsFor={annotationsFor}
            allowComments={allowComments}
            activeCompose={activeCompose}
            onToggleCompose={onToggleCompose}
            onCancelCompose={onCancelCompose}
            onSubmitComment={onSubmitComment}
          />
        ))}
      </tbody>
    </table>
  );
}

interface HunkRowsProps {
  hunk: DiffHunk;
  highlighted?: HighlightedHunk;
  filePath: string;
  commentsFor: (filePath: string, side: Side, line: number) => CommitComment[];
  annotationsFor: (filePath: string, line: number) => DiffAnnotation[];
  allowComments: boolean;
  activeCompose: ActiveCompose | null;
  onToggleCompose: (side: Side, line: number, extend: boolean) => void;
  onCancelCompose: () => void;
  onSubmitComment: (side: Side, startLine: number, endLine: number, body: string, category?: "comment" | "improvement" | "issue", severity?: "minor" | "major" | "blocking") => Promise<void>;
}

/// `review-work-items` task 2.2: replies live in code threads too, not only
/// in the MR activity feed. Provided by `DiffView` (which owns the comment
/// list) so the three components between it and `HunkRows` need no new props.
/// `reply` is `undefined` when replying is not possible (commit view, or a
/// closed MR).
const ThreadContext = createContext<{
  repliesFor: (rootId: string) => CommitComment[];
  reply?: (parentId: string, body: string) => Promise<void>;
  hasMore: (root: CommitComment) => boolean;
  loadMore: (rootId: string) => Promise<void>;
}>({
  repliesFor: () => [],
  hasMore: () => false,
  loadMore: async () => {},
});

function ReplyBox({ parentId }: { parentId: string }) {
  const { t } = useTranslation();
  const { reply } = useContext(ThreadContext);
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!reply) return null;
  if (!open) {
    return (
      <Button variant="link" size="sm" className="h-auto p-0 text-xs" onClick={() => setOpen(true)}>
        {t("mr_detail_page.reply")}
      </Button>
    );
  }
  return (
    <div className="mt-1 flex flex-col gap-1">
      <Textarea value={body} onChange={(e) => setBody(e.target.value)} rows={2} className="text-xs" />
      {error && <p className="text-destructive">{error}</p>}
      <div className="flex gap-2">
        <Button
          size="sm"
          disabled={busy || body.trim() === ""}
          onClick={async () => {
            setBusy(true);
            setError(null);
            try {
              await reply(parentId, body.trim());
              setBody("");
              setOpen(false);
            } catch (e) {
              setError(String(e));
            } finally {
              setBusy(false);
            }
          }}
        >
          {t("mr_detail_page.reply_send")}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setOpen(false)}>
          {t("mr_detail_page.reply_cancel")}
        </Button>
      </div>
    </div>
  );
}

function HunkRows({ hunk, highlighted, filePath, commentsFor, annotationsFor, allowComments, activeCompose, onToggleCompose, onCancelCompose, onSubmitComment }: HunkRowsProps) {
  const { t } = useTranslation();
  const { repliesFor, hasMore, loadMore } = useContext(ThreadContext);
  const usersBySub = useUserDirectory();
  let oldNum = hunk.old_start;
  let newNum = hunk.new_start;
  let oldIdx = 0;
  let newIdx = 0;

  return (
    <Fragment>
      <tr className="bg-muted/40 text-muted-foreground">
        <td colSpan={4} className="px-2 py-1">
          @@ -{hunk.old_start},{hunk.old_lines} +{hunk.new_start},{hunk.new_lines} @@
        </td>
      </tr>
      {hunk.lines.map((line, lineIndex) => {
        const rowOldNum = line.kind !== "added" ? oldNum : null;
        const rowNewNum = line.kind !== "removed" ? newNum : null;
        // `review-work-items` task 2.1: a removed line now gets a real
        // "old"-side anchor instead of no anchor at all -- a bare
        // `line` number with no side concept (the pre-2.1 contract) had
        // no way to mean "the line as it existed before this diff," so
        // a removed line, which doesn't exist on the new side at all,
        // was simply never commentable. An added or context line still
        // anchors on the new side, unchanged: a context line's content
        // is identical either side, and an added line has no old side
        // to anchor to at all (`old_lines` covers 0 positions for it).
        const commentSide: Side | null = line.kind === "removed" ? "old" : rowNewNum !== null ? "new" : null;
        const commentLine = commentSide === "old" ? rowOldNum : rowNewNum;
        const html = line.kind === "removed" ? highlighted?.oldLines[oldIdx] : highlighted?.newLines[newIdx];
        if (line.kind !== "added") {
          oldNum++;
          oldIdx++;
        }
        if (line.kind !== "removed") {
          newNum++;
          newIdx++;
        }
        // Dark-theme-aware diff tints: the old light-palette pastels
        // (`bg-green-50`/`bg-red-50`) put pale washes under light text on
        // the graphite theme -- unreadable. Theme tokens keep both the
        // dark default and a future light toggle legible.
        const rowClass = line.kind === "added" ? "bg-primary/10" : line.kind === "removed" ? "bg-destructive/10" : "";
        const marker = line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " ";
        const threadComments = commentSide !== null && commentLine !== null ? commentsFor(filePath, commentSide, commentLine) : [];
        // Annotations (failed-check findings) are keyed the same way
        // inline comments always were before this task -- new-side
        // only, no old-side concept -- so they stay anchored to
        // `rowNewNum`, unaffected by the comment side split above.
        const lineAnnotations = rowNewNum !== null ? annotationsFor(filePath, rowNewNum) : [];
        const inActiveRange =
          commentSide !== null &&
          commentLine !== null &&
          activeCompose?.filePath === filePath &&
          activeCompose.side === commentSide &&
          commentLine >= activeCompose.startLine &&
          commentLine <= activeCompose.endLine;
        // The composer itself renders once, at the range's own last row
        // -- matching `commentsFor`'s identical convention for where an
        // already-saved range comment displays.
        const composingHere = commentSide !== null && commentLine !== null && activeCompose?.side === commentSide && activeCompose.endLine === commentLine && activeCompose.filePath === filePath;

        return (
          <Fragment key={lineIndex}>
            <tr className={`${rowClass} group ${inActiveRange ? "ring-1 ring-inset ring-primary/40" : ""}`}>
              <td className="w-6 shrink-0 select-none px-1 text-center align-top">
                {allowComments && commentSide !== null && commentLine !== null && (
                  <button
                    type="button"
                    onClick={(e) => onToggleCompose(commentSide, commentLine, e.shiftKey)}
                    className="invisible text-muted-foreground hover:text-foreground group-hover:visible"
                    title="Add comment"
                  >
                    <MessageSquarePlus className="size-3.5" />
                  </button>
                )}
              </td>
              <td className="w-10 shrink-0 select-none px-2 text-right text-muted-foreground">{rowOldNum ?? ""}</td>
              <td className="w-10 shrink-0 select-none px-2 text-right text-muted-foreground">{rowNewNum ?? ""}</td>
              <td className="whitespace-pre px-2">
                <span className={`mr-1 select-none ${line.kind === "added" ? "text-primary" : line.kind === "removed" ? "text-destructive" : "text-muted-foreground"}`}>{marker}</span>
                {html !== undefined ? <span dangerouslySetInnerHTML={{ __html: html }} /> : <span>{line.content}</span>}
              </td>
            </tr>
            {(threadComments.length > 0 || composingHere || lineAnnotations.length > 0) && (
              <tr>
                <td colSpan={4} className="border-t bg-background px-4 py-2">
                  {lineAnnotations.map((a, i) => (
                    <div key={i} className="mb-2 flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs">
                      <XCircle className="mt-0.5 size-3.5 shrink-0 text-destructive" />
                      <div className="min-w-0">
                        <p className="font-mono font-medium text-destructive">{a.context}</p>
                        <p className="whitespace-pre-wrap text-foreground/90">{a.message}</p>
                      </div>
                    </div>
                  ))}
                  {threadComments.map((c) => (
                    <div key={c.id} className={`mb-2 rounded-md border p-2 text-xs ${c.severity === "blocking" ? "border-destructive/40 bg-destructive/5" : ""}`}>
                      <p className="mb-1 flex flex-wrap items-center gap-1.5 font-medium">
                        {resolveDisplayName(usersBySub, c.author_subject)}
                        <CommentAttributionBadge authorKind={c.author_kind} grantName={c.grant_name_snapshot} />
                        <CommentClassificationBadge category={c.category} severity={c.severity} />
                        {c.position?.state === "outdated" && (
                          <span className="rounded-sm bg-muted px-1.5 py-0.5 font-normal text-muted-foreground" title={t("mr_detail_page.outdated_position_hint")}>
                            {t("mr_detail_page.outdated_position")}
                          </span>
                        )}
                      </p>
                      <p className="whitespace-pre-wrap">{c.body}</p>
                      {repliesFor(c.id).map((r) => (
                        <div key={r.id} className="mt-2 ml-4 border-l-2 border-muted pl-2">
                          <p className="mb-0.5 flex flex-wrap items-center gap-1.5 font-medium">
                            {resolveDisplayName(usersBySub, r.author_subject)}
                            <CommentAttributionBadge authorKind={r.author_kind} grantName={r.grant_name_snapshot} />
                          </p>
                          <p className="whitespace-pre-wrap">{r.body}</p>
                        </div>
                      ))}
                      {hasMore(c) && (
                        <Button variant="link" size="sm" className="mt-1 h-auto p-0 text-xs" onClick={() => void loadMore(c.id)}>
                          {t("mr_detail_page.load_more_replies")}
                        </Button>
                      )}
                      {c.mr_id && <ReplyBox parentId={c.id} />}
                    </div>
                  ))}
                  {composingHere && activeCompose && (
                    <CommentComposer
                      rangeLabel={activeCompose.startLine !== activeCompose.endLine ? `Lines ${activeCompose.startLine}-${activeCompose.endLine}` : undefined}
                      onCancel={onCancelCompose}
                      allowClassification={allowComments}
                       onSubmit={(body, category, severity) => onSubmitComment(activeCompose.side, activeCompose.startLine, activeCompose.endLine, body, category, severity)}
                    />
                  )}
                </td>
              </tr>
            )}
          </Fragment>
        );
      })}
    </Fragment>
  );
}

function CommentComposer({
  rangeLabel,
  onCancel,
  allowClassification,
  onSubmit,
}: {
  /// Set only for a genuine multi-line range (`review-work-items` task
  /// 2.1) -- a single-line comment needs no extra label, its own row is
  /// already unambiguous.
  rangeLabel?: string;
  onCancel: () => void;
  allowClassification: boolean;
  onSubmit: (body: string, category?: "comment" | "improvement" | "issue", severity?: "minor" | "major" | "blocking") => Promise<void>;
}) {
  const { t } = useTranslation();
  const [body, setBody] = useState("");
  const [category, setCategory] = useState<"" | "comment" | "improvement" | "issue">("");
  const [severity, setSeverity] = useState<"minor" | "major" | "blocking">("blocking");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await onSubmit(body, category || undefined, category === "issue" ? severity : undefined);
      setBody("");
      setCategory("");
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="flex flex-col gap-1.5">
      {rangeLabel && <p className="text-xs font-medium text-muted-foreground">{rangeLabel}</p>}
      {allowClassification && (
        <div className="flex flex-wrap gap-2">
          <Select value={category || "comment"} onValueChange={(value) => setCategory(value === "comment" ? "" : value as typeof category)}>
            <SelectTrigger aria-label={t("mr_detail_page.comment_type")} className="h-8 w-40 text-xs"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectItem value="comment">{t("mr_detail_page.comment_type_comment")}</SelectItem>
              <SelectItem value="improvement">{t("mr_detail_page.comment_type_improvement")}</SelectItem>
              <SelectItem value="issue">{t("mr_detail_page.comment_type_issue")}</SelectItem>
            </SelectContent>
          </Select>
          {category === "issue" && (
            <Select value={severity} onValueChange={(value) => setSeverity(value as typeof severity)}>
              <SelectTrigger aria-label={t("mr_detail_page.issue_severity")} className="h-8 w-32 text-xs"><SelectValue /></SelectTrigger>
              <SelectContent>
                <SelectItem value="minor">{t("comment_classification.minor")}</SelectItem>
                <SelectItem value="major">{t("comment_classification.major")}</SelectItem>
                <SelectItem value="blocking">{t("comment_classification.blocking")}</SelectItem>
              </SelectContent>
            </Select>
          )}
        </div>
      )}
      <textarea
        autoFocus
        value={body}
        onChange={(e) => setBody(e.target.value)}
        placeholder="Leave a comment"
        className="min-h-16 w-full rounded-md border bg-background px-2 py-1.5 text-xs outline-none"
      />
      {error && <p className="text-xs text-destructive">{error}</p>}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={onCancel} disabled={submitting}>
          Cancel
        </Button>
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !body.trim()}>
          {submitting ? "Commenting…" : "Comment"}
        </Button>
      </div>
    </div>
  );
}
