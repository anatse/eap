// Pure navigation model of the specification page (REQ-SVW-008): which element
// is selected (the `item` query parameter), the tree built from the projection
// and the breadcrumb trail. No React here, so `specNav.test.ts` runs the real
// code under `node --test`.

import { type ChangeTaskProgress, getChangeTaskProgress } from "./taskProgress.ts";

export type ChangeArtifact = "proposal" | "design" | "tasks";

export type SpecItem =
  | { kind: "overview" }
  | { kind: "capability"; key: string }
  | { kind: "change"; slug: string }
  | { kind: "change_artifact"; slug: string; artifact: ChangeArtifact }
  | { kind: "change_delta"; slug: string; capability: string };

/// Parses the `item` query parameter. Anything unrecognised is the overview:
/// a stale or hand-edited URL must never produce an empty page.
export function parseItem(raw: string | null): SpecItem {
  if (!raw) return { kind: "overview" };
  const parts = raw.split("/");
  if (parts[0] === "specs" && parts.length === 2 && parts[1]) {
    return { kind: "capability", key: parts[1] };
  }
  if (parts[0] === "changes" && parts[1]) {
    const slug = parts[1];
    if (parts.length === 2) return { kind: "change", slug };
    if (parts.length === 3 && (parts[2] === "proposal" || parts[2] === "design" || parts[2] === "tasks")) {
      return { kind: "change_artifact", slug, artifact: parts[2] };
    }
    if (parts.length === 4 && parts[2] === "specs" && parts[3]) {
      return { kind: "change_delta", slug, capability: parts[3] };
    }
  }
  return { kind: "overview" };
}

export function formatItem(item: SpecItem): string | null {
  switch (item.kind) {
    case "overview":
      return null;
    case "capability":
      return `specs/${item.key}`;
    case "change":
      return `changes/${item.slug}`;
    case "change_artifact":
      return `changes/${item.slug}/${item.artifact}`;
    case "change_delta":
      return `changes/${item.slug}/specs/${item.capability}`;
  }
}

/// The `?…` string for a link to `item`, keeping every other parameter (search,
/// filters) as it is.
export function searchWithItem(current: URLSearchParams, item: SpecItem): string {
  const params = new URLSearchParams(current);
  const formatted = formatItem(item);
  if (formatted) params.set("item", formatted);
  else params.delete("item");
  const text = params.toString();
  return text ? `?${text}` : "";
}

// The slice of the API types the model needs. Structural, so the real
// `SpecInfo`/`SpecChangeSummaryInfo`/`SpecChangeInfo` satisfy it without a copy.
export interface NavCapability {
  key: string;
  title: string | null;
}
export interface NavChangeSummary {
  source_repo_id: string;
  slug: string;
  title: string | null;
  archived_at: string | null;
  task_count: number;
  completed_task_count?: number;
}
export interface NavChangeDetail {
  proposal: string | null;
  deltas: { capability_key: string }[];
  tasks: unknown[];
}

export type NavNodeKind = "group" | "capability" | "change" | "artifact" | "delta";

export interface NavNode {
  id: string;
  kind: NavNodeKind;
  /// A group's or artifact's name (translated by the caller); for a capability
  /// or a change, its code.
  label: string;
  /// Capability and change rows: the human title under the code, when it says
  /// more than the code itself.
  title?: string | null;
  /// Change rows: where its tasks stand (done / total / "in progress"), the same
  /// reading the overview list shows.
  progress?: ChangeTaskProgress;
  /// Groups: how many of their entries the filter left, out of how many.
  count?: { shown: number; total: number };
  /// The `item` this node selects. `null` for a pure group.
  item: SpecItem | null;
  /// A change node's children are known only once its detail is loaded.
  children?: NavNode[];
  loadSlug?: string;
}

export const STATUS_FILTERS = ["active", "all", "archived"] as const;
export type StatusFilter = (typeof STATUS_FILTERS)[number];
export const TASK_STATUS_FILTERS = ["all", "not_started", "in_progress", "completed"] as const;
export type TaskStatusFilter = (typeof TASK_STATUS_FILTERS)[number];

/// One filter for the navigator and the overview alike, read from the URL:
/// `q` (code or title), `status` (absent = active changes), `task_status`.
export interface SpecFilter {
  query: string;
  status: StatusFilter;
  taskStatus: TaskStatusFilter;
}

