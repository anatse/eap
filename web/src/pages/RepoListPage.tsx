import { useEffect, useState } from "react";
import { AlertCircle, FolderGit2, RefreshCw } from "lucide-react";
import { Link } from "react-router";
import { listRepos, type RepoSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

export function RepoListPage() {
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      setRepos(await listRepos());
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }

  // Auto-loads once, same reasoning `App.tsx` used to have inline: a
  // signed-in user shouldn't have to ask for their own repo list by hand.
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="mx-auto max-w-2xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between">
        <h1 className="font-heading text-lg font-medium">Repositories</h1>
        <Button variant="outline" size="sm" onClick={() => void load()} disabled={loading}>
          <RefreshCw className={loading ? "animate-spin" : ""} />
          Refresh
        </Button>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loading && !repos && (
        <div className="flex flex-col gap-2">
          {[...Array(5)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {repos && (
        <Card className="p-0">
          <ul className="divide-y">
            {repos.map((repo) => (
              <li key={repo.id}>
                <Link
                  to={`/repos/${repo.id}/tree`}
                  state={{ repoPath: repo.path, orgId: repo.org_id }}
                  className="flex items-center gap-3 px-4 py-3 hover:bg-muted/50"
                >
                  <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                  <span className="truncate font-mono text-sm">{repo.path}</span>
                </Link>
              </li>
            ))}
            {repos.length === 0 && (
              <li className="px-4 py-6 text-center text-sm text-muted-foreground">No repositories yet.</li>
            )}
          </ul>
        </Card>
      )}
    </div>
  );
}
