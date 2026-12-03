import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Clock, LoaderCircle } from "lucide-react";
import { Link } from "react-router";
import { listOrgValidationExecutions, type OrgValidationExecutionInfo } from "@/api";
import { Card } from "@/components/ui/card";
import { ValidationStatusBadge } from "@/components/ValidationStatusBadge";
import { isTerminal } from "@/lib/validationLog";

const REFRESH_MS = 10_000;

function duration(info: OrgValidationExecutionInfo): string | null {
  if (!info.started_at) return null;
  const end = info.finished_at ? new Date(info.finished_at).getTime() : Date.now();
  const seconds = Math.max(0, Math.round((end - new Date(info.started_at).getTime()) / 1000));
  return seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`;
}

/// REQ-VAL-007: every validation Job of the organization, across its repositories -- the administrator's
/// answer to "what is running right now" without opening one repository after another. A row opens the Job's
/// own log on the repository's validations page.
export function OrgValidationsPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [executions, setExecutions] = useState<OrgValidationExecutionInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string>("all");

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      try {
        const rows = await listOrgValidationExecutions(orgId, 200);
        if (!cancelled) {
          setExecutions(rows);
          setError(null);
        }
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    };
    void load();
    const timer = setInterval(() => void load(), REFRESH_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [orgId]);

  const anyActive = executions?.some((execution) => !isTerminal(execution.status)) ?? false;
  const visible = executions?.filter((execution) => {
    if (status === "all") return true;
    if (status === "running") return !isTerminal(execution.status);
    return execution.status === status;
  }) ?? [];

  return (
    <section data-testid="org-validations" className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-3">
        <h2 className="font-heading text-sm font-medium">{t("org_validations.title")}</h2>
        {anyActive && <LoaderCircle className="size-3.5 animate-spin text-muted-foreground" />}
        <label className="ml-auto flex items-center gap-2 text-xs text-muted-foreground">
          {t("org_validations.status")}
          <select className="rounded-md border bg-background px-2 py-1 text-xs" value={status} onChange={(event) => setStatus(event.target.value)}>
            <option value="all">{t("org_validations.status_all")}</option>
            <option value="running">{t("org_validations.status_running")}</option>
            <option value="succeeded">{t("org_validations.status_succeeded")}</option>
            <option value="failed">{t("org_validations.status_failed")}</option>
            <option value="cancelled">{t("org_validations.status_cancelled")}</option>
          </select>
        </label>
      </div>
      <p className="text-xs text-muted-foreground">{t("org_validations.description")}</p>
      {error !== null && <p className="text-xs text-destructive">{error}</p>}
      {executions === null ? (
        <p className="text-sm text-muted-foreground">{t("org_validations.loading")}</p>
      ) : visible.length === 0 ? (
        <p className="text-sm text-muted-foreground">{t("org_validations.empty")}</p>
      ) : (
        <Card className="p-0">
          <ul className="divide-y">
            {visible.map((execution) => (
              <li key={execution.execution_id} data-testid="org-validation-row" className="flex flex-wrap items-center gap-2 px-4 py-3 text-sm">
                {isTerminal(execution.status) ? null : <LoaderCircle className="size-4 shrink-0 animate-spin text-muted-foreground" />}
                <ValidationStatusBadge status={execution.status} />
                <Link className="font-mono underline hover:text-foreground" to={`/repos/${execution.repo_id}/validations?execution=${execution.execution_id}`}>
                  {execution.repo_path}
                </Link>
                <span className="font-mono text-xs text-muted-foreground">{execution.implementation_sha.slice(0, 9)}</span>
                <span className="text-xs text-muted-foreground">{execution.stage}{execution.current_task_id ? ` · ${execution.current_task_id}` : ""}</span>
                <span className="ml-auto flex items-center gap-1 text-xs text-muted-foreground">
                  <Clock className="size-3" />
                  {duration(execution) ?? new Date(execution.created_at).toLocaleString()}
                </span>
              </li>
            ))}
          </ul>
        </Card>
      )}
    </section>
  );
}
