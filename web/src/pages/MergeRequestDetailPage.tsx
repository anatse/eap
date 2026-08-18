import { useEffect, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  CircleDot,
  ExternalLink,
  GitCommitHorizontal,
  GitMerge,
  Loader2,
  MessageSquare,
  XCircle,
} from "lucide-react";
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
  type MergeRequestInfo,
  type MrDiff,
  type MrReviewInfo,
} from "@/api";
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

/// `details_json` defaults to a bare `null` (see `ReportCheckRunRequest`'s
/// own `#[serde(default)]`) whenever a caller doesn't report any -- worth
/// hiding the "Details" toggle entirely rather than showing an expandable
/// panel for `null` or `{}`.
function hasDetails(v: unknown): boolean {
  if (v === null || v === undefined) return false;
  if (typeof v === "object") return Object.keys(v as object).length > 0;
  return true;
}

/// `details_json.summary` (the short, human-facing line a real reporter
/// sends -- e.g. Jenkinsfile.example's own `"build.sh passed"`/`"build.sh
/// exited non-zero"`, or `xtask clippy-report`'s real Markdown diagnostic
/// list) shown inline for every check, not just failures -- found live:
/// a real successful check-run's own summary was previously only
/// reachable by expanding the raw JSON, and only for failures at that,
/// so a passing build's own "what actually ran" was invisible.
/// `details_json` has no fixed shape (`report_check_run`'s own doc: a
/// reporter's free-form JSON), so this stays defensive rather than
/// assuming the field exists or is a string.
function getSummary(v: unknown): string | undefined {
  if (v !== null && typeof v === "object" && "summary" in v) {
    const s = (v as { summary: unknown }).summary;
    if (typeof s === "string" && s.length > 0) return s;
  }
  return undefined;
}

export function MergeRequestDetailPage() {
  const { repoId = "", mrId = "" } = useParams<{ repoId: string; mrId: string }>();
  const location = useLocation();
  const [searchParams, setSearchParams] = useSearchParams();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;
  const activeTab: Tab = (TABS as readonly string[]).includes(searchParams.get("tab") ?? "") ? (searchParams.get("tab") as Tab) : "overview";

  const [mr, setMr] = useState<MergeRequestInfo | null>(null);
  const [diff, setDiff] = useState<MrDiff | null>(null);
  const [reviews, setReviews] = useState<MrReviewInfo[] | null>(null);
  const [commits, setCommits] = useState<CommitInfo[] | null>(null);
  const [comments, setComments] = useState<CommitComment[] | null>(null);
  const [checkRuns, setCheckRuns] = useState<CheckRunInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionPending, setActionPending] = useState(false);
  const [reviewPending, setReviewPending] = useState(false);
  const [expandedCheck, setExpandedCheck] = useState<string | null>(null);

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

  async function runAction(action: () => Promise<MergeRequestInfo>) {
    setActionPending(true);
    setActionError(null);
    try {
      setMr(await action());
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
            </div>
            <Badge variant={STATUS_VARIANT[mr.status] ?? "outline"} className="shrink-0">
              {mr.status}
            </Badge>
          </div>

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
              <BuildsTab checkRuns={checkRuns} expandedCheck={expandedCheck} setExpandedCheck={setExpandedCheck} />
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
  mr: MergeRequestInfo;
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

function BuildsTab({
  checkRuns,
  expandedCheck,
  setExpandedCheck,
}: {
  checkRuns: CheckRunInfo[] | null;
  expandedCheck: string | null;
  setExpandedCheck: (updater: (prev: string | null) => string | null) => void;
}) {
  if (checkRuns === null) {
    return <Skeleton className="h-6 w-full" />;
  }
  if (checkRuns.length === 0) {
    return <p className="text-sm text-muted-foreground">No checks reported for this commit.</p>;
  }

  return (
    <Card className="p-4">
      <ul className="flex flex-col gap-3">
        {checkRuns.map((run) => {
          const summary = getSummary(run.details_json);
          const hasRawDetails = hasDetails(run.details_json);
          const expanded = expandedCheck === run.id;
          return (
            <li key={run.id} className="flex flex-col gap-1 text-sm">
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                {run.status !== "completed" ? (
                  <Loader2 className="size-3.5 animate-spin text-muted-foreground" />
                ) : (
                  (CHECK_ICON[run.conclusion ?? ""] ?? <CircleDot className="size-3.5 text-muted-foreground" />)
                )}
                <span className="font-mono">{run.context}</span>
                <span className="text-xs text-muted-foreground">{run.status === "completed" ? run.conclusion : run.status}</span>
                {/* `created_at` is the only real timestamp this row has -- a reporter
                    posts once, at completion (`report_check_run`'s own doc), so there
                    is no real "started at" to compute an actual duration from. Shown
                    as-is rather than fabricating a duration from nothing. */}
                <span className="text-xs text-muted-foreground" title={new Date(run.created_at).toISOString()}>
                  {new Date(run.created_at).toLocaleString()}
                </span>
                <div className="ml-auto flex items-center gap-3">
                  {run.target_url && (
                    <a
                      href={run.target_url}
                      target="_blank"
                      rel="noreferrer"
                      className="inline-flex items-center gap-1 text-xs text-muted-foreground underline hover:text-foreground"
                    >
                      View in Jenkins
                      <ExternalLink className="size-3" />
                    </a>
                  )}
                  {hasRawDetails && (
                    <button
                      type="button"
                      className="text-xs text-muted-foreground underline hover:text-foreground"
                      onClick={() => setExpandedCheck((prev) => (prev === run.id ? null : run.id))}
                    >
                      {expanded ? "Hide raw details" : "Raw details"}
                    </button>
                  )}
                </div>
              </div>
              {summary && <Markdown className="pl-[1.375rem] text-xs text-muted-foreground">{summary}</Markdown>}
              {hasRawDetails && expanded && (
                <pre className="overflow-x-auto rounded-md border bg-muted/30 p-2 text-xs">{JSON.stringify(run.details_json, null, 2)}</pre>
              )}
            </li>
          );
        })}
      </ul>
    </Card>
  );
}
