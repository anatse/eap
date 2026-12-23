import { useEffect, useMemo, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { getOrgAncestors, listCatalog, listOrgAiReviewProcesses, listRepoAiReviewProcesses, saveOrgAiReviewProcess, saveRepoAiReviewProcess, type AiReviewBlock, type AiReviewCategory, type AiReviewProcessPolicy, type AiReviewCondition, type AiReviewProcess, type AiReviewProcessStage, type CatalogEntity } from "@/api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

const categories: AiReviewCategory[] = ["correctness", "security", "tests", "performance", "style", "other"];
const emptyPolicy: AiReviewProcessPolicy = { follow_up_tasks: false, auto_fix_categories: [] };

const emptyStage = (): AiReviewProcessStage => ({ profiles: [], mode: "parallel" });

export function OrgAiReviewProcessesPanel({ orgId, repoId }: { orgId: string; repoId?: string }) {
  const { t } = useTranslation();
  const [processes, setProcesses] = useState<AiReviewProcess[] | null>(null);
  const [profiles, setProfiles] = useState<CatalogEntity[]>([]);
  const [supervisorProfiles, setSupervisorProfiles] = useState<CatalogEntity[]>([]);
  const [supervisorIds, setSupervisorIds] = useState<Set<string>>(new Set());
  const [policy, setPolicy] = useState(emptyPolicy);
  const [tag, setTag] = useState("");
  const [preflightImage, setPreflightImage] = useState("");
  const [preflightTasks, setPreflightTasks] = useState("");
  const [stages, setStages] = useState<AiReviewProcessStage[]>([]);
  const [supervisor, setSupervisor] = useState("");
  const [treeDraft, setTreeDraft] = useState("");
  const [treeEditorOpen, setTreeEditorOpen] = useState(false);
  const [editorOpen, setEditorOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null);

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

  const profileById = useMemo(() => new Map(profiles.map((profile) => [profile.id, profile])), [profiles]);

  function edit(process?: AiReviewProcess) {
    setEditorOpen(true);
    setTag(process?.tag ?? "");
    setPolicy(process?.policy ?? emptyPolicy);
    setPreflightImage(process?.preflight?.image ?? "");
    setPreflightTasks(process?.preflight?.tasks.join(", ") ?? "");
    setStages(process?.stages.map((stage) => ({ profiles: [...stage.profiles], mode: stage.mode })) ?? [emptyStage()]);
    setSupervisor(process?.supervisor_profile_id ?? "");
    setTreeDraft(process ? JSON.stringify(process.tree, null, 2) : "");
    setTreeEditorOpen(Boolean(process && (process.tree.type !== "sequence" || process.tree.blocks.some((block) => block.type !== "stage"))));
    setMessage(null);
  }

  async function save() {
    setBusy(true);
    setMessage(null);
    try {
      let tree: AiReviewBlock | undefined;
      if (treeEditorOpen) {
        try {
          tree = JSON.parse(treeDraft) as AiReviewBlock;
        } catch {
          throw new Error(t("org_ai_review.invalid_tree_json"));
        }
      }
      const tasks = preflightTasks.split(",").map((id) => id.trim()).filter(Boolean);
      const preflight = tasks.length ? { image: preflightImage.trim(), tasks: [...new Set(tasks)] } : null;
      const input = { policy, tag: tag.trim(), stages: treeEditorOpen ? [] : stages, supervisor_profile_id: supervisor, tree, preflight };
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

  function profileName(id: string) {
    const profile = profileById.get(id);
    return (typeof profile?.body.display_name === "string" && profile.body.display_name) || profile?.slug || id;
  }

  function conditionLabel(condition: AiReviewCondition): string {
    switch (condition.type) {
      case "changed_path": return t("org_ai_review.changed_path", { path: condition.prefix });
      case "requirement": return t("org_ai_review.requirement", { id: condition.id });
      case "task_type": return `Тип задачи: ${condition.value}`;
      case "tag": return `Тег: ${condition.value}`;
      case "stage_outcome": return `Результат стадии ${condition.stage_id}: ${condition.is}`;
      case "finding_count": return `Находок в стадии ${condition.stage_id}: ≥ ${condition.minimum}`;
      case "not": return `НЕ (${conditionLabel(condition.condition)})`;
      case "all": return condition.conditions.map(conditionLabel).join(" И ");
      case "any": return condition.conditions.map(conditionLabel).join(" ИЛИ ");
    }
  }

  function renderBlock(block: AiReviewBlock, path: string): ReactNode {
    if (block.type === "stage") {
      return <li key={path} className="rounded border bg-muted/30 p-2 text-xs">
        <div className="mb-1 font-medium">Стадия · {t(`org_ai_review.${block.reviewers.mode}`)}</div>
        <p>{block.reviewers.profiles.map(profileName).join(", ")}</p>
        <p className="mt-1 text-muted-foreground">↓ {t("org_ai_review.supervisor")}: {profileName(block.supervisor_profile_id)}</p>
      </li>;
    }
    if (block.type === "sequence" || block.type === "parallel") {
      return <li key={path} className="rounded border p-2">
        <div className="mb-2 text-xs font-medium">{t(`org_ai_review.${block.type}`)}</div>
        <ol className="flex flex-col gap-2">{block.blocks.map((child, index) => renderBlock(child, `${path}.${index}`))}</ol>
      </li>;
    }
    return <li key={path} className="rounded border p-2">
      <div className="mb-2 text-xs font-medium">{t("org_ai_review.branch")}</div>
      <div className="grid gap-2 sm:grid-cols-2">
        {block.cases.map((branchCase, index) => <div key={`${path}.case.${index}`} className="rounded border border-dashed p-2">
          <p className="mb-2 text-xs">Если {conditionLabel(branchCase.condition)}</p>
          <ol className="flex flex-col gap-2">{renderBlock(branchCase.block, `${path}.${index}`)}</ol>
        </div>)}
        <div className="rounded border border-dashed p-2">
          <p className="mb-2 text-xs">{t("org_ai_review.default_case")}</p>
          <ol className="flex flex-col gap-2">{renderBlock(block.default, `${path}.default`)}</ol>
        </div>
      </div>
    </li>;
  }

  return (
    <section className="flex flex-col gap-4" data-testid="org-ai-review-processes">
      <div className="flex flex-wrap items-start gap-3">
        <div className="min-w-0 flex-1">
          <h2 className="font-heading text-sm font-medium">{t(repoId ? "org_ai_review.repo_title" : "org_ai_review.title")}</h2>
          <p className="mt-1 text-xs text-muted-foreground">{t(repoId ? "org_ai_review.repo_description" : "org_ai_review.description")}</p>
        </div>
          <Button size="sm" onClick={() => edit()}>{t("org_ai_review.new_process")}</Button>
        </div>

      {message && <p role={message.error ? "alert" : "status"} className={message.error ? "text-sm text-destructive" : "text-sm text-emerald-700"}>{message.text}</p>}
      {processes === null && <p className="text-sm text-muted-foreground">{t("org_ai_review.loading")}</p>}
      {processes?.length === 0 && <p className="rounded-md border border-dashed p-4 text-sm text-muted-foreground">{t("org_ai_review.empty")}</p>}

      {(processes ?? []).map((process) => (
        <article key={process.id} className="rounded-md border p-3" data-testid={`ai-review-process-${process.id}`}>
          <div className="flex items-center gap-3">
          <h3 className="font-mono text-sm font-semibold">{process.tag}</h3>
          {process.policy?.follow_up_tasks && <p className="text-xs text-muted-foreground">
            {t("org_ai_review.follow_up_tasks")}
            {process.policy.auto_fix_categories.length > 0 && ` · ${process.policy.auto_fix_categories.map((category) => t(`org_ai_review.category.${category}`)).join(", ")}`}
          </p>}
            <span className="text-xs text-muted-foreground">v{process.version} · {process.updated_by}</span>
            {process.inherited && <span className="text-xs text-muted-foreground">{t("org_ai_review.inherited_from", { orgId: process.org_id ?? "" })}</span>}
            <span className="text-xs text-muted-foreground">{t("org_ai_review.stage_count", { count: process.stages.length })}</span>
            <Button className="ml-auto" size="sm" variant="outline" onClick={() => edit(process)}>{t("org_ai_review.edit")}</Button>
          </div>
          <ol className="mt-3 flex flex-col gap-2" aria-label={t("org_ai_review.process_graph")}>{renderBlock(process.tree, process.id)}</ol>
        </article>
      ))}

      {editorOpen ? (
        <div className="flex flex-col gap-3 rounded-md border p-4" data-testid="ai-review-process-editor">
          <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.tag")}<Input value={tag} onChange={(event) => setTag(event.target.value)} /></label>
          <label className="flex items-center gap-2 text-sm">
            <input type="checkbox" checked={policy.follow_up_tasks} onChange={(event) => setPolicy({ ...policy, follow_up_tasks: event.target.checked })} />
            {t("org_ai_review.follow_up_tasks")}
          </label>
          <fieldset disabled={!policy.follow_up_tasks} className="flex flex-wrap gap-3 text-sm">
            <legend>{t("org_ai_review.auto_fix_categories")}</legend>
            {categories.map((category) => (
              <label key={category} className="flex items-center gap-2">
                <input type="checkbox" checked={policy.auto_fix_categories.includes(category)} onChange={(event) => setPolicy({
                  ...policy,
                  auto_fix_categories: event.target.checked
                    ? [...policy.auto_fix_categories, category]
                    : policy.auto_fix_categories.filter((value) => value !== category),
                })} />
                {t(`org_ai_review.category.${category}`)}
              </label>
            ))}
          </fieldset>
          <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.preflight_tasks")}
            <Input value={preflightTasks} onChange={(event) => setPreflightTasks(event.target.value)} />
          </label>
          {preflightTasks.split(",").some((id) => id.trim()) && <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.preflight_image")}
            <Input value={preflightImage} onChange={(event) => setPreflightImage(event.target.value)} />
          </label>}
          <Button size="sm" variant="outline" className="self-start" onClick={() => setTreeEditorOpen((open) => !open)}>{t(treeEditorOpen ? "org_ai_review.linear_editor" : "org_ai_review.tree_editor")}</Button>
          {treeEditorOpen ? <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.tree_json")}
            <textarea aria-label={t("org_ai_review.tree_json")} className="min-h-72 rounded-md border bg-background p-3 font-mono text-xs" value={treeDraft} onChange={(event) => setTreeDraft(event.target.value)} spellCheck={false} />
          </label> : stages.map((stage, index) => (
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
                  {profileName(profile.id)}
                </label>)}
              </div>
              {stages.length > 1 && <Button size="sm" variant="ghost" className="self-start" onClick={() => setStages((current) => current.filter((_, i) => i !== index))}>{t("org_ai_review.remove_stage")}</Button>}
            </fieldset>
          ))}
          {!treeEditorOpen && <Button size="sm" variant="outline" className="self-start" onClick={() => setStages((current) => [...current, emptyStage()])}>{t("org_ai_review.add_stage")}</Button>}
          <label className="flex flex-col gap-1 text-xs font-medium">{t("org_ai_review.default_supervisor")}
            <select className="h-9 rounded-md border bg-background px-2" value={supervisor} onChange={(event) => setSupervisor(event.target.value)}>
              <option value="">{t("org_ai_review.select_profile")}</option>
              {supervisorProfiles.map((profile) => <option key={profile.id} value={profile.id}>{profileName(profile.id)}</option>)}
            </select>
          </label>
          <div className="flex gap-2">
            <Button size="sm" disabled={busy || !tag.trim() || (preflightTasks.split(",").some((id) => id.trim()) && !preflightImage.trim()) || !supervisorIds.has(supervisor) || (!treeEditorOpen && (stages.length === 0 || stages.some((stage) => stage.profiles.length === 0)))} onClick={() => void save()}>{busy ? t("org_ai_review.saving") : t("org_ai_review.save")}</Button>
            <Button size="sm" variant="ghost" onClick={() => { setTag(""); setEditorOpen(false); setStages([]); setSupervisor(""); }}>{t("org_ai_review.cancel")}</Button>
          </div>
        </div>
      ) : null}
    </section>
  );
}
