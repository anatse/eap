import { useEffect, useMemo, useState } from "react";
import { Download } from "lucide-react";
import { getBlobRaw, isNotFound } from "@/api";
import { formatSize } from "@/lib/format";
import { findPreviewer } from "@/lib/previewRegistry";
import { PreviewErrorBoundary } from "@/lib/previewViewers";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-20: replaces `RepoBrowsePage`'s old static "Binary file — no
/// preview available." wall. Looks the path up in the extensible
/// preview registry (`previewRegistry.tsx`); when a match exists, fetches
/// the real raw bytes (`GET .../blob/raw`) and renders the matching
/// viewer. When nothing matches (or the viewer throws), falls back to
/// the same honest message the old wall always showed -- now paired
/// with a real download link, since the raw-bytes route this task added
/// makes one possible for the first time.
export function BlobPreview({ repoId, path, rref, size }: { repoId: string; path: string; rref: string; size: number }) {
  const entry = useMemo(() => findPreviewer(path), [path]);
  const [blob, setBlob] = useState<Blob | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!entry) return;
    let cancelled = false;
    setBlob(null);
    setError(null);
    getBlobRaw(repoId, path, rref)
      .then((result) => {
        if (cancelled) return;
        if (isNotFound(result)) setError(result.reason);
        else setBlob(result);
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [entry, repoId, path, rref]);

  async function download() {
    const result = await getBlobRaw(repoId, path, rref);
    if (isNotFound(result)) return;
    const url = URL.createObjectURL(result);
    const a = document.createElement("a");
    a.href = url;
    a.download = path.split("/").pop() || path;
    a.click();
    URL.revokeObjectURL(url);
  }

  if (!entry || error) {
    return (
      <Card className="overflow-hidden p-0">
        <div className="flex flex-col items-center gap-3 px-4 py-6 text-center text-sm text-muted-foreground">
          <p>{error ?? `Binary file (${formatSize(size)}) — no preview available.`}</p>
          <Button variant="outline" size="sm" onClick={() => void download()}>
            <Download className="size-3.5" />
            Download
          </Button>
        </div>
      </Card>
    );
  }

  if (!blob) return <Skeleton className="h-[40vh] w-full rounded-md" />;

  const { Viewer } = entry;
  return (
    <PreviewErrorBoundary>
      <Viewer blob={blob} />
    </PreviewErrorBoundary>
  );
}
