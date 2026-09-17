import { Fragment, useEffect, useState } from "react";
import { AlertTriangle, FileDiff as FileDiffIcon, MessageSquarePlus, XCircle } from "lucide-react";
import { highlightLines } from "@/highlight";
import { createComment, getMrComments, listComments, type CheckRunInfo, type CommitComment, type DiffHunk, type FileChange } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { CommentClassificationBadge } from "@/components/CommentClassificationBadge";
import { DiffFileTree } from "@/components/DiffFileTree";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

const KIND_LABEL: Record<FileChange["kind"], string> = {
  added: "added",
  deleted: "deleted",
  modified: "modified",
  renamed: "renamed",
  copied: "copied",
};

interface ActiveCompose {
  filePath: string;
  line: number;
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
export function DiffView({
  diff,
  repoId,
  mrId,
  mrOpen = true,
  sha,
  checkRuns,
}: {
  diff: { files: FileChange[]; truncated?: boolean };
  repoId: string;
  mrId?: string;
  mrOpen?: boolean;
  sha: string;
  checkRuns?: CheckRunInfo[] | null;
}) {
  const [comments, setComments] = useState<CommitComment[] | null>(null);
  const [activeCompose, setActiveCompose] = useState<ActiveCompose | null>(null);
  const [selectedPath, setSelectedPath] = useState<string | null>(diff.files[0]?.path ?? null);
  const allowComments = Boolean(mrId) && mrOpen;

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
  }, [repoId, mrId, sha]);

  // A different MR/diff was loaded (navigating between MRs re-mounts
  // this component with a new `diff` prop, but React only resets state
  // on a key/identity change, not a prop value change) -- without this,
  // the tree would keep the previous diff's selection highlighted, or
  // worse, pointing at a path that doesn't exist in the new one.
  useEffect(() => {
    setSelectedPath(diff.files[0]?.path ?? null);
  }, [diff]);

  function commentsFor(filePath: string, line: number): CommitComment[] {
    return (comments ?? []).filter((c) => c.file_path === filePath && c.line === line);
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

  async function submitComment(filePath: string, line: number, body: string) {
    const created = await createComment(repoId, sha, body, filePath, line);
    setComments((prev) => [...(prev ?? []), created]);
    setActiveCompose(null);
  }

  function toggleCompose(filePath: string, line: number) {
    setActiveCompose((prev) => (prev?.filePath === filePath && prev.line === line ? null : { filePath, line }));
  }

  if (diff.files.length === 0) {
    return <p className="py-6 text-center text-sm text-muted-foreground">No changes.</p>;
  }

  const selectedFile = diff.files.find((f) => f.path === selectedPath) ?? diff.files[0];
  const truncatedFileCount = diff.files.filter((f) => f.truncated).length;

  return (
    <div className="flex flex-col gap-4">
      {diff.truncated && (
        <Alert>
          <AlertTriangle />
          <AlertDescription>
            This diff is too large to show in full. {truncatedFileCount} of {diff.files.length} changed file
            {truncatedFileCount === 1 ? "" : "s"} {truncatedFileCount === 1 ? "is" : "are"} not shown below.
          </AlertDescription>
        </Alert>
      )}
      <div className="flex gap-4">
        <div className="w-56 shrink-0 overflow-y-auto border-r pr-2">
          <DiffFileTree files={diff.files} selected={selectedFile.path} onSelect={setSelectedPath} />
        </div>
        <div className="min-w-0 flex-1">
          <FileDiffCard
            key={`${selectedFile.path}:${selectedFile.from ?? ""}`}
            file={selectedFile}
            commentsFor={commentsFor}
            annotationsFor={annotationsFor}
            allowComments={allowComments}
            activeComposeLine={activeCompose?.filePath === selectedFile.path ? activeCompose.line : null}
            onToggleCompose={(line) => toggleCompose(selectedFile.path, line)}
            onSubmitComment={(line, body) => submitComment(selectedFile.path, line, body)}
          />
        </div>
      </div>
    </div>
  );
}

interface FileDiffCardProps {
  file: FileChange;
  commentsFor: (filePath: string, line: number) => CommitComment[];
  annotationsFor: (filePath: string, line: number) => DiffAnnotation[];
  allowComments: boolean;
  activeComposeLine: number | null;
  onToggleCompose: (line: number) => void;
  onSubmitComment: (line: number, body: string) => Promise<void>;
}

function FileDiffCard({ file, commentsFor, annotationsFor, allowComments, activeComposeLine, onToggleCompose, onSubmitComment }: FileDiffCardProps) {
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
          <Badge variant="outline" className="gap-1 border-amber-300 text-amber-700">
            <AlertTriangle className="size-3" />
            truncated
          </Badge>
        )}
      </div>
      {file.is_binary ? (
        <div className="px-4 py-6 text-center text-sm text-muted-foreground">Binary file not shown.</div>
      ) : file.truncated ? (
        // REQ-OPS-010's own named trap: `hunks` is empty here for the same
        // reason a genuinely unchanged file's is -- this branch must come
        // before the `hunks.length === 0` check below, or a truncated file
        // (real changes, content just not sent) renders as "No content
        // changes," indistinguishable from a file that truly has none.
        <div className="px-4 py-6 text-center text-sm text-muted-foreground">
          This file's content exceeds the diff size limit and was not included in this view.
        </div>
      ) : file.hunks.length === 0 ? (
        <div className="px-4 py-6 text-center text-sm text-muted-foreground">No content changes.</div>
      ) : (
        <div className="overflow-x-auto">
          <HunkTable
            file={file}
            commentsFor={commentsFor}
            annotationsFor={annotationsFor}
            allowComments={allowComments}
            activeComposeLine={activeComposeLine}
            onToggleCompose={onToggleCompose}
            onSubmitComment={onSubmitComment}
          />
        </div>
      )}
    </Card>
  );
}

