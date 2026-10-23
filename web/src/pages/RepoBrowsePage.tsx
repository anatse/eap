import { useEffect, useRef, useState } from "react";
import { AlertCircle, Bot, Code, Eye, GitBranch, GitFork, GitPullRequest, History, ListTodo, Lock, MessageSquare, Network, RefreshCw, ScrollText, Settings, ShieldAlert, ShieldCheck, Tag, UserRound, Webhook, Workflow } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import { getBlob, getRepo, getCommits, getTree, isNotFound, type BlobContent, type CommitLogPage, type TreeEntry } from "@/api";
import { timeAgo } from "@/lib/timeago";
import { highlight } from "@/highlight";
import { formatSize } from "@/lib/format";
import { BlameView } from "@/components/BlameView";
import { BlobPreview } from "@/components/BlobPreview";
import { CloneUrls } from "@/components/CloneUrls";
import { CopyButton } from "@/components/CopyButton";
import { EmptyRepoSetup } from "@/components/EmptyRepoSetup";
import { ForkRepoDialog } from "@/components/ForkRepoDialog";
import { Markdown } from "@/components/Markdown";
import { ReadmePreview } from "@/components/ReadmePreview";
import { RefSwitcher } from "@/components/RefSwitcher";
import { RepoStatsSidebar } from "@/components/RepoStatsSidebar";
import { RepoTree } from "@/components/RepoTree";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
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
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

const TREE_PANE_WIDTH_KEY = "repo-browse-tree-pane-width";
const DEFAULT_TREE_PANE_WIDTH = 224;
const MIN_TREE_PANE_WIDTH = 176;
const MAX_TREE_PANE_WIDTH = 420;

function storedTreePaneWidth(): number {
  if (typeof window === "undefined") return DEFAULT_TREE_PANE_WIDTH;
  try {
    const value = Number(window.localStorage.getItem(TREE_PANE_WIDTH_KEY));
    return Number.isFinite(value) ? Math.min(MAX_TREE_PANE_WIDTH, Math.max(MIN_TREE_PANE_WIDTH, value)) : DEFAULT_TREE_PANE_WIDTH;
  } catch {
    return DEFAULT_TREE_PANE_WIDTH;
  }
}

/// Builds `/repos/<id>/tree/<segments up to and including index i>` --
/// every breadcrumb entry except the last (the current file/directory)
/// always points to a *tree* listing, never a blob, even when the whole
/// route itself is a blob route. `refQuery` (already `""` or `"?ref=..."`)
/// propagates the currently-selected ref across every internal link, so
/// browsing a non-default branch/tag stays on that ref through tree
/// navigation instead of silently snapping back to the default.
function crumbHref(repoId: string, segments: string[], uptoIndex: number, refQuery: string): string {
  const path = segments.slice(0, uptoIndex + 1).join("/");
  return `/repos/${repoId}/tree/${path}${refQuery}`;
}

