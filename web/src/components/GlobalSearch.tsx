import { useEffect, useMemo, useRef, useState } from "react";
import { FileCode, FolderGit2, GitCommitHorizontal, Loader2, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { listRepos, searchCode, type FileHit, type RepoSummary } from "@/api";
import { cn } from "@/lib/utils";

/**
 * The command bar's search, typed into in place. User feedback on the first
 * AEP 2.0 build: the bar was a link to `/search` that duplicated the
 * sidebar's own "Search" item and opened a whole page before anything could
 * be typed. Now typing shows matching repositories (by name, from the one
 * `GET /repos` list) and the first code hits (`GET /search/code`) right
 * under the bar; Enter on nothing selected, or the footer rows, open the
 * full results page for the cases a dropdown can't hold.
 */

const MIN_QUERY = 2;
const DEBOUNCE_MS = 250;
const REPO_LIMIT = 5;
const CODE_LIMIT = 6;

type Item =
  | { kind: "repo"; repo: RepoSummary }
  | { kind: "code"; hit: FileHit }
  | { kind: "all-code" }
  | { kind: "all-commits" };

export function GlobalSearch() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const inputRef = useRef<HTMLInputElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState(false);
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [hits, setHits] = useState<FileHit[] | null>(null);
  const [loading, setLoading] = useState(false);
  // -1: nothing picked yet, so Enter opens the full results page.
  const [active, setActive] = useState(-1);

  const q = query.trim();

  // The repo list is fetched once, the first time the bar is used, and
  // filtered locally: name matches must appear as fast as typing.
  useEffect(() => {
    if (!open || repos !== null) return;
    listRepos()
      .then(setRepos)
      .catch(() => setRepos([]));
  }, [open, repos]);

  useEffect(() => {
    if (q.length < MIN_QUERY) {
      setHits(null);
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    const timer = window.setTimeout(() => {
      searchCode(q, { limit: CODE_LIMIT })
        .then((page) => !cancelled && setHits(page.results))
        .catch(() => !cancelled && setHits([]))
        .finally(() => !cancelled && setLoading(false));
    }, DEBOUNCE_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [q]);

  // Ctrl/⌘+K focuses the bar from anywhere, the hint the bar shows.
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        inputRef.current?.focus();
        setOpen(true);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  useEffect(() => {
    if (!open) return;
    function onPointer(e: PointerEvent) {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    }
    document.addEventListener("pointerdown", onPointer);
    return () => document.removeEventListener("pointerdown", onPointer);
  }, [open]);

  const repoMatches = useMemo(() => {
    if (!q || !repos) return [];
    const needle = q.toLowerCase();
    return repos.filter((r) => r.path.toLowerCase().includes(needle)).slice(0, REPO_LIMIT);
  }, [q, repos]);

  const repoNames = useMemo(() => new Map((repos ?? []).map((r) => [r.id, r.path])), [repos]);

  const items: Item[] = useMemo(() => {
    if (!q) return [];
    return [
      ...repoMatches.map((repo) => ({ kind: "repo" as const, repo })),
      ...(hits ?? []).map((hit) => ({ kind: "code" as const, hit })),
      { kind: "all-code" as const },
      { kind: "all-commits" as const },
    ];
  }, [q, repoMatches, hits]);

  useEffect(() => setActive(-1), [q]);

  function go(item: Item) {
    setOpen(false);
    inputRef.current?.blur();
    switch (item.kind) {
      case "repo":
        navigate(`/repos/${item.repo.id}/tree`, { state: { repoPath: item.repo.path } });
        break;
      case "code":
        navigate(`/repos/${item.hit.repo_id}/blob/${item.hit.path}`, { state: { repoPath: repoNames.get(item.hit.repo_id) } });
        break;
      case "all-code":
        navigate(`/search?${new URLSearchParams({ q, type: "code" })}`);
        break;
      case "all-commits":
        navigate(`/search?${new URLSearchParams({ q, type: "commits" })}`);
        break;
    }
  }

  function onKeyDown(e: React.KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Escape") {
      setOpen(false);
      inputRef.current?.blur();
      return;
    }
    if (!items.length) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setOpen(true);
      setActive((i) => (i + 1) % items.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => (i <= 0 ? items.length - 1 : i - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      go(items[active] ?? { kind: "all-code" });
    }
  }

  const showPanel = open && q.length > 0;
  let index = -1;
  const row = (item: Item, content: React.ReactNode, key: string) => {
    index += 1;
    const i = index;
    return (
      <li key={key}>
        <button
          type="button"
          onMouseEnter={() => setActive(i)}
          onClick={() => go(item)}
          className={cn("flex w-full items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left text-[13px]", active === i ? "bg-accent text-foreground" : "text-muted-foreground")}
        >
          {content}
        </button>
      </li>
    );
  };

  return (
    <div ref={rootRef} className="relative w-full max-w-xl">
      <div className="flex h-8 items-center gap-2 rounded-md border bg-secondary px-2.5 text-xs focus-within:border-ring focus-within:ring-1 focus-within:ring-ring/50">
        <Search className="size-3.5 shrink-0 text-muted-foreground" />
        <input
          ref={inputRef}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          onKeyDown={onKeyDown}
          placeholder={t("app_header.command_search")}
          aria-label={t("app_header.command_search")}
          className="h-full min-w-0 flex-1 bg-transparent text-foreground outline-none placeholder:text-muted-foreground/70"
        />
        {loading && <Loader2 className="size-3.5 shrink-0 animate-spin text-muted-foreground" />}
        <span className="shrink-0 rounded border px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground/70">Ctrl K</span>
      </div>

      {showPanel && (
        <div className="absolute top-full right-0 left-0 z-50 mt-1 max-h-[70vh] overflow-y-auto rounded-md border bg-popover p-1 shadow-lg">
          {repoMatches.length > 0 && (
            <>
              <p className="px-2.5 pt-1.5 pb-1 text-[10px] font-semibold tracking-widest text-muted-foreground/70 uppercase">{t("global_search.repositories")}</p>
              <ul>
                {repoMatches.map((repo) =>
                  row(
                    { kind: "repo", repo },
                    <>
                      <FolderGit2 className="size-4 shrink-0" />
                      <span className="truncate font-mono text-foreground">{repo.path}</span>
                    </>,
                    `repo:${repo.id}`,
                  ),
                )}
              </ul>
            </>
          )}

          {q.length >= MIN_QUERY && (
            <>
              <p className="px-2.5 pt-2 pb-1 text-[10px] font-semibold tracking-widest text-muted-foreground/70 uppercase">{t("global_search.code")}</p>
              {hits === null ? (
                <p className="px-2.5 py-1.5 text-xs text-muted-foreground">{t("global_search.searching")}</p>
              ) : hits.length === 0 ? (
                <p className="px-2.5 py-1.5 text-xs text-muted-foreground">{t("global_search.no_code")}</p>
              ) : (
                <ul>
                  {hits.map((hit) =>
                    row(
                      { kind: "code", hit },
                      <>
                        <FileCode className="size-4 shrink-0" />
                        <span className="flex min-w-0 flex-col">
                          <span className="truncate font-mono text-foreground">{hit.path}</span>
                          <span className="truncate font-mono text-[11px] text-muted-foreground/80">
                            {repoNames.get(hit.repo_id) ?? hit.repo_id.slice(0, 8)} · {hit.snippet.replace(/\s+/g, " ").trim().slice(0, 90)}
                          </span>
                        </span>
                      </>,
                      `code:${hit.repo_id}:${hit.path}:${hit.blob_oid}`,
                    ),
                  )}
                </ul>
              )}
            </>
          )}

          <ul className="mt-1 border-t pt-1">
            {row(
              { kind: "all-code" },
              <>
                <Search className="size-4 shrink-0" />
                {t("global_search.all_code", { q })}
              </>,
              "all-code",
            )}
            {row(
              { kind: "all-commits" },
              <>
                <GitCommitHorizontal className="size-4 shrink-0" />
                {t("global_search.all_commits", { q })}
              </>,
              "all-commits",
            )}
          </ul>
        </div>
      )}
    </div>
  );
}
