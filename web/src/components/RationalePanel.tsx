import { useEffect, useState } from "react";
import { Bot, GitMerge, User } from "lucide-react";
import { Link } from "react-router";
import { getRationale, type Rationale } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

function AuthorKindBadge({ kind }: { kind: "human" | "agent" }) {
  return (
    <Badge variant="secondary" className="gap-1 text-xs">
      {kind === "agent" ? <Bot className="size-3" /> : <User className="size-3" />}
      {kind}
    </Badge>
  );
}

/// "Наброски" idea #3 (the AI-agent-metadata half, `tasks/impr_and_errors.md`):
/// the same rationale bundle the `explain_commit` MCP tool already gives
/// an AI agent -- decision records, the MR this commit was merged
/// through (if any) with that MR's reviews and its own decision records,
/// and this commit's task references -- now visible to a human looking
/// at the same commit in the web UI. Fetches its own data (`GET
/// .../commits/{sha}/rationale`) rather than taking it as a prop, the
/// same self-contained shape `CheckRunsPanel`/`LinkedCommitMessage`
/// already use.
///
/// Shown only once there's something real to say (the same UI-10
/// discipline `CommitDiffPage` already applies to `CheckRunsPanel`) --
/// most historical commits have no decision record, were never part of
/// an MR, and reference no task, and an empty panel on every one of them
/// would be noise, not signal.
export function RationalePanel({ repoId, sha }: { repoId: string; sha: string }) {
  const usersBySub = useUserDirectory();
  const [rationale, setRationale] = useState<Rationale | null>(null);

  useEffect(() => {
    setRationale(null);
    let cancelled = false;
    getRationale(repoId, sha)
      .then((r) => {
        if (!cancelled) setRationale(r);
      })
      .catch(() => {
        // Best-effort, same as `LinkedCommitMessage`'s own task-reference
        // fetch -- a rationale-lookup failure must never hide the diff
        // itself, which already loaded (or is loading) independently.
      });
    return () => {
      cancelled = true;
    };
  }, [repoId, sha]);

  if (!rationale) return null;

  const allDecisionRecords = [...rationale.decision_records, ...rationale.mr_decision_records];
  // `merge_request` is a plain `Option<T>` on the Rust side, serialized as
  // a JSON key that's always present -- `null`, not omitted, when there
  // is none. `!= null` (loose) catches both `null` and `undefined`;
  // `!== undefined` alone left this panel showing on every ordinary
  // commit with an empty "Rationale" card, found live via a real
  // screenshot, not assumed.
  const hasAnything = allDecisionRecords.length > 0 || rationale.merge_request != null;
  if (!hasAnything) return null;

  return (
    <Card className="mb-4 flex flex-col gap-3 p-4">
      <h2 className="font-heading text-sm font-medium">Rationale</h2>

      {rationale.merge_request && (
        <div className="flex items-center gap-2 text-sm">
          <GitMerge className="size-4 shrink-0 text-muted-foreground" />
          <Link to={`/repos/${repoId}/merge-requests/${rationale.merge_request.id}`} className="truncate font-medium hover:underline">
            {rationale.merge_request.title}
          </Link>
          <span className="font-mono text-xs text-muted-foreground">
            {rationale.merge_request.source_branch} → {rationale.merge_request.target_branch}
          </span>
          {rationale.mr_reviews.length > 0 && (
            <span className="ml-auto flex items-center gap-1 text-xs text-muted-foreground">
              {rationale.mr_reviews.filter((r) => r.state === "approved").length} approval(s)
            </span>
          )}
        </div>
      )}

      {allDecisionRecords.length > 0 && (
        <ul className="flex flex-col gap-3">
          {allDecisionRecords.map((d) => (
            <li key={d.id} className="flex flex-col gap-1 rounded-lg border bg-muted/20 p-3 text-sm">
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-medium">{d.title}</span>
                <AuthorKindBadge kind={d.author_kind} />
                {/* `confidence` is a plain `Option<f32>` on the Rust side --
                    `null`, not omitted, when absent (same class of bug as
                    `merge_request` above; caught the identical way, via a
                    real screenshot showing "0% confidence" on a record
                    that was seeded with no confidence at all). */}
                {d.confidence != null && (
                  <span className="text-xs text-muted-foreground" title="Self-reported confidence">
                    {Math.round(d.confidence * 100)}% confidence
                  </span>
                )}
                <span className="ml-auto text-xs text-muted-foreground" title={new Date(d.created_at).toISOString()}>
                  {resolveDisplayName(usersBySub, d.author_subject)} · {new Date(d.created_at).toLocaleString()}
                </span>
              </div>
              <p className="whitespace-pre-wrap text-muted-foreground">{d.body}</p>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}
