import { useEffect, useState } from "react";
import { AlertCircle, ArrowRight, ChevronRight, Workflow } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { getProductProcesses, getSpecStatus, type ProductProcessAdapter, type ProductProcessDefinition } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { cn } from "@/lib/utils";

const adapterDestinations: Record<ProductProcessAdapter, string> = {
  discussion_intent: "conversations",
  approved_specification: "spec",
  task_plan: "tasks",
  managed_coding_chain: "tasks",
  checks: "merge-requests",
  dev_verification: "merge-requests",
  review: "merge-requests",
  human_acceptance_archive: "merge-requests",
};

export function RepoProductProcessesPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const [definitions, setDefinitions] = useState<ProductProcessDefinition[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [importIssue, setImportIssue] = useState<{ sourceSha: string; lastGoodSha: string | null; message: string } | null>(null);

  useEffect(() => {
    let cancelled = false;
    setDefinitions(null);
    setError(null);
    setImportIssue(null);
    void getProductProcesses(repoId).then((result) => {
      if (!cancelled) setDefinitions(result);
    }).catch((reason: unknown) => {
      if (!cancelled) setError(String(reason));
    });
    void getSpecStatus(repoId).then((result) => {
      if (!cancelled && result.parse_error) {
        setImportIssue({ sourceSha: result.source_sha ?? result.current_sha ?? "", lastGoodSha: result.last_good_sha, message: result.parse_error });
      }
    }).catch((reason: unknown) => {
      if (!cancelled) setError((current) => current ?? String(reason));
    });
    return () => { cancelled = true; };
  }, [repoId]);

  return (
    <div className="mx-auto max-w-6xl px-4 py-8">
      <div className="mb-4">
        <Breadcrumb>
          <BreadcrumbList>
            <BreadcrumbItem><BreadcrumbLink asChild><Link to="/">{t("common.repositories")}</Link></BreadcrumbLink></BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem><BreadcrumbLink asChild><Link to={`/repos/${repoId}/tree`}>{repoName}</Link></BreadcrumbLink></BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem><BreadcrumbPage>{t("repo_nav.product_processes")}</BreadcrumbPage></BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      <header className="mb-6 flex items-center gap-3">
        <Workflow className="size-7 text-primary" aria-hidden="true" />
        <div>
          <h1 className="text-2xl font-semibold">{t("product_processes.title")}</h1>
          <p className="text-sm text-muted-foreground">{t("product_processes.description")}</p>
        </div>
      </header>

      {error && <Alert variant="destructive" className="mb-4"><AlertCircle /><AlertTitle>{t("common.something_went_wrong")}</AlertTitle><AlertDescription>{error}</AlertDescription></Alert>}
      {importIssue && <Alert variant="destructive" className="mb-4">
        <AlertCircle />
        <AlertTitle>{t("product_processes.import_problem_title")}</AlertTitle>
        <AlertDescription className="space-y-2">
          <p>{t("product_processes.import_problem_description")}</p>
          <p>{t("product_processes.import_error")}: {importIssue.message}</p>
          <dl className="grid gap-2 text-xs sm:grid-cols-2">
            <VersionField label={t("product_processes.source_sha")} value={importIssue.sourceSha} mono />
            <VersionField label={t("product_processes.last_good_sha")} value={importIssue.lastGoodSha ?? t("product_processes.no_successful_import")} mono={Boolean(importIssue.lastGoodSha)} />
          </dl>
        </AlertDescription>
      </Alert>}
      {definitions === null && !error && <div className="space-y-3"><Skeleton className="h-24 w-full" /><Skeleton className="h-64 w-full" /></div>}
      {definitions?.length === 0 && <Card className="p-6 text-sm text-muted-foreground">{t("product_processes.empty")}</Card>}
      {definitions?.map((definition) => <DefinitionViewer key={definition.slug} definition={definition} repoId={repoId} />)}
    </div>
  );
}

const short = (sha: string) => sha.slice(0, 7);

