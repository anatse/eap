export interface ValidationTaskResult {
  id: string;
  /// The last marker the Job printed for the task: `started` without a later `success`/`failure` means no result yet.
  status: "started" | "success" | "failure";
}

/// The per-task results the Job prints as `TASK_RESULT id=<id> ... status=<status>` lines, in the order the tasks first appear.
/// The platform keeps these lines of a cut log, so the list is complete even when the middle of the text is not.
export function parseTaskResults(logs: string): ValidationTaskResult[] {
  const order: string[] = [];
  const last = new Map<string, ValidationTaskResult["status"]>();
  for (const line of logs.split("\n")) {
    const match = /^TASK_RESULT id=(\S+) .*?status=(started|success|failure)\b/.exec(line);
    if (!match) continue;
    const [, id, status] = match;
    if (!last.has(id)) order.push(id);
    last.set(id, status as ValidationTaskResult["status"]);
  }
  return order.map((id) => ({ id, status: last.get(id)! }));
}

export const TERMINAL_STATUSES = ["succeeded", "failed", "cancelled", "timed_out"];

export function isTerminal(status: string): boolean {
  return TERMINAL_STATUSES.includes(status);
}
