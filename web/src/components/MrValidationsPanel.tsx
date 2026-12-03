import { useEffect, useState } from "react";
import { Link } from "react-router";
import { useTranslation } from "react-i18next";
import { listMrValidationExecutions, type ValidationExecutionInfo } from "@/api";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { ValidationStatusBadge } from "@/components/ValidationStatusBadge";
import { isTerminal } from "@/lib/validationLog";

const REFRESH_MS = 10_000;

/// The validation executions that check the commits of this merge request. They belong to it: merging or closing the merge request
/// stops the ones that still run. Not a merge gate: only the contexts branch protection requires block a merge.
export function MrValidationsPanel({ repoId, mrId }: { repoId: string; mrId: string }) {
  const { t } = useTranslation();
  const [executions, setExecutions] = useState<ValidationExecutionInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const anyActive = executions?.some((execution) => !isTerminal(execution.status)) ?? false;
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      listMrValidationExecutions(repoId, mrId)
        .then((rows) => !cancelled && (setExecutions(rows), setError(null)))
        .catch((e: unknown) => !cancelled && setError(String(e)));
    void load();
    if (!anyActive) return () => { cancelled = true; };
    const timer = setInterval(() => void load(), REFRESH_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [repoId, mrId, anyActive]);

  return (
    <div className="mt-4" data-testid="mr-validations">
      <h3 className="mb-1 text-sm font-medium">{t("mr_validations.title")}</h3>
      <p className="mb-2 text-xs text-muted-foreground">{t("mr_validations.description")}</p>
      {error && <p className="text-sm text-destructive">{error}</p>}
      {executions === null && !error && <Skeleton className="h-10 w-full" />}
      {executions && (
        <Card className="p-0">
          <ul className="divide-y">
            {executions.map((execution) => (
              <li key={execution.execution_id} className="flex flex-wrap items-center gap-2 px-4 py-2 text-sm" data-testid="mr-validation-row">
                <ValidationStatusBadge status={execution.status} />
                <span className="font-mono">{execution.implementation_sha.slice(0, 9)}</span>
                <span className="text-xs text-muted-foreground">{new Date(execution.created_at).toLocaleString()}</span>
                <Link className="ml-auto text-xs text-primary hover:underline" to={`/repos/${repoId}/validations`}>
                  {t("mr_validations.open")}
                </Link>
              </li>
            ))}
            {executions.length === 0 && <li className="px-4 py-3 text-center text-sm text-muted-foreground">{t("mr_validations.empty")}</li>}
          </ul>
        </Card>
      )}
    </div>
  );
}
