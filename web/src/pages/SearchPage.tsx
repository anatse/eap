import { useEffect, useState, type ReactNode } from "react";
import { AlertCircle, FolderGit2, Search as SearchIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { listRepos, searchCode, searchCommits, type CommitHit, type FileHit, type RepoSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";

type Mode = "commits" | "code";

/// Renders `snippet` with each `highlighted_ranges` pair wrapped in a
/// real `<mark>` element -- never a raw HTML string handed to
/// `dangerouslySetInnerHTML` (`FileHit`'s own doc: this codebase's
/// established posture for untrusted repo content is to never trust the
/// backend's HTML, only its plain text + ranges).
///
/// **Byte offsets, not JS string indices.** `highlighted_ranges` are
/// UTF-8 *byte* offsets (Rust's own native string indexing) into
/// `snippet` -- a real source file's comments/strings routinely carry
/// non-ASCII text (this very codebase's own Russian-language comments,
/// found live), where a byte offset and a JS UTF-16 code-unit index
/// diverge for every character past the first multi-byte one. Slicing
/// with plain `snippet.slice(start, end)` would silently misalign every
/// highlight after the first non-ASCII character. `TextEncoder`/
/// `TextDecoder` round-trip through the real UTF-8 bytes instead.
function HighlightedSnippet({ snippet, ranges }: { snippet: string; ranges: [number, number][] }) {
  if (ranges.length === 0) return <>{snippet}</>;
  const bytes = new TextEncoder().encode(snippet);
  const decoder = new TextDecoder();
  const sorted = [...ranges].sort((a, b) => a[0] - b[0]);
  const parts: ReactNode[] = [];
  let cursor = 0;
  sorted.forEach(([start, end], i) => {
    if (start > cursor) parts.push(<span key={`t${i}`}>{decoder.decode(bytes.slice(cursor, start))}</span>);
    parts.push(
      <mark key={`m${i}`} className="rounded-sm bg-yellow-200 px-0.5 text-foreground dark:bg-yellow-500/40">
        {decoder.decode(bytes.slice(start, end))}
      </mark>
    );
    cursor = end;
  });
  if (cursor < bytes.length) parts.push(<span key="tail">{decoder.decode(bytes.slice(cursor))}</span>);
  return <>{parts}</>;
}

/// NF-35: this page's own name has promised "code search" since UI-6,
/// but only ever searched commit *messages* (`GET /search/commits`) --
/// real file-content search (`GET /search/code`) is what actually
/// closes that gap. Both share one page, one query box, one query
/// param (`q`), switched by a `type=commits|code` tab. The default is
/// `code`: the page is titled "Code search" and the header link opens it
/// without a `type`, so a query typed there used to search commit messages
/// and the file results showed only after a click on the other tab. An old
/// link with `type=commits` still opens the commits tab.
/// A real user request ("all long outputs need paging, page by page or a
/// button"): a plain "Load more" button is the simpler, more correct fit
/// here specifically -- these results are already sorted by relevance,
/// not something a reader jumps into the middle of by page number, and
/// appending keeps the reader's place instead of resetting scroll
/// position the way swapping to a numbered page would.
const PAGE_SIZE = 20;

export function SearchPage() {
  const { t, i18n } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const q = searchParams.get("q") ?? "";
  const mode: Mode = searchParams.get("type") === "commits" ? "commits" : "code";
  const [input, setInput] = useState(q);
  const [commitHits, setCommitHits] = useState<CommitHit[] | null>(null);
  const [fileHits, setFileHits] = useState<FileHit[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const [repos, setRepos] = useState<Map<string, string>>(new Map());
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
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
      setCommitHits(null);
      setFileHits(null);
      setHasMore(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    const search = mode === "code" ? searchCode(q, { limit: PAGE_SIZE }) : searchCommits(q, { limit: PAGE_SIZE });
    search
      .then((page) => {
        if (cancelled) return;
        if (mode === "code") setFileHits(page.results as FileHit[]);
        else setCommitHits(page.results as CommitHit[]);
        setHasMore(page.has_more);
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
  }, [q, mode]);

  function submit(nextMode: Mode = mode) {
    setSearchParams(input.trim() ? { q: input.trim(), type: nextMode } : {});
  }

  async function loadMore() {
    setLoadingMore(true);
    setError(null);
    try {
      if (mode === "code") {
        const page = await searchCode(q, { limit: PAGE_SIZE, offset: fileHits?.length ?? 0 });
        setFileHits((prev) => [...(prev ?? []), ...(page.results as FileHit[])]);
        setHasMore(page.has_more);
      } else {
        const page = await searchCommits(q, { limit: PAGE_SIZE, offset: commitHits?.length ?? 0 });
        setCommitHits((prev) => [...(prev ?? []), ...(page.results as CommitHit[])]);
        setHasMore(page.has_more);
      }
    } catch (e: unknown) {
      setError(String(e));
    } finally {
      setLoadingMore(false);
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <h1 className="mb-4 font-heading text-lg font-medium">{t("search_page.title")}</h1>

      <div className="mb-3">
        <Tabs value={mode} onValueChange={(value) => submit(value as Mode)}>
          <TabsList>
            <TabsTrigger value="commits">{t("search_page.tab_commits")}</TabsTrigger>
            <TabsTrigger value="code">{t("search_page.tab_code")}</TabsTrigger>
          </TabsList>
        </Tabs>
      </div>

      <div className="mb-4 flex gap-2">
        <div className="relative flex-1">
          <SearchIcon className="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && submit()}
            placeholder={mode === "code" ? t("search_page.search_code_placeholder") : t("search_page.search_commits_placeholder")}
            className="pl-8"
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

      {loading && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {!loading && !error && q.trim() && mode === "commits" && commitHits && (
        <Card className="p-0">
          <ul className="divide-y">
            {commitHits.map((hit) => (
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
                    {hit.author_name} · {new Date(hit.author_time).toLocaleString(i18n.language)}
                  </span>
                </div>
              </li>
            ))}
            {commitHits.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("search_page.no_matches")}</li>}
          </ul>
        </Card>
      )}

      {!loading && !error && q.trim() && mode === "code" && fileHits && (
        <div className="flex flex-col gap-3">
          {fileHits.map((hit) => (
            <Card key={`${hit.repo_id}:${hit.path}:${hit.blob_oid}`} className="gap-0 overflow-hidden p-0">
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
                <Link
                  to={`/repos/${hit.repo_id}/blob/${hit.path}`}
                  state={{ repoPath: repos.get(hit.repo_id) }}
                  className="inline-flex items-center gap-1 font-medium hover:text-foreground"
                >
                  <FolderGit2 className="size-3.5" />
                  {repos.get(hit.repo_id) ?? `${hit.repo_id.slice(0, 8)}…`}
                </Link>
                <span className="font-mono">{hit.path}</span>
              </div>
              <pre className="max-h-48 overflow-auto px-4 py-3 text-xs whitespace-pre-wrap">
                <HighlightedSnippet snippet={hit.snippet} ranges={hit.highlighted_ranges} />
              </pre>
            </Card>
          ))}
          {fileHits.length === 0 && (
            <Card className="p-0">
              <p className="px-4 py-6 text-center text-sm text-muted-foreground">{t("search_page.no_matches")}</p>
            </Card>
          )}
        </div>
      )}

      {!loading && !error && hasMore && (
        <div className="mt-4 flex justify-center">
          <Button variant="outline" onClick={() => void loadMore()} disabled={loadingMore}>
            {loadingMore ? t("search_page.loading") : t("search_page.load_more")}
          </Button>
        </div>
      )}

      {!q.trim() && (
        <p className="text-center text-sm text-muted-foreground">{mode === "code" ? t("search_page.hint_code") : t("search_page.hint_commits")}</p>
      )}
    </div>
  );
}
