import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getCommitGraph, type CommitGraphNode } from "@/api";
import { BranchGraph } from "@/components/BranchGraph";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

const INITIAL_LIMIT = 400;
const EXPANDED_LIMIT = 1000;

/// Backlog item 10 (tasks/impove_05_09.md, user-reported follow-up): data
/// fetching for the simplified branch graph (`BranchGraph`'s own doc) --
/// a larger default `limit` than the commit graph's own view: finding
/// each branch's real fork point tends to need deeper history than
/// showing recent commit activity does, since a long-lived branch can
/// diverge from `main` many commits back.
export function BranchGraphView({ repoId }: { repoId: string }) {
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
        {[...Array(6)].map((_, i) => (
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
        <BranchGraph commits={commits} />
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
