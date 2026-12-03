import { useEffect, useState } from "react";
import { AlertCircle, ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { approveAgentRunPolicy, listPendingAgentRunPolicyEvaluations, type PendingAgentRunPolicyEvaluation } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

const RISK_VARIANT: Record<string, "outline" | "secondary" | "default" | "destructive"> = {
  low: "outline",
  medium: "secondary",
  high: "destructive",
};

/// `repo-scoped-agent-path-policy` task 1.6 (REQ-AEP-003): the real UI for
/// what used to be a hand-typed DevTools `fetch()` -- a repo-wide list of
/// every Agent Run action currently blocked on a human decision, with a
/// real "Approve" button. Structure mirrors `RepoTasksPage` (centered
/// max-w-3xl, breadcrumb, Card p-0 + ul.divide-y, immediate action
/// buttons, `pending`/`run()` state shape) -- the same list-of-actionable-
/// rows shape, just a different queue.
export function RepoApprovalsPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

  const [evaluations, setEvaluations] = useState<PendingAgentRunPolicyEvaluation[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [reasons, setReasons] = useState<Record<string, string>>({});

  async function load() {
    try {
      setEvaluations(await listPendingAgentRunPolicyEvaluations(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    setEvaluations(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  async function approve(evaluation: PendingAgentRunPolicyEvaluation) {
    setError(null);
    setPending(evaluation.id);
    try {
      const reason = reasons[evaluation.id]?.trim();
      await approveAgentRunPolicy(repoId, evaluation.agent_run_id, evaluation.id, reason || undefined);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4 flex flex-wrap items-center justify-between gap-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>{t("repo_nav.approvals")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      <p className="mb-4 text-sm text-muted-foreground">{t("repo_approvals_page.description")}</p>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {evaluations === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-24 w-full rounded-lg" />
          ))}
        </div>
      )}

      {evaluations && (
        <Card className="p-0">
          <ul className="divide-y">
            {evaluations.map((evaluation) => (
              <li key={evaluation.id} className="flex flex-col gap-2 px-4 py-3">
                <div className="flex flex-wrap items-center gap-2">
                  <ShieldAlert className="size-4 shrink-0 text-amber-600" />
                  <span className="font-medium">{evaluation.action}</span>
                  <Badge variant={RISK_VARIANT[evaluation.risk_class.toLowerCase()] ?? "secondary"} className="uppercase">
                    {evaluation.risk_class}
                  </Badge>
                  <Badge variant="outline">{evaluation.verdict}</Badge>
                  <Link
                    to={`/repos/${repoId}/agent-activity?run=${evaluation.agent_run_id}`}
                    className="ml-auto text-xs text-primary hover:underline"
                  >
                    {t("repo_approvals_page.open_run")}
                  </Link>
                </div>
                <p className="text-sm text-muted-foreground break-words">{evaluation.reason}</p>
                {evaluation.requested_paths.length > 0 && (
                  <p className="break-words font-mono text-xs text-muted-foreground">{evaluation.requested_paths.join(", ")}</p>
                )}
                <p className="text-xs text-muted-foreground">
                  {t("repo_approvals_page.run_context", { harness: evaluation.run_harness, subject: evaluation.run_subject, date: new Date(evaluation.created_at).toLocaleString() })}
                </p>
                <div className="flex items-center gap-2">
                  <Input
                    value={reasons[evaluation.id] ?? ""}
                    onChange={(e) => setReasons((prev) => ({ ...prev, [evaluation.id]: e.target.value }))}
                    placeholder={t("repo_approvals_page.reason_placeholder")}
                    className="h-8"
                  />
                  <Button size="sm" disabled={pending === evaluation.id} onClick={() => void approve(evaluation)}>
                    {pending === evaluation.id ? t("repo_approvals_page.approving") : t("repo_approvals_page.approve")}
                  </Button>
                </div>
              </li>
            ))}
            {evaluations.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_approvals_page.no_pending")}</li>}
          </ul>
        </Card>
      )}
    </div>
  );
}
