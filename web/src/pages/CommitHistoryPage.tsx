import { useEffect, useState } from "react";
import { AlertCircle, GitCommitHorizontal } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams, useSearchParams } from "react-router";
import { getCommits, isNotFound, type CommitInfo } from "@/api";
import { LinkedCommitMessage } from "@/components/LinkedCommitMessage";
import { RefSwitcher } from "@/components/RefSwitcher";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

function firstLine(message: string): string {
  return message.split("\n")[0];
}

export function CommitHistoryPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const [searchParams, setSearchParams] = useSearchParams();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;
  const currentRef = searchParams.get("ref") ?? "";
  const refQuery = currentRef ? `?ref=${encodeURIComponent(currentRef)}` : "";

  const [commits, setCommits] = useState<CommitInfo[]>([]);
  const [nextCursor, setNextCursor] = useState<string | undefined>(undefined);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The backend's own real reason text for a 404 (e.g. "this repository
  // has no commits yet (HEAD is unborn)") -- a real, calm, expected
  // state (found via a real user report against a genuinely empty
  // repo), not the same thing as `error`, which is reserved for an
  // actual failure. Before this, `getCommits` threw unconditionally on
  // any 404, so this page had no way to distinguish the two and always
  // showed its generic destructive "Something went wrong" alert.
  const [notFoundReason, setNotFoundReason] = useState<string | null>(null);

  // A ref change is a new history, not a continuation -- reset and
  // refetch page one rather than appending onto the previous ref's list.
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setNotFoundReason(null);
    setCommits([]);
    setNextCursor(undefined);

    getCommits(repoId, { ref: currentRef })
      .then((page) => {
        if (cancelled) return;
        if (isNotFound(page)) {
          setNotFoundReason(page.reason);
        } else {
          setCommits(page.commits);
          setNextCursor(page.next_cursor);
        }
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
  }, [repoId, currentRef]);

  async function loadMore() {
    if (!nextCursor) return;
    setLoadingMore(true);
    try {
      const page = await getCommits(repoId, { ref: currentRef, cursor: nextCursor });
      // A 404 here would mean the cursor's own commit vanished between
      // page loads -- a real, if unlikely, failure worth surfacing as an
      // error rather than silently treating a mid-pagination 404 the
      // same as "never had any commits."
      if (isNotFound(page)) {
        setError(page.reason);
      } else {
        setCommits((prev) => [...prev, ...page.commits]);
        setNextCursor(page.next_cursor);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setLoadingMore(false);
    }
  }

  return (
    <div className="mx-auto max-w-4xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between gap-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree${refQuery}`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>{t("commit_history_page.history")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <div className="shrink-0">
          <RefSwitcher
            repoId={repoId}
            currentRef={currentRef}
            // See RepoBrowsePage's identical comment: `setSearchParams`
            // doesn't carry `location.state` forward on its own.
            onChange={(ref) => setSearchParams(ref ? { ref } : {}, { state: location.state })}
          />
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {notFoundReason && !error && (
        <Alert className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("commit_history_page.not_found")}</AlertTitle>
          <AlertDescription>{notFoundReason}</AlertDescription>
        </Alert>
      )}

      {loading && (
        <div className="flex flex-col gap-2">
          {[...Array(5)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {!loading && !error && !notFoundReason && (
        <Card className="p-0">
          <ul className="divide-y">
            {commits.map((commit) => (
              // Not a single row-wide `<Link>` (UI-2d's original shape) --
              // UI-8b's own task-reference links (real `<a>`s, inline
              // within the message) can't nest inside another `<a>`.
              // `LinkedCommitMessage`'s own `linkTo` instead makes every
              // non-reference part of the message its own small real link
              // to the same commit diff -- several sibling anchors, not
              // one wrapping one, so the whole row still reads and clicks
              // as "one clickable row" the way it did before UI-8b.
              <li key={commit.oid} className="flex items-start gap-3 px-4 py-3 hover:bg-muted/50">
                <GitCommitHorizontal className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm">
                    <LinkedCommitMessage
                      repoId={repoId}
                      sha={commit.oid}
                      text={firstLine(commit.message)}
                      linkTo={`/repos/${repoId}/commits/${commit.oid}`}
                      linkState={{ repoPath: repoName }}
                    />
                  </p>
                  <p className="mt-0.5 text-xs text-muted-foreground">
                    {commit.author.name} {t("commit_history_page.committed")} {new Date(commit.author_time).toLocaleString(i18n.language)}
                  </p>
                </div>
                <Link
                  to={`/repos/${repoId}/commits/${commit.oid}`}
                  state={{ repoPath: repoName }}
                  aria-label={t("commit_history_page.view_commit", { sha: commit.oid })}
                  className="shrink-0 font-mono text-xs text-muted-foreground hover:underline"
                >
                  {commit.oid.slice(0, 7)}
                </Link>
              </li>
            ))}
            {commits.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("commit_history_page.no_commits_yet")}</li>}
          </ul>
        </Card>
      )}

      {!loading && nextCursor && (
        <div className="mt-4 flex justify-center">
          <Button variant="outline" onClick={() => void loadMore()} disabled={loadingMore}>
            {loadingMore ? t("commit_history_page.loading") : t("commit_history_page.load_more")}
          </Button>
        </div>
      )}
    </div>
  );
}
