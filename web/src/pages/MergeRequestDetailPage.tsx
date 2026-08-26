import { useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, CircleDot, GitCommitHorizontal, GitMerge, Layers, Loader2, MessageSquare, XCircle } from "lucide-react";
import { Link, useLocation, useParams, useSearchParams } from "react-router";
import {
  closeMergeRequest,
  getMergeRequest,
  getMrComments,
  getMrCommits,
  getMrDiff,
  listCheckRuns,
  listReviews,
  markMergeRequestReady,
  mergeMergeRequest,
  submitReview,
  type CheckRunInfo,
  type CommitComment,
  type CommitInfo,
  type MergeRequestDetail,
  type MrDiff,
  type MrReviewInfo,
} from "@/api";
import { CheckRunsPanel } from "@/components/CheckRunsPanel";
import { DiffView } from "@/components/DiffView";
import { LinkedCommitMessage } from "@/components/LinkedCommitMessage";
import { Markdown } from "@/components/Markdown";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

const STATUS_VARIANT: Record<string, "default" | "outline" | "secondary" | "destructive"> = {
  open: "default",
  merged: "secondary",
  closed: "destructive",
};

const CHECK_ICON: Record<string, React.ReactNode> = {
  success: <CheckCircle2 className="size-3.5 text-green-600" />,
  failure: <XCircle className="size-3.5 text-red-600" />,
};

const TABS = ["overview", "diff", "commits", "builds"] as const;
type Tab = (typeof TABS)[number];

function firstLine(message: string): string {
  return message.split("\n")[0];
}

