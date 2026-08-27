import { useEffect, useState } from "react";
import { AlertCircle, Layers, ShieldPlus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  createBranchProtectionRule,
  deleteBranchProtectionRule,
  listBranchProtectionRules,
  type BranchProtectionRule,
  type InheritedBranchProtectionRule,
} from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// Branch protection rules for one repo -- `GET/POST/DELETE
/// /repos/{id}/branch-protection` (P1-7). `admin` on the repo for all
/// three; a 403 is a real, expected outcome for a caller without it.
/// Also shows any org-level default this repo *inherits* (backlog item
/// 6) -- read-only here (managed from the declaring org's own page); a
/// default a repo-level rule shadows is still listed, flagged, not
/// silently hidden.
export function BranchProtectionPanel({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [rules, setRules] = useState<BranchProtectionRule[] | null>(null);
  const [inherited, setInherited] = useState<InheritedBranchProtectionRule[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [pattern, setPattern] = useState("");
  const [blockDirectPush, setBlockDirectPush] = useState(false);
  const [blockForcePush, setBlockForcePush] = useState(true);
  const [requiredApprovals, setRequiredApprovals] = useState(0);
  const [allowedPushers, setAllowedPushers] = useState("");
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      const listing = await listBranchProtectionRules(repoId);
      setRules(listing.rules);
      setInherited(listing.inherited);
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
              {r.block_direct_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.no_direct_push")}</span>}
              {r.block_force_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.no_force_push")}</span>}
              {r.required_approvals > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.approvals", { count: r.required_approvals })}</span>
              )}
              {r.allowed_pushers.length > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs" title={r.allowed_pushers.join(", ")}>
                  {t("branch_protection_panel.restricted_to_pushers", { count: r.allowed_pushers.length })}
                </span>
              )}
              <Button variant="ghost" size="sm" title={t("branch_protection_panel.remove_rule")} onClick={() => void remove(r.id)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {rules.length === 0 && <li className="px-3 py-3 text-center text-xs text-muted-foreground">{t("branch_protection_panel.no_rules")}</li>}
        </ul>
      )}

      {inherited.length > 0 && (
        <ul className="mb-2 divide-y rounded-lg border bg-background">
          {inherited.map((d) => (
            <li key={d.id} className="flex items-center gap-3 px-3 py-2 text-sm">
              <Layers className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate font-mono">{d.pattern}</span>
              <span className="text-xs text-muted-foreground">
                {t("branch_protection_panel.from")} {d.org_path}
              </span>
              {d.block_direct_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.no_direct_push")}</span>}
              {d.block_force_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.no_force_push")}</span>}
              {d.required_approvals > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.approvals", { count: d.required_approvals })}</span>
              )}
              {d.shadowed_by_repo_rule && (
                <Badge variant="outline" className="text-[10px]">
                  {t("branch_protection_panel.overridden")}
                </Badge>
              )}
            </li>
          ))}
        </ul>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Input placeholder={t("branch_protection_panel.pattern_placeholder")} value={pattern} onChange={(e) => setPattern(e.target.value)} className="w-48" />
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <input type="checkbox" checked={blockDirectPush} onChange={(e) => setBlockDirectPush(e.target.checked)} />
          {t("org_branch_protection_defaults_panel.block_direct_push")}
        </label>
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <input type="checkbox" checked={blockForcePush} onChange={(e) => setBlockForcePush(e.target.checked)} />
          {t("org_branch_protection_defaults_panel.block_force_push")}
        </label>
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          {t("org_branch_protection_defaults_panel.approvals_required")}
          <Input
            type="number"
            min={0}
            value={requiredApprovals}
            onChange={(e) => setRequiredApprovals(Math.max(0, Number(e.target.value)))}
            className="h-7 w-16"
          />
        </label>
        <Input
          placeholder={t("branch_protection_panel.allowed_pushers_placeholder")}
          value={allowedPushers}
          onChange={(e) => setAllowedPushers(e.target.value)}
          className="w-72"
        />
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !pattern.trim()}>
          <ShieldPlus className="size-3.5" />
          {t("branch_protection_panel.add_rule")}
        </Button>
      </div>
    </div>
  );
}
