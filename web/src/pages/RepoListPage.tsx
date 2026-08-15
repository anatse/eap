import { useEffect, useMemo, useState } from "react";
import { AlertCircle, FolderGit2, RefreshCw, Search } from "lucide-react";
import { Link } from "react-router";
import { listRepos, type RepoSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

export function RepoListPage() {
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The backend returns repos in an arbitrary (id-ordered) sequence with
  // no pagination -- fine at API scale, but a flat unsorted list of a few
  // hundred repos (this project's own long-lived dev stand included) is
  // unusable to scan by eye. Sorted alphabetically and filterable
  // client-side -- found by hand: a real repo (this project's own source,
  // pushed for the Agent Gateway dogfood) was genuinely present in the
  // API response but effectively invisible in an unsorted 268-repo list.
  const [filter, setFilter] = useState("");
  const visibleRepos = useMemo(() => {
    const sorted = [...(repos ?? [])].sort((a, b) => a.path.localeCompare(b.path));
    const needle = filter.trim().toLowerCase();
    return needle ? sorted.filter((r) => r.path.toLowerCase().includes(needle)) : sorted;
  }, [repos, filter]);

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
        <>
          {repos.length > 8 && (
            <div className="relative mb-3">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                placeholder={`Find a repository… (${repos.length} total)`}
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                className="pl-8"
              />
            </div>
          )}
          <Card className="p-0">
            <ul className="divide-y">
              {visibleRepos.map((repo) => (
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
              {repos.length > 0 && visibleRepos.length === 0 && (
                <li className="px-4 py-6 text-center text-sm text-muted-foreground">No repository matches "{filter}".</li>
              )}
            </ul>
          </Card>
        </>
      )}
    </div>
  );
}
