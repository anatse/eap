import { useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, CircleDot, ExternalLink, GitCommitHorizontal, GitMerge, Loader2, XCircle } from "lucide-react";
import { Link, useLocation, useParams, useSearchParams } from "react-router";
import {
  closeMergeRequest,
  getMergeRequest,
  getMrCommits,
  getMrDiff,
  listCheckRuns,
  listReviews,
  markMergeRequestReady,
  mergeMergeRequest,
  submitReview,
  type CheckRunInfo,
  type CommitInfo,
  type MergeRequestInfo,
  type MrDiff,
  type MrReviewInfo,
} from "@/api";
import { DiffView } from "@/components/DiffView";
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
  const [checkRuns, setCheckRuns] = useState<CheckRunInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionPending, setActionPending] = useState(false);
  const [reviewPending, setReviewPending] = useState(false);
  const [expandedCheck, setExpandedCheck] = useState<string | null>(null);

  async function load() {
    setError(null);
    try {
      const [mrData, reviewsData, commitsData] = await Promise.all([getMergeRequest(repoId, mrId), listReviews(repoId, mrId), getMrCommits(repoId, mrId)]);
      setMr(mrData);
      setReviews(reviewsData);
      setCommits(commitsData);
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
      // A merge/close changes what `getMrDiff`/`getMrCommits` resolve
      // (the target branch tip moves, or a fork/no-op range starts
      // applying) -- without this, the Diff/Commits tabs kept showing
      // stale content even though the status badge and action buttons
      // above had already updated correctly.
      const [diffData, commitsData] = await Promise.all([getMrDiff(repoId, mrId), getMrCommits(repoId, mrId)]);
      setDiff(diffData);
      setCommits(commitsData);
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
    <div className="mx-auto max-w-6xl px-4 py-8">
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
              <OverviewTab mr={mr} reviews={reviews} reviewPending={reviewPending} onReview={(state) => void submit(state)} />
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
              <CommitsTab commits={commits} />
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

function OverviewTab({
  mr,
  reviews,
  reviewPending,
  onReview,
}: {
  mr: MergeRequestInfo;
  reviews: MrReviewInfo[] | null;
  reviewPending: boolean;
  onReview: (state: "approved" | "changes_requested") => void;
}) {
  return (
    <div className="flex flex-col gap-4">
      <Card className="p-4">
        <h2 className="mb-2 text-sm font-medium">Description</h2>
        {mr.description ? <p className="whitespace-pre-wrap text-sm">{mr.description}</p> : <p className="text-sm text-muted-foreground">No description.</p>}
      </Card>

      <Card className="p-4">
        <div className="mb-2 flex items-center justify-between">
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
        {reviews === null && <Skeleton className="h-6 w-full" />}
        {reviews && reviews.length === 0 && <p className="text-sm text-muted-foreground">No reviews yet.</p>}
        {reviews && reviews.length > 0 && (
          <ul className="flex flex-col gap-1.5">
            {reviews.map((r) => (
              <li key={r.id} className="flex items-center gap-2 text-sm">
                {r.state === "approved" ? <CheckCircle2 className="size-3.5 text-green-600" /> : <XCircle className="size-3.5 text-amber-600" />}
                <span className="font-mono">{r.reviewer_subject}</span>
                <span className="text-xs text-muted-foreground">{r.state === "approved" ? "approved" : "requested changes"}</span>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}

function CommitsTab({ commits }: { commits: CommitInfo[] | null }) {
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
          <li key={commit.oid} className="flex items-start gap-3 px-4 py-3">
            <GitCommitHorizontal className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm">{firstLine(commit.message)}</p>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {commit.author.name} committed {new Date(commit.author_time).toLocaleString()}
              </p>
            </div>
            <span className="shrink-0 font-mono text-xs text-muted-foreground">{commit.oid.slice(0, 7)}</span>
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