export function MergeRequestDetailPage() {
  const { repoId = "", mrId = "" } = useParams<{ repoId: string; mrId: string }>();
  const location = useLocation();
  const [searchParams, setSearchParams] = useSearchParams();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;
  const activeTab: Tab = (TABS as readonly string[]).includes(searchParams.get("tab") ?? "") ? (searchParams.get("tab") as Tab) : "overview";

  const [mr, setMr] = useState<MergeRequestDetail | null>(null);
  const [diff, setDiff] = useState<MrDiff | null>(null);
  const [reviews, setReviews] = useState<MrReviewInfo[] | null>(null);
  const [commits, setCommits] = useState<CommitInfo[] | null>(null);
  const [comments, setComments] = useState<CommitComment[] | null>(null);
  const [checkRuns, setCheckRuns] = useState<CheckRunInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionPending, setActionPending] = useState(false);
  const [reviewPending, setReviewPending] = useState(false);

  async function load() {
    setError(null);
    try {
      const [mrData, reviewsData, commitsData, commentsData] = await Promise.all([
        getMergeRequest(repoId, mrId),
        listReviews(repoId, mrId),
        getMrCommits(repoId, mrId),
        getMrComments(repoId, mrId),
      ]);
      setMr(mrData);
      setReviews(reviewsData);
      setCommits(commitsData);
      setComments(commentsData);
      const diffData = await getMrDiff(repoId, mrId);
      setDiff(diffData);
      setCheckRuns(await listCheckRuns(repoId, diffData.source_oid));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, mrId]);

  async function runAction(action: () => Promise<unknown>) {
    setActionPending(true);
    setActionError(null);
    try {
      await action();
      // Re-fetch the full detail response, not just the mutation's own
      // return value -- a merge also retargets this MR's own stacked
      // children (their `target_branch` moves), which only the detail
      // route's own fresh `children` list reflects.
      setMr(await getMergeRequest(repoId, mrId));
      // A merge/close changes what `getMrDiff`/`getMrCommits`/
      // `getMrComments` resolve (the target branch tip moves, or a
      // fork/no-op range starts applying) -- without this, the Diff/
      // Commits/Activity tabs kept showing stale content even though
      // the status badge and action buttons above had already updated
      // correctly.
      const [diffData, commitsData, commentsData] = await Promise.all([getMrDiff(repoId, mrId), getMrCommits(repoId, mrId), getMrComments(repoId, mrId)]);
      setDiff(diffData);
      setCommits(commitsData);
      setComments(commentsData);
      setCheckRuns(await listCheckRuns(repoId, diffData.source_oid));
    } catch (e) {
      setActionError(String(e));
    } finally {
      setActionPending(false);
    }
  }

  async function submit(state: "approved" | "changes_requested") {
    setReviewPending(true);
    setActionError(null);
    try {
      await submitReview(repoId, mrId, state);
      setReviews(await listReviews(repoId, mrId));
    } catch (e) {
      setActionError(String(e));
    } finally {
      setReviewPending(false);
    }
  }

  function selectTab(tab: Tab) {
    setSearchParams(tab === "overview" ? {} : { tab }, { state: location.state });
  }

  return (
    // GitVerse-style full-width layout (user-requested) -- the Diff tab's
    // own hunks are the same long-line/wide-content case RepoBrowsePage's
    // identical change addresses; the Overview/Commits/Activity tabs ride
    // along rather than getting their own separate width.
    <div className="px-6 py-8">
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/">Repositories</Link>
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
              <Link to={`/repos/${repoId}/merge-requests`} state={{ repoPath: repoName }}>
                Merge requests
              </Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage>{mr?.title ?? "…"}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {!mr && !error && <Skeleton className="mb-4 h-24 w-full" />}

      {mr && (
        <>
          <div className="mb-4 flex items-start justify-between gap-4">
            <div className="min-w-0">
              <h1 className="text-lg font-medium">
                {mr.title} {mr.is_draft && <span className="text-sm font-normal text-muted-foreground">(draft)</span>}
              </h1>
              <p className="mt-1 font-mono text-xs text-muted-foreground">
                {mr.author_subject} wants to merge <span className="font-medium">{mr.source_branch}</span> into{" "}
                <span className="font-medium">{mr.target_branch}</span>
              </p>
              {mr.stacked_on && (
                <p className="mt-1 flex items-center gap-1.5 text-xs text-muted-foreground">
                  <Layers className="size-3" />
                  Stacked on{" "}
                  <Link to={`/repos/${repoId}/merge-requests/${mr.stacked_on.id}`} className="font-medium underline underline-offset-2">
                    {mr.stacked_on.title}
                  </Link>
                  <Badge variant={STATUS_VARIANT[mr.stacked_on.status] ?? "outline"} className="text-[10px]">
                    {mr.stacked_on.status}
                  </Badge>
                  {mr.stacked_on.status === "closed" && <span>-- its base branch was abandoned without merging</span>}
                </p>
              )}
            </div>
            <Badge variant={STATUS_VARIANT[mr.status] ?? "outline"} className="shrink-0">
              {mr.status}
            </Badge>
          </div>

          {mr.children.length > 0 && (
            <Card className="mb-4 p-3">
              <p className="mb-2 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                <Layers className="size-3" />
                Stack
              </p>
              <ul className="flex flex-col gap-1.5">
                {mr.children.map((child) => (
                  <li key={child.id} className="flex items-center gap-2 text-sm">
                    <Link to={`/repos/${repoId}/merge-requests/${child.id}`} className="font-medium underline underline-offset-2">
                      {child.title}
                    </Link>
                    <Badge variant={STATUS_VARIANT[child.status] ?? "outline"} className="text-[10px]">
                      {child.status}
                    </Badge>
                    <span className="font-mono text-xs text-muted-foreground">{child.source_branch}</span>
                  </li>
                ))}
              </ul>
            </Card>
          )}

          {actionError && (
            <Alert variant="destructive" className="mb-4">
              <AlertDescription>{actionError}</AlertDescription>
            </Alert>
          )}

          {mr.status === "open" && (
            <div className="mb-4 flex gap-2">
              {mr.is_draft && (
                <Button size="sm" variant="outline" disabled={actionPending} onClick={() => void runAction(() => markMergeRequestReady(repoId, mrId))}>
                  Mark ready
                </Button>
              )}
              <Button size="sm" disabled={actionPending || mr.is_draft} onClick={() => void runAction(() => mergeMergeRequest(repoId, mrId))}>
                <GitMerge className="size-3.5" />
                Merge
              </Button>
              <Button size="sm" variant="outline" disabled={actionPending} onClick={() => void runAction(() => closeMergeRequest(repoId, mrId))}>
                Close
              </Button>
            </div>
          )}

          <Tabs value={activeTab} onValueChange={(v) => selectTab(v as Tab)}>
            <TabsList variant="line" className="mb-4 border-b">
              <TabsTrigger value="overview">Overview</TabsTrigger>
              <TabsTrigger value="diff">Diff{diff && diff.files.length > 0 ? ` (${diff.files.length})` : ""}</TabsTrigger>
              <TabsTrigger value="commits">Commits{commits && commits.length > 0 ? ` (${commits.length})` : ""}</TabsTrigger>
              <TabsTrigger value="builds">Builds{checkRuns && checkRuns.length > 0 ? ` (${checkRuns.length})` : ""}</TabsTrigger>
            </TabsList>

            <TabsContent value="overview">
              <OverviewTab
                repoId={repoId}
                mr={mr}
                reviews={reviews}
                commits={commits}
                comments={comments}
                checkRuns={checkRuns}
                reviewPending={reviewPending}
                onReview={(state) => void submit(state)}
              />
            </TabsContent>

            <TabsContent value="diff">
              {diff === null && !error && (
                <div className="flex flex-col gap-2">
                  {[...Array(2)].map((_, i) => (
                    <Skeleton key={i} className="h-24 w-full rounded-lg" />
                  ))}
                </div>
              )}
              {diff && <DiffView diff={diff} repoId={repoId} mrId={mrId} sha={diff.source_oid} checkRuns={checkRuns} />}
            </TabsContent>

            <TabsContent value="commits">
              <CommitsTab repoId={repoId} commits={commits} />
            </TabsContent>

            <TabsContent value="builds">
              <CheckRunsPanel checkRuns={checkRuns} />
            </TabsContent>
          </Tabs>
        </>
      )}
    </div>
  );
}

