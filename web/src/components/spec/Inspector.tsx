import { useEffect, useRef, useState, type ReactNode } from "react";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { type RequirementTraceInfo, type TaskTraceInfo, type TraceRepositoryInfo, getRequirementTrace, getTaskTrace } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { type InspectTarget, formatInspect, searchWithInspect } from "./inspector";
import { RefTrigger } from "./RefTrigger";
import { shortSha } from "./format";
import { searchWithItem } from "./specNav";
import { taskStatus, taskDescription } from "./taskView";
import { RequirementStatusBadge, TaskStatusBadge } from "./StatusBadges";
import { taskCard } from "./inspector";

type Loaded = { state: "loading" } | { state: "error"; message: string } | { state: "task"; trace: TaskTraceInfo } | { state: "requirement"; trace: RequirementTraceInfo };

/// One request per opened target -- the trace of that one task or requirement (REQ-SVW-003).
function useTrace(systemId: string, target: InspectTarget): Loaded {
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });
  const key = formatInspect(target);
  useEffect(() => {
    let cancelled = false;
    setLoaded({ state: "loading" });
    const request = target.kind === "task" ? getTaskTrace(systemId, target.slug, target.number).then((trace) => ({ state: "task", trace }) as const) : getRequirementTrace(systemId, target.id).then((trace) => ({ state: "requirement", trace }) as const);
    void request
      .then((result) => {
        if (!cancelled) setLoaded(result);
      })
      .catch((e) => {
        if (!cancelled) setLoaded({ state: "error", message: String(e) });
      });
    return () => {
      cancelled = true;
    };
    // `key` stands for `target`, a fresh object each render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [systemId, key]);
  return loaded;
}

/// The panel on the right: every block comes from a platform record; a block with no data says so.
/// Esc closes it, the target is in the URL, and focus goes back to the identifier that opened it.
export function Inspector({ systemId, target }: { systemId: string; target: InspectTarget }) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const loaded = useTrace(systemId, target);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const ref = formatInspect(target);

  function close() {
    setSearchParams(new URLSearchParams(searchWithInspect(searchParams, null).replace(/^\?/, "")), { replace: true });
    // Back to the identifier the panel was opened from.
    window.setTimeout(() => (document.querySelector(`[data-inspect-ref="${CSS.escape(ref)}"]`) as HTMLElement | null)?.focus(), 0);
  }

  useEffect(() => {
    headingRef.current?.focus();
  }, [ref]);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.defaultPrevented) close();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // `close` reads the current search params; re-bind when the target changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ref, searchParams]);

  return (
    <section aria-label={t("repo_spec_page.inspector.title")} className="flex flex-col gap-4 text-sm">
      <div className="flex items-start gap-2">
        <h2 ref={headingRef} tabIndex={-1} className="min-w-0 flex-1 text-base font-semibold outline-none">
          <span className="font-mono">{target.kind === "task" ? target.number : target.id}</span>
          <span className="ml-2 text-xs font-normal text-muted-foreground">{target.kind === "task" ? t("repo_spec_page.inspector.kind_task") : t("repo_spec_page.inspector.kind_requirement")}</span>
        </h2>
        <Button type="button" variant="ghost" size="icon" aria-label={t("repo_spec_page.inspector.close")} onClick={close}>
          <X className="size-4" />
        </Button>
      </div>
      {loaded.state === "loading" && (
        <div className="flex flex-col gap-2">
          <Skeleton className="h-16 w-full rounded-lg" />
          <Skeleton className="h-24 w-full rounded-lg" />
        </div>
      )}
      {loaded.state === "error" && <p className="rounded-lg border border-destructive/40 p-3 text-destructive">{t("repo_spec_page.inspector.error")} {loaded.message}</p>}
      {loaded.state === "task" && <TaskInspector trace={loaded.trace} />}
      {loaded.state === "requirement" && <RequirementInspector trace={loaded.trace} />}
    </section>
  );
}

function Block({ title, empty, children }: { title: string; empty?: boolean; children?: ReactNode }) {
  const { t } = useTranslation();
  return (
    <section className="flex flex-col gap-1.5 border-t pt-3">
      <h3 className="text-xs font-medium text-muted-foreground">{title}</h3>
      {empty ? <p className="text-muted-foreground">{t("repo_spec_page.inspector.no_data")}</p> : children}
    </section>
  );
}

