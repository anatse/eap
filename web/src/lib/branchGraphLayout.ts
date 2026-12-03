import type { CommitGraphNode } from "@/api";

/// Backlog item 10 (tasks/impove_05_09.md, user-reported follow-up): a
/// *simplified* branch graph -- one node per branch, not one per commit
/// -- distinct from `commitGraphLayout.ts`'s full commit DAG. Derived
/// entirely from the same `GET /repos/{id}/commit-graph` payload the
/// commit graph already fetches: no second endpoint.
export interface BranchGraphNode {
  name: string;
  tipOid: string;
  isDefault: boolean;
}

export interface BranchGraphEdge {
  /// The branch that forked off, or was merged.
  from: string;
  /// The branch it forked from, or was merged into.
  to: string;
  kind: "forked" | "merged";
  /// The commit the relationship was discovered at -- the fork point for
  /// `"forked"`, the real merge commit for `"merged"`.
  atOid: string;
}

export interface BranchGraph {
  nodes: BranchGraphNode[];
  edges: BranchGraphEdge[];
}

/// For each branch, walks its own first-parent chain (the "same branch,
/// no merges" convention every git tool uses) back from its tip until it
/// either (a) reaches a commit some *other* branch's ref also names, or
/// (b) rejoins the default branch's own first-parent chain -- whichever
/// comes first becomes the one `"forked"` edge this branch gets, and the
/// walk stops there (each branch has at most one fork parent, by
/// construction). Along the way (within that same bounded realm), any
/// merge commit (2+ parents) whose non-first parent is exactly some
/// other branch's own current tip becomes a `"merged"` edge.
///
/// **Rejoining the default branch's chain, not matching its exact tip
/// oid, is the load-bearing check.** A ref only labels a branch's
/// *current* tip -- the commit a feature branch actually forked from is
/// almost always an *older* point on the default branch's history that
/// no longer carries any label at all, because the default branch kept
/// moving after the fork. Looking for an exact `tipToBranch` match alone
/// (as an earlier version of this function did) means that point is
/// silently invisible, and the walk keeps going -- past the real fork
/// point, back through what is now shared trunk history, redundantly
/// re-discovering the same merge commits once per branch that happens to
/// share that tail, and occasionally misattributing a fork to whichever
/// *other* feature branch's walk happened to reach a shared ancestor
/// first (an accident of walk order, not a real relationship, since two
/// siblings forked from the same trunk commit are not forked from each
/// other). Precomputing the default branch's own chain as a set once,
/// and checking membership in it, finds the true fork point regardless
/// of how far the default branch has since moved.
export function deriveBranchGraph(commits: CommitGraphNode[]): BranchGraph {
  const byOid = new Map(commits.map((c) => [c.oid, c]));
  const tipToBranch = new Map<string, string>();
  const nodesByName = new Map<string, BranchGraphNode>();
  let defaultBranchName: string | null = null;
  for (const c of commits) {
    for (const r of c.refs) {
      if (r.is_tag) continue;
      tipToBranch.set(c.oid, r.name);
      nodesByName.set(r.name, { name: r.name, tipOid: c.oid, isDefault: r.is_default });
      if (r.is_default) defaultBranchName = r.name;
    }
  }

  const defaultChainOids = new Set<string>();
  if (defaultBranchName) {
    let cur = byOid.get(nodesByName.get(defaultBranchName)!.tipOid);
    for (let steps = 0; cur && steps < commits.length; steps++) {
      defaultChainOids.add(cur.oid);
      const parentOid: string | undefined = cur.parents[0];
      cur = parentOid !== undefined ? byOid.get(parentOid) : undefined;
    }
  }

  const edges: BranchGraphEdge[] = [];

  for (const node of nodesByName.values()) {
    const isDefaultBranch = node.name === defaultBranchName;
    let current = byOid.get(node.tipOid);
    // Bounded by the fetched window's own size -- a real cycle can't
    // exist in a commit DAG, this just guards against ever spinning past
    // the data actually available. The default branch itself walks the
    // whole window (it has no fork point to stop at, only merges to
    // collect); every other branch stops as soon as its own bounded
    // realm ends.
    for (let steps = 0; current && steps < commits.length; steps++) {
      const [firstParentOid, ...mergeParents] = current.parents;
      for (const parentOid of mergeParents) {
        const mergedBranch = tipToBranch.get(parentOid);
        if (mergedBranch && mergedBranch !== node.name) {
          edges.push({ from: mergedBranch, to: node.name, kind: "merged", atOid: current.oid });
        }
      }
      if (firstParentOid === undefined) break;
      if (isDefaultBranch) {
        current = byOid.get(firstParentOid);
        continue;
      }
      const forkParentBranch = tipToBranch.get(firstParentOid);
      if (forkParentBranch && forkParentBranch !== node.name) {
        edges.push({ from: node.name, to: forkParentBranch, kind: "forked", atOid: current.oid });
        break;
      }
      if (defaultBranchName && defaultChainOids.has(firstParentOid)) {
        edges.push({ from: node.name, to: defaultBranchName, kind: "forked", atOid: current.oid });
        break;
      }
      current = byOid.get(firstParentOid);
    }
  }

  return { nodes: [...nodesByName.values()], edges };
}

