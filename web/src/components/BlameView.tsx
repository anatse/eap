import { useEffect, useState } from "react";
import { getBlame, type BlameLine } from "@/api";
import { Skeleton } from "@/components/ui/skeleton";

/// Full-file blame for `path` at `ref` -- one row per line, with the
/// commit/author gutter shown only on the first line of each run of
/// consecutive lines from the same commit (the same collapsing real
/// `git blame` and GitHub's own blame view both do, rather than
/// repeating identical attribution on every single line).
export function BlameView({ repoId, path, refName }: { repoId: string; path: string; refName: string }) {
  const [lines, setLines] = useState<BlameLine[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLines(null);
    setError(null);
    getBlame(repoId, path, refName)
      .then((result) => {
        if (!cancelled) setLines(result ?? []);
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, path, refName]);

  if (error) {
    return <div className="px-4 py-6 text-sm text-destructive">{error}</div>;
  }

  if (lines === null) {
    return (
      <div className="flex flex-col gap-1.5 p-4">
        {[...Array(8)].map((_, i) => (
          <Skeleton key={i} className="h-5 w-full" />
        ))}
      </div>
    );
  }

  return (
    <div className="overflow-x-auto text-sm">
      <table className="w-full border-collapse">
        <tbody>
          {lines.map((line, i) => {
            const showMeta = i === 0 || lines[i - 1].oid !== line.oid;
            return (
              <tr key={line.line_number} className="align-top">
                <td className="w-72 max-w-72 border-r bg-muted/30 px-3 py-0.5 align-top text-xs text-muted-foreground">
                  {showMeta && (
                    <span className="flex items-center gap-1.5 truncate" title={line.summary}>
                      <span className="font-mono">{line.oid.slice(0, 7)}</span>
                      <span className="truncate">{line.author.name}</span>
                    </span>
                  )}
                </td>
                <td className="select-none px-2 py-0.5 text-right text-xs text-muted-foreground">{line.line_number}</td>
                <td className="w-full px-2 py-0.5">
                  <pre className="whitespace-pre font-mono">{line.content}</pre>
                </td>
              </tr>
            );
          })}
          {lines.length === 0 && (
            <tr>
              <td colSpan={3} className="px-4 py-6 text-center text-muted-foreground">
                This file is empty.
              </td>
            </tr>
          )}
        </tbody>
      </table>
    </div>
  );
}
