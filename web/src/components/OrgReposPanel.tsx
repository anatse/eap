import { useEffect, useState } from "react";
import { AlertCircle, ChevronDown, ChevronRight, FolderGit2, ShieldCheck } from "lucide-react";
import { listRepos, type RepoSummary } from "@/api";
import { BranchProtectionPanel } from "@/components/BranchProtectionPanel";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";

/// Repositories in this org, each expandable into its own branch-
/// protection rules. No dedicated "repos in org X" endpoint exists (a
/// deliberate, named scope limit -- see `ui-workstream.md`'s own UI-3c
/// row) -- reuses `GET /repos` (every repo the caller may read) and
/// filters client-side by `org_id`, the same "no new endpoint, real
/// scope limit" shape UI-1c's own friendly-repo-name fallback already
/// used.
export function OrgReposPanel({ orgId }: { orgId: string }) {
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expandedId, setExpandedId] = useState<string | null>(null);

  useEffect(() => {
    listRepos()
      .then((all) => setRepos(all.filter((r) => r.org_id === orgId)))
      .catch((e: unknown) => setError(String(e)));
  }, [orgId]);

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">Repositories</h2>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {repos === null && !error && (
        <div className="flex flex-col gap-1.5">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-8 w-full" />
          ))}
        </div>
      )}

      {repos && (
        <ul className="divide-y rounded-lg border">
          {repos.map((repo) => (
            <li key={repo.id}>
              <button
                type="button"
                onClick={() => setExpandedId((id) => (id === repo.id ? null : repo.id))}
                className="flex w-full items-center gap-2 px-3 py-2 text-left text-sm hover:bg-muted/50"
              >
                {expandedId === repo.id ? (
                  <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                ) : (
                  <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                )}
                <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                <span className="min-w-0 flex-1 truncate font-mono">{repo.path}</span>
                <ShieldCheck className="size-3.5 shrink-0 text-muted-foreground" />
              </button>
              {expandedId === repo.id && <BranchProtectionPanel repoId={repo.id} />}
            </li>
          ))}
          {repos.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">No repositories in this org.</li>}
        </ul>
      )}
    </div>
  );
}
