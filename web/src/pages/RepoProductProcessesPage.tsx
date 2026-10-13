import { useEffect, useState } from "react";
import { AlertCircle, Workflow } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { getProductProcesses, getSpecStatus, type ProductProcessAdapter, type ProductProcessDefinition, type ProductProcessStage } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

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
    <div className="mx-auto max-w-5xl px-4 py-8">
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

function DefinitionViewer({ definition, repoId }: { definition: ProductProcessDefinition; repoId: string }) {
  const { t } = useTranslation();
  const doc = definition.document;
  const executionMode = doc.execution_mode ?? (definition.schema_version >= 2 ? "controller_driven" : "observation");
  const stagesByTrack = (track: ProductProcessStage["track"]) => doc.stages.filter((stage) => stage.track === track);

  return (
    <section aria-labelledby={`process-${definition.slug}`} className="space-y-5">
      <Card className="p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h2 id={`process-${definition.slug}`} className="text-xl font-semibold">{doc.name}</h2>
            {doc.description && <p className="mt-1 text-sm text-muted-foreground">{doc.description}</p>}
          </div>
          <span className="rounded-full border px-3 py-1 text-xs font-medium">{t("product_processes.published")}</span>
        </div>
        <dl className="mt-4 grid gap-3 text-sm sm:grid-cols-2">
          <VersionField label={t("product_processes.slug" )} value={definition.slug} />
          <VersionField label={t("product_processes.schema_version")} value={String(definition.schema_version)} />
          <VersionField label={t("product_processes.execution_mode")} value={t(`product_processes.execution_modes.${executionMode}`)} />
          <VersionField label={t("product_processes.source_sha")} value={definition.source_sha} mono />
          <VersionField label={t("product_processes.content_sha")} value={definition.content_sha} mono />
          <VersionField label={t("product_processes.entry_stage")} value={doc.entry_stage} />
        </dl>
      </Card>

      {(["discovery", "delivery"] as const).map((track) => (
        <section key={track} aria-labelledby={`track-${definition.slug}-${track}`} className="space-y-3">
          <h3 id={`track-${definition.slug}-${track}`} className="text-lg font-semibold">{t(`product_processes.tracks.${track}`)}</h3>
          <ol className="grid gap-3 md:grid-cols-2">
            {stagesByTrack(track).map((stage, index) => (
              <li key={stage.id}>
                <Card className="h-full p-4">
                  <div className="flex items-start justify-between gap-3">
                    <div>
                      <h4 className="font-semibold">{index + 1}. {stage.id}</h4>
                      <p className="mt-1 text-xs text-muted-foreground">{t(`product_processes.adapters.${stage.adapter}`)}</p>
                    </div>
                    {stage.id === doc.entry_stage && <span className="rounded-full bg-primary/10 px-2 py-1 text-xs text-primary">{t("product_processes.entry")}</span>}
                  </div>
                  <dl className="mt-3 grid grid-cols-2 gap-2 text-sm">
                    <VersionField label={t("product_processes.role")} value={stage.role} />
                    <VersionField label={t("product_processes.agent")} value={stage.agent ? `${stage.agent.profile_id}${stage.agent.profile_version === undefined ? ` · ${t("product_processes.current_profile")}` : `@${stage.agent.profile_version}`} · ${t(`product_processes.backends.${stage.agent.backend}`)}` : "—"} />
                    <VersionField label={t("product_processes.main_skillsets")} value={stage.agent?.skillsets?.map((skill) => `${skill.skillset}@${skill.version}`).join(" → ") || "—"} />
                    <VersionField label={t("product_processes.gate")} value={t(`product_processes.gates.${stage.gate}`)} />
                    <VersionField label={t("product_processes.join")} value={stage.join} />
                    <VersionField label={t("product_processes.inputs")} value={stage.inputs.join(", ") || "—"} />
                    <VersionField label={t("product_processes.outputs")} value={stage.outputs.join(", ") || "—"} />
                    <VersionField label={t("product_processes.before_skills")} value={stage.before_skills?.map((skill) => `${skill.skillset}@${skill.version}`).join(" → ") || "—"} />
                    <VersionField label={t("product_processes.after_skills")} value={stage.after_skills?.map((skill) => `${skill.skillset}@${skill.version}`).join(" → ") || "—"} />
                  </dl>
                  <Link className="mt-3 inline-flex text-sm text-primary underline-offset-4 hover:underline" to={`/repos/${repoId}/${adapterDestinations[stage.adapter]}`}>
                    {t("product_processes.open_related")}
                  </Link>
                </Card>
              </li>
            ))}
          </ol>
        </section>
      ))}

      <section aria-labelledby={`transitions-${definition.slug}`} className="space-y-3">
        <h3 id={`transitions-${definition.slug}`} className="text-lg font-semibold">{t("product_processes.transitions")}</h3>
        <ol className="space-y-2">
          {doc.transitions.map((transition) => (
            <li key={transition.id}>
              <Card className="flex flex-wrap items-center gap-x-3 gap-y-1 p-3 text-sm">
                <span className="font-medium">{transition.from} <span aria-hidden="true">→</span> {transition.to}</span>
                <span className="rounded-full border px-2 py-0.5 text-xs">{t(`product_processes.transition_kinds.${transition.kind}`)}</span>
                <span>{t("product_processes.condition")}: {t(`product_processes.conditions.${transition.condition}`)}</span>
                {transition.human_decision && <span>{t("product_processes.human_decision")}: {t(`product_processes.decisions.${transition.human_decision}`)}</span>}
              </Card>
            </li>
          ))}
        </ol>
      </section>
    </section>
  );
}

function VersionField({ label, value, mono = false }: { label: string; value: string; mono?: boolean }) {
  return <div className="min-w-0"><dt className="text-xs text-muted-foreground">{label}</dt><dd className={`break-all ${mono ? "font-mono text-xs" : ""}`}>{value}</dd></div>;
}