export function parseFilter(params: URLSearchParams): SpecFilter {
  const status = params.get("status");
  const taskStatus = params.get("task_status");
  return {
    query: (params.get("q") ?? "").trim().toLowerCase(),
    status: (STATUS_FILTERS as readonly string[]).includes(status ?? "") ? (status as StatusFilter) : "active",
    taskStatus: (TASK_STATUS_FILTERS as readonly string[]).includes(taskStatus ?? "") ? (taskStatus as TaskStatusFilter) : "all",
  };
}

/// The URL form of a filter value: defaults are left out, so a plain link is the default view.
export function filterParam(name: "status" | "task_status", value: string): string | null {
  if (name === "status") return value === "active" ? null : value;
  return value === "all" ? null : value;
}

function textMatches(query: string, ...texts: (string | null | undefined)[]): boolean {
  return query === "" || texts.some((text) => (text ?? "").toLowerCase().includes(query));
}

export function changeMatches(change: NavChangeSummary, filter: SpecFilter): boolean {
  if (filter.status === "active" && change.archived_at) return false;
  if (filter.status === "archived" && !change.archived_at) return false;
  if (filter.taskStatus !== "all" && getChangeTaskProgress(change).kind !== filter.taskStatus) return false;
  return textMatches(filter.query, change.slug, change.title);
}

/// Matches what the row shows -- the key and the title under it -- so a hit
/// in a hidden "… Specification" suffix never lists a row without a highlight.
export function capabilityMatches(capability: NavCapability, query: string): boolean {
  return textMatches(query, capability.key, capabilityTitle(capability));
}

/// A spec title often just repeats its key ("agent-run-journal Specification"):
/// show it under the code only when it adds words.
export function capabilityTitle(capability: NavCapability): string | null {
  const title = (capability.title ?? "").replace(/\s+Specification$/i, "").trim();
  const words = (text: string) => text.toLowerCase().replace(/[-_\s]+/g, " ");
  return title === "" || words(title) === words(capability.key) ? null : title;
}

export const DEFAULT_FILTER: SpecFilter = { query: "", status: "all", taskStatus: "all" };

export const GROUP_SPECS = "group:specs";
export const GROUP_CHANGES = "group:changes";
export const GROUP_ARCHIVE = "group:archive";

/// Path of `design.md`: the projection does not carry it, so the page reads the
/// file itself and shows it in the main pane. An archived change lives under
/// `openspec/changes/archive/<YYYY-MM-DD>-<slug>/`.
export function designFilePath(change: NavChangeSummary): string {
  if (change.archived_at) {
    return `openspec/changes/archive/${change.archived_at.slice(0, 10)}-${change.slug}/design.md`;
  }
  return `openspec/changes/${change.slug}/design.md`;
}

export function designFileHref(change: NavChangeSummary): string {
  return `/repos/${change.source_repo_id}/blob/${designFilePath(change)}`;
}

/// The artifacts of a change that the projection has, as tree nodes: the navigator and the change card list the same ones.
export function changeChildren(change: Pick<NavChangeSummary, "slug" | "source_repo_id" | "archived_at">, detail: NavChangeDetail): NavNode[] {
  const children: NavNode[] = [];
  if (detail.proposal) {
    children.push({ id: `changes/${change.slug}/proposal`, kind: "artifact", label: "proposal", item: { kind: "change_artifact", slug: change.slug, artifact: "proposal" } });
  }
  children.push({ id: `changes/${change.slug}/design`, kind: "artifact", label: "design", item: { kind: "change_artifact", slug: change.slug, artifact: "design" } });
  if (detail.tasks.length > 0) {
    children.push({ id: `changes/${change.slug}/tasks`, kind: "artifact", label: "tasks", item: { kind: "change_artifact", slug: change.slug, artifact: "tasks" } });
  }
  // One node per capability the change's deltas actually touch -- whatever
  // appears in the projection, not a fixed list.
  const seen = new Set<string>();
  for (const delta of detail.deltas) {
    if (seen.has(delta.capability_key)) continue;
    seen.add(delta.capability_key);
    children.push({
      id: `changes/${change.slug}/specs/${delta.capability_key}`,
      kind: "delta",
      label: delta.capability_key,
      item: { kind: "change_delta", slug: change.slug, capability: delta.capability_key },
    });
  }
  return children;
}

function changeNode(change: NavChangeSummary, details: ReadonlyMap<string, NavChangeDetail>): NavNode {
  const detail = details.get(change.slug);
  return {
    id: `changes/${change.slug}`,
    kind: "change",
    label: change.slug,
    title: change.title && change.title !== change.slug ? change.title : null,
    progress: getChangeTaskProgress(change),
    item: { kind: "change", slug: change.slug },
    children: detail ? changeChildren(change, detail) : undefined,
    loadSlug: change.slug,
  };
}

