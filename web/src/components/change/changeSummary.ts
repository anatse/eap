/**
 * What the change page says about its lists before they are opened: how many of each status, which tasks are still open, and what colour a
 * status gets. Pure, so the tiles, the progress strip and the tabs read one answer.
 */

export type Tone = "ok" | "active" | "bad" | "neutral";

const OK = new Set(["done", "completed", "merged", "success", "succeeded", "published", "passed", "accepted"]);
const ACTIVE = new Set(["in_progress", "running", "active", "open", "pending", "queued", "claimed", "started", "created", "pausing"]);
const BAD = new Set(["blocked", "failed", "failure", "error", "cancelled", "canceled", "rejected", "timed_out", "cancelling"]);

export function statusTone(status: string): Tone {
  const s = status.toLowerCase();
  return OK.has(s) ? "ok" : BAD.has(s) ? "bad" : ACTIVE.has(s) ? "active" : "neutral";
}

/** `[status, count]` pairs, the most frequent first (ties in the order they first appear). */
export function countBy<T>(items: readonly T[], key: (item: T) => string): [string, number][] {
  const counts = new Map<string, number>();
  for (const item of items) counts.set(key(item), (counts.get(key(item)) ?? 0) + 1);
  return [...counts.entries()].sort((a, b) => b[1] - a[1]);
}

const OPEN_ORDER = ["blocked", "in_progress"];

/** Tasks that still need someone first (blocked, then in progress, then the rest), and the finished ones apart. */
export function splitTasks<T extends { status: string }>(tasks: readonly T[]): { open: T[]; done: T[] } {
  const done = tasks.filter((task) => task.status === "done");
  const rank = (task: T) => {
    const at = OPEN_ORDER.indexOf(task.status);
    return at === -1 ? OPEN_ORDER.length : at;
  };
  const open = tasks.filter((task) => task.status !== "done").sort((a, b) => rank(a) - rank(b));
  return { open, done };
}

/** The first characters of an identifier, for a row that links to the whole one. */
export const shortId = (id: string): string => id.slice(0, 8);

/** `count × status` in the order given, for a tile's second line: "20 completed · 1 running". */
export function describeCounts(pairs: readonly [string, number][]): string {
  return pairs.map(([status, count]) => `${count} ${status.replace(/_/g, " ")}`).join(" · ");
}
