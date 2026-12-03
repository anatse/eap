import { useEffect, useState } from "react";
import { useLocation } from "react-router";
import { getRepo } from "@/api";

/// User-reported (2026-09-08): "в какой-то момент в хлебных крошках
/// теряется название репозитория и остаётся только uuid" -- traced to
/// every `/repos/:repoId/*` page except `RepoBrowsePage` computing its
/// breadcrumb name as `location.state.repoPath ?? \`${repoId.slice(0, 8)}…\`
/// with no recovery path: a direct link, a refresh, or browser back/forward
/// (none of which carry router state) strands the breadcrumb on the
/// truncated id placeholder forever, even though the real name is one
/// `GET /repos/{id}` away. `RepoBrowsePage` already fixed this for itself
/// (retry once after a transient failure, `console.error` instead of
/// silently swallowing a persistent one) -- this hook is that same fix
/// lifted out so every other repo-scoped page shares it instead of
/// repeating the one-liner that never learned to recover.
///
/// Deliberately name-only: `RepoBrowsePage` also needs `org_id` for its
/// clone-URL dialog and keeps that lookup local rather than growing this
/// hook's return shape for a need only one caller has.
export function useRepoDisplayName(repoId: string): string {
  const location = useLocation();
  const statePath = (location.state as { repoPath?: string } | null)?.repoPath;
  const [fetchedPath, setFetchedPath] = useState<string | null>(null);

  useEffect(() => {
    if (statePath) return;
    let cancelled = false;
    const load = (isRetry: boolean) => {
      getRepo(repoId)
        .then((repo) => {
          if (!cancelled) setFetchedPath(repo.path);
        })
        .catch((error: unknown) => {
          if (cancelled) return;
          if (!isRetry) {
            setTimeout(() => {
              if (!cancelled) load(true);
            }, 1500);
            return;
          }
          console.error(`failed to load repository ${repoId} for the breadcrumb`, error);
        });
    };
    load(false);
    return () => {
      cancelled = true;
    };
  }, [repoId, statePath]);

  return statePath ?? fetchedPath ?? `${repoId.slice(0, 8)}…`;
}