interface HighlightedHunk {
  oldLines: string[];
  newLines: string[];
}

function HunkTable({ file, commentsFor, annotationsFor, allowComments, activeComposeLine, onToggleCompose, onSubmitComment }: Omit<FileDiffCardProps, "file"> & { file: FileChange }) {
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
            activeComposeLine={activeComposeLine}
            onToggleCompose={onToggleCompose}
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
  commentsFor: (filePath: string, line: number) => CommitComment[];
  annotationsFor: (filePath: string, line: number) => DiffAnnotation[];
  allowComments: boolean;
  activeComposeLine: number | null;
  onToggleCompose: (line: number) => void;
  onSubmitComment: (line: number, body: string) => Promise<void>;
}

function HunkRows({ hunk, highlighted, filePath, commentsFor, annotationsFor, allowComments, activeComposeLine, onToggleCompose, onSubmitComment }: HunkRowsProps) {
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
        // Inline comments anchor on the *new*-side line number only --
        // the backend's own `line` field (`commit_comments.rs`) has no
        // old/new "side" concept, just "the line in the file as it
        // exists at this sha," so a removed line (which doesn't exist
        // in the file at this commit at all) has no line number that
        // could mean anything there. A real bug found via browser
        // verification, not assumed: using `rowNewNum ?? rowOldNum` let
        // a removed line's old-number collide with an unrelated added
        // line's new-number (e.g. both "2"), opening two compose boxes
        // at once for what the UI treated as "the same line."
        const anchorLine = rowNewNum;
        const html = line.kind === "removed" ? highlighted?.oldLines[oldIdx] : highlighted?.newLines[newIdx];
        if (line.kind !== "added") {
          oldNum++;
          oldIdx++;
        }
        if (line.kind !== "removed") {
          newNum++;
          newIdx++;
        }
        const rowClass = line.kind === "added" ? "bg-green-50" : line.kind === "removed" ? "bg-red-50" : "";
        const marker = line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " ";
        const threadComments = anchorLine !== null ? commentsFor(filePath, anchorLine) : [];
        const lineAnnotations = anchorLine !== null ? annotationsFor(filePath, anchorLine) : [];
        const composing = anchorLine !== null && activeComposeLine === anchorLine;

        return (
          <Fragment key={lineIndex}>
            <tr className={`${rowClass} group`}>
              <td className="w-6 shrink-0 select-none px-1 text-center align-top">
                {allowComments && anchorLine !== null && (
                  <button
                    type="button"
                    onClick={() => onToggleCompose(anchorLine)}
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
                <span className="mr-1 select-none text-muted-foreground">{marker}</span>
                {html !== undefined ? <span dangerouslySetInnerHTML={{ __html: html }} /> : <span>{line.content}</span>}
              </td>
            </tr>
            {(threadComments.length > 0 || composing || lineAnnotations.length > 0) && (
              <tr>
                <td colSpan={4} className="border-t bg-background px-4 py-2">
                  {lineAnnotations.map((a, i) => (
                    <div key={i} className="mb-2 flex items-start gap-2 rounded-md border border-red-200 bg-red-50 p-2 text-xs">
                      <XCircle className="mt-0.5 size-3.5 shrink-0 text-red-600" />
                      <div className="min-w-0">
                        <p className="font-mono font-medium text-red-700">{a.context}</p>
                        <p className="whitespace-pre-wrap text-red-900">{a.message}</p>
                      </div>
                    </div>
                  ))}
                  {threadComments.map((c) => (
                    <div key={c.id} className={`mb-2 rounded-md border p-2 text-xs ${c.severity === "blocking" ? "border-destructive/40 bg-destructive/5" : ""}`}>
                      <p className="mb-1 flex flex-wrap items-center gap-1.5 font-medium">
                        {resolveDisplayName(usersBySub, c.author_subject)}
                        <CommentClassificationBadge category={c.category} severity={c.severity} />
                      </p>
                      <p className="whitespace-pre-wrap">{c.body}</p>
                    </div>
                  ))}
                  {composing && anchorLine !== null && (
                    <CommentComposer
                      onCancel={() => onToggleCompose(anchorLine)}
                      onSubmit={(body) => onSubmitComment(anchorLine, body)}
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

function CommentComposer({ onCancel, onSubmit }: { onCancel: () => void; onSubmit: (body: string) => Promise<void> }) {
  const [body, setBody] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await onSubmit(body);
      setBody("");
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="flex flex-col gap-1.5">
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
