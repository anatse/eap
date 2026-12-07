import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { getAiReviewDryRun, getOrgAncestors, installOrgAiReviewProfilePresets, listCatalog, listOrgAiReviewProcesses, listRepoAiReviewProcesses, saveOrgAiReviewProcess, saveRepoAiReviewProcess, startAiReviewDryRun, type AiReviewDryRun, type AiReviewProcess, type AiReviewProcessStage, type CatalogEntity } from "@/api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

const emptyStage = (): AiReviewProcessStage => ({ profiles: [], mode: "parallel" });

export function OrgAiReviewProcessesPanel({ orgId, repoId }: { orgId: string; repoId?: string }) {
  const { t } = useTranslation();
  const [processes, setProcesses] = useState<AiReviewProcess[] | null>(null);
  const [profiles, setProfiles] = useState<CatalogEntity[]>([]);
  const [supervisorProfiles, setSupervisorProfiles] = useState<CatalogEntity[]>([]);
  const [supervisorIds, setSupervisorIds] = useState<Set<string>>(new Set());
  const [tag, setTag] = useState("");
  const [stages, setStages] = useState<AiReviewProcessStage[]>([]);
  const [supervisor, setSupervisor] = useState("");
  const [editorOpen, setEditorOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [presetBusy, setPresetBusy] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null);
  const [dryRunRepoId, setDryRunRepoId] = useState(repoId ?? "");
  const [dryRunMrId, setDryRunMrId] = useState("");
  const [dryRunProcessId, setDryRunProcessId] = useState<string | null>(null);
  const [dryRunStatus, setDryRunStatus] = useState<string | null>(null);
  const [dryRunResult, setDryRunResult] = useState<AiReviewDryRun | null>(null);
  const [dryRunBusy, setDryRunBusy] = useState(false);

  useEffect(() => {
    void Promise.all([
      repoId ? listRepoAiReviewProcesses(repoId) : listOrgAiReviewProcesses(orgId),
      repoId ? getOrgAncestors(orgId) : Promise.resolve([]),
    ]).then(async ([loadedProcesses, ancestors]) => {
      const scopeIds = [...new Set([...ancestors.map((organization) => organization.id), orgId])];
      const catalogs = await Promise.all(scopeIds.map((scopeId) => Promise.all([listCatalog(scopeId, "profile"), listCatalog(scopeId, "runtime")])));
      const catalog = catalogs.flatMap(([profiles]) => profiles);
      const runtimes = catalogs.flatMap(([, scopeRuntimes]) => scopeRuntimes);
      const reviewerProfiles = new Set(runtimes.filter((runtime) => runtime.body.role === "reviewer" && runtime.body.enabled === true && typeof runtime.body.profile_id === "string").map((runtime) => `${runtime.org_id}:${runtime.body.profile_id as string}`));
      const supervisorProfiles = new Set(runtimes.filter((runtime) => runtime.body.role === "supervisor" && runtime.body.enabled === true && typeof runtime.body.profile_id === "string").map((runtime) => `${runtime.org_id}:${runtime.body.profile_id as string}`));
      const readyProfiles = catalog.filter((profile) => profile.body.ready === true);
      const active = readyProfiles.filter((profile) => reviewerProfiles.has(`${profile.org_id}:${profile.slug}`));
      const activeSupervisors = readyProfiles.filter((profile) => supervisorProfiles.has(`${profile.org_id}:${profile.slug}`));
      setProcesses(loadedProcesses);
      setProfiles(active);
      setSupervisorProfiles(activeSupervisors);
      setSupervisorIds(new Set(activeSupervisors.map((profile) => profile.id)));
    }).catch((error: unknown) => setMessage({ error: true, text: String(error) }));
  }, [orgId, repoId]);

  useEffect(() => {
    if (repoId) setDryRunRepoId(repoId);
  }, [repoId]);

  const profileById = useMemo(() => new Map(profiles.map((profile) => [profile.id, profile])), [profiles]);

  function edit(process?: AiReviewProcess) {
    setEditorOpen(true);
    setTag(process?.tag ?? "");
    setStages(process?.stages.map((stage) => ({ profiles: [...stage.profiles], mode: stage.mode })) ?? [emptyStage()]);
    setSupervisor(process?.supervisor_profile_id ?? "");
    setMessage(null);
  }

  async function save() {
    setBusy(true);
    setMessage(null);
    try {
      const input = { tag: tag.trim(), stages, supervisor_profile_id: supervisor };
      const saved = repoId ? await saveRepoAiReviewProcess(repoId, input) : await saveOrgAiReviewProcess(orgId, input);
      setProcesses((current) => [...(current ?? []).filter((process) => process.tag !== saved.tag), saved].sort((left, right) => left.tag.localeCompare(right.tag)));
      setEditorOpen(false);
      setMessage({ error: false, text: t("org_ai_review.saved") });
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setBusy(false);
    }
  }

  async function runDryRun(process: AiReviewProcess) {
    const targetRepoId = dryRunRepoId.trim();
    const mrId = dryRunMrId.trim();
    if (!targetRepoId || !mrId) {
      setMessage({ error: true, text: t("org_ai_review.dry_run_missing_ids") });
      return;
    }
    setDryRunBusy(true);
    setDryRunProcessId(process.id);
    setDryRunResult(null);
    setDryRunStatus("queued");
    setMessage(null);
    try {
      const created = await startAiReviewDryRun(targetRepoId, process, mrId);
      setDryRunStatus(created.status);
      for (let attempt = 0; attempt < 150; attempt += 1) {
        const result = await getAiReviewDryRun(targetRepoId, created.id);
        setDryRunResult(result);
        setDryRunStatus(result.status);
        if (["completed", "failed", "cancelled"].includes(result.status)) break;
        await new Promise((resolve) => setTimeout(resolve, 2000));
      }
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setDryRunBusy(false);
    }
  }

  async function installPresets() {
    setPresetBusy(true);
    setMessage(null);
    try {
      const installed = await installOrgAiReviewProfilePresets(orgId);
      setMessage({ error: false, text: t("org_ai_review.presets_installed", { count: installed.length }) });
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setPresetBusy(false);
    }
  }

  function profileName(id: string) {
    const profile = profileById.get(id);
    return (typeof profile?.body.display_name === "string" && profile.body.display_name) || profile?.slug || id;
  }

  return (
    <section className="flex flex-col gap-4" data-testid="org-ai-review-processes">
      <div className="flex flex-wrap items-start gap-3">
        <div className="min-w-0 flex-1">
          <h2 className="font-heading text-sm font-medium">{t(repoId ? "org_ai_review.repo_title" : "org_ai_review.title")}</h2>
          <p className="mt-1 text-xs text-muted-foreground">{t(repoId ? "org_ai_review.repo_description" : "org_ai_review.description")}</p>
        </div>
        <div className="flex gap-2">
          {!repoId && <Button size="sm" variant="outline" disabled={presetBusy} onClick={() => void installPresets()}>{presetBusy ? t("org_ai_review.installing_presets") : t("org_ai_review.install_presets")}</Button>}
          <Button size="sm" onClick={() => edit()}>{t("org_ai_review.new_process")}</Button>
        </div>
      </div>
      {!repoId && <p className="text-xs text-muted-foreground">{t("org_ai_review.preset_runtime_hint")}</p>}

      {message && <p role={message.error ? "alert" : "status"} className={message.error ? "text-sm text-destructive" : "text-sm text-emerald-700"}>{message.text}</p>}
      {processes === null && <p className="text-sm text-muted-foreground">{t("org_ai_review.loading")}</p>}
      {processes?.length === 0 && <p className="rounded-md border border-dashed p-4 text-sm text-muted-foreground">{t("org_ai_review.empty")}</p>}

      {(processes ?? []).map((process) => (
        <article key={process.id} className="rounded-md border p-3" data-testid={`ai-review-process-${process.id}`}>
          <div className="flex items-center gap-3">
          <h3 className="font-mono text-sm font-semibold">{process.tag}</h3>
            <span className="text-xs text-muted-foreground">v{process.version} · {process.updated_by}</span>
            {process.inherited && <span className="text-xs text-muted-foreground">{t("org_ai_review.inherited_from", { orgId: process.org_id ?? "" })}</span>}
            <span className="text-xs text-muted-foreground">{t("org_ai_review.stage_count", { count: process.stages.length })}</span>
            <Button className="ml-auto" size="sm" variant="outline" onClick={() => edit(process)}>{t("org_ai_review.edit")}</Button>
          </div>
          <div className="mt-3 flex flex-wrap items-end gap-2 rounded border bg-muted/20 p-3">
            {!repoId && <label className="flex min-w-48 flex-1 flex-col gap-1 text-xs">{t("org_ai_review.dry_run_repo_id")}<Input value={dryRunRepoId} onChange={(event) => setDryRunRepoId(event.target.value)} /></label>}
            <label className="flex min-w-48 flex-1 flex-col gap-1 text-xs">{t("org_ai_review.dry_run_mr_id")}<Input value={dryRunMrId} onChange={(event) => setDryRunMrId(event.target.value)} /></label>
            <Button size="sm" variant="outline" disabled={dryRunBusy || !dryRunMrId.trim() || (!repoId && !dryRunRepoId.trim())} onClick={() => void runDryRun(process)}>
              {dryRunBusy && dryRunProcessId === process.id ? t("org_ai_review.dry_run_running") : t("org_ai_review.dry_run")}
            </Button>
          </div>
          {dryRunProcessId === process.id && dryRunStatus && (
            <div className="mt-2 rounded border p-3 text-xs" aria-live="polite" data-testid="ai-review-dry-run-result">
              <p className="font-medium">{t("org_ai_review.dry_run_status", { status: dryRunStatus })}</p>
              {dryRunResult?.stages.map((stage) => (
                <div key={stage.agent_task_id} className="mt-2 border-t pt-2">
                  <p>{t("org_ai_review.stage", { number: stage.stage + 1 })} · {stage.kind} · {stage.task_status}</p>
                  {stage.reported_cost_micros !== null && <p className="text-muted-foreground">{t("org_ai_review.dry_run_cost", { cost: stage.reported_cost_micros })}</p>}
                  {stage.result && <pre className="mt-1 whitespace-pre-wrap break-words">{stage.result}</pre>}
                </div>
              ))}
              {dryRunResult?.findings && <pre className="mt-2 whitespace-pre-wrap break-words">{JSON.stringify(dryRunResult.findings, null, 2)}</pre>}
              {dryRunResult?.error && <p role="alert" className="mt-2 text-destructive">{dryRunResult.error}</p>}
            </div>
          )}
          <ol className="mt-3 flex flex-col gap-2" aria-label={t("org_ai_review.process_graph")}>
            {process.stages.map((stage, index) => (
              <li key={`${process.id}-${index}`} className="rounded border bg-muted/30 p-2 text-xs">
                <div className="mb-1 font-medium">{t("org_ai_review.stage", { number: index + 1 })} · {t(`org_ai_review.${stage.mode}`)}</div>
                <p>{stage.profiles.map(profileName).join(", ")}</p>
                <p className="mt-1 text-muted-foreground">↓ {t("org_ai_review.supervisor")}: {profileName(process.supervisor_profile_id)}</p>
              </li>
            ))}
          </ol>
        </article>
      ))}

      {editorOpen ? (
        <div className="flex flex-col gap-3 rounded-md border p-4" data-testid="ai-review-process-editor">
          <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.tag")}<Input value={tag} onChange={(event) => setTag(event.target.value)} /></label>
          {stages.map((stage, index) => (
            <fieldset key={index} className="flex flex-col gap-2 rounded border p-3">
              <legend className="px-1 text-sm font-medium">{t("org_ai_review.stage", { number: index + 1 })}</legend>
              <label className="flex flex-col gap-1 text-xs">{t("org_ai_review.execution_mode")}
                <select className="h-9 rounded-md border bg-background px-2" value={stage.mode} onChange={(event) => setStages((current) => current.map((item, i) => i === index ? { ...item, mode: event.target.value as AiReviewProcessStage["mode"] } : item))}>
                  <option value="parallel">{t("org_ai_review.parallel")}</option><option value="sequential">{t("org_ai_review.sequential")}</option>
                </select>
              </label>
              <div className="grid gap-2 sm:grid-cols-2">
                {profiles.map((profile) => <label key={profile.id} className="flex items-center gap-2 text-xs">
                  <input type="checkbox" checked={stage.profiles.includes(profile.id)} onChange={(event) => setStages((current) => current.map((item, i) => i !== index ? item : { ...item, profiles: event.target.checked ? [...item.profiles, profile.id] : item.profiles.filter((id) => id !== profile.id) }))} />
                  {profileName(profile.id)} <span className="text-muted-foreground">· {typeof profile.body.review_preset === "string" ? t("org_ai_review.predefined") : t("org_ai_review.custom")}</span>
                </label>)}
              </div>
              {stages.length > 1 && <Button size="sm" variant="ghost" className="self-start" onClick={() => setStages((current) => current.filter((_, i) => i !== index))}>{t("org_ai_review.remove_stage")}</Button>}
            </fieldset>
          ))}
          <Button size="sm" variant="outline" className="self-start" onClick={() => setStages((current) => [...current, emptyStage()])}>{t("org_ai_review.add_stage")}</Button>
          <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.supervisor")}
            <select className="h-9 rounded-md border bg-background px-2" value={supervisor} onChange={(event) => setSupervisor(event.target.value)}>
              <option value="">{t("org_ai_review.select_profile")}</option>
              {supervisorProfiles.map((profile) => <option key={profile.id} value={profile.id}>{profileName(profile.id)}</option>)}
            </select>
          </label>
          <div className="flex gap-2">
            <Button size="sm" disabled={busy || !tag.trim() || stages.length === 0 || stages.some((stage) => stage.profiles.length === 0) || !supervisorIds.has(supervisor)} onClick={() => void save()}>{busy ? t("org_ai_review.saving") : t("org_ai_review.save")}</Button>
            <Button size="sm" variant="ghost" onClick={() => { setTag(""); setEditorOpen(false); setStages([]); setSupervisor(""); }}>{t("org_ai_review.cancel")}</Button>
          </div>
        </div>
      ) : null}
    </section>
  );
}