/// The navigator tree under `filter`. A group the filter empties is still
/// listed with its count, so "nothing here" stays visible; the archive group
/// exists only when the status filter lets archived changes in.
export function buildSpecTree(input: {
  capabilities: readonly NavCapability[];
  changes: readonly NavChangeSummary[];
  details: ReadonlyMap<string, NavChangeDetail>;
  filter?: SpecFilter;
}): NavNode[] {
  const filter = input.filter ?? DEFAULT_FILTER;
  const capabilities = input.capabilities.filter((c) => capabilityMatches(c, filter.query));
  const active = input.changes.filter((c) => !c.archived_at);
  const archived = input.changes.filter((c) => c.archived_at);
  const groups: NavNode[] = [
    {
      id: GROUP_SPECS,
      kind: "group",
      label: "specs",
      item: null,
      count: { shown: capabilities.length, total: input.capabilities.length },
      children: capabilities.map((c) => ({
        id: `specs/${c.key}`,
        kind: "capability" as const,
        label: c.key,
        title: capabilityTitle(c),
        item: { kind: "capability" as const, key: c.key },
      })),
    },
  ];
  if (filter.status !== "archived") {
    const shown = active.filter((c) => changeMatches(c, filter));
    groups.push({ id: GROUP_CHANGES, kind: "group", label: "changes", item: null, count: { shown: shown.length, total: active.length }, children: shown.map((c) => changeNode(c, input.details)) });
  }
  if (filter.status !== "active" && archived.length > 0) {
    const shown = archived.filter((c) => changeMatches(c, filter));
    groups.push({ id: GROUP_ARCHIVE, kind: "group", label: "archive", item: null, count: { shown: shown.length, total: archived.length }, children: shown.map((c) => changeNode(c, input.details)) });
  }
  return groups;
}

/// Groups to open while a search is typed: every group with a match.
export function groupsWithMatches(tree: readonly NavNode[]): string[] {
  return tree.filter((n) => n.kind === "group" && (n.children?.length ?? 0) > 0).map((n) => n.id);
}

/// Ids of the nodes that must be open for `item` to be visible.
export function ancestorIds(item: SpecItem, changes: readonly NavChangeSummary[]): string[] {
  switch (item.kind) {
    case "overview":
      return [];
    case "capability":
      return [GROUP_SPECS];
    case "change":
    case "change_artifact":
    case "change_delta": {
      const change = changes.find((c) => c.slug === item.slug);
      const group = change?.archived_at ? GROUP_ARCHIVE : GROUP_CHANGES;
      return item.kind === "change" ? [group] : [group, `changes/${item.slug}`];
    }
  }
}

/// A breadcrumb segment: `label` is either a literal (a title, a key) or the
/// name of a translation key chosen by the caller via `labelKey`.
export interface Crumb {
  label?: string;
  labelKey?: "overview" | "proposal" | "design" | "tasks";
  item?: SpecItem;
}

/// The trail below `Репозитории / <repo> / Спецификация`.
export function buildCrumbs(item: SpecItem, input: { capabilities: readonly NavCapability[]; changes: readonly NavChangeSummary[] }): Crumb[] {
  switch (item.kind) {
    case "overview":
      return [];
    case "capability": {
      const cap = input.capabilities.find((c) => c.key === item.key);
      return [{ label: cap?.title ?? item.key, item }];
    }
    case "change":
    case "change_artifact":
    case "change_delta": {
      const change = input.changes.find((c) => c.slug === item.slug);
      const root: Crumb = { label: change?.title ?? item.slug, item: { kind: "change", slug: item.slug } };
      if (item.kind === "change") return [root];
      if (item.kind === "change_artifact") return [root, { labelKey: item.artifact, item }];
      return [root, { label: item.capability, item }];
    }
  }
}

export const NAV_WIDTH_DEFAULT = 288;
export const NAV_WIDTH_MIN = 200;
export const NAV_WIDTH_MAX = 640;

export function clampNavWidth(width: number): number {
  return Math.min(NAV_WIDTH_MAX, Math.max(NAV_WIDTH_MIN, Math.round(width)));
}

/// The stored navigator width, or the default when nothing usable is stored
/// (absent, not a number, storage blocked).
export function parseStoredNavWidth(raw: string | null): number {
  if (raw === null || raw.trim() === "") return NAV_WIDTH_DEFAULT;
  const value = Number(raw);
  return Number.isFinite(value) ? clampNavWidth(value) : NAV_WIDTH_DEFAULT;
}
