import { useTranslation } from "react-i18next";
import type { AdmissionRole, DeploymentTokenBudget, GatewayKeyStatus, ProposeAdmission, Verification } from "@/api";
import { Badge } from "@/components/ui/badge";

/// The status lines of a deployment, shared by the Models page's panels: whether the gateway admits its calls, its token budget, its
/// standing verification and its role admissions.

export type BudgetState = { budget: DeploymentTokenBudget | null; checkedAt: string | null; error: string | null };

/// Says whether the Model Gateway admits this deployment's calls. A deployment whose key is held outside the platform is not "ready": the gateway
/// reads keys from the platform's store only, and the page names where the key is and what to do.
export function GatewayKeyBadge({ status }: { status: GatewayKeyStatus | null | undefined }) {
  const { t } = useTranslation();
  if (status === undefined) return null;
  if (status === null) return <div className="mt-1 text-xs text-muted-foreground" data-testid="gateway-key-unavailable">{t("org_models.gateway_key_unavailable")}</div>;
  if (!status.blocks_calls) {
    return <div className="mt-1 text-xs text-muted-foreground" data-testid="gateway-key-ready">{status.key === "none" ? t("org_models.gateway_key_ready_none") : t("org_models.gateway_key_ready_platform", { name: status.name ?? "" })}</div>;
  }
  const reason = status.status === "outside_platform"
    ? t("org_models.gateway_key_outside", { store: status.store ?? "", name: status.name ?? "" })
    : status.status === "missing"
      ? t("org_models.gateway_key_missing", { name: status.name ?? "" })
      : t("org_models.gateway_key_provider");
  return <div className="mt-1 text-xs text-destructive" role="alert" data-testid="gateway-key-blocked" data-status={status.status}>{reason}</div>;
}

export function DeploymentBudgetStatus({ state }: { state: BudgetState | undefined }) {
  const { t } = useTranslation();
  if (!state) return <div className="mt-1 text-xs text-muted-foreground" data-testid="deployment-budget-loading">{t("org_models.budget_loading")}</div>;
  if (state.error || !state.budget) return <div className="mt-1 text-xs text-destructive" role="status" data-testid="deployment-budget-error">{t("org_models.budget_unavailable", { reason: state.error ?? "" })}</div>;

  const budget = state.budget;
  const unknown = budget.status === "unknown" || budget.unknown_events > 0 || (budget.status !== "disabled" && budget.used_tokens === null);
  const displayedStatus = budget.status === "incompatible" ? "incompatible" : unknown && budget.status !== "disabled" ? "unknown" : budget.status;
  const checkedAt = state.checkedAt ? new Date(state.checkedAt).toLocaleString() : "";
  const formatTime = (value: string | null) => value ? new Date(value).toLocaleString() : t("org_models.budget_not_scheduled");
  return (
    <div className="mt-1 flex max-w-3xl flex-col gap-1 rounded-md border bg-muted/30 px-2.5 py-2 text-xs" role="status" data-testid="deployment-budget-status">
      <div className="flex flex-wrap gap-x-3 gap-y-1">
        <span className="font-medium">{t("org_models.budget_title")}: {t(`org_models.budget_status_${displayedStatus}`)}</span>
        {budget.token_limit !== null && <span>{t("org_models.budget_limit_window", { limit: budget.token_limit, seconds: budget.token_window_seconds ?? 0 })}</span>}
        {budget.status !== "disabled" && <>
          <span>{t("org_models.budget_used", { value: unknown ? t("org_models.budget_unknown") : budget.used_tokens ?? 0 })}</span>
          <span>{t("org_models.budget_remaining", { value: unknown ? t("org_models.budget_unknown") : budget.remaining_tokens ?? 0 })}</span>
        </>}
      </div>
      {budget.unknown_events > 0 && <div>{t("org_models.budget_unknown_reason", { count: budget.unknown_events })}</div>}
      {budget.status === "exhausted" && <div>{t("org_models.budget_exhausted_reason")}</div>}
      {budget.status === "incompatible" && <div role="alert" className="text-destructive">{t("org_models.budget_incompatible_reason", { max_output: budget.max_output_tokens ?? 0, limit: budget.token_limit ?? 0 })}</div>}
      {budget.status !== "disabled" && <div>{t("org_models.budget_retry", { time: formatTime(budget.retry_at) })} · {t("org_models.budget_next_expiry", { time: formatTime(budget.next_expiry_at) })}</div>}
      {!budget.history_complete && <div>{t("org_models.budget_history", { time: formatTime(budget.history_started_at) })}</div>}
      {(budget.usage_receipts?.length ?? 0) > 0 && <div className="mt-1 border-t pt-1" data-testid="provider-usage-receipts">
        <div className="font-medium">{t("org_models.usage_receipts")}</div>
        <div className="flex flex-col gap-1">
          {budget.usage_receipts?.slice(-5).reverse().map(receipt => {
            const normalized = receipt.provider_usage?.normalized;
            const cost = receipt.provider_usage?.cost;
            const known = (value: number | null | undefined) => value ?? t("org_models.usage_receipt_unknown");
            const providerCost = cost?.provider_reported;
            const costText = cost?.amount_micros != null && cost.currency && cost.price_source && cost.price_version
              ? t("org_models.usage_receipt_cost", { amount: (cost.amount_micros / 1_000_000).toFixed(6), currency: cost.currency, source: cost.price_source, version: cost.price_version })
              : providerCost?.amount != null && providerCost.unit && providerCost.source
                ? t("org_models.usage_receipt_provider_cost", { amount: providerCost.amount, unit: providerCost.unit, source: providerCost.source })
                : t("org_models.usage_receipt_cost", { amount: t("org_models.usage_receipt_unknown"), currency: "", source: t("org_models.usage_receipt_unknown"), version: t("org_models.usage_receipt_unknown") });
            return <div key={receipt.id} className="text-muted-foreground" data-testid="provider-usage-receipt">
              <span>{receipt.origin} · {receipt.request_state} · {receipt.request_key}</span>
              <span className="block">{t("org_models.usage_receipt_cache", { read: known(normalized?.cache_read_input_tokens), uncached: known(normalized?.uncached_input_tokens), write: known(normalized?.cache_write_input_tokens), output: known(normalized?.output_tokens) })}</span>
              <span className="block">{costText}</span>
            </div>;
          })}
        </div>
      </div>}
      {budget.approximate_mode && <div className="text-amber-700 dark:text-amber-400">{t("org_models.budget_approximate")}</div>}
      {checkedAt && <div className="text-muted-foreground">{t("org_models.budget_checked_at", { time: checkedAt })}</div>}
    </div>
  );
}

