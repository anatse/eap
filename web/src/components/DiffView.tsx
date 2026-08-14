import { Fragment, useEffect, useState } from "react";
import { ChevronDown, ChevronRight, FileDiff as FileDiffIcon } from "lucide-react";
import { highlightLines } from "@/highlight";
import type { DiffHunk, FileChange, MrDiff } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";

const KIND_LABEL: Record<FileChange["kind"], string> = {
  added: "added",
  deleted: "deleted",
  modified: "modified",
  renamed: "renamed",
  copied: "copied",
};

/// A real GitHub-style unified diff view over UI-4a's `MrDiff` -- one
/// collapsible file per changed path, real syntax-highlighted hunks
/// (shiki's own real TextMate grammars, the same engine `RepoBrowsePage`'s
/// blob view already uses -- see `highlightLines`'s own doc for how a
/// whole hunk's old-side/new-side snippet is highlighted once and split
/// by line, rather than each line highlighted in isolation).
export function DiffView({ diff }: { diff: MrDiff }) {
  return (
    <div className="flex flex-col gap-3">
      {diff.files.map((file) => (
        <FileDiffCard key={`${file.path}:${file.from ?? ""}`} file={file} />
      ))}
      {diff.files.length === 0 && <p className="py-6 text-center text-sm text-muted-foreground">No changes.</p>}
    </div>
  );
}

function FileDiffCard({ file }: { file: FileChange }) {
  const [collapsed, setCollapsed] = useState(false);
  const title = file.kind === "renamed" || file.kind === "copied" ? `${file.from} → ${file.path}` : file.path;

  return (
    <Card className="overflow-hidden p-0">
      <button
        type="button"
        onClick={() => setCollapsed((v) => !v)}
        className="flex w-full items-center gap-2 border-b bg-muted/30 px-3 py-2 text-left text-sm hover:bg-muted/50"
      >
        {collapsed ? <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" /> : <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />}
        <FileDiffIcon className="size-4 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate font-mono">{title}</span>
        {file.kind === "renamed" || file.kind === "copied" ? (
          <Badge variant="outline">
            {KIND_LABEL[file.kind]} · {file.similarity_percent}%
          </Badge>
        ) : (
          <Badge variant="outline">{KIND_LABEL[file.kind]}</Badge>
        )}
      </button>
      {!collapsed &&
        (file.is_binary ? (
          <div className="px-4 py-6 text-center text-sm text-muted-foreground">Binary file not shown.</div>
        ) : file.hunks.length === 0 ? (
          <div className="px-4 py-6 text-center text-sm text-muted-foreground">No content changes.</div>
        ) : (
          <HunkTable file={file} />
        ))}
    </Card>
  );
}

interface HighlightedHunk {
  oldLines: string[];
  newLines: string[];
}

function HunkTable({ file }: { file: FileChange }) {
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
          <HunkRows key={hunkIndex} hunk={hunk} highlighted={highlighted?.[hunkIndex]} />
        ))}
      </tbody>
    </table>
  );
}

function HunkRows({ hunk, highlighted }: { hunk: DiffHunk; highlighted?: HighlightedHunk }) {
  let oldNum = hunk.old_start;
  let newNum = hunk.new_start;
  let oldIdx = 0;
  let newIdx = 0;

  return (
    <Fragment>
      <tr className="bg-muted/40 text-muted-foreground">
        <td colSpan={3} className="px-2 py-1">
          @@ -{hunk.old_start},{hunk.old_lines} +{hunk.new_start},{hunk.new_lines} @@
        </td>
      </tr>
      {hunk.lines.map((line, lineIndex) => {
        const rowOldNum = line.kind !== "added" ? oldNum : null;
        const rowNewNum = line.kind !== "removed" ? newNum : null;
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
        return (
          <tr key={lineIndex} className={rowClass}>
            <td className="w-10 shrink-0 select-none px-2 text-right text-muted-foreground">{rowOldNum ?? ""}</td>
            <td className="w-10 shrink-0 select-none px-2 text-right text-muted-foreground">{rowNewNum ?? ""}</td>
            <td className="whitespace-pre px-2">
              <span className="mr-1 select-none text-muted-foreground">{marker}</span>
              {html !== undefined ? <span dangerouslySetInnerHTML={{ __html: html }} /> : <span>{line.content}</span>}
            </td>
          </tr>
        );
      })}
    </Fragment>
  );
}
