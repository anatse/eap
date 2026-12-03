import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, File, Folder, GitBranch } from "lucide-react";
import { Link } from "react-router";
import { useTranslation } from "react-i18next";
import { getTree, isNotFound, type TreeEntry } from "@/api";

/// UI-1d: a persistent, lazily-expanded directory tree for the left-hand
/// pane of `RepoBrowsePage` -- unlike `DiffFileTree` (UI-4e), which
/// builds its whole tree client-side from an already-fully-known,
/// bounded `FileChange[]`, a real repo can be arbitrarily large, so this
/// fetches one directory's own listing at a time via the same
/// `getTree(repoId, path, ref)` the flat listing view already uses, and
/// only for directories the user has actually expanded (or that sit on
/// the path to whatever's currently open).
function splitAncestors(path: string): string[] {
  if (!path) return [""];
  const parts = path.split("/");
  const ancestors = [""];
  for (let i = 0; i < parts.length - 1; i++) {
    ancestors.push(parts.slice(0, i + 1).join("/"));
  }
  return ancestors;
}

interface DirState {
  entries: TreeEntry[] | null;
  error: string | null;
}

export function RepoTree({
  repoId,
  refName,
  repoName,
  refQuery,
  activePath,
  activeIsDir,
}: {
  repoId: string;
  refName: string;
  repoName: string;
  refQuery: string;
  activePath: string;
  activeIsDir: boolean;
}) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set([""]));
  const [dirs, setDirs] = useState<Map<string, DirState>>(new Map());
  // Tracks paths already fetched or in flight, independent of the `dirs`
  // state above -- keeping it out of the fetch effect's own dependency
  // array is what stops that effect from re-triggering (and re-fetching
  // paths it already just requested) every time `setDirs` itself runs.
  const requested = useRef<Set<string>>(new Set());

  // Reveal the currently-open file/directory: expand every ancestor on
  // its path and fetch each one's own listing, so a link straight into a
  // deeply-nested file (or the browser's back/forward) lands with the
  // tree already scrolled open to it rather than collapsed to the root.
  useEffect(() => {
    const ancestors = activeIsDir ? [...splitAncestors(activePath), activePath] : splitAncestors(activePath);
    setExpanded((prev) => new Set([...prev, ...ancestors]));
  }, [activePath, activeIsDir]);

  useEffect(() => {
    setDirs(new Map());
    requested.current = new Set();
  }, [repoId, refName]);

  useEffect(() => {
    let cancelled = false;
    const missing = [...expanded].filter((p) => !requested.current.has(p));
    if (missing.length === 0) return;
    for (const p of missing) requested.current.add(p);

    void Promise.all(
      missing.map(async (dirPath) => {
        try {
          const result = await getTree(repoId, dirPath, refName);
          if (cancelled) return;
          setDirs((prev) => new Map(prev).set(dirPath, { entries: isNotFound(result) ? [] : result, error: isNotFound(result) ? result.reason : null }));
        } catch (e) {
          if (!cancelled) setDirs((prev) => new Map(prev).set(dirPath, { entries: [], error: String(e) }));
        }
      }),
    );

    return () => {
      cancelled = true;
      // Undo the "requested" mark for anything this invocation started
      // but never finished writing into `dirs` -- otherwise React 18
      // Strict Mode's dev-only mount -> cleanup -> mount cycle cancels
      // the first invocation's fetch (discarding its result) while
      // `requested` (a ref, untouched by the cleanup) still shows those
      // paths as already requested, so the second, real invocation skips
      // them entirely and the tree is stranded on "Loading..." forever.
      for (const p of missing) requested.current.delete(p);
    };
  }, [expanded, repoId, refName]);

  function toggle(dirPath: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(dirPath)) next.delete(dirPath);
      else next.add(dirPath);
      return next;
    });
  }

  return (
    <nav aria-label="Repository files" className="flex flex-col gap-0.5 text-sm">
      <TreeLevel
        dirPath=""
        depth={0}
        expanded={expanded}
        dirs={dirs}
        onToggle={toggle}
        repoId={repoId}
        repoName={repoName}
        refQuery={refQuery}
        activePath={activePath}
        activeIsDir={activeIsDir}
      />
    </nav>
  );
}