/// One event in the unified Activity feed (UI-4i) -- a commit pushed, a
/// comment left, a check-run reported, or a review submitted. Every
/// event already has a real timestamp of its own; this just tags each
/// with a common `at` so the four real data sources (`getMrCommits`,
/// `getMrComments`, `listCheckRuns`, `listReviews` -- every one an
/// existing UI-4/UI-5 primitive) can be merged into one chronological
/// list, oldest first, the same reading order GitHub's own PR
/// "Conversation" timeline uses -- rather than split across separate
/// tabs by kind, with no way to see how they actually interleaved.
type ActivityEvent =
  | { kind: "commit"; at: string; commit: CommitInfo }
  | { kind: "comment"; at: string; comment: CommitComment }
  | { kind: "check"; at: string; check: CheckRunInfo }
  | { kind: "review"; at: string; review: MrReviewInfo };

function buildActivity(
  commits: CommitInfo[] | null,
  comments: CommitComment[] | null,
  checkRuns: CheckRunInfo[] | null,
  reviews: MrReviewInfo[] | null,
): ActivityEvent[] | null {
  if (commits === null || comments === null || checkRuns === null || reviews === null) return null;
  const events: ActivityEvent[] = [
    ...commits.map((commit): ActivityEvent => ({ kind: "commit", at: commit.author_time, commit })),
    ...comments.map((comment): ActivityEvent => ({ kind: "comment", at: comment.created_at, comment })),
    ...checkRuns.map((check): ActivityEvent => ({ kind: "check", at: check.created_at, check })),
    ...reviews.map((review): ActivityEvent => ({ kind: "review", at: review.submitted_at, review })),
  ];
  events.sort((a, b) => new Date(a.at).getTime() - new Date(b.at).getTime());
  return events;
}

