/**
 * What the "why is this change merged" block says before it is opened: which requirements of the pinned process are still open and why,
 * and which commits were written without a Run. Pure, so the card and its test read one answer.
 */

export interface ReleaseGap {
  gap: "no_commits" | "no_statement" | "not_passed";
  commit?: string;
  evidence_id?: string;
}

export interface ReleaseRequirement {
  requirement: { kind: string; context?: string };
  closed: boolean;
  closed_by: { evidence_id: string; commit: string; predicate_type: string }[];
  gaps: ReleaseGap[];
}

export interface ReleaseTransition {
  transition_id: string;
  from: string;
  to: string;
  requirements_met: boolean;
  requirements: ReleaseRequirement[];
}

export interface ChangeReleaseExplanation {
  repository_change_id: string;
  status: string;
  merged: boolean;
  merge_requests_total?: number;
  commits_total?: number;
  merge_requests: { id: string; status: string; merged_at: string | null; merge_commit_oid: string | null }[];
  commits: {
    commit: string;
    source?: "provenance" | "merge";
    origin: { subject: string; token_kind: string; action: string; agent_run_id: string | null; agent_task_id: string | null } | null;
    evidence: { evidence_id: string; predicate_type: string; predicate: Record<string, unknown>; produced_at: string }[];
  }[];
  executions: { execution_id: string; process_slug: string; current_stage_id: string; transitions: ReleaseTransition[] }[];
}

export interface OpenRequirement {
  transition: string;
  requirement: string;
  reasons: string[];
}

export interface ReleaseSummary {
  merged: boolean;
  commitCount: number;
  evidenceCount: number;
  commitsWithoutRun: string[];
  closedRequirements: number;
  open: OpenRequirement[];
}

export function requirementLabel(requirement: { kind: string; context?: string }): string {
  return requirement.context ? `${requirement.kind} · ${requirement.context}` : requirement.kind;
}

export function gapText(gap: ReleaseGap): string {
  const commit = gap.commit ? gap.commit.slice(0, 8) : "";
  if (gap.gap === "no_commits") return "no commit is linked to the change";
  if (gap.gap === "no_statement") return `no statement on ${commit}`;
  return `not passed on ${commit}`;
}

export function summarizeRelease(answer: ChangeReleaseExplanation): ReleaseSummary {
  const open: OpenRequirement[] = [];
  let closedRequirements = 0;
  for (const execution of answer.executions) {
    for (const transition of execution.transitions) {
      for (const item of transition.requirements) {
        if (item.closed) closedRequirements += 1;
        else open.push({ transition: transition.transition_id, requirement: requirementLabel(item.requirement), reasons: item.gaps.map(gapText) });
      }
    }
  }
  return {
    merged: answer.merged,
    commitCount: answer.commits.length,
    evidenceCount: answer.commits.reduce((total, commit) => total + commit.evidence.length, 0),
    commitsWithoutRun: answer.commits.filter((commit) => !commit.origin?.agent_run_id).map((commit) => commit.commit),
    closedRequirements,
    open,
  };
}
