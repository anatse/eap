import { Link } from "react-router";
import { useTranslation } from "react-i18next";
import { GitBranch, Tag as TagIcon } from "lucide-react";
import type { CommitGraphNode } from "@/api";
import { Badge } from "@/components/ui/badge";
import { layoutCommitGraph } from "@/lib/commitGraphLayout";

const ROW_HEIGHT = 36;
const COL_WIDTH = 18;
const NODE_RADIUS = 4;
// Tailwind's own 500-weight blue/emerald/amber/red/violet/cyan/pink/lime --
// distinguishable from each other and legible on both a light and a dark
// card background, cycled by lane column so a long-running branch keeps
// one consistent color the whole way down.
const LANE_COLORS = ["#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#06b6d4", "#ec4899", "#84cc16"];

function laneColor(col: number): string {
  return LANE_COLORS[col % LANE_COLORS.length];
}

function firstLine(message: string): string {
  return message.split("\n")[0];
}

/// Backlog item 10 (tasks/impove_05_09.md): the actual DAG drawing --
/// `layoutCommitGraph` assigns lanes, this just turns that into an SVG
/// (one continuous drawing behind a normal HTML row list, not one SVG per
/// row) plus the per-commit message/author/ref-label row next to it.
///
/// Deliberately does not use `LinkedCommitMessage`: that component fires
/// its own `GET .../task-references` call per commit, which is fine for
/// `CommitHistoryPage`'s 30-commit pages but would mean 150-300 concurrent
/// requests here -- full task-reference linkification already lives on
/// the dedicated history/diff views this page links out to.
export function CommitGraph({ repoId, repoName, commits }: { repoId: string; repoName: string; commits: CommitGraphNode[] }) {
  const { t, i18n } = useTranslation();
  const layout = layoutCommitGraph(commits);
  const svgWidth = layout.laneCount * COL_WIDTH;
  const svgHeight = commits.length * ROW_HEIGHT;

  function x(col: number): number {
    return col * COL_WIDTH + COL_WIDTH / 2;
  }
  function y(row: number): number {
    return row * ROW_HEIGHT + ROW_HEIGHT / 2;
  }

  return (
    <div className="flex">
      <svg width={svgWidth} height={svgHeight} className="shrink-0" role="img" aria-label={t("repo_graph_page.title")}>
        {layout.edges.map((e, i) => {
          const x1 = x(e.fromCol);
          const y1 = y(e.fromRow);
          const x2 = x(e.toCol);
          const y2 = y(e.toRow);
          const d = e.fromCol === e.toCol ? `M${x1},${y1} L${x2},${y2}` : `M${x1},${y1} C${x1},${(y1 + y2) / 2} ${x2},${(y1 + y2) / 2} ${x2},${y2}`;
          return <path key={i} d={d} fill="none" stroke={laneColor(e.fromCol)} strokeWidth={1.5} />;
        })}
        {layout.nodes.map((n) => (
          <circle key={n.oid} cx={x(n.col)} cy={y(n.row)} r={NODE_RADIUS} fill={laneColor(n.col)} />
        ))}
      </svg>
      <div className="min-w-0 flex-1">
        {commits.map((commit) => (
          <div key={commit.oid} className="flex items-center gap-2 border-b px-2 last:border-b-0" style={{ height: ROW_HEIGHT }} title={commit.message}>
            {commit.refs.map((r) => (
              <Badge
                key={r.name}
                variant={r.is_default ? "secondary" : "outline"}
                className="shrink-0 gap-1 text-[10px]"
                title={r.is_default ? t("repo_graph_page.default_branch") : r.is_tag ? t("repo_graph_page.tag") : undefined}
              >
                {r.is_tag ? <TagIcon className="size-2.5" /> : <GitBranch className="size-2.5" />}
                {r.name}
              </Badge>
            ))}
            <Link to={`/repos/${repoId}/commits/${commit.oid}`} state={{ repoPath: repoName }} className="min-w-0 flex-1 truncate text-sm hover:underline">
              {firstLine(commit.message)}
            </Link>
            <span className="shrink-0 truncate text-xs text-muted-foreground">{commit.author.name}</span>
            <span className="hidden shrink-0 text-xs text-muted-foreground sm:inline">{new Date(commit.author_time).toLocaleDateString(i18n.language)}</span>
            <Link
              to={`/repos/${repoId}/commits/${commit.oid}`}
              state={{ repoPath: repoName }}
              aria-label={t("repo_graph_page.view_commit", { sha: commit.oid })}
              className="shrink-0 font-mono text-xs text-muted-foreground hover:underline"
            >
              {commit.oid.slice(0, 7)}
            </Link>
          </div>
        ))}
      </div>
    </div>
  );
}
