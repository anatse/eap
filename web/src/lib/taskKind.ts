import type { AgentTaskInfo } from "@/api";

/// What a task is for, in the order the controller decides it (`dispatch_role` in `apps/agent-controller`): a tag `explore` or
/// `propose` sends it to that role; the rest are coding tasks, told apart here by where they came from. One value per task,
/// first match wins, so the filter never lists a task under two kinds.
export const TASK_KINDS = ["explore", "propose", "review", "spec", "other"] as const;
export type TaskKind = (typeof TASK_KINDS)[number];

export function taskKind(task: Pick<AgentTaskInfo, "skill_tags" | "merge_request_id" | "openspec">): TaskKind {
  const tagged = (name: string) => task.skill_tags.some((tag) => tag.trim().toLowerCase() === name);
  if (tagged("explore")) return "explore";
  if (tagged("propose")) return "propose";
  // A reviewer's follow-up, tied to one merge request.
  if (task.merge_request_id) return "review";
  // Adopted from an OpenSpec change.
  if (task.openspec) return "spec";
  return "other";
}