export function VerificationBadge({ verification }: { verification: Verification | null }) {
  const { t } = useTranslation();
  if (!verification) return <Badge variant="secondary">{t("org_models.not_verified")}</Badge>;
  if (verification.accepted_by) {
    return <Badge variant="outline" title={verification.accepted_reason ?? ""}>{t("org_models.accepted_by", { who: verification.accepted_by })}</Badge>;
  }
  return verification.ok ? <Badge>{t("org_models.verified")}</Badge> : <Badge variant="destructive">{t("org_models.verification_failed")}</Badge>;
}

/// Every check with its reason. A passing verdict must show the tool call passed,
/// not just that the server answered.
export function AdmissionBadge({ role, admission }: { role: AdmissionRole; admission: ProposeAdmission | null }) {
  const { t } = useTranslation();
  if (!admission) return <Badge variant="secondary" className="ml-1">{t(`org_models.${role}_not_admitted_yet`)}</Badge>;
  const count = t("org_models.propose_checks", { passed: admission.passed, required: admission.required });
  if (admission.status === "not_sent") return <Badge variant="outline" className="ml-1 border-amber-500 text-amber-700 dark:text-amber-400" title={t("org_models.admission_not_sent_detail", { admitted: admission.admitted ? t(`org_models.${role}_admitted`) : t(`org_models.${role}_not_admitted_yet`) })}>{t(`org_models.${role}_not_sent`)}</Badge>;
  if (admission.status === "temporarily_unavailable") return <Badge variant="outline" className="ml-1 border-amber-500 text-amber-700 dark:text-amber-400" title={t("org_models.admission_temporary_detail", { admitted: admission.admitted ? t(`org_models.${role}_admitted`) : t(`org_models.${role}_not_admitted_yet`) })}>{t(`org_models.${role}_temporarily_unavailable`)}</Badge>;
  return admission.admitted ? <Badge className="ml-1" title={count}>{t(`org_models.${role}_admitted`)} · {count}</Badge> : <Badge variant="destructive" className="ml-1" title={count}>{t(`org_models.${role}_refused`)} · {count}</Badge>;
}