function SourceBlock({ source }: { source: { repo_id: string; path: string; commit: string } }) {
  const { t } = useTranslation();
  return (
    <Block title={t("repo_spec_page.inspector.block_source")}>
      <Link to={`/repos/${source.repo_id}/blob/${source.path}?ref=${encodeURIComponent(source.commit)}`} className="break-all font-mono text-xs text-primary hover:underline">
        {source.path}
      </Link>
      <div className="text-xs text-muted-foreground">
        {t("repo_spec_page.created_from")}:{" "}
        <Link to={`/repos/${source.repo_id}/commits/${source.commit}`} className="font-mono text-primary hover:underline">
          {shortSha(source.commit)}
        </Link>
      </div>
    </Block>
  );
}

function RepoName({ repoId }: { repoId: string }) {
  const name = useRepoDisplayName(repoId);
  return (
    <Link to={`/repos/${repoId}/tree`} className="font-mono text-primary hover:underline">
      {name}
    </Link>
  );
}

function TaskInspector({ trace }: { trace: TaskTraceInfo }) {
  const { t } = useTranslation();
  const task = trace.task;
  const accepted = trace.repositories.filter((r) => r.accepted_task);
  const runs = trace.repositories.flatMap((r) => r.runs.map((run) => ({ run, repo: r })));
  const mergeRequests = trace.repositories.flatMap((r) => r.merge_requests.map((mr) => ({ mr, repo: r })));
  const status = taskStatus(task, accepted.map((r) => ({ status: r.accepted_task?.status ?? "" })));
  return (
    <>
      <div className="flex flex-col gap-2">
        <p className="whitespace-pre-wrap">{taskDescription(task)}</p>
        <div className="flex flex-wrap items-center gap-1.5">
          <TaskStatusBadge status={status} />
          {trace.verdict !== "none" && (
            <Badge variant="outline" className={`text-[10px] ${trace.verdict === "red" ? "border-red-300 text-red-700" : "border-emerald-300 text-emerald-700"}`}>
              {trace.verdict === "red" ? t("repo_spec_page.task.verdict_red") : t("repo_spec_page.task.verdict_green")}
            </Badge>
          )}
        </div>
      </div>

      <SourceBlock source={trace.source} />

      <Block title={t("repo_spec_page.inspector.block_repositories")} empty={accepted.length === 0}>
        <ul className="flex flex-col gap-1.5">
          {accepted.map((r: TraceRepositoryInfo) => (
            <li key={r.repo_id} className="flex flex-wrap items-center gap-2">
              <RepoName repoId={r.repo_id} />
              <Badge variant="outline" className="text-[10px]">{r.accepted_task?.status}</Badge>
              <span className="text-xs text-muted-foreground">{r.status}</span>
            </li>
          ))}
        </ul>
      </Block>

      <Block title={t("repo_spec_page.inspector.block_executor")}>
        {runs.length === 0 ? (
          <p className="text-muted-foreground">{t("repo_spec_page.inspector.no_runs")}</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {runs.map(({ run }) => (
              <li key={run.id} className="flex flex-col gap-0.5">
                <span className="flex flex-wrap items-center gap-2">
                  <span className="font-mono text-xs">{run.model_id ?? "—"}</span>
                  <Badge variant="outline" className="text-[10px]">{run.status}</Badge>
                  {run.outcome && <Badge variant="secondary" className="text-[10px]">{run.outcome}</Badge>}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t("repo_spec_page.inspector.run_by", { harness: run.harness })}
                </span>
              </li>
            ))}
          </ul>
        )}
        {task.model && (
          <p className="text-xs text-muted-foreground">
            {t("repo_spec_page.inspector.declared_model")}: <span className="text-foreground">{task.model}</span>{" "}
            {runs.length === 0 ? t("repo_spec_page.inspector.declared_only") : ""}
          </p>
        )}
      </Block>

      <Block title={t("repo_spec_page.inspector.block_checks")} empty={mergeRequests.length === 0}>
        <ul className="flex flex-col gap-3">
          {mergeRequests.map(({ mr, repo }) => (
            <li key={mr.id} className="flex flex-col gap-1">
              <span className="flex flex-wrap items-center gap-2">
                <Link to={`/repos/${repo.repo_id}/merge-requests/${mr.id}`} className="text-primary hover:underline">
                  {mr.title}
                </Link>
                <Badge variant="outline" className="text-[10px]">{mr.status}</Badge>
              </span>
              <span className="text-xs text-muted-foreground">
                {mr.head_sha ? (
                  <>
                    {t("repo_spec_page.inspector.head")}: <span className="font-mono">{shortSha(mr.head_sha)}</span>
                    {mr.head_sha_source === "recorded" ? ` · ${t("repo_spec_page.inspector.head_recorded")}` : ""}
                  </>
                ) : (
                  t("repo_spec_page.inspector.no_head")
                )}
              </span>
              {mr.checks.length === 0 ? (
                <span className="text-xs text-muted-foreground">{t("repo_spec_page.inspector.no_checks")}</span>
              ) : (
                <ul className="flex flex-col gap-0.5">
                  {mr.checks.map((check) => (
                    <li key={check.context} className="flex flex-wrap items-center gap-2 text-xs">
                      <span className="font-mono">{check.context}</span>
                      <Badge variant="outline" className={`text-[10px] ${check.conclusion === "failure" || check.conclusion === "timed_out" ? "border-red-300 text-red-700" : check.conclusion === "success" ? "border-emerald-300 text-emerald-700" : ""}`}>
                        {check.conclusion ?? check.status}
                      </Badge>
                      {check.target_url && (
                        <a href={check.target_url} className="text-primary hover:underline" target="_blank" rel="noreferrer">
                          {t("repo_spec_page.inspector.open_check")}
                        </a>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ul>
      </Block>

      <Block title={t("repo_spec_page.inspector.block_evidence")} empty={(task.evidence ?? []).length === 0}>
        <ul className="flex flex-col gap-0.5">
          {(task.evidence ?? []).map((path) => (
            <li key={path}>
              <Link to={`/repos/${trace.source.repo_id}/blob/${path}`} className="break-all font-mono text-xs text-primary hover:underline">
                {path}
              </Link>
            </li>
          ))}
        </ul>
      </Block>

      <Block title={t("repo_spec_page.inspector.block_text")}>
        <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded bg-muted/50 p-2 font-mono text-[11px]">{task.text}</pre>
      </Block>
    </>
  );
}

function RequirementInspector({ trace }: { trace: RequirementTraceInfo }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const requirement = trace.requirement;
  return (
    <>
      <div className="flex flex-col gap-2">
        <p className="font-medium">{requirement.name}</p>
        <div className="flex flex-wrap items-center gap-1.5">
          <RequirementStatusBadge status={requirement.is_stable ? "accepted" : "provisional"} />
        </div>
      </div>

      <SourceBlock source={trace.source} />

      <Block title={t("repo_spec_page.inspector.block_capability")}>
        <Link to={{ search: searchWithItem(searchParams, { kind: "capability", key: requirement.capability_key }) }} className="font-mono text-primary hover:underline">
          {requirement.capability_key}
        </Link>
      </Block>

      <Block title={t("repo_spec_page.inspector.block_changes")} empty={trace.changes.length === 0}>
        <ul className="flex flex-col gap-3">
          {trace.changes.map((change) => (
            <li key={change.slug} className="flex flex-col gap-1">
              <span className="flex flex-wrap items-center gap-2">
                <Link to={{ search: searchWithItem(searchParams, { kind: "change", slug: change.slug }) }} className="font-mono text-primary hover:underline">
                  {change.slug}
                </Link>
                {change.operations.map((op) => (
                  <Badge key={op} variant="outline" className="text-[10px]">{op}</Badge>
                ))}
                {change.archived && <Badge variant="secondary" className="text-[10px]">{t("repo_spec_page.archived")}</Badge>}
              </span>
              {change.tasks.length > 0 && (
                <ul className="ml-3 flex flex-col gap-0.5 text-xs">
                  {change.tasks.map((task) => (
                    <li key={task.number ?? task.description} className="flex items-baseline gap-2">
                      {task.number ? (
                        <RefTrigger target={{ kind: "task", slug: change.slug, number: task.number }} card={taskCard({ number: task.number, status: task.done ? "done" : "not_started" })} className="text-primary">
                          {task.number}
                        </RefTrigger>
                      ) : null}
                      <span className={task.done ? "text-muted-foreground" : ""}>{task.description}</span>
                    </li>
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ul>
      </Block>
    </>
  );
}