/// A definition as a path: the stages in their tracks, one chosen for its detail. User report: nine equal cards of eight fields each (most "—")
/// and nine more cards for the transitions hid the one thing a process is -- the way from an idea to an accepted result.
function DefinitionViewer({ definition, repoId }: { definition: ProductProcessDefinition; repoId: string }) {
  const { t } = useTranslation();
  const doc = definition.document;
  const executionMode = doc.execution_mode ?? (definition.schema_version >= 2 ? "controller_driven" : "observation");
  const [selectedId, setSelectedId] = useState(doc.entry_stage);
  const selected = doc.stages.find((stage) => stage.id === selectedId) ?? doc.stages[0];
  const trackStages = (track: "discovery" | "delivery") => doc.stages.filter((stage) => stage.track === track);
  const order = new Map(doc.stages.map((stage, index) => [stage.id, index + 1]));
  const rework = doc.transitions.filter((transition) => transition.kind === "rework");
  const skills = (list?: { skillset: string; version: number }[]) => list?.map((skill) => `${skill.skillset}@${skill.version}`).join(" → ") ?? "";
  const labelled = (rows: [string, string, boolean?][]) => rows.filter(([, value]) => value);

  return (
    <section aria-labelledby={`process-${definition.slug}`} className="space-y-4">
      <Card className="gap-3 p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 id={`process-${definition.slug}`} className="text-xl font-semibold">{doc.name}</h2>
              <span className="rounded-full bg-emerald-500/15 px-2.5 py-0.5 text-xs text-emerald-600 dark:text-emerald-400">{t("product_processes.published")}</span>
            </div>
            {doc.description && <p className="mt-1 text-sm text-muted-foreground">{doc.description}</p>}
          </div>
          <div className="flex flex-wrap items-center gap-1.5 text-xs">
            <span className="rounded-md bg-muted px-2 py-0.5 font-mono">{definition.slug}</span>
            <span className="rounded-md bg-muted px-2 py-0.5">{t("product_processes.schema_short", { version: definition.schema_version })}</span>
            <span className="rounded-md bg-muted px-2 py-0.5">{t(`product_processes.execution_modes.${executionMode}`)}</span>
          </div>
        </div>
        <details className="text-xs text-muted-foreground">
          <summary className="cursor-pointer select-none">
            {t("product_processes.version_line")} <span className="rounded bg-muted px-1.5 py-0.5 font-mono" title={definition.source_sha}>{short(definition.source_sha)}</span>
            {" · "}{t("product_processes.content_sha")} <span className="rounded bg-muted px-1.5 py-0.5 font-mono" title={definition.content_sha}>{short(definition.content_sha)}</span>
          </summary>
          <dl className="mt-3 grid gap-3 sm:grid-cols-2">
            <VersionField label={t("product_processes.source_sha")} value={definition.source_sha} mono />
            <VersionField label={t("product_processes.content_sha")} value={definition.content_sha} mono />
            <VersionField label={t("product_processes.entry_stage")} value={doc.entry_stage} />
          </dl>
        </details>
      </Card>

      <Card className="gap-4 p-5" data-testid="process-flow">
        <div className="flex flex-wrap items-center gap-3">
          <h3 className="text-sm font-semibold">{t("product_processes.flow_title")}</h3>
          <span className="text-xs text-muted-foreground">{t("product_processes.flow_hint")}</span>
          {rework.map((transition) => (
            <span key={transition.id} className="ml-auto rounded-md bg-amber-500/15 px-2 py-0.5 text-xs text-amber-600 dark:text-amber-400">{t("product_processes.rework_note", { from: transition.from, to: transition.to })}</span>
          ))}
        </div>
        {(["discovery", "delivery"] as const).map((track) => (
          <div key={track} aria-labelledby={`track-${definition.slug}-${track}`} className="space-y-2">
            <div className="flex items-center gap-2">
              <h4 id={`track-${definition.slug}-${track}`} className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">{t(`product_processes.tracks.${track}`)}</h4>
              <span className="text-[11px] text-muted-foreground/70">{t(`product_processes.track_hint.${track}`)}</span>
            </div>
            <ol className="flex flex-wrap items-stretch gap-1.5 lg:flex-nowrap">
              {trackStages(track).map((stage, index) => (
                <li key={stage.id} className={cn("flex min-w-0 items-stretch gap-1.5", trackStages(track).length > 4 ? "flex-1" : "w-56")}>
                  {index > 0 && <ChevronRight className="my-auto size-3.5 shrink-0 text-muted-foreground/60" aria-hidden="true" />}
                  <button
                    type="button"
                    onClick={() => setSelectedId(stage.id)}
                    aria-pressed={stage.id === selected?.id}
                    data-testid={`stage-${stage.id}`}
                    className={cn("flex min-w-0 flex-1 flex-col gap-1.5 rounded-lg border px-2.5 py-2 text-left transition-colors", stage.id === selected?.id ? "border-emerald-500 bg-emerald-500/10" : "bg-muted/40 hover:bg-muted")}
                  >
                    <span className="flex flex-wrap items-center gap-x-1.5 font-mono text-[11px] [overflow-wrap:anywhere]">
                      <span className={stage.id === selected?.id ? "text-emerald-600 dark:text-emerald-400" : "text-muted-foreground"}>{order.get(stage.id)}</span>
                      <span className="font-semibold">{stage.id}</span>
                      {stage.id === doc.entry_stage && <span className="rounded bg-primary/10 px-1 font-sans text-[10px] text-primary">{t("product_processes.entry")}</span>}
                    </span>
                    <span className="w-fit rounded bg-background px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">{stage.role}</span>
                    {stage.gate !== "none" && <span className="text-[11px] text-muted-foreground">→ {t(`product_processes.gates.${stage.gate}`)}</span>}
                  </button>
                </li>
              ))}
            </ol>
          </div>
        ))}
      </Card>

      {selected && (
        <Card className="gap-4 p-5" data-testid="stage-panel" aria-label={selected.id}>
          <div className="flex flex-wrap items-center gap-3">
            <h3 className="font-mono text-base font-semibold">{order.get(selected.id)} · {selected.id}</h3>
            <span className="text-sm text-muted-foreground">{t(`product_processes.adapters.${selected.adapter}`)}</span>
            <Link className="ml-auto flex items-center gap-1 text-sm text-primary underline-offset-4 hover:underline" to={`/repos/${repoId}/${adapterDestinations[selected.adapter]}`}>
              {t("product_processes.open_related")}
              <ArrowRight className="size-3.5" aria-hidden="true" />
            </Link>
          </div>
          <div className="grid gap-3 md:grid-cols-3">
            <StageGroup
              title={t("product_processes.group_who")}
              rows={labelled([
                [t("product_processes.role"), selected.role, true],
                [t("product_processes.agent"), selected.agent ? `${selected.agent.profile_id}${selected.agent.profile_version === undefined ? ` · ${t("product_processes.current_profile")}` : `@${selected.agent.profile_version}`} · ${t(`product_processes.backends.${selected.agent.backend}`)}` : t("product_processes.agent_default")],
                [t("product_processes.main_skillsets"), skills(selected.agent?.skillsets)],
                [t("product_processes.before_skills"), skills(selected.before_skills)],
                [t("product_processes.after_skills"), skills(selected.after_skills)],
              ])}
            />
            <StageGroup
              title={t("product_processes.group_io")}
              rows={labelled([
                [t("product_processes.inputs"), selected.inputs.join(", "), true],
                [t("product_processes.outputs"), selected.outputs.join(", "), true],
                [t("product_processes.join"), selected.inputs.length > 1 ? selected.join : ""],
              ])}
            />
            <StageGroup
              title={t("product_processes.group_next")}
              rows={labelled([
                [t("product_processes.gate"), selected.gate === "none" ? "" : t(`product_processes.gates.${selected.gate}`)],
                ...doc.transitions.filter((transition) => transition.from === selected.id).map((transition): [string, string, boolean?] => [
                  t(`product_processes.transition_kinds.${transition.kind}`),
                  `${transition.to} · ${t(`product_processes.conditions.${transition.condition}`)}${transition.human_decision ? ` · ${t(`product_processes.decisions.${transition.human_decision}`)}` : ""}`,
                ]),
              ])}
              empty={t("product_processes.no_next")}
            />
          </div>
        </Card>
      )}

      <details className="rounded-xl border p-4" data-testid="all-transitions">
        <summary className="cursor-pointer text-sm text-muted-foreground select-none">{t("product_processes.all_transitions", { count: doc.transitions.length })}</summary>
        <ol className="mt-3 divide-y text-sm">
          {doc.transitions.map((transition) => (
            <li key={transition.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2">
              <span className="font-medium">{transition.from} <span aria-hidden="true">→</span> {transition.to}</span>
              <span className={cn("rounded-full border px-2 py-0.5 text-xs", transition.kind === "rework" && "border-amber-500/50 text-amber-600 dark:text-amber-400")}>{t(`product_processes.transition_kinds.${transition.kind}`)}</span>
              <span className="text-muted-foreground">{t(`product_processes.conditions.${transition.condition}`)}</span>
              {transition.human_decision && <span className="text-muted-foreground">{t("product_processes.human_decision")}: {t(`product_processes.decisions.${transition.human_decision}`)}</span>}
            </li>
          ))}
        </ol>
      </details>
    </section>
  );
}

/// One group of a stage's detail; a field with nothing to say is not shown at all, and a group with none says so in one line.
function StageGroup({ title, rows, empty }: { title: string; rows: [string, string, boolean?][]; empty?: string }) {
  return (
    <div className="rounded-lg bg-muted/40 p-3">
      <h4 className="mb-2 text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">{title}</h4>
      {rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">{empty ?? "—"}</p>
      ) : (
        <dl className="space-y-2">
          {rows.map(([label, value, mono]) => <VersionField key={`${label}-${value}`} label={label} value={value} mono={mono} />)}
        </dl>
      )}
    </div>
  );
}

function VersionField({ label, value, mono = false }: { label: string; value: string; mono?: boolean }) {
  return <div className="min-w-0"><dt className="text-xs text-muted-foreground">{label}</dt><dd className={mono ? "font-mono text-xs break-all" : "break-words"}>{value}</dd></div>;
}
