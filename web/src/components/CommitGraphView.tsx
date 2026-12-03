import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getCommitGraph, type CommitGraphNode } from "@/api";
import { CommitGraph } from "@/components/CommitGraph";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

const INITIAL_LIMIT = 150;
const EXPANDED_LIMIT = 600;

/// Backlog item 10 (tasks/impove_05_09.md): the data-fetching half of the
/// branch/commit network graph, embedded as `CommitHistoryPage`'s own
/// "Graph" view (user-reported: a separate top-level nav item read as an
/// unrelated feature to the history it's actually drawing). `GET
/// /repos/{id}/commit-graph` merges every branch/tag tip into one walk,
/// so this deliberately ignores whatever `ref` the list view has
/// selected -- see that endpoint's own doc for why there's no cursor:
/// "show more" just re-fetches with a bigger `limit`, a real superset of
/// the same deterministic walk.
export function CommitGraphView({ repoId, repoName }: { repoId: string; repoName: string }) {
  const { t } = useTranslation();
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

  if (loading) {
    return (
      <div className="flex flex-col gap-2">
        {[...Array(8)].map((_, i) => (
          <Skeleton key={i} className="h-9 w-full rounded-lg" />
        ))}
      </div>
    );
  }

  if (error) {
    return (
      <Alert variant="destructive" className="mb-4">
        <AlertDescription>{error}</AlertDescription>
      </Alert>
    );
  }

  return (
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
  );
}
