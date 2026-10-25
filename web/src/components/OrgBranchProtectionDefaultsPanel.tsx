import { useEffect, useState } from "react";
import { AlertCircle, ShieldPlus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  createOrgBranchProtectionDefault,
  deleteOrgBranchProtectionDefault,
  listOrgBranchProtectionDefaults,
  type OrgBranchProtectionDefault,
} from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

/// Backlog item 6: org-level branch-protection defaults, inherited by
/// every repository under this org's own subtree unless a repository
/// declares its own rule for the identical pattern -- see each
/// repository's own Branch protection panel for the *inherited*
/// (read-only there) view of what this page configures. `GET`/`POST`/
/// `DELETE /orgs/{id}/branch-protection-defaults` all need `admin` on the
/// org, same structural template `TaskReferencePatternsPanel` already
/// established for an org-scoped list+create+delete admin panel.
export function OrgBranchProtectionDefaultsPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [defaults, setDefaults] = useState<OrgBranchProtectionDefault[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pattern, setPattern] = useState("");
  const [blockDirectPush, setBlockDirectPush] = useState(false);
  const [blockForcePush, setBlockForcePush] = useState(true);
  const [requiredApprovals, setRequiredApprovals] = useState(0);
  const [requiredHumanApprovals, setRequiredHumanApprovals] = useState(0);
  const [requiredCheckContexts, setRequiredCheckContexts] = useState("");
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      setDefaults(await listOrgBranchProtectionDefaults(orgId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);

  const [adding, setAdding] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const requiredCheckContextsList = requiredCheckContexts
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      await createOrgBranchProtectionDefault(orgId, {
        pattern: pattern.trim(),
        blockDirectPush,
        blockForcePush,
        requiredApprovals,
        requiredHumanApprovals,
        requiredCheckContexts: requiredCheckContextsList,
      });
      setPattern("");
      setRequiredCheckContexts("");
      setAdding(false);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function remove(id: string) {
    setError(null);
    try {
      await deleteOrgBranchProtectionDefault(orgId, id);
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">{t("org_branch_protection_defaults_panel.title")}</h2>
      <p className="mb-3 text-xs text-muted-foreground">{t("org_branch_protection_defaults_panel.description")}</p>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {defaults === null && !error && (
        <div className="flex flex-col gap-1.5">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-8 w-full" />
          ))}
        </div>
      )}

      {defaults && (
        <ul className="mb-3 divide-y rounded-lg border">
          {defaults.map((d) => (
            <li key={d.id} className="flex items-center gap-3 px-3 py-2 text-sm">
              <span className="min-w-0 flex-1 truncate font-mono">{d.pattern}</span>
              {d.block_direct_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.no_direct_push")}</span>}
              {d.block_force_push && <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.no_force_push")}</span>}
              {d.required_approvals > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("org_branch_protection_defaults_panel.approvals", { count: d.required_approvals })}</span>
              )}
              {d.required_human_approvals > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{t("branch_protection_panel.human_approvals", { count: d.required_human_approvals })}</span>
              )}
              {d.required_check_contexts.length > 0 && (
                <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs" title={d.required_check_contexts.join(", ")}>
                  {t("branch_protection_panel.required_checks", { count: d.required_check_contexts.length })}
                </span>
              )}
              <Button variant="ghost" size="sm" title={t("org_branch_protection_defaults_panel.remove_default")} onClick={() => void remove(d.id)}>
                <Trash2 className="size-3.5" />
              </Button>
            </li>
          ))}
          {defaults.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">{t("org_branch_protection_defaults_panel.no_defaults")}</li>}
        </ul>
      )}

      {/* The form opens on request, as on the task-link patterns. */}
      {!adding ? (
        <Button size="sm" variant="outline" onClick={() => setAdding(true)}>
          <ShieldPlus className="size-3.5" />
          {t("org_branch_protection_defaults_panel.new_default")}
        </Button>
      ) : (
      <div className="flex flex-wrap items-center gap-2">
        <Input placeholder={t("org_branch_protection_defaults_panel.pattern_placeholder")} value={pattern} onChange={(e) => setPattern(e.target.value)} className="w-48" />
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
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          {t("branch_protection_panel.human_approvals_required")}
          <Input
            type="number"
            min={0}
            value={requiredHumanApprovals}
            onChange={(e) => setRequiredHumanApprovals(Math.max(0, Number(e.target.value)))}
            className="h-7 w-16"
          />
        </label>
        <Input
          placeholder={t("branch_protection_panel.required_check_contexts_placeholder")}
          value={requiredCheckContexts}
          onChange={(e) => setRequiredCheckContexts(e.target.value)}
          className="w-72 font-mono"
        />
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !pattern.trim()}>
          <ShieldPlus className="size-3.5" />
          {t("org_branch_protection_defaults_panel.add_default")}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setAdding(false)}>{t("common.cancel")}</Button>
      </div>
      )}
    </div>
  );
}
