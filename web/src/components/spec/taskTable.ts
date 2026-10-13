// The task table's view state and its row selection (REQ-SVW-005). Pure: the filters live in the URL, and
// a row is identified by its task NUMBER everywhere (highlight, jump to a dependency) -- never by its
// position, which changes the moment a filter hides a row.

import type { TaskStatus } from "./taskView";

export type Verdict = "green" | "red" | "none";
export const SHOW_FILTERS = ["all", "active", "done", "red", "green"] as const;
export type ShowFilter = (typeof SHOW_FILTERS)[number];

export interface TaskView {
  hideDone: boolean;
  show: ShowFilter;
  /// The task number a dependency link pointed at: shown and highlighted even when a filter would hide it.
  focus: string | null;
}

export function parseTaskView(params: URLSearchParams): TaskView {
  const show = params.get("show");
  return {
    hideDone: params.get("hide_done") === "1",
    show: (SHOW_FILTERS as readonly string[]).includes(show ?? "") ? (show as ShowFilter) : "all",
    focus: params.get("focus") || null,
  };
}

/// The `search` for `view`, over `current` (other parameters stay); defaults are left out of the URL.
export function searchWithTaskView(current: URLSearchParams, view: TaskView): string {
  const params = new URLSearchParams(current);
  if (view.hideDone) params.set("hide_done", "1");
  else params.delete("hide_done");
  if (view.show !== "all") params.set("show", view.show);
  else params.delete("show");
  if (view.focus) params.set("focus", view.focus);
  else params.delete("focus");
  const text = params.toString();
  return text ? `?${text}` : "";
}

export interface RowInput {
  number: string | null;
  status: TaskStatus;
  verdict: Verdict;
}

/// "active" is anything not finished; red and green come from the platform's check records, so a task
/// with no checks (verdict none) is in neither.
export function matchesShow(show: ShowFilter, row: Pick<RowInput, "status" | "verdict">): boolean {
  switch (show) {
    case "all":
      return true;
    case "active":
      return row.status !== "done" && row.status !== "cancelled";
    case "done":
      return row.status === "done";
    case "red":
      return row.verdict === "red";
    case "green":
      return row.verdict === "green";
  }
}

export interface VisibleRows<T> {
  rows: (T & { outsideFilter: boolean })[];
  /// How many rows the filters hide (the counter over the table).
  hidden: number;
}

/// Rows in file order. The focused row (a dependency target) is kept even if the filters hide it and is
/// marked `outsideFilter`, so a jump never lands on nothing; `hidden` counts only what stays hidden.
export function visibleRows<T extends RowInput>(rows: readonly T[], view: TaskView): VisibleRows<T> {
  const shown: (T & { outsideFilter: boolean })[] = [];
  let hidden = 0;
  for (const row of rows) {
    const passes = !(view.hideDone && row.status === "done") && matchesShow(view.show, row);
    if (passes) shown.push({ ...row, outsideFilter: false });
    else if (view.focus !== null && row.number === view.focus) shown.push({ ...row, outsideFilter: true });
    else hidden += 1;
  }
  return { rows: shown, hidden };
}

/// A dependency is a link only when its number is a task of this table: ranges across sections
/// ("2.1–4.4") and numbers of other changes stay plain text.
export function dependencyIsRow(number: string, rows: readonly { number: string | null }[]): boolean {
  return rows.some((row) => row.number === number);
}

/// A row is addressed by its task number in the DOM too, never by its position.
export function taskDomId(number: string): string {
  return `task-${number.replace(/[^A-Za-z0-9_.-]/g, "_")}`;
}
