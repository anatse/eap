/// Backlog item 10 (tasks/impove_05_09.md): pure lane/column layout for a
/// Bitbucket-style branch/commit network graph. The backend
/// (`GET /repos/{id}/commit-graph`) deliberately returns only raw
/// commits + parent oids, newest-first -- this is the "backend returns
/// primitives, UI computes layout" split the codebase already draws for
/// diffs and blame (see `history.rs`'s own doc on the endpoint).
///
/// The algorithm is the standard sequential "railway" layout every real
/// git-graph tool (gitk, SourceTree, GitKraken) uses: walk newest-first,
/// track which column each in-flight lane is currently waiting to reach
/// (its next expected oid), and converge two lanes into one the moment
/// they turn out to share a parent -- rather than ever drawing two
/// parallel lanes racing toward the same ancestor.
export interface CommitGraphInput {
  oid: string;
  parents: string[];
}

export interface GraphLayoutNode {
  oid: string;
  col: number;
  row: number;
}

export interface GraphLayoutEdge {
  fromCol: number;
  fromRow: number;
  toCol: number;
  toRow: number;
}

export interface CommitGraphLayout {
  /// Same order and length as the input commits.
  nodes: GraphLayoutNode[];
  edges: GraphLayoutEdge[];
  /// The widest the lane railway ever got -- how many columns wide the
  /// drawing needs to be.
  laneCount: number;
}

export function layoutCommitGraph(commits: CommitGraphInput[]): CommitGraphLayout {
  // `lanes[i]` is the oid an in-flight lane at column `i` is waiting to
  // reach, or `null` if that column is currently free for reuse.
  // `awaitingCol` is the same information, indexed the other way round,
  // for O(1) "does anyone already await this oid" lookups.
  const lanes: (string | null)[] = [];
  const awaitingCol = new Map<string, number>();
  const oidToRowCol = new Map<string, { row: number; col: number }>();
  const nodes: GraphLayoutNode[] = [];
  // Edges reference their target by oid, not by row/col: the target
  // commit's own row isn't known yet at the point a child is processed
  // (it's further down the newest-first list) -- resolved in a second
  // pass below, once every row has been assigned.
  const symbolicEdges: { fromRow: number; fromCol: number; toOid: string }[] = [];

  function allocateLane(): number {
    const free = lanes.indexOf(null);
    if (free !== -1) return free;
    lanes.push(null);
    return lanes.length - 1;
  }

  commits.forEach((commit, row) => {
    let col = awaitingCol.get(commit.oid);
    if (col === undefined) {
      // Nobody in this window is waiting for this commit -- it's a fresh
      // tip (a real branch/tag tip, or just where the fetched window
      // happens to start).
      col = allocateLane();
    }
    awaitingCol.delete(commit.oid);
    oidToRowCol.set(commit.oid, { row, col });
    nodes.push({ oid: commit.oid, col, row });

    const [firstParent, ...mergeParents] = commit.parents;
    if (firstParent === undefined) {
      // Root commit -- nothing to continue, free this column.
      lanes[col] = null;
      return;
    }

    symbolicEdges.push({ fromRow: row, fromCol: col, toOid: firstParent });
    const firstParentCol = awaitingCol.get(firstParent);
    if (firstParentCol === undefined) {
      // The common case: this lane's own lineage continues straight down
      // through the same column.
      lanes[col] = firstParent;
      awaitingCol.set(firstParent, col);
    } else {
      // Another (more recent) sibling already claimed a lane heading to
      // this same parent -- this column's lineage converges into that
      // one rather than racing it in parallel, so it's free from here on.
      lanes[col] = null;
    }

    // A merge commit's remaining parents each need their own lane
    // (unless something already awaits them too).
    for (const parent of mergeParents) {
      symbolicEdges.push({ fromRow: row, fromCol: col, toOid: parent });
      if (!awaitingCol.has(parent)) {
        const mergeCol = allocateLane();
        lanes[mergeCol] = parent;
        awaitingCol.set(parent, mergeCol);
      }
    }
  });

  const edges: GraphLayoutEdge[] = [];
  for (const e of symbolicEdges) {
    // A parent outside the fetched window (the walk was cut off by
    // `limit`) has no row to draw to -- the edge is simply not drawn,
    // matching the response's own honest `truncated` flag rather than
    // guessing where an unseen ancestor would go.
    const target = oidToRowCol.get(e.toOid);
    if (!target) continue;
    edges.push({ fromCol: e.fromCol, fromRow: e.fromRow, toCol: target.col, toRow: target.row });
  }

  return { nodes, edges, laneCount: Math.max(1, lanes.length) };
}
