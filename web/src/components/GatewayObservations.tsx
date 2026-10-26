import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getDeploymentGatewayObservations, getRunGatewayObservations, type GatewayComparison, type GatewayObservationReport } from "@/api";
import { Button } from "@/components/ui/button";

const STATUSES: GatewayComparison[] = ["match", "mismatch", "worker_not_reported", "not_comparable", "pending"];

/** Read-only reconciliation. A failed fetch is never presented as zero observations. */
export function GatewayObservations({ deploymentId }: { deploymentId: string }) {
  const { t } = useTranslation();
  const [report, setReport] = useState<GatewayObservationReport | null>(null);
  const [failed, setFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const [run, setRun] = useState<{ repoId: string; runId: string } | null>(null);
  useEffect(() => {
    let cancelled = false;
    setReport(null);
    setFailed(false);
    const request = run ? getRunGatewayObservations(run.repoId, run.runId) : getDeploymentGatewayObservations(deploymentId);
    // A body without the report's shape is a failed read too: it must not take the whole page down, nor read as zero observations.
    const wellFormed = (value: GatewayObservationReport | null | undefined) => !!value && typeof value.counts === "object" && value.counts !== null && Array.isArray(value.recent_issues);
    void request.then((value) => { if (!cancelled) { if (wellFormed(value)) setReport(value); else setFailed(true); } }, () => { if (!cancelled) setFailed(true); });
    return () => { cancelled = true; };
  }, [deploymentId, run, revision]);

  return (
    <section className="mt-2 max-w-5xl rounded-md border p-3 text-xs" aria-label={t("org_models.shadow.title")} data-testid="gateway-observations">
      <div className="flex flex-wrap items-center gap-2">
        <h4 className="font-medium">{t("org_models.shadow.title")}</h4>
        <Button variant="ghost" size="sm" onClick={() => setRevision((value) => value + 1)}>{t("org_models.shadow.refresh")}</Button>
        {run && <><span>{t("org_models.shadow.run_scope", { runId: run.runId })}</span><Button variant="ghost" size="sm" onClick={() => setRun(null)}>{t("org_models.shadow.deployment_scope")}</Button></>}
      </div>
      <p className="text-muted-foreground">{t("org_models.shadow.scope_hint")}</p>
      {failed ? <p role="alert" className="mt-2 text-destructive">{t("org_models.shadow.unavailable")}</p> : !report ? <p role="status">{t("org_models.shadow.loading")}</p> : <>
        <dl className="my-2 flex flex-wrap gap-x-4 gap-y-1">
          {STATUSES.map((status) => <div key={status} data-testid={`shadow-count-${status}`}><dt className="inline">{t(`org_models.shadow.status.${status}`)}: </dt><dd className="inline font-mono">{report.counts[status]}</dd></div>)}
        </dl>
        {report.recent_issues.length === 0 ? <p>{t("org_models.shadow.no_issues")}</p> : <div className="overflow-x-auto">
          <table className="w-full text-left" data-testid="shadow-issues">
            <caption className="mb-1 text-left text-muted-foreground">{t("org_models.shadow.recent")}</caption>
            <thead><tr>{["time", "comparison", "run", "gateway_input", "gateway_output", "worker_input", "worker_output"].map((field) => <th key={field} scope="col" className="pr-3 pb-1">{t(`org_models.shadow.${field}`)}</th>)}</tr></thead>
            <tbody>{report.recent_issues.map((issue) => <tr key={issue.id} data-testid="shadow-issue" data-comparison={issue.comparison}>
              <td className="pr-3"><time dateTime={issue.observed_at}>{new Date(issue.observed_at).toLocaleString()}</time></td>
              <td className="pr-3">{t(`org_models.shadow.status.${issue.comparison}`)}</td>
              <td className="pr-3"><button type="button" className="font-mono underline" title={issue.agent_run_id} aria-label={t("org_models.shadow.filter_run", { runId: issue.agent_run_id })} onClick={() => setRun({ repoId: issue.repo_id, runId: issue.agent_run_id })}>{issue.agent_run_id.slice(0, 8)}</button><div className="text-muted-foreground" title={issue.request_key ?? ""}>{issue.request_key ?? t("org_models.shadow.no_key")}</div></td>
              {[issue.observed_input_tokens, issue.observed_output_tokens, issue.worker_input_tokens, issue.worker_output_tokens].map((value, index) => <td key={index} className="pr-3 font-mono">{value ?? "—"}</td>)}
            </tr>)}</tbody>
          </table>
        </div>}
      </>}
    </section>
  );
}
