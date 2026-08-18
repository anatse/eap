import { useEffect, useState } from "react";
import { AlertCircle } from "lucide-react";
import { Link, useLocation, useParams } from "react-router";
import { getCommitDiff, type CommitDiff } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Skeleton } from "@/components/ui/skeleton";
import { DiffView } from "@/components/DiffView";

/// UI-2d: a real, standalone view of one commit's own diff -- commit
/// rows (`CommitHistoryPage`, the MR Commits tab, the MR Activity feed)
/// were plain text, no way to see what a commit actually changed.
/// Reuses `DiffView` directly (its
/// own `diff` prop only ever reads `.files`, so `CommitDiff`'s
/// `{oid, parent_oid, files}` shape works unmodified) without an `mrId`,
/// so comments fall back to `listComments(repoId, sha)` -- exactly right
/// for one specific historical commit, not an MR's own moving range.
export function CommitDiffPage() {
  const { repoId = "", sha = "" } = useParams<{ repoId: string; sha: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [diff, setDiff] = useState<CommitDiff | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setDiff(null);
    setError(null);
    getCommitDiff(repoId, sha)
      .then(setDiff)
      .catch((e: unknown) => setError(String(e)));
  }, [repoId, sha]);

  return (
    // GitVerse-style full-width layout (user-requested) -- a diff view is
    // exactly the case a fixed centered column hurts most (long lines,
    // side-by-side hunks), matching RepoBrowsePage's identical change.
    <div className="px-6 py-8">
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/">Repositories</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                {repoName}
              </Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to={`/repos/${repoId}/commits`} state={{ repoPath: repoName }}>
                History
              </Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage className="font-mono">{sha.slice(0, 7)}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {diff === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-24 w-full rounded-lg" />
          ))}
        </div>
      )}

      {diff && <DiffView diff={diff} repoId={repoId} sha={diff.oid} />}
    </div>
  );
}
