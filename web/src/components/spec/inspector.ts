// What the relations inspector is open on (REQ-SVW-003), and the compact cards shown on hover or
// focus (REQ-SVW-004). Pure. A card is built only from data the page already holds: it never
// loads a trace -- a table of 39 tasks must not make 39 requests.

import type { TaskStatus } from "./taskView";
import type { Verdict } from "./taskTable";

export type InspectTarget = { kind: "task"; slug: string; number: string } | { kind: "requirement"; id: string };

/// `inspect=task/<slug>/<number>` or `inspect=req/<REQ-ID>`; anything else means "closed".
export function parseInspect(raw: string | null): InspectTarget | null {
  if (!raw) return null;
  const parts = raw.split("/");
  if (parts[0] === "task" && parts.length === 3 && parts[1] && parts[2]) return { kind: "task", slug: parts[1], number: parts[2] };
  if (parts[0] === "req" && parts.length === 2 && parts[1]) return { kind: "requirement", id: parts[1] };
  return null;
}

export function formatInspect(target: InspectTarget): string {
  return target.kind === "task" ? `task/${target.slug}/${target.number}` : `req/${target.id}`;
}

/// The `search` that opens `target` (or closes the panel for `null`), every other parameter kept.
export function searchWithInspect(current: URLSearchParams, target: InspectTarget | null): string {
  const params = new URLSearchParams(current);
  if (target) params.set("inspect", formatInspect(target));
  else params.delete("inspect");
  const text = params.toString();
  return text ? `?${text}` : "";
}

export function sameTarget(a: InspectTarget | null, b: InspectTarget | null): boolean {
  return a !== null && b !== null && formatInspect(a) === formatInspect(b);
}

export type RequirementStanding = "accepted" | "in_change" | "provisional" | "unknown";

export interface RefCard {
  /// The id or number the card is about.
  title: string;
  /// A task's status, or a requirement's standing; the rest is the one most important relation.
  taskStatus?: TaskStatus;
  standing?: RequirementStanding;
  verdict?: Verdict;
  /// For a task: was it taken into a repository's queue? `undefined` when the page does not know.
  accepted?: boolean;
  /// For a requirement: where it is written (a capability key) or which change brings it.
  where?: { kind: "capability" | "change"; key: string } | null;
}

export function taskCard(input: { number: string; status: TaskStatus; accepted?: boolean; verdict?: Verdict }): RefCard {
  const card: RefCard = { title: input.number, taskStatus: input.status };
  if (input.accepted !== undefined) card.accepted = input.accepted;
  if (input.verdict !== undefined) card.verdict = input.verdict;
  return card;
}

/// A requirement's card, from what the call site knows: a capability row knows it is accepted and where; a
/// change's delta knows the change; a bare id in a task line knows nothing and says so (`unknown`).
export function requirementCard(input: { id: string; isStable?: boolean; capability?: string; change?: string }): RefCard {
  if (input.capability) return { title: input.id, standing: input.isStable === false ? "provisional" : "accepted", where: { kind: "capability", key: input.capability } };
  if (input.change) return { title: input.id, standing: "in_change", where: { kind: "change", key: input.change } };
  return { title: input.id, standing: "unknown", where: null };
}
