import { useEffect, useState } from "react";
import { AlertCircle, ChevronDown, ChevronRight, ExternalLink, FolderGit2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { listRepos, type RepoSummary } from "@/api";
import { BranchProtectionPanel } from "@/components/BranchProtectionPanel";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";

/// Repositories in this org, each expandable into its own branch-
/// protection rules. `GET /repos?org_id=` is a real, indexed server-side
/// filter (closing UI-3c's own previously-named scope limit — this used
/// to fetch every repo the caller could read and filter client-side).
export function OrgReposPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expandedId, setExpandedId] = useState<string | null>(null);

  useEffect(() => {
    listRepos(orgId)
      .then(setRepos)
      .catch((e: unknown) => setError(String(e)));
  }, [orgId]);

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">{t("org_repos_panel.title")}</h2>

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
              <div className="flex items-center gap-2 px-3 py-2 text-sm hover:bg-muted/50">
                <button
                  type="button"
                  onClick={() => setExpandedId((id) => (id === repo.id ? null : repo.id))}
                  className="flex flex-1 items-center gap-2 text-left"
                >
                  {expandedId === repo.id ? (
                    <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                  ) : (
                    <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                  )}
                  <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1 truncate font-mono">{repo.path}</span>
                </button>
                <Link
                  to={`/repos/${repo.id}/tree`}
                  state={{ repoPath: repo.path, orgId: repo.org_id }}
                  title={t("org_repos_panel.browse_files")}
                  className="shrink-0 rounded p-1 text-muted-foreground hover:text-foreground"
                >
                  <ExternalLink className="size-3.5" />
                </Link>
              </div>
              {expandedId === repo.id && <BranchProtectionPanel repoId={repo.id} />}
            </li>
          ))}
          {repos.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">{t("org_repos_panel.no_repos")}</li>}
        </ul>
      )}
    </div>
  );
}
