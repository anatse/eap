// What the main layer shows of a task, read from the fields the server extracted
// (REQ-SVW-001) -- never from cleaning the raw line on the client.

export type TaskStatus = "done" | "in_progress" | "not_started" | "cancelled";

export interface TaskLike {
  text: string;
  done: boolean;
  /// The server's cleaned description (absent from an older server).
  description?: string;
}

export interface AdoptedLike {
  status: string;
}

/// The cleaned description; the raw line only when the server sent none, so the
/// task never shows up empty.
export function taskDescription(task: Pick<TaskLike, "text" | "description">): string {
  const description = (task.description ?? "").trim();
  return description !== "" ? description : task.text;
}

/// done: the checklist says so. Otherwise the platform's own queue for this task:
/// any run in progress, else cancelled only if every adopted task was cancelled.
export function taskStatus(task: Pick<TaskLike, "done">, adopted: readonly AdoptedLike[]): TaskStatus {
  if (task.done) return "done";
  if (adopted.some((a) => a.status === "in_progress")) return "in_progress";
  if (adopted.length > 0 && adopted.every((a) => a.status === "cancelled")) return "cancelled";
  return "not_started";
}

export function isLongDescription(description: string, limit = 240): boolean {
  return description.length > limit || description.split("\n").length > 3;
}