function OverviewTab({
  repoId,
  mr,
  reviews,
  commits,
  comments,
  checkRuns,
  reviewPending,
  onReview,
}: {
  repoId: string;
  mr: MergeRequestDetail;
  reviews: MrReviewInfo[] | null;
  commits: CommitInfo[] | null;
  comments: CommitComment[] | null;
  checkRuns: CheckRunInfo[] | null;
  reviewPending: boolean;
  onReview: (state: "approved" | "changes_requested") => void;
}) {
  const activity = buildActivity(commits, comments, checkRuns, reviews);

  return (
    <div className="flex flex-col gap-4">
      <Card className="p-4">
        <h2 className="mb-2 text-sm font-medium">Description</h2>
        {mr.description ? <p className="whitespace-pre-wrap text-sm">{mr.description}</p> : <p className="text-sm text-muted-foreground">No description.</p>}
      </Card>

      <Card className="p-4">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="text-sm font-medium">Activity</h2>
          <div className="flex gap-2">
            <Button size="sm" variant="outline" disabled={reviewPending} onClick={() => onReview("approved")}>
              <CheckCircle2 className="size-3.5 text-green-600" />
              Approve
            </Button>
            <Button size="sm" variant="outline" disabled={reviewPending} onClick={() => onReview("changes_requested")}>
              <XCircle className="size-3.5 text-amber-600" />
              Request changes
            </Button>
          </div>
        </div>
        {activity === null && <Skeleton className="h-6 w-full" />}
        {activity && activity.length === 0 && <p className="text-sm text-muted-foreground">No activity yet.</p>}
        {activity && activity.length > 0 && (
          <ul className="flex flex-col gap-3">
            {activity.map((event) => (
              <ActivityRow key={`${event.kind}-${activityKey(event)}`} repoId={repoId} event={event} />
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}

function activityKey(event: ActivityEvent): string {
  switch (event.kind) {
    case "commit":
      return event.commit.oid;
    case "comment":
      return event.comment.id;
    case "check":
      return event.check.id;
    case "review":
      return event.review.id;
  }
}

function ActivityRow({ repoId, event }: { repoId: string; event: ActivityEvent }) {
  const at = new Date(event.at);

  if (event.kind === "commit") {
    return (
      <li className="flex items-start gap-2 text-sm">
        <GitCommitHorizontal className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <span>pushed </span>
          <Link to={`/repos/${repoId}/commits/${event.commit.oid}`} className="font-mono text-xs text-muted-foreground hover:underline">
            {event.commit.oid.slice(0, 7)}
          </Link>
          <span className="text-muted-foreground">
            {" "}
            — <LinkedCommitMessage repoId={repoId} sha={event.commit.oid} text={firstLine(event.commit.message)} linkTo={`/repos/${repoId}/commits/${event.commit.oid}`} />
          </span>
        </div>
        <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
          {at.toLocaleString()}
        </span>
      </li>
    );
  }

  if (event.kind === "comment") {
    return (
      <li className="flex items-start gap-2 text-sm">
        <MessageSquare className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <p className="mb-0.5">
            <span className="font-mono text-xs font-medium">{event.comment.author_subject}</span>
            {event.comment.file_path && (
              <span className="text-xs text-muted-foreground">
                {" "}
                commented on <span className="font-mono">{event.comment.file_path}:{event.comment.line}</span>
              </span>
            )}
          </p>
          <Markdown className="text-xs text-muted-foreground">{event.comment.body}</Markdown>
        </div>
        <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
          {at.toLocaleString()}
        </span>
      </li>
    );
  }

  if (event.kind === "check") {
    return (
      <li className="flex items-start gap-2 text-sm">
        {event.check.status !== "completed" ? (
          <Loader2 className="mt-0.5 size-3.5 shrink-0 animate-spin text-muted-foreground" />
        ) : (
          (CHECK_ICON[event.check.conclusion ?? ""] ?? <CircleDot className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />)
        )}
        <div className="min-w-0 flex-1">
          <span className="font-mono text-xs">{event.check.context}</span>
          <span className="text-muted-foreground"> reported {event.check.status === "completed" ? event.check.conclusion : event.check.status}</span>
        </div>
        <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
          {at.toLocaleString()}
        </span>
      </li>
    );
  }

  return (
    <li className="flex items-start gap-2 text-sm">
      {event.review.state === "approved" ? (
        <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-green-600" />
      ) : (
        <XCircle className="mt-0.5 size-3.5 shrink-0 text-amber-600" />
      )}
      <div className="min-w-0 flex-1">
        <span className="font-mono text-xs font-medium">{event.review.reviewer_subject}</span>
        <span className="text-muted-foreground">{event.review.state === "approved" ? " approved" : " requested changes"}</span>
      </div>
      <span className="shrink-0 text-xs text-muted-foreground" title={at.toISOString()}>
        {at.toLocaleString()}
      </span>
    </li>
  );
}

function CommitsTab({ repoId, commits }: { repoId: string; commits: CommitInfo[] | null }) {
  if (commits === null) {
    return (
      <div className="flex flex-col gap-2">
        {[...Array(3)].map((_, i) => (
          <Skeleton key={i} className="h-14 w-full rounded-lg" />
        ))}
      </div>
    );
  }

  return (
    <Card className="p-0">
      <ul className="divide-y">
        {commits.map((commit) => (
          // Not a single row-wide `<Link>` (UI-2d's original shape) --
          // `LinkedCommitMessage`'s own `linkTo` makes every non-reference
          // part of the message its own small real link to the commit
          // diff instead, matching `CommitHistoryPage`'s identical fix.
          <li key={commit.oid} className="flex items-start gap-3 px-4 py-3 hover:bg-muted/50">
            <GitCommitHorizontal className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm">
                <LinkedCommitMessage repoId={repoId} sha={commit.oid} text={firstLine(commit.message)} linkTo={`/repos/${repoId}/commits/${commit.oid}`} />
              </p>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {commit.author.name} committed {new Date(commit.author_time).toLocaleString()}
              </p>
            </div>
            <Link
              to={`/repos/${repoId}/commits/${commit.oid}`}
              aria-label={`View commit ${commit.oid}`}
              className="shrink-0 font-mono text-xs text-muted-foreground hover:underline"
            >
              {commit.oid.slice(0, 7)}
            </Link>
          </li>
        ))}
        {commits.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">No commits ahead of the target branch.</li>}
      </ul>
    </Card>
  );
}
