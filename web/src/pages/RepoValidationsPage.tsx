import { useCallback, useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, ChevronDown, ChevronRight, CircleDashed, Clock, LoaderCircle, RefreshCw, Square, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams, useSearchParams } from "react-router";
import { cancelValidationExecution, getValidationExecution, listValidationExecutions, type ValidationExecutionDetail, type ValidationExecutionInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { ValidationStatusBadge } from "@/components/ValidationStatusBadge";
import { isTerminal, parseTaskResults } from "@/lib/validationLog";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

const REFRESH_MS = 10_000;

function duration(info: ValidationExecutionInfo): string | null {
  if (!info.started_at) return null;
  const end = info.finished_at ? new Date(info.finished_at).getTime() : Date.now();
  const seconds = Math.max(0, Math.round((end - new Date(info.started_at).getTime()) / 1000));
  return seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`;
}

/// durable-validation-runtime 3.1 (REQ-VAL-002): the validation Jobs of a repository, visible to a person. Until this page the only
/// way to see a Job was `kubectl` or an MCP client. The list refreshes while any execution is not finished; a row opens the stored
/// log (credentials masked by the server) with the per-task results read from the log's own `TASK_RESULT` lines.
export function RepoValidationsPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const [params, setParams] = useSearchParams();

  const [executions, setExecutions] = useState<ValidationExecutionInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // REQ-VAL-007: a check links straight to its execution (`?execution=<id>`), so opening a build from the
  // builds tab lands on that Job's log instead of a list the reader has to search.
  const deepLinkId = params.get("execution");
  const [openId, setOpenId] = useState<string | null>(deepLinkId);
  const [detail, setDetail] = useState<ValidationExecutionDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [cancelling, setCancelling] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setExecutions(await listValidationExecutions(repoId));
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }, [repoId]);

  useEffect(() => {
    setExecutions(null);
    void load();
  }, [load]);

  // The check's own link names an execution; it opens that row without reloading the list when the reader
  // expands another one.
  useEffect(() => {
    setOpenId(deepLinkId);
  }, [deepLinkId]);

  const anyActive = executions?.some((execution) => !isTerminal(execution.status)) ?? false;
  useEffect(() => {
    if (!anyActive) return;
    const timer = setInterval(() => void load(), REFRESH_MS);
    return () => clearInterval(timer);
  }, [anyActive, load]);

  const toggle = (executionId: string) => {
    const next = openId === executionId ? null : executionId;
    setOpenId(next);
    const nextParams = new URLSearchParams(params);
    if (next === null) nextParams.delete("execution"); else nextParams.set("execution", next);
    setParams(nextParams, { replace: true });
  };

  const openStatus = executions?.find((execution) => execution.execution_id === openId)?.status;
  useEffect(() => {
    setDetail(null);
    setDetailError(null);
    if (!openId) return;
    let cancelled = false;
    getValidationExecution(repoId, openId)
      .then((value) => !cancelled && setDetail(value))
      .catch((e: unknown) => !cancelled && setDetailError(String(e)));
    return () => {
      cancelled = true;
    };
    // The status is a dependency so the log is read again when the execution changes state.
  }, [repoId, openId, openStatus]);

  // While the open execution runs, its log grows: read it again without clearing what is shown.
  const openRunning = openId !== null && openStatus !== undefined && !isTerminal(openStatus);
  useEffect(() => {
    if (!openId || !openRunning) return;
    let cancelled = false;
    const timer = setInterval(() => {
      getValidationExecution(repoId, openId)
        .then((value) => !cancelled && setDetail(value))
        .catch(() => undefined);
    }, REFRESH_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [repoId, openId, openRunning]);

  async function cancel(executionId: string) {
    setCancelling(executionId);
    try {
      await cancelValidationExecution(repoId, executionId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setCancelling(null);
    }
  }

  const taskIcon = (status: string) => {
    if (status === "success") return <CheckCircle2 className="size-4 shrink-0 text-emerald-600" />;
    if (status === "failure") return <XCircle className="size-4 shrink-0 text-destructive" />;
    return <CircleDashed className="size-4 shrink-0 text-muted-foreground" />;
  };

  return (
    <div className="mx-auto max-w-4xl px-4 py-8">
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
              <BreadcrumbPage>{t("repo_nav.validations")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <Button size="sm" variant="outline" onClick={() => void load()}>
          <RefreshCw className="size-4" />
          {t("repo_validations_page.refresh")}
        </Button>
      </div>

      <p className="mb-4 text-sm text-muted-foreground">{t("repo_validations_page.description")}</p>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {executions === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {executions && (
        <Card className="p-0">
          <ul className="divide-y">
            {executions.map((execution) => {
              const open = openId === execution.execution_id;
              const tasks = open && detail ? parseTaskResults(detail.logs) : [];
              const elapsed = duration(execution);
              return (
                <li key={execution.execution_id} data-testid="validation-row">
                  <button
                    type="button"
                    className="flex w-full flex-wrap items-center gap-2 px-4 py-3 text-left hover:bg-muted/50"
                    aria-expanded={open}
                    onClick={() => toggle(execution.execution_id)}
                  >
                    {open ? <ChevronDown className="size-4 shrink-0" /> : <ChevronRight className="size-4 shrink-0" />}
                    {isTerminal(execution.status) ? null : <LoaderCircle className="size-4 shrink-0 animate-spin text-muted-foreground" />}
                    <ValidationStatusBadge status={execution.status} />
                    <span className="font-mono text-sm">{execution.implementation_sha.slice(0, 9)}</span>
                    <span className="text-xs text-muted-foreground">{execution.stage}</span>
                    <span className="ml-auto flex items-center gap-1 text-xs text-muted-foreground">
                      <Clock className="size-3" />
                      {new Date(execution.created_at).toLocaleString()}
                      {elapsed ? ` · ${elapsed}` : ""}
                    </span>
                  </button>
                  {open && (
                    <div className="flex flex-col gap-3 border-t bg-muted/20 px-4 py-3">
                      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-xs">
                        <dt className="text-muted-foreground">{t("repo_validations_page.ref")}</dt>
                        <dd className="break-all font-mono">{execution.implementation_sha}</dd>
                        <dt className="text-muted-foreground">{t("repo_validations_page.current_task")}</dt>
                        <dd>{execution.current_task_id ?? (isTerminal(execution.status) ? "—" : t("repo_validations_page.progress_unreported"))}</dd>
                        {execution.agent_run_id && (
                          <>
                            <dt className="text-muted-foreground">{t("repo_validations_page.open_run")}</dt>
                            <dd>
                              <Link className="text-primary hover:underline" to={`/repos/${repoId}/agent-activity?run=${execution.agent_run_id}`}>
                                {execution.agent_run_id.slice(0, 8)}
                              </Link>
                            </dd>
                          </>
                        )}
                      </dl>
                      {!isTerminal(execution.status) && (
                        <div>
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={cancelling === execution.execution_id || execution.status === "cancelling"}
                            onClick={() => void cancel(execution.execution_id)}
                          >
                            <Square className="size-4" />
                            {execution.status === "cancelling" ? t("repo_validations_page.cancelling") : t("repo_validations_page.cancel")}
                          </Button>
                        </div>
                      )}
                      {detailError && <p className="text-sm text-destructive">{detailError}</p>}
                      {!detail && !detailError && <Skeleton className="h-24 w-full" />}
                      {detail && (
                        <>
                          {tasks.length > 0 && (
                            <div>
                              <h3 className="mb-1 text-sm font-medium">{t("repo_validations_page.tasks")}</h3>
                              <ul className="grid gap-1 sm:grid-cols-2">
                                {tasks.map((task) => (
                                  <li key={task.id} className="flex items-center gap-2 text-sm" data-testid="validation-task">
                                    {taskIcon(task.status)}
                                    <span className="font-mono">{task.id}</span>
                                    <span className="text-xs text-muted-foreground">{t(`repo_validations_page.task_${task.status}`)}</span>
                                  </li>
                                ))}
                              </ul>
                            </div>
                          )}
                          <div>
                            <h3 className="mb-1 text-sm font-medium">{t("repo_validations_page.logs")}</h3>
                            {detail.logs_truncated && <p className="mb-1 text-xs text-muted-foreground">{t("repo_validations_page.logs_truncated")}</p>}
                            {detail.logs ? (
                              <pre className="max-h-96 overflow-auto rounded-md border bg-background p-3 text-xs leading-snug" data-testid="validation-log">
                                {detail.logs}
                              </pre>
                            ) : (
                              <p className="text-sm text-muted-foreground">{t("repo_validations_page.no_logs")}</p>
                            )}
                          </div>
                        </>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
            {executions.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_validations_page.empty")}</li>}
          </ul>
        </Card>
      )}
    </div>
  );
}