function TreeLevel({
  dirPath,
  depth,
  expanded,
  dirs,
  onToggle,
  repoId,
  repoName,
  refQuery,
  activePath,
  activeIsDir,
}: {
  dirPath: string;
  depth: number;
  expanded: Set<string>;
  dirs: Map<string, DirState>;
  onToggle: (path: string) => void;
  repoId: string;
  repoName: string;
  refQuery: string;
  activePath: string;
  activeIsDir: boolean;
}) {
  const { t } = useTranslation();
  const state = dirs.get(dirPath);
  if (!state) {
    return <div style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }} className="py-1 text-xs text-muted-foreground">Loading…</div>;
  }
  if (state.error) {
    return <div style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }} className="py-1 text-xs text-destructive">{state.error}</div>;
  }

  const entries = state.entries ?? [];
  const sorted = entries.slice().sort((a, b) => Number(b.is_dir) - Number(a.is_dir) || a.name.localeCompare(b.name));

  return (
    <>
      {sorted.map((entry) => {
        const entryPath = dirPath ? `${dirPath}/${entry.name}` : entry.name;
        const isActive = entry.is_dir ? activeIsDir && activePath === entryPath : !activeIsDir && activePath === entryPath;
        const activeTone = isActive ? "bg-muted font-medium text-foreground" : "text-muted-foreground";
        const rowClass = `flex items-center gap-1.5 rounded-md py-1 pr-2 text-left font-mono text-xs hover:bg-muted/70 ${activeTone}`;

        if (entry.is_dir) {
          const isExpanded = expanded.has(entryPath);
          return (
            <div key={entryPath}>
              <div style={{ paddingLeft: `${depth * 0.9}rem` }} className={`flex items-center gap-1.5 rounded-md text-left font-mono text-xs hover:bg-muted/70 ${activeTone}`}>
                <button
                  type="button"
                  onClick={(e) => {
                    e.preventDefault();
                    onToggle(entryPath);
                  }}
                  className="flex size-4 shrink-0 items-center justify-center text-muted-foreground"
                  aria-label={isExpanded ? `Collapse ${entry.name}` : `Expand ${entry.name}`}
                >
                  {isExpanded ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
                </button>
                <Link
                  to={`/repos/${repoId}/tree/${entryPath}${refQuery}`}
                  state={{ repoPath: repoName }}
                  className="flex min-w-0 flex-1 items-center gap-1.5 py-1 pr-2"
                  title={entryPath}
                >
                  <Folder className="size-3.5 shrink-0" />
                  <span className="min-w-0 flex-1 truncate">{entry.name}</span>
                </Link>
              </div>
              {isExpanded && (
                <TreeLevel
                  dirPath={entryPath}
                  depth={depth + 1}
                  expanded={expanded}
                  dirs={dirs}
                  onToggle={onToggle}
                  repoId={repoId}
                  repoName={repoName}
                  refQuery={refQuery}
                  activePath={activePath}
                  activeIsDir={activeIsDir}
                />
              )}
            </div>
          );
        }

        if (entry.is_submodule) {
          return (
            <div
              key={entryPath}
              style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }}
              className={rowClass}
              title={`${entryPath} · ${t("repo_browse_page.submodule")} · ${entry.oid}`}
            >
              <GitBranch className="size-3.5 shrink-0 text-blue-600" />
              <span className="min-w-0 flex-1 truncate">{entry.name}</span>
              <span className="shrink-0 text-[10px] text-muted-foreground">{t("repo_browse_page.submodule")} · {entry.oid.slice(0, 8)}</span>
            </div>
          );
        }

        return (
          <Link
            key={entryPath}
            to={`/repos/${repoId}/blob/${entryPath}${refQuery}`}
            state={{ repoPath: repoName }}
            style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }}
            className={rowClass}
            title={entryPath}
          >
            <File className="size-3.5 shrink-0" />
            <span className="min-w-0 flex-1 truncate">{entry.name}</span>
          </Link>
        );
      })}
      {entries.length === 0 && (
        <div style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }} className="py-1 text-xs text-muted-foreground">
          empty
        </div>
      )}
    </>
  );
}
