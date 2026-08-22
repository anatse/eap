import { useEffect, useState } from "react";
import { AlertCircle, ShieldPlus, Trash2 } from "lucide-react";
import { createBranchProtectionRule, deleteBranchProtectionRule, listBranchProtectionRules, type BranchProtectionRule } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// Branch protection rules for one repo -- `GET/POST/DELETE
/// /repos/{id}/branch-protection` (P1-7). `admin` on the repo for all
/// three; a 403 is a real, expected outcome for a caller without it.
export function BranchProtectionPanel({ repoId }: { repoId: string }) {
  const [rules, setRules] = useState<BranchProtectionRule[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pattern, setPattern] = useState("");
  const [blockDirectPush, setBlockDirectPush] = useState(false);
  const [blockForcePush, setBlockForcePush] = useState(true);
  const [requiredApprovals, setRequiredApprovals] = useState(0);
  const [allowedPushers, setAllowedPushers] = useState("");
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      setRules(await listBranchProtectionRules(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const allowedPushersList = allowedPushers
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      await createBranchProtectionRule(repoId, {
        pattern: pattern.trim(),
        blockDirectPush,
        blockForcePush,
        requiredApprovals,
        allowedPushers: allowedPushersList,
      });
      setPattern("");
      setAllowedPushers("");
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function remove(ruleId: string) {
    setError(null);
    try {
      await deleteBranchProtectionRule(repoId, ruleId);
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div className="border-t bg-muted/20 px-4 py-3">
      {error && (
        <Alert variant="destructive" className="mb-2">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {rules === null && !error && <Skeleton className="h-16 w-full" />}

      {rules && (
        <ul className="mb-2 divide-y rounded-lg border bg-background">
          {rules.map((r) => (
            <li key={r.id} className="flex items-center gap-3 px-3 py-2 text-sm">
              <span className="min-w-0 flex-1 truncate font-mono">{r.pattern}</span>
              {r.block_direct_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">no direct push</span>}
              {r.block_force_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">no force push</span>}
              {r.required_approvals > 0 && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{r.required_approvals} approval(s)</span>}
              {r.allowed_pushers.length > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs" title={r.allowed_pushers.join(", ")}>
                  restricted to {r.allowed_pushers.length} pusher(s)
                </span>
              )}
              <Button variant="ghost" size="sm" title="Remove rule" onClick={() => void remove(r.id)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {rules.length === 0 && <li className="px-3 py-3 text-center text-xs text-muted-foreground">No protection rules on this repo.</li>}
        </ul>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Input placeholder="Pattern (e.g. main, release/*)" value={pattern} onChange={(e) => setPattern(e.target.value)} className="w-48" />
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <input type="checkbox" checked={blockDirectPush} onChange={(e) => setBlockDirectPush(e.target.checked)} />
          Block direct push
        </label>
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <input type="checkbox" checked={blockForcePush} onChange={(e) => setBlockForcePush(e.target.checked)} />
          Block force push
        </label>
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          Approvals required
          <Input
            type="number"
            min={0}
            value={requiredApprovals}
            onChange={(e) => setRequiredApprovals(Math.max(0, Number(e.target.value)))}
            className="h-7 w-16"
          />
        </label>
        <Input
          placeholder="Allowed pushers (comma-separated, e.g. alice, team:release-managers)"
          value={allowedPushers}
          onChange={(e) => setAllowedPushers(e.target.value)}
          className="w-72"
        />
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !pattern.trim()}>
          <ShieldPlus className="size-3.5" />
          Add rule
        </Button>
      </div>
    </div>
  );
}
