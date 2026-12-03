import type { AgentActivityEntry, SpecChangeSummaryInfo } from "@/api";

export type ChangeTaskProgress =
  | { kind: "completed"; done: number; total: number }
  | { kind: "in_progress"; done: number; total: number }
  | { kind: "not_started"; done: 0; total: number }
  | { kind: "unknown"; done: 0; total: number }
  | { kind: "no_tasks"; done: 0; total: 0 };

export function getChangeTaskProgress(change: Pick<SpecChangeSummaryInfo, "task_count" | "completed_task_count">): ChangeTaskProgress {
  if (change.task_count === 0) return { kind: "no_tasks", done: 0, total: 0 };
  if (change.completed_task_count === undefined) return { kind: "unknown", done: 0, total: change.task_count };
  if (change.completed_task_count === change.task_count) {
    return { kind: "completed", done: change.completed_task_count, total: change.task_count };
  }
  if (change.completed_task_count === 0) return { kind: "not_started", done: 0, total: change.task_count };
  return { kind: "in_progress", done: change.completed_task_count, total: change.task_count };
}

export function relatedAgentActions(activity: AgentActivityEntry[], change: Pick<SpecChangeSummaryInfo, "created_from_sha">): AgentActivityEntry[] {
  return activity.filter((entry) => entry.resource_ref === change.created_from_sha || entry.decision_commit_sha === change.created_from_sha);
}
