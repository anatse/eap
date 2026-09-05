import { useEffect, useState } from "react";
import { AlertCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router";
import { getCommitGraph, type CommitGraphNode } from "@/api";
import { CommitGraph } from "@/components/CommitGraph";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

const INITIAL_LIMIT = 150;
const EXPANDED_LIMIT = 600;

/// Backlog item 10 (tasks/impove_05_09.md): a Bitbucket-style branch/commit
/// network graph for a repository -- data from `GET /repos/{id}/commit-graph`
/// (every branch/tag tip merged into one walk), layout and drawing from
/// `CommitGraph`. No cursor pagination (see that endpoint's own doc): "show
/// more" simply re-fetches with a bigger `limit`, which is a real superset
/// of the same deterministic walk, not a page 2 to stitch on.
export function RepoGraphPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [commits, setCommits] = useState<CommitGraphNode[]>([]);
  const [truncated, setTruncated] = useState(false);
  const [limit, setLimit] = useState(INITIAL_LIMIT);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    getCommitGraph(repoId, limit)
      .then((page) => {
        if (cancelled) return;
        setCommits(page.commits);
        setTruncated(page.truncated);
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, limit]);

  return (
    <div className="mx-auto max-w-5xl px-4 py-8">
      <div className="mb-4">
        <Breadcrumb>
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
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
              <BreadcrumbPage>{t("repo_graph_page.title")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loading && (
        <div className="flex flex-col gap-2">
          {[...Array(8)].map((_, i) => (
            <Skeleton key={i} className="h-9 w-full rounded-lg" />
          ))}
        </div>
      )}

      {!loading && !error && (
        <>
          {truncated && (
            <Alert className="mb-4">
              <AlertDescription>{t("repo_graph_page.truncated_notice", { count: commits.length })}</AlertDescription>
            </Alert>
          )}
          <Card className="overflow-x-auto p-0">
            {commits.length === 0 ? (
              <p className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_graph_page.no_commits_yet")}</p>
            ) : (
              <CommitGraph repoId={repoId} repoName={repoName} commits={commits} />
            )}
          </Card>
          {truncated && limit < EXPANDED_LIMIT && (
            <div className="mt-4 flex justify-center">
              <Button variant="outline" onClick={() => setLimit(EXPANDED_LIMIT)}>
                {t("repo_graph_page.load_more")}
              </Button>
            </div>
          )}
        </>
      )}
    </div>
  );
}
