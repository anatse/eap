import { useEffect, useState } from "react";
import { AlertCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router";
import { getCommitDiff, listCheckRuns, type CheckRunInfo, type CommitDiff } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { CheckRunsPanel } from "@/components/CheckRunsPanel";
import { DiffView } from "@/components/DiffView";
import { LinkedCommitMessage } from "@/components/LinkedCommitMessage";
import { RationalePanel } from "@/components/RationalePanel";

/// UI-2d: a real, standalone view of one commit's own diff -- commit
/// rows (`CommitHistoryPage`, the MR Commits tab, the MR Activity feed)
/// were plain text, no way to see what a commit actually changed.
/// Reuses `DiffView` directly (its
/// own `diff` prop only ever reads `.files`, so `CommitDiff`'s
/// `{oid, parent_oid, files}` shape works unmodified) without an `mrId`,
/// so comments fall back to `listComments(repoId, sha)` -- exactly right
/// for one specific historical commit, not an MR's own moving range.
export function CommitDiffPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "", sha = "" } = useParams<{ repoId: string; sha: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [diff, setDiff] = useState<CommitDiff | null>(null);
  const [checkRuns, setCheckRuns] = useState<CheckRunInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setDiff(null);
    setCheckRuns(null);
    setError(null);
    getCommitDiff(repoId, sha)
      .then(setDiff)
      .catch((e: unknown) => setError(String(e)));
    // UI-10 (`tasks/new_features_plan.md`): the same real
    // `GET .../commits/{sha}/check-runs` route `MergeRequestDetailPage`
    // already calls for an MR's own source tip -- wired here too now
    // that NF-6 makes `validate_proposed_change` post to it, so a
    // sandbox result is visible on *any* commit, not only one that
    // happens to be an MR's current tip. A separate request from the
    // diff itself, not blocking it -- a check-runs fetch failure
    // shouldn't hide a diff that loaded fine.
    listCheckRuns(repoId, sha)
      .then(setCheckRuns)
      .catch(() => setCheckRuns([]));
  }, [repoId, sha]);

  return (
    // GitVerse-style full-width layout (user-requested) -- a diff view is
    // exactly the case a fixed centered column hurts most (long lines,
    // side-by-side hunks), matching RepoBrowsePage's identical change.
    <div className="px-6 py-8">
      <Breadcrumb className="mb-4">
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
            <BreadcrumbLink asChild>
              <Link to={`/repos/${repoId}/commits`} state={{ repoPath: repoName }}>
                {t("repo_nav.history")}
              </Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage className="font-mono">{sha.slice(0, 7)}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {diff === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-24 w-full rounded-lg" />
          ))}
        </div>
      )}

      {/* "Наброски" idea #3: the commit's own full message -- previously
          this page showed only the diff, with no way to read anything
          past the subject line other than checking out the commit by
          hand. `subject`/`body` split on the first newline, the same
          real convention `git log`'s own default format uses. */}
      {diff &&
        (() => {
          const [subject, ...rest] = diff.commit.message.split("\n");
          const body = rest.join("\n").trim();
          return (
            <Card className="mb-4 flex flex-col gap-2 p-4">
              <div className="text-sm font-medium">
                <LinkedCommitMessage repoId={repoId} sha={diff.oid} text={subject ?? ""} />
              </div>
              {body && <p className="whitespace-pre-wrap font-mono text-xs text-muted-foreground">{body}</p>}
              <p className="text-xs text-muted-foreground">
                {diff.commit.author.name} &lt;{diff.commit.author.email}&gt; · {new Date(diff.commit.author_time).toLocaleString(i18n.language)}
              </p>
            </Card>
          );
        })()}

      {/* UI-10: shown only once there's something real to say -- most
          historical commits were never validated, and an empty "No
          checks reported" panel on every one of them would be noise,
          not signal. */}
      {checkRuns && checkRuns.length > 0 && (
        <div className="mb-4">
          <CheckRunsPanel checkRuns={checkRuns} />
        </div>
      )}

      {diff && <RationalePanel repoId={repoId} sha={diff.oid} />}

      {diff && (
        <Alert className="mb-4">
          <AlertDescription>{t("commit_diff_page.comments_only_in_mr")}</AlertDescription>
        </Alert>
      )}

      {diff && <DiffView diff={diff} repoId={repoId} sha={diff.oid} checkRuns={checkRuns} />}
    </div>
  );
}