export function RepoBrowsePage({ mode }: { mode: "tree" | "blob" }) {
  const { t } = useTranslation();
  const { repoId = "", "*": splatPath } = useParams<{ repoId: string; "*": string }>();
  const location = useLocation();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const locationState = location.state as { repoPath?: string; orgId?: string } | null;
  // User-reported: the clone-URL dialog showed a broken URL built from
  // the truncated id-prefix placeholder below -- it had been carried
  // forward as `location.state.repoPath` by an earlier page that never
  // had the real path either. When `location.state` doesn't have it,
  // ask the server for the real thing instead of ever trusting the
  // placeholder as if it were real.
  const [fetchedRepo, setFetchedRepo] = useState<{ path: string; org_id?: string; description?: string | null; visibility?: string } | null>(null);
  useEffect(() => {
    // The fetch serves two masters: the real repo path for the breadcrumb/
    // clone dialog, and the header's own description + visibility badge
    // (both real `RepoResponse` fields). Arriving via `location.state`
    // already knows the path, but not the details -- so the fetch now runs
    // once per repo regardless of how the page was entered.
    if (fetchedRepo) return;
    let cancelled = false;
    // User-reported: landing here without `location.state.repoPath` (a
    // direct link, a refresh, browser back/forward) sometimes left the
    // breadcrumb stuck on the truncated id placeholder forever. The
    // original fetch had no retry and swallowed its error completely, so
    // a single transient failure (the auth token not refreshed yet, a
    // dropped request) was indistinguishable from "this repo genuinely
    // has no name" and never recovered. One retry after a short delay,
    // and the error is now at least visible in the console instead of
    // vanishing -- still best-effort (the placeholder below is the
    // deliberate fallback for a real, persistent failure), just no
    // longer silent or permanent after a one-off blip.
    const load = (isRetry: boolean) => {
      getRepo(repoId)
        .then((repo) => {
          if (!cancelled) setFetchedRepo({ path: repo.path, org_id: repo.org_id, description: repo.description, visibility: repo.visibility });
        })
        .catch((error: unknown) => {
          if (cancelled) return;
          if (!isRetry) {
            setTimeout(() => {
              if (!cancelled) load(true);
            }, 1500);
            return;
          }
          console.error(`failed to load repository ${repoId} for the breadcrumb/clone dialog`, error);
        });
    };
    load(false);
    return () => {
      cancelled = true;
    };
  }, [repoId, fetchedRepo]);
  // Never a truncated placeholder -- `undefined` here is the genuine
  // "still loading, or the fetch above failed" case, which `CloneUrls`
  // already renders as its own safe "<clone URL>" placeholder rather
  // than a URL built from a fake path.
  const realRepoPath = locationState?.repoPath ?? fetchedRepo?.path;
  const cloneOrgId = locationState?.orgId ?? fetchedRepo?.org_id;
  const repoName = realRepoPath ?? `${repoId.slice(0, 8)}…`;
  const path = splatPath ?? "";
  const segments = path ? path.split("/") : [];
  const pathname = location.pathname;
  // `/repos/:id/<section>/...` -- the segment right after the repo id
  // decides which tab (or tool link) the header highlights. `tree` and
  // `blob` are both the Code tab.
  const section = pathname.split("/")[3] ?? "tree";
  const currentRef = searchParams.get("ref") ?? "";
  const refQuery = currentRef ? `?ref=${encodeURIComponent(currentRef)}` : "";
  const browseLayoutRef = useRef<HTMLDivElement>(null);
  const [treePaneWidth, setTreePaneWidth] = useState(storedTreePaneWidth);
  const [resizingTreePane, setResizingTreePane] = useState(false);

  useEffect(() => {
    try {
      window.localStorage.setItem(TREE_PANE_WIDTH_KEY, String(treePaneWidth));
    } catch {
      // Persistence is a convenience; browsing must work in privacy-restricted browsers too.
    }
  }, [treePaneWidth]);

  useEffect(() => {
    if (!resizingTreePane) return;
    function onPointerMove(event: PointerEvent) {
      const bounds = browseLayoutRef.current?.getBoundingClientRect();
      if (!bounds) return;
      setTreePaneWidth(Math.min(MAX_TREE_PANE_WIDTH, Math.max(MIN_TREE_PANE_WIDTH, event.clientX - bounds.left)));
    }
    function onPointerUp() {
      setResizingTreePane(false);
    }
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    return () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
    };
  }, [resizingTreePane]);

  function resizeTreePaneBy(delta: number) {
    setTreePaneWidth((width) => Math.min(MAX_TREE_PANE_WIDTH, Math.max(MIN_TREE_PANE_WIDTH, width + delta)));
  }

  const [entries, setEntries] = useState<TreeEntry[] | null>(null);
  const [blob, setBlob] = useState<BlobContent | null>(null);
  const [highlighted, setHighlighted] = useState<string | null>(null);
  // Set only when the *separate* syntax-highlighting effect below fails --
  // deliberately never routed through the page-wide `error` state (see
  // that effect's own doc for why).
  const [highlightFailed, setHighlightFailed] = useState(false);
  // The backend's own real reason text (e.g. "this repository has no
  // commits yet (HEAD is unborn)" vs. "path not found, or not a
  // directory") -- surfaced directly rather than collapsed into one
  // generic message, so an empty repository doesn't look identical to a
  // genuinely broken link.
  const [notFoundReason, setNotFoundReason] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Distinguishes "this repository has no commits yet" (GitHub's own
  // "Quick setup" page is the right response) from any other 404 (a
  // genuinely wrong path deeper in the tree, where setup instructions
  // would be actively misleading) -- checked by the backend's own real
  // reason text (`browse.rs`'s unborn-HEAD branch), not by path alone,
  // and only ever shown at the repo's own root.
  const isEmptyRepoAtRoot = mode === "tree" && path === "" && (notFoundReason?.includes("no commits yet") ?? false);
  const isMarkdown = /\.mdx?$/i.test(path);
  const [loading, setLoading] = useState(true);
  const [showBlame, setShowBlame] = useState(false);
  // Defaults to rendered preview for a markdown file (GitHub's own blob
  // view convention), with a toggle to the highlighted raw source --
  // `true` here means "showing source," so a non-markdown file (where
  // the toggle button never renders) is unaffected either way.
  const [showSource, setShowSource] = useState(false);
  const [cloneOpen, setCloneOpen] = useState(false);
  const [forkOpen, setForkOpen] = useState(false);

  // A different file (or a different ref) is a different blame/preview --
  // drop back to the defaults rather than showing blame, or raw source
  // for what's now a different markdown file, held over from whatever
  // used to be on screen.
  useEffect(() => {
    setShowBlame(false);
    setShowSource(false);
  }, [repoId, path, currentRef]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setNotFoundReason(null);
    setEntries(null);
    setBlob(null);
    setHighlighted(null);

    (async () => {
      try {
        if (mode === "tree") {
          const result = await getTree(repoId, path, currentRef);
          if (cancelled) return;
          if (isNotFound(result)) {
            setNotFoundReason(result.reason);
          } else {
            setEntries(result);
          }
        } else {
          const result = await getBlob(repoId, path, currentRef);
          if (cancelled) return;
          if (isNotFound(result)) {
            setNotFoundReason(result.reason);
          } else {
            setBlob(result);
          }
        }
      } catch (e) {
        if (!cancelled) setError(String(e));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [repoId, mode, path, currentRef]);

  // Syntax highlighting, kept out of the fetch effect above and gated on
  // actually being shown: a markdown file's default view renders through
  // `<Markdown>` (its own fenced code blocks highlight themselves,
  // independently, via `highlightCode`) and never touches `highlighted`
  // at all -- so highlighting it here was pure wasted work on every
  // markdown-to-markdown navigation (e.g. clicking a README link), and a
  // real user-reported bug: shiki's `codeToHtml` lazy-loads its
  // theme/grammar as a dynamically-imported module Vite hadn't yet
  // discovered, and a mid-session re-optimize invalidating that chunk's
  // hash turned into a rejected promise that used to land in the *page-
  // wide* `error` state above -- blanking the entire tree+content layout
  // (including the already-successfully-fetched blob) over a highlight
  // that was never going to be rendered in the first place. Failing here
  // now only ever falls back to plain, unhighlighted text for the one
  // view that actually needed it ("Source" mode / a non-markdown file).
  useEffect(() => {
    setHighlighted(null);
    setHighlightFailed(false);
    if (!blob || blob.is_binary || blob.content === undefined) return;
    if (isMarkdown && !showSource) return;
    let cancelled = false;
    highlight(blob.content, path)
      .then((html) => {
        if (!cancelled) setHighlighted(html);
      })
      .catch(() => {
        // Best-effort enhancement, same posture as `LinkedCommitMessage`'s
        // own task-reference lookup: a failure just falls back to plain
        // text below, never a page-wide error.
        if (!cancelled) setHighlightFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [blob, isMarkdown, showSource, path]);

  return (
    // GitVerse-style full-width layout (user-requested, tasks/gitvers.png):
    // code-viewing pages fill the real window width instead of sitting in a
    // centered `max-w-6xl` column -- unlike the app's other pages (lists,
    // forms, settings), this one's own content (the tree pane + a long code
    // line) genuinely benefits from real estate a fixed narrow column wastes
    // on anything wider than a laptop screen.
    <div className="px-6 py-8">
      <div className="mb-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              {segments.length === 0 ? (
                <BreadcrumbPage className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">{repoName}</BreadcrumbPage>
              ) : (
                <BreadcrumbLink asChild>
                  <Link
                    to={`/repos/${repoId}/tree${refQuery}`}
                    state={{ repoPath: repoName }}
                    className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom"
                  >
                    {repoName}
                  </Link>
                </BreadcrumbLink>
              )}
            </BreadcrumbItem>
            {segments.map((segment, i) => (
              <span key={i} className="contents">
                <BreadcrumbSeparator />
                <BreadcrumbItem>
                  {i === segments.length - 1 ? (
                    <BreadcrumbPage className="font-mono">{segment}</BreadcrumbPage>
                  ) : (
                    <BreadcrumbLink asChild>
                      <Link to={crumbHref(repoId, segments, i, refQuery)} state={{ repoPath: repoName }} className="font-mono">
                        {segment}
                      </Link>
                    </BreadcrumbLink>
                  )}
                </BreadcrumbItem>
              </span>
            ))}
          </BreadcrumbList>
        </Breadcrumb>
        <div className="mt-3 flex items-start justify-between gap-4">
          <div className="min-w-0">
            <h1 className="flex items-center gap-2 font-heading text-xl font-semibold">
              <span className="truncate font-mono">{repoName}</span>
              {fetchedRepo?.visibility && <Badge variant="outline" className="shrink-0 font-mono text-xs">{fetchedRepo.visibility}</Badge>}
            </h1>
            {fetchedRepo?.description && <p className="mt-1 truncate text-sm text-muted-foreground">{fetchedRepo.description}</p>}
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-2">
            <RefSwitcher
              repoId={repoId}
              currentRef={currentRef}
              // `setSearchParams` navigates but does not carry `location.state`
              // forward on its own (a real gap found by hand, not assumed) --
              // without forwarding it explicitly here, switching branches
              // drops the friendly repo name and the breadcrumb falls back to
              // the truncated-UUID display, same class of bug UI-1c's own
              // breadcrumb-state gap was.
              onChange={(ref) => setSearchParams(ref ? { ref } : {}, { state: location.state })}
            />
            <Button variant="outline" size="sm" className="h-8" onClick={() => setCloneOpen(true)}>
              <Code className="size-3.5 text-muted-foreground" />
              {t("repo_nav.code")}
            </Button>
            <Button variant="outline" size="sm" className="h-8" onClick={() => setForkOpen(true)}>
              <GitFork className="size-3.5 text-muted-foreground" />
              {t("repo_nav.fork")}
            </Button>
          </div>
        </div>
        {/* One tab row with a legible split, mirroring the design and
            the pattern GitHub established: the LEFT group works on the
            repository's *content* (browsing, history, branches,
            releases, MRs, tasks, conversations, the engineering docs,
            the agent ledger); the RIGHT group (pinned to the right
            edge) is the repository's *rights and configuration*
            (approvals, access, branch protection, webhooks, mirrors,
            settings). Every link keeps its role and accessible name,
            so the e2e selectors that navigate by name are unaffected. */}
        <nav className="mt-4 flex items-center gap-5 overflow-x-auto border-b border-border">
          {([
            ["tree", "code", Code],
            ["commits", "history", History],
            ["branches", "branches", GitBranch],
            ["releases", "releases", Tag],
            ["merge-requests", "merge_requests", GitPullRequest],
            ["tasks", "tasks", ListTodo],
            ["conversations", "conversations", MessageSquare],
            ["architecture", "architecture", Network],
            ["spec", "specifications", ScrollText],
            ["product-processes", "product_processes", Workflow],
            ["agent-activity", "agent_activity", Bot],
            ["mirrors", "mirrors", RefreshCw],
          ] as const).map(([sectionPath, labelKey, Icon]) => {
            const active = sectionPath === "tree" ? section === "tree" || section === "blob" : section === sectionPath;
            return (
              <Link
                key={sectionPath}
                to={`/repos/${repoId}/${sectionPath}${refQuery}`}
                state={{ repoPath: repoName }}
                data-active={active}
                className={`-mb-px flex shrink-0 items-center gap-1.5 border-b-2 pb-2 pt-1 text-sm ${active ? "border-primary font-medium text-foreground" : "border-transparent text-muted-foreground hover:text-foreground"}`}
              >
                <Icon className="size-3.5" />
                {t(`repo_nav.${labelKey}`)}
              </Link>
            );
          })}
          <div className="ml-auto flex shrink-0 items-center gap-5">
            {([
              ["approvals", "approvals", ShieldAlert],
              ["access", "access", ShieldCheck],
              ["branch-protection", "branch_protection", Lock],
              ["webhooks", "webhooks", Webhook],
              ["settings", "settings", Settings],
            ] as const).map(([sectionPath, labelKey, Icon]) => (
              <Link
                key={sectionPath}
                to={`/repos/${repoId}/${sectionPath}`}
                state={{ repoPath: repoName }}
                data-active={section === sectionPath}
                className={`-mb-px flex shrink-0 items-center gap-1.5 border-b-2 pb-2 pt-1 text-sm ${section === sectionPath ? "border-primary font-medium text-foreground" : "border-transparent text-muted-foreground hover:text-foreground"}`}
              >
                <Icon className="size-3.5" />
                {t(`repo_nav.${labelKey}`)}
              </Link>
            ))}
          </div>
        </nav>
      </div>

      <ForkRepoDialog
        repoId={repoId}
        repoName={repoName}
        open={forkOpen}
        onOpenChange={setForkOpen}
        onForked={(fork) => navigate(`/repos/${fork.id}/tree`, { state: { repoPath: fork.path } })}
      />

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {notFoundReason && !error && isEmptyRepoAtRoot && (
        <EmptyRepoSetup repoPath={realRepoPath} orgId={cloneOrgId} />
      )}

      {!(notFoundReason && isEmptyRepoAtRoot) && !error && (
        <div ref={browseLayoutRef} className="flex gap-4">
          {/* UI-1d: a persistent tree pane, the same split-layout shape
              DiffView (UI-4e) already established for the MR Diff tab --
              browsing into a file no longer replaces the directory
              listing with the file's content full-page; both stay on
              screen together. `sticky` + its own `overflow-y-auto`
              (rather than growing to match the content pane's height,
              its default flex behavior) is what makes the two scroll
              independently -- found live: without this, the tree had
              `overflow-y-auto` set but no height constraint to ever
              actually overflow *within*, so scrolling the page just
              carried both panes together as one long column. */}
          <div className="sticky top-4 hidden max-h-[calc(100vh-2rem)] shrink-0 self-start overflow-y-auto sm:block" style={{ width: treePaneWidth }}>
            <RepoTree repoId={repoId} refName={currentRef} repoName={repoName} refQuery={refQuery} activePath={path} activeIsDir={mode === "tree"} />
          </div>

          {/* GPT-03: a real desktop splitter between the repository tree and
              content. It is pointer- and keyboard-accessible, while staying
              hidden with the tree on mobile where the split layout is absent. */}
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label={t("repo_browse_page.resize_tree")}
            aria-valuemin={MIN_TREE_PANE_WIDTH}
            aria-valuemax={MAX_TREE_PANE_WIDTH}
            aria-valuenow={Math.round(treePaneWidth)}
            tabIndex={0}
            className="-mx-2 hidden w-4 shrink-0 touch-none cursor-col-resize items-stretch justify-center sm:flex"
            onPointerDown={(event) => {
              event.preventDefault();
              setResizingTreePane(true);
            }}
            onKeyDown={(event) => {
              if (event.key === "ArrowLeft") {
                event.preventDefault();
                resizeTreePaneBy(-16);
              } else if (event.key === "ArrowRight") {
                event.preventDefault();
                resizeTreePaneBy(16);
              } else if (event.key === "Home") {
                event.preventDefault();
                setTreePaneWidth(MIN_TREE_PANE_WIDTH);
              } else if (event.key === "End") {
                event.preventDefault();
                setTreePaneWidth(MAX_TREE_PANE_WIDTH);
              }
            }}
          >
            <span className={`my-1 w-px rounded-full ${resizingTreePane ? "bg-foreground" : "bg-border"}`} />
          </div>

          <div className="min-w-0 flex-1">
            {loading && (
              <div className="flex flex-col gap-2">
                {[...Array(4)].map((_, i) => (
                  <Skeleton key={i} className="h-10 w-full rounded-lg" />
                ))}
              </div>
            )}

            {/* User-reported, 2026-08-18: the flat directory listing here
                duplicated the persistent tree pane (UI-1d) on the left --
                once that pane exists, this content-area listing is
                redundant, not a second real navigation surface. Tree mode
                now shows only the current directory's own README (or the
                honest "no README" notice), matching GitHub's own newer
                split-pane browse view. */}
            {/* The design's recent-commits strip: the newest real page
                of the default/current branch's history, above the README
                -- the same real log CommitHistoryPage reads, just in its
                scan-friendly form. Root of the tree only (the README is
                also a root-only feature); hidden entirely when the repo
                has no commits yet. */}
            {!loading && mode === "tree" && path === "" && <RecentCommits repoId={repoId} currentRef={currentRef} repoName={repoName} />}

            {!loading && mode === "tree" && entries && <ReadmePreview repoId={repoId} repoPath={repoName} path={path} refName={currentRef} entries={entries} />}

            {!loading && mode === "blob" && blob && (
              <>
                {blob.is_binary ? (
                  <BlobPreview repoId={repoId} path={path} rref={currentRef} size={blob.size} />
                ) : (
                  // GitVerse-style Code/Blame tabs (UI-9 follow-up) in
                  // place of the earlier single "Blame"/"Hide blame"
                  // toggle button -- same two states, `showBlame` still
                  // the one source of truth, just driving `Tabs`' own
                  // `value` instead of a button label.
                  <Tabs value={showBlame ? "blame" : "code"} onValueChange={(v) => setShowBlame(v === "blame")}>
                    <div className="mb-2 flex items-center justify-between gap-2">
                      <TabsList>
                        <TabsTrigger value="code">
                          <Code className="size-3.5 text-muted-foreground" />
                          {t("repo_nav.code")}
                        </TabsTrigger>
                        <TabsTrigger value="blame">
                          <UserRound className="size-3.5 text-muted-foreground" />
                          {t("repo_browse_page.blame")}
                        </TabsTrigger>
                      </TabsList>
                      {isMarkdown && !showBlame && (
                        <Button variant="outline" size="sm" onClick={() => setShowSource((v) => !v)}>
                          {showSource ? <Eye className="size-3.5 text-muted-foreground" /> : <Code className="size-3.5 text-muted-foreground" />}
                          {showSource ? t("repo_browse_page.preview") : t("repo_browse_page.source")}
                        </Button>
                      )}
                    </div>
                    <TabsContent value="code">
                      {/* GitVerse-style file-stats bar (path, line count,
                          size, copy-content button) above the blob itself --
                          `blob.content`'s own line count, not a fetched
                          separate value; the backend already sends the
                          whole file, no extra request needed. */}
                      <div className="mb-2 flex items-center justify-between gap-2 rounded-md border bg-muted/30 px-3 py-1.5 text-xs text-muted-foreground">
                        <span className="truncate font-mono">{path || blob.path}</span>
                        <div className="flex shrink-0 items-center gap-2">
                          <span>{t("repo_browse_page.lines", { count: (blob.content ?? "").split("\n").length })}</span>
                          <span>·</span>
                          <span>{formatSize(blob.size)}</span>
                          <CopyButton text={blob.content ?? ""} />
                        </div>
                      </div>
                      <Card className="overflow-hidden p-0">
                        {isMarkdown && !showSource ? (
                          <Markdown
                            className="p-4"
                            repoId={repoId}
                            repoPath={repoName}
                            basePath={path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : ""}
                            refName={currentRef}
                          >
                            {blob.content ?? ""}
                          </Markdown>
                        ) : highlightFailed ? (
                          // Syntax highlighting itself failed (e.g. a
                          // stale dev-server module chunk) -- the raw
                          // content, already fetched successfully, is
                          // still real and worth showing plain rather
                          // than hiding it behind that failure.
                          <pre className="overflow-x-auto p-4 text-sm">{blob.content}</pre>
                        ) : highlighted === null ? (
                          <div className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_browse_page.loading_preview")}</div>
                        ) : (
                          // shiki's own `codeToHtml` output -- real, sanitized-by-construction
                          // syntax-highlighted markup (it only ever emits styled spans
                          // around the escaped source text, never raw user HTML).
                          // User-reported, 2026-08-18: `overflow-x-auto` here sits on
                          // this wrapping div, not on `pre` itself -- `pre` (a block
                          // element) defaulted to 100% of the div's own width, so a
                          // long line's own overflowing text spilled out past the
                          // *right edge of pre's own painted background*, showing raw
                          // white page background once scrolled. `w-max` (grow to fit
                          // the longest real line) + `min-w-full` (still fill the
                          // container for short files) makes pre's own box -- and so
                          // its own background -- as wide as its real scrollable
                          // content, matching what the outer div actually scrolls.
                          //
                          // Line-number gutter (`.code-line-numbers`, index.css):
                          // a real CSS counter over shiki's own per-line
                          // `<span class="line">` markup (already relied on by
                          // `highlightLines`' identical selector) -- no extra shiki
                          // transformer/plugin needed, and it's scoped to this one
                          // class so it never applies to `Markdown.tsx`'s fenced
                          // blocks or `DiffView.tsx`'s own real `<td>` line-number
                          // columns.
                          <div
                            className="code-line-numbers overflow-x-auto text-sm [&_pre]:w-max [&_pre]:min-w-full [&_pre]:p-4"
                            dangerouslySetInnerHTML={{ __html: highlighted }}
                          />
                        )}
                      </Card>
                    </TabsContent>
                    <TabsContent value="blame">
                      <Card className="overflow-hidden p-0">
                        <BlameView repoId={repoId} path={path} refName={currentRef} />
                      </Card>
                    </TabsContent>
                  </Tabs>
                )}
              </>
            )}

            {!loading && notFoundReason && !isEmptyRepoAtRoot && (
              <Alert className="mb-4">
                <AlertCircle />
                <AlertTitle>{t("common.not_found")}</AlertTitle>
                <AlertDescription>{notFoundReason}</AlertDescription>
              </Alert>
            )}
          </div>

          {/* Backlog item 2: the "about this repository" sidebar, only at
              the repo's own root -- GitHub's own convention, and the one
              place a viewer arriving fresh at a repository actually looks
              for this, not three directories deep into a file browse. */}
          {mode === "tree" && path === "" && (
            <div className="hidden w-72 shrink-0 lg:block">
              <RepoStatsSidebar repoId={repoId} />
            </div>
          )}
        </div>
      )}

      <Dialog open={cloneOpen} onOpenChange={setCloneOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("repo_browse_page.clone_title", { repoName })}</DialogTitle>
          </DialogHeader>
          <CloneUrls repoPath={realRepoPath} orgId={cloneOrgId} />
        </DialogContent>
      </Dialog>
    </div>
  );
}

/// The design's recent-commits strip (the newest real page of the
/// branch's history, rendered above the README): same `getCommits` log
/// CommitHistoryPage reads, same real per-commit data -- just the
/// scan-friendly subset. A "not found" (no commits yet) or any fetch
/// failure simply hides the strip: absence of history is a normal
/// state here, not an error worth a scary alert.
function RecentCommits({ repoId, currentRef, repoName }: { repoId: string; currentRef: string; repoName: string }) {
  const { t, i18n } = useTranslation();
  const [page, setPage] = useState<CommitLogPage | null>(null);
  useEffect(() => {
    let cancelled = false;
    getCommits(repoId, { ref: currentRef || undefined, limit: 5 })
      .then((result) => {
        if (!cancelled && !isNotFound(result)) setPage(result);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [repoId, currentRef]);
  if (!page || page.commits.length === 0) return null;
  return (
    <Card className="mb-4 p-4">
      <div className="mb-2 flex items-center justify-between">
        <h2 className="font-heading text-sm font-medium">{t("repo_browse_page.recent_commits")}</h2>
        <Link to={`/repos/${repoId}/commits`} state={{ repoPath: repoName }} className="text-xs font-medium text-muted-foreground hover:text-foreground hover:underline">
          {t("repo_browse_page.full_history")}
        </Link>
      </div>
      <ul className="flex flex-col divide-y divide-border/60">
        {page.commits.map((c) => (
          <li key={c.oid} className="flex min-w-0 items-center gap-3 py-2">
            <Link
              to={`/repos/${repoId}/commits/${c.oid}`}
              state={{ repoPath: repoName }}
              className="shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-primary/80 hover:underline"
            >
              {c.oid.slice(0, 7)}
            </Link>
            <Link
              to={`/repos/${repoId}/commits/${c.oid}`}
              state={{ repoPath: repoName }}
              className="min-w-0 flex-1 truncate text-sm hover:underline"
              title={c.message}
            >
              {c.message.split("\n")[0]}
            </Link>
            <span className="shrink-0 text-xs text-muted-foreground">
              {c.author.name} · {timeAgo(new Date(c.author_time), i18n.language)}
            </span>
          </li>
        ))}
      </ul>
    </Card>
  );
}
