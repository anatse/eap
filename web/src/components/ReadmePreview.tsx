import { useEffect, useState } from "react";
import { getBlob, isNotFound, type BlobContent, type TreeEntry } from "@/api";
import { Card } from "@/components/ui/card";
import { Markdown } from "@/components/Markdown";
import { Skeleton } from "@/components/ui/skeleton";

/// GitHub's own convention: browsing a directory with nothing else
/// selected shows that directory's own README rendered right below the
/// file listing, or a plain "no README" notice when it doesn't have one
/// -- found live, reported directly: this repo's own tree view showed
/// neither, just the flat listing. Case-insensitive match (`Readme.md`,
/// `README.MD`, ...), same tolerance a real filesystem's own case
/// sensitivity (or lack of it) already forces GitHub to have.
export function ReadmePreview({ repoId, repoPath, path, refName, entries }: { repoId: string; repoPath: string; path: string; refName: string; entries: TreeEntry[] }) {
  const readmeName = entries.find((e) => !e.is_dir && !e.is_submodule && /^readme\.md$/i.test(e.name))?.name;
  const [blob, setBlob] = useState<BlobContent | "none" | null>(readmeName ? null : "none");

  useEffect(() => {
    if (!readmeName) {
      setBlob("none");
      return;
    }
    let cancelled = false;
    setBlob(null);
    const readmePath = path ? `${path}/${readmeName}` : readmeName;
    getBlob(repoId, readmePath, refName)
      .then((result) => {
        if (!cancelled) setBlob(isNotFound(result) ? "none" : result);
      })
      .catch(() => {
        if (!cancelled) setBlob("none");
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, path, refName, readmeName]);

  if (blob === "none") {
    return <Card className="mt-4 p-6 text-center text-sm text-muted-foreground">This directory does not have a README.md.</Card>;
  }
  if (blob === null) {
    return <Skeleton className="mt-4 h-32 w-full rounded-lg" />;
  }
  if (blob.is_binary || blob.content === undefined) {
    return null;
  }

  return (
    <Card className="mt-4 overflow-hidden p-0">
      <div className="border-b bg-muted/30 px-4 py-2 text-sm font-medium">{readmeName}</div>
      <Markdown className="p-4" repoId={repoId} repoPath={repoPath} basePath={path} refName={refName}>{blob.content}</Markdown>
    </Card>
  );
}
