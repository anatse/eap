import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { ChangeTaskProgressBadge } from "./ChangeProgress";
import { highlightMatches } from "./format";
import { SpecFilterBar } from "./SpecFilterBar";
import { type NavChangeSummary, type NavNode, type SpecFilter, type SpecItem, ancestorIds, formatItem, groupsWithMatches, searchWithItem } from "./specNav";

/// The left tree of the specification page (REQ-SVW-008). It renders whatever
/// `buildSpecTree` derived from the projection; it holds no list of artifacts
/// of its own. A node with a `loadSlug` loads its change's detail on first open
/// so its children (proposal, tasks, capability deltas) can appear. The filter
/// bar on top narrows this tree and the overview together.
export function SpecNavigator({
  tree,
  filter,
  selected,
  changes,
  loadDetail,
  onNavigate,
}: {
  tree: NavNode[];
  filter: SpecFilter;
  selected: SpecItem;
  changes: readonly NavChangeSummary[];
  loadDetail: (slug: string) => void;
  /// Called after a link in the tree was followed (the mobile drawer closes).
  onNavigate?: () => void;
}) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const selectedId = formatItem(selected);
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set(ancestorIds(selected, changes)));

  // Following a link (or the browser's Back) to an item opens the path to it.
  useEffect(() => {
    const ancestors = ancestorIds(selected, changes);
    if (ancestors.length > 0) setOpen((prev) => new Set([...prev, ...ancestors]));
    if (selected.kind === "change" || selected.kind === "change_artifact" || selected.kind === "change_delta") loadDetail(selected.slug);
    // `selectedId` stands for `selected`, which is a fresh object each render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedId, changes]);

  // While searching, every group with a match opens, so a hit is never hidden
  // behind a collapsed group.
  const matchKey = filter.query ? groupsWithMatches(tree).join(",") : "";
  useEffect(() => {
    if (matchKey) setOpen((prev) => new Set([...prev, ...matchKey.split(",")]));
  }, [matchKey]);

  function toggle(node: NavNode) {
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(node.id)) next.delete(node.id);
      else {
        next.add(node.id);
        if (node.loadSlug) loadDetail(node.loadSlug);
      }
      return next;
    });
  }

  function labelOf(node: NavNode): string {
    if (node.kind === "group") return t(`repo_spec_page.nav.group_${node.label}`);
    if (node.kind === "delta") return t("repo_spec_page.nav.delta", { capability: node.label });
    if (node.kind === "artifact") return t(`repo_spec_page.nav.artifact_${node.label}`);
    return node.label;
  }

  function renderNode(node: NavNode, depth: number) {
    const expandable = node.children !== undefined || node.loadSlug !== undefined;
    const isOpen = open.has(node.id);
    const isSelected = node.item !== null && formatItem(node.item) === selectedId && selectedId !== null;
    const row = "flex min-h-8 min-w-0 flex-1 items-center gap-1.5 rounded px-1.5 py-1 text-sm outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring";
    const text = labelOf(node);
    return (
      <li key={node.id}>
        <div className={`flex items-center ${isSelected ? "rounded bg-muted font-medium" : ""}`} style={{ paddingLeft: `${depth * 0.75}rem` }}>
          {expandable ? (
            <button
              type="button"
              onClick={() => toggle(node)}
              aria-expanded={isOpen}
              aria-label={text}
              className="flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted"
            >
              {isOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
            </button>
          ) : (
            <span className="size-6 shrink-0" />
          )}
          {node.item ? (
            <Link
              to={{ search: searchWithItem(searchParams, node.item) }}
              onClick={onNavigate}
              aria-current={isSelected ? "page" : undefined}
              className={row}
              title={node.title ? `${text} — ${node.title}` : text}
            >
              {node.kind === "capability" || node.kind === "change" ? (
                <span className="flex min-w-0 flex-col leading-tight">
                  <span className="truncate font-mono text-[13px]">{highlightMatches(text, filter.query)}</span>
                  {node.title && <span className="truncate text-xs text-muted-foreground">{highlightMatches(node.title, filter.query)}</span>}
                  {node.progress && node.progress.kind !== "unknown" && (
                    <span className="mt-1 flex">
                      <ChangeTaskProgressBadge progress={node.progress} />
                    </span>
                  )}
                </span>
              ) : (
                <span className="truncate">{text}</span>
              )}
            </Link>
          ) : (
            <button type="button" onClick={() => toggle(node)} className={`${row} text-left font-medium text-muted-foreground`}>
              <span className="truncate">{text}</span>
              {node.count && (
                <span className="ml-auto text-[11px] tabular-nums">
                  {node.count.shown === node.count.total ? node.count.total : `${node.count.shown} / ${node.count.total}`}
                </span>
              )}
            </button>
          )}
        </div>
        {expandable && isOpen && (
          <ul>
            {node.children === undefined ? (
              <li className="py-1 text-xs text-muted-foreground" style={{ paddingLeft: `${(depth + 1) * 0.75 + 1.5}rem` }}>
                {t("common.loading")}
              </li>
            ) : (
              node.children.map((child) => renderNode(child, depth + 1))
            )}
          </ul>
        )}
      </li>
    );
  }

  return (
    <nav aria-label={t("repo_spec_page.nav.title")} className="flex flex-col gap-1">
      <SpecFilterBar filter={filter} />
      <Link
        to={{ search: searchWithItem(searchParams, { kind: "overview" }) }}
        onClick={onNavigate}
        aria-current={selected.kind === "overview" ? "page" : undefined}
        className={`flex min-h-8 items-center rounded px-1.5 py-1 text-sm hover:bg-muted ${selected.kind === "overview" ? "bg-muted font-medium" : ""}`}
      >
        {t("repo_spec_page.nav.overview")}
      </Link>
      <ul>{tree.map((node) => renderNode(node, 0))}</ul>
    </nav>
  );
}
