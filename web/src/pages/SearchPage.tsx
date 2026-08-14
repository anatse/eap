import { useEffect, useState } from "react";
import { AlertCircle, FolderGit2, Search as SearchIcon } from "lucide-react";
import { Link, useSearchParams } from "react-router";
import { listRepos, searchCommits, type CommitHit, type RepoSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-6: code search over `GET /search/commits` -- real tantivy-backed
/// commit search, ACL-filtered per-hit server-side (`search_api.rs`'s
/// own doc), so every row shown here is already something this caller
/// could `git clone` and read for themselves.
export function SearchPage() {
  const [searchParams, setSearchParams] = useSearchParams();
  const q = searchParams.get("q") ?? "";
  const [input, setInput] = useState(q);
  const [hits, setHits] = useState<CommitHit[] | null>(null);
  const [repos, setRepos] = useState<Map<string, string>>(new Map());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Repo paths aren't part of a search hit (just `repo_id`) -- fetched
  // once so results can show a real repo name/link instead of a bare
  // UUID, the same friendly-name pattern every other page already uses.
  useEffect(() => {
    listRepos()
      .then((all: RepoSummary[]) => setRepos(new Map(all.map((r) => [r.id, r.path]))))
      .catch(() => setRepos(new Map()));
  }, []);

  useEffect(() => {
    setInput(q);
    if (!q.trim()) {
      setHits(null);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    searchCommits(q)
      .then((results) => {
        if (!cancelled) setHits(results);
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
  }, [q]);

  function submit() {
    setSearchParams(input.trim() ? { q: input.trim() } : {});
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <h1 className="mb-4 font-heading text-lg font-medium">Code search</h1>

      <div className="mb-4 flex gap-2">
        <div className="relative flex-1">
          <SearchIcon className="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && submit()}
            placeholder="Search commit messages…"
            className="pl-8"
          />
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loading && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {!loading && !error && q.trim() && hits && (
        <Card className="p-0">
          <ul className="divide-y">
            {hits.map((hit) => (
              <li key={`${hit.repo_id}:${hit.sha}`} className="px-4 py-3">
                <p className="text-sm whitespace-pre-wrap">{hit.message.split("\n")[0]}</p>
                <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
                  <Link
                    to={`/repos/${hit.repo_id}/commits`}
                    state={{ repoPath: repos.get(hit.repo_id) }}
                    className="inline-flex items-center gap-1 hover:text-foreground"
                  >
                    <FolderGit2 className="size-3.5" />
                    {repos.get(hit.repo_id) ?? `${hit.repo_id.slice(0, 8)}…`}
                  </Link>
                  <span className="font-mono">{hit.sha.slice(0, 7)}</span>
                  <span>
                    {hit.author_name} · {new Date(hit.author_time).toLocaleString()}
                  </span>
                </div>
              </li>
            ))}
            {hits.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">No matches.</li>}
          </ul>
        </Card>
      )}

      {!q.trim() && <p className="text-center text-sm text-muted-foreground">Search commit messages across every repository you can read.</p>}
    </div>
  );
}