export interface PositionedBranchNode extends BranchGraphNode {
  depth: number;
  order: number;
}

/// A tidy tree layout over the `"forked"` edges only (each branch has at
/// most one -- a lane converges exactly once), leaves assigned
/// sequential `order` left-to-right and internal nodes centered over
/// their children. `"merged"` edges never affect this shape; they're
/// drawn as extra arrows over whatever positions the fork tree already
/// produced. A branch with no discovered fork parent (its own history
/// didn't converge within the fetched window) is its own tree root.
export function layoutBranchTree(nodes: BranchGraphNode[], edges: BranchGraphEdge[]): PositionedBranchNode[] {
  const parentOf = new Map<string, string>();
  for (const e of edges) if (e.kind === "forked" && !parentOf.has(e.from)) parentOf.set(e.from, e.to);

  const childrenOf = new Map<string, string[]>();
  for (const [child, parent] of parentOf) {
    if (!nodes.some((n) => n.name === parent)) continue;
    const list = childrenOf.get(parent) ?? [];
    list.push(child);
    childrenOf.set(parent, list);
  }

  const roots = nodes.filter((n) => !parentOf.has(n.name) || !nodes.some((m) => m.name === parentOf.get(n.name)));
  // Default branch first, then everything else in the order the backend
  // returned it (already newest-tip-first) -- a stable, deterministic
  // layout rather than one that reshuffles between fetches.
  roots.sort((a, b) => (a.isDefault === b.isDefault ? 0 : a.isDefault ? -1 : 1));

  const positioned = new Map<string, PositionedBranchNode>();
  let nextOrder = 0;
  const visiting = new Set<string>();

  function place(name: string, depth: number): number {
    const node = nodes.find((n) => n.name === name);
    if (!node || visiting.has(name)) return nextOrder;
    visiting.add(name);
    const children = childrenOf.get(name) ?? [];
    if (children.length === 0) {
      const order = nextOrder++;
      positioned.set(name, { ...node, depth, order });
      return order;
    }
    const childOrders = children.map((c) => place(c, depth + 1));
    // Aligned with the *first* (leftmost) child, not centered over the
    // whole span -- for a real repo where one branch (typically the
    // default) has dozens of direct children, "centered" would bury it
    // in the middle of an arbitrarily wide row; aligning left keeps it
    // findable at a stable, predictable edge regardless of fan-out width.
    const order = childOrders[0];
    positioned.set(name, { ...node, depth, order });
    return order;
  }

  for (const root of roots) place(root.name, 0);
  // Any node unreachable from a root (shouldn't happen given `roots`'
  // own definition, but a real DAG edge case is cheaper to guard than to
  // prove impossible) still gets a position rather than vanishing.
  for (const node of nodes) if (!positioned.has(node.name)) positioned.set(node.name, { ...node, depth: 0, order: nextOrder++ });

  return [...positioned.values()];
}
