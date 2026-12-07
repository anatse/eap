import { useEffect, useState } from "react";
import { AlertTriangle, Plus, Settings as SettingsIcon, Shield, Trash2, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
import {
  clearAgentAutonomyPolicy,
  clearAgentRunActionBudget,
  clearAgentRunPathPolicy,
  deleteRepo,
  getAgentAutonomyPolicy,
  getAgentRunActionBudget,
  getAgentRunPathPolicy,
  getAiReviewRule,
  getRepo,
  getValidationAutostart,
  saveAiReviewRule,
  setAgentAutonomyPolicy,
  setAgentRunActionBudget,
  setAgentRunPathPolicy,
  setValidationAutostart,
  type AgentAutonomyMode,
  type AgentAutonomyPolicy,
  type AgentRunActionBudget,
  type AiReviewRuleInput,
  type AgentRunPathPolicy,
  type ValidationAutostart,
} from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { OrgAiReviewProcessesPanel } from "@/components/OrgAiReviewProcessesPanel";
import { Skeleton } from "@/components/ui/skeleton";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// User-reported ("Как удалить репозиторий? Нужна кнопка в UI"):
/// `DELETE /repos/{id}` (manual §4.8) existed only as a REST route --
/// no page anywhere in `web/src/pages` called it, so deleting a
/// repository meant a raw `curl`. This is the first "repository
/// settings" surface at all; scoped to just the one destructive action
/// asked for, not the other REST-only repo-level toggles (`visibility`/
/// `archived`/`default_branch` via `PATCH /repos/{id}`, manual §4.4) --
/// those are real, separate gaps of the same shape, left for their own
/// follow-up rather than folded in here unasked.
///
/// **Type-to-confirm, unlike this codebase's own established "bare
/// ghost-icon-button, immediate, no confirm dialog" precedent**
/// (`RepoBranchesPage`/`RepoReleasesPage`) -- a deliberate departure, not
/// an oversight: deleting a whole repository cascades through every real
/// foreign key on it, the on-disk directory, and every LFS object ever
/// confirmed for it, all unrecoverable, which is categorically more
/// severe than losing one branch or release. Requiring the caller to
/// type the repository's own path back is the same bar GitHub itself
/// uses for this exact action.

/// `managed-mr-ai-review` 2.2: the repo-level AI review rule. One
/// disabled-by-default rule; `admin` to change it, `read` to see it.
/// Follow-up tasks are a second, explicit opt-in on top of the rule.
function AiReviewRuleSection({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<AiReviewRuleInput | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setDraft(null);
    setError(null);
    void getAiReviewRule(repoId)
      .then((rule) =>
        setDraft({
          enabled: rule.enabled,
          trigger_mode: rule.trigger_mode,
          sequence_mode: rule.sequence_mode,
          synthesizer_model: rule.synthesizer_model,
          token_budget: rule.token_budget,
          follow_up_tasks: rule.follow_up_tasks,
          reviewers: rule.reviewers.map(({ model, focus, skills }) => ({ model, focus, skills })),
        }),
      )
      .catch((e) => setError(String(e)));
  }, [repoId]);

  function update(patch: Partial<AiReviewRuleInput>) {
    setDraft((prev) => (prev ? { ...prev, ...patch } : prev));
  }

  function updateReviewer(index: number, patch: Partial<AiReviewRuleInput["reviewers"][number]>) {
    setDraft((prev) => (prev ? { ...prev, reviewers: prev.reviewers.map((reviewer, at) => (at === index ? { ...reviewer, ...patch } : reviewer)) } : prev));
  }

  function addReviewer() {
    setDraft((prev) => (prev && prev.reviewers.length < 5 ? { ...prev, reviewers: [...prev.reviewers, { model: "", focus: "", skills: [] }] } : prev));
  }

  function removeReviewer(index: number) {
    setDraft((prev) => (prev ? { ...prev, reviewers: prev.reviewers.filter((_, at) => at !== index) } : prev));
  }

  async function save() {
    if (!draft) return;
    setSaving(true);
    setError(null);
    try {
      await saveAiReviewRule(repoId, draft);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Card className="mb-4 p-4" data-testid="ai-review-rule">
      <div className="flex items-center gap-1.5 font-medium">
        <Shield className="size-4 text-muted-foreground" />
        {t("repo_settings_page.ai_review_title")}
      </div>
      <p className="mt-2 text-sm text-muted-foreground">{t("repo_settings_page.ai_review_desc")}</p>

      {error && (
        <Alert variant="destructive" className="mt-3">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {draft === null && !error ? (
        <Skeleton className="mt-3 h-24 w-full rounded-lg" />
      ) : draft ? (
        <div className="mt-3 space-y-3">
          <label className="flex items-center gap-2 text-sm">
            <input type="checkbox" checked={draft.enabled} onChange={(e) => update({ enabled: e.target.checked })} />
            {t("repo_settings_page.ai_review_enabled")}
          </label>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="text-sm">
              {t("repo_settings_page.ai_review_trigger_mode")}
              <select
                className="mt-1 block h-8 w-full rounded-md border bg-background px-2 text-sm"
                value={draft.trigger_mode}
                onChange={(e) => update({ trigger_mode: e.target.value === "tags" ? "tags" : "title" })}
              >
                <option value="title">{t("repo_settings_page.ai_review_title_mode")}</option>
                <option value="tags">{t("repo_settings_page.ai_review_tags_mode")}</option>
              </select>
            </label>
            <label className="text-sm">
              {t("repo_settings_page.ai_review_sequence")}
              <select
                className="mt-1 block h-8 w-full rounded-md border bg-background px-2 text-sm"
                value={draft.sequence_mode}
                onChange={(e) => update({ sequence_mode: e.target.value === "parallel" ? "parallel" : "sequential" })}
              >
                <option value="sequential">{t("repo_settings_page.ai_review_sequential")}</option>
                <option value="parallel">{t("repo_settings_page.ai_review_parallel")}</option>
              </select>
            </label>
            <label className="text-sm">
              {t("repo_settings_page.ai_review_synthesizer")}
              <Input
                className="mt-1 h-8 font-mono"
                value={draft.synthesizer_model ?? ""}
                onChange={(e) => update({ synthesizer_model: e.target.value.trim() || null })}
              />
            </label>
            <label className="text-sm">
              {t("repo_settings_page.ai_review_budget")}
              <Input
                type="number"
                min={1}
                className="mt-1 h-8"
                value={draft.token_budget ?? ""}
                onChange={(e) => update({ token_budget: e.target.value ? Number(e.target.value) : null })}
              />
            </label>
            <label className="flex items-start gap-2 self-end text-sm">
              <input type="checkbox" checked={draft.follow_up_tasks} onChange={(e) => update({ follow_up_tasks: e.target.checked })} />
              {t("repo_settings_page.ai_review_follow_up")}
            </label>
          </div>

          <div>
            <div className="text-sm font-medium">{t("repo_settings_page.ai_review_reviewers")}</div>
            <div className="mt-2 space-y-2">
              {draft.reviewers.map((reviewer, index) => (
                <div key={index} className="grid grid-cols-[1fr_1fr_1fr_auto] items-center gap-2">
                  <Input
                    className="h-8 font-mono"
                    placeholder={t("repo_settings_page.ai_review_model")}
                    value={reviewer.model}
                    onChange={(e) => updateReviewer(index, { model: e.target.value })}
                  />
                  <Input
                    className="h-8"
                    placeholder={t("repo_settings_page.ai_review_focus")}
                    value={reviewer.focus}
                    onChange={(e) => updateReviewer(index, { focus: e.target.value })}
                  />
                  <Input
                    className="h-8"
                    placeholder={t("repo_settings_page.ai_review_skills")}
                    value={reviewer.skills.join(", ")}
                    onChange={(e) => updateReviewer(index, { skills: e.target.value.split(",").map((skill) => skill.trim()).filter(Boolean) })}
                  />
                  <Button variant="ghost" size="icon" aria-label={t("repo_settings_page.ai_review_remove")} onClick={() => removeReviewer(index)}>
                    <Trash2 className="size-4" />
                  </Button>
                </div>
              ))}
              {draft.reviewers.length === 0 && <span className="text-sm text-muted-foreground">{t("repo_settings_page.ai_review_empty_reviewers")}</span>}
            </div>
            <Button variant="outline" size="sm" className="mt-2" disabled={draft.reviewers.length >= 5} onClick={addReviewer}>
              <Plus className="size-3.5" />
              {t("repo_settings_page.ai_review_add")}
            </Button>
          </div>

          <Button size="sm" disabled={saving || draft.reviewers.length === 0} onClick={() => void save()}>
            {saving ? t("repo_settings_page.ai_review_saving") : t("repo_settings_page.ai_review_save")}
          </Button>
        </div>
      ) : null}
    </Card>
  );
}


/// S4 `agent-autonomy-policy`: one selector on the existing repository
/// settings page. Strict Control is the default; Standard Engineering
/// Autonomy lets a managed agent prepare a reviewed Draft MR in approved
/// scope. The mode never changes grant, paths, branch protection or merges.
function AutonomyPolicySection({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<AgentAutonomyPolicy | null>(null);
  const [draft, setDraft] = useState<AgentAutonomyMode>("strict_control");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setPolicy(null);
    setError(null);
    void getAgentAutonomyPolicy(repoId)
      .then((next) => {
        setPolicy(next);
        setDraft(next.mode);
      })
      .catch((e) => setError(String(e)));
  }, [repoId]);

  async function save() {
    setSaving(true);
    setError(null);
    try {
      const next = await setAgentAutonomyPolicy(repoId, draft);
      setPolicy(next);
      setDraft(next.mode);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  async function reset() {
    setSaving(true);
    setError(null);
    try {
      const next = await clearAgentAutonomyPolicy(repoId);
      setPolicy(next);
      setDraft(next.mode);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Card className="p-4" data-testid="autonomy-policy">
      <div className="flex items-center gap-2">
        <Shield className="size-4 text-muted-foreground" />
        <h2 className="font-medium">{t("repo_settings_page.autonomy_title")}</h2>
      </div>
      {error && <p className="mt-2 text-sm text-destructive">{error}</p>}
      {!policy ? (
        <Skeleton className="mt-3 h-20 w-full" />
      ) : (
        <>
          <p className="mt-1 text-sm text-muted-foreground">{t("repo_settings_page.autonomy_description")}</p>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <select
              value={draft}
              onChange={(e) => setDraft(e.target.value as AgentAutonomyMode)}
              className="h-8 rounded-md border bg-background px-2 text-sm"
              aria-label={t("repo_settings_page.autonomy_mode")}
            >
              <option value="strict_control">{t("repo_settings_page.autonomy_strict")}</option>
              <option value="standard_engineering_autonomy">{t("repo_settings_page.autonomy_standard")}</option>
            </select>
            <Badge variant="outline">
              {t("repo_settings_page.autonomy_source", { source: policy.source })}
            </Badge>
            {policy.mandatory && <Badge variant="outline">{t("repo_settings_page.autonomy_ceiling")}</Badge>}
            <Button size="sm" disabled={saving || draft === policy.mode} onClick={() => void save()}>
              {saving ? t("repo_settings_page.autonomy_saving") : t("repo_settings_page.autonomy_save")}
            </Button>
            {policy.source === "repository" && (
              <Button variant="outline" size="sm" disabled={saving} onClick={() => void reset()}>
                {t("repo_settings_page.autonomy_reset")}
              </Button>
            )}
          </div>
          <div className="mt-3 grid gap-2 text-sm md:grid-cols-2">
            <div>
              <p className="font-medium">{t("repo_settings_page.autonomy_allowed_title")}</p>
              <p className="text-muted-foreground">{t("repo_settings_page.autonomy_allowed")}</p>
            </div>
            <div>
              <p className="font-medium">{t("repo_settings_page.autonomy_human_title")}</p>
              <p className="text-muted-foreground">{t("repo_settings_page.autonomy_human")}</p>
            </div>
          </div>
        </>
      )}
    </Card>
  );
}

export function RepoSettingsPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

  // Deliberately not `repoName` above: that hook falls back to a
  // truncated `12345678…` placeholder while its own fetch is still in
  // flight (fine for a breadcrumb, wrong here) -- typing the real path
  // back has to be checked against the real path, never a placeholder
  // the caller could never have typed correctly. Same "grow it locally
  // instead of widening the shared hook" precedent that hook's own doc
  // already establishes for `RepoBrowsePage`'s org_id need.
  const [realPath, setRealPath] = useState<string | null>(null);
  const [orgId, setOrgId] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    void getRepo(repoId)
      .then((repo) => {
        if (!cancelled) {
          setRealPath(repo.path);
          setOrgId(repo.org_id ?? null);
        }
      })
      .catch(() => {
        // Non-fatal: the breadcrumb above already shows a name (or a
        // placeholder) via the shared hook. The delete button below
        // just stays disabled until this resolves.
      });
    return () => {
      cancelled = true;
    };
  }, [repoId]);

  const [confirmOpen, setConfirmOpen] = useState(false);
  const [confirmText, setConfirmText] = useState("");
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function handleDelete() {
    setDeleting(true);
    setError(null);
    try {
      await deleteRepo(repoId);
      navigate("/");
    } catch (e) {
      setError(String(e));
      setDeleting(false);
    }
  }

  const confirmMatches = realPath !== null && confirmText.trim() === realPath;

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4">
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
              <BreadcrumbPage>{t("repo_settings_page.title")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      <div className="mb-4 flex items-center gap-1.5 text-sm font-medium">
        <SettingsIcon className="size-4 text-muted-foreground" />
        {t("repo_settings_page.title")}
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <ValidationAutostartSection repoId={repoId} />
      <AgentRunActionBudgetSection repoId={repoId} />
      <AgentRunPathPolicySection repoId={repoId} />
      <AutonomyPolicySection repoId={repoId} />
      {orgId && <Card className="mb-4 p-4"><OrgAiReviewProcessesPanel orgId={orgId} repoId={repoId} /></Card>}
      <AiReviewRuleSection repoId={repoId} />

      <Card className="border-destructive/50 p-4">
        <div className="flex items-center gap-1.5 font-medium text-destructive">
          <AlertTriangle className="size-4" />
          {t("repo_settings_page.danger_zone")}
        </div>
        <p className="mt-2 text-sm text-muted-foreground">{t("repo_settings_page.delete_desc")}</p>
        <Button variant="destructive" size="sm" className="mt-3" disabled={realPath === null} onClick={() => setConfirmOpen(true)}>
          <Trash2 className="size-3.5" />
          {t("repo_settings_page.delete_button")}
        </Button>
      </Card>

      <Dialog
        open={confirmOpen}
        onOpenChange={(open) => {
          setConfirmOpen(open);
          if (!open) setConfirmText("");
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("repo_settings_page.delete_dialog_title", { name: realPath ?? "" })}</DialogTitle>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <p className="text-sm text-muted-foreground">{t("repo_settings_page.delete_dialog_desc")}</p>
            <p className="text-sm">
              {t("repo_settings_page.delete_dialog_type_prompt")} <span className="font-mono font-medium">{realPath}</span>
            </p>
            <Input value={confirmText} onChange={(e) => setConfirmText(e.target.value)} placeholder={realPath ?? undefined} autoFocus />
          </div>
          <DialogFooter>
            <Button variant="destructive" disabled={!confirmMatches || deleting} onClick={() => void handleDelete()}>
              {deleting ? t("repo_settings_page.deleting") : t("repo_settings_page.delete_button")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

/// `repo-agent-run-action-budget` task 1.3 (REQ-AEP-012): per-risk-class
/// overrides on the existing repository settings page. Blank inputs inherit
/// deployment values; zero disables only the budget-based denial.
/// durable-validation-runtime option B: the per-repository switch for starting `agent/validate` on its own when a branch with
/// an open merge request is pushed. Off until an administrator turns it on; it needs an image because `.platform/tasks.yaml`
/// names the commands but not the image they run in.
function ValidationAutostartSection({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [setting, setSetting] = useState<ValidationAutostart | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [image, setImage] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setSetting(null);
    setError(null);
    getValidationAutostart(repoId)
      .then((next) => {
        if (cancelled) return;
        setSetting(next);
        setEnabled(next.enabled);
        setImage(next.image ?? "");
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repoId]);

  const trimmed = image.trim();
  const changed = setting !== null && (enabled !== setting.enabled || trimmed !== (setting.image ?? ""));
  const missingImage = enabled && trimmed === "";

  async function save() {
    if (missingImage) return;
    setError(null);
    setSaving(true);
    try {
      const next = await setValidationAutostart(repoId, { enabled, image: trimmed === "" ? null : trimmed });
      setSetting(next);
      setEnabled(next.enabled);
      setImage(next.image ?? "");
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Card className="mb-4 p-4" data-testid="validation-autostart">
      <div className="flex items-center gap-1.5 font-medium">
        <Shield className="size-4 text-muted-foreground" />
        {t("repo_settings_page.validation_autostart_title")}
      </div>
      <p className="mt-2 text-sm text-muted-foreground">{t("repo_settings_page.validation_autostart_desc")}</p>

      {error && (
        <Alert variant="destructive" className="mt-3">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {setting === null && !error ? (
        <Skeleton className="mt-3 h-16 w-full rounded-lg" />
      ) : setting && (
        <>
          <label className="mt-3 flex items-center gap-2 text-sm font-medium">
            <input
              type="checkbox"
              checked={enabled}
              onChange={(event) => setEnabled(event.target.checked)}
              data-testid="validation-autostart-enabled"
            />
            {t("repo_settings_page.validation_autostart_enabled")}
          </label>
          <div className="mt-3 space-y-1.5">
            <label htmlFor="validation-autostart-image" className="text-sm font-medium">
              {t("repo_settings_page.validation_autostart_image")}
            </label>
            <Input
              id="validation-autostart-image"
              value={image}
              placeholder="registry.example/rust-validation:1"
              onChange={(event) => setImage(event.target.value)}
            />
            {missingImage && (
              <p className="text-xs text-destructive" data-testid="validation-autostart-missing-image">
                {t("repo_settings_page.validation_autostart_image_required")}
              </p>
            )}
          </div>
          <div className="mt-3">
            <Button size="sm" disabled={saving || !changed || missingImage} onClick={() => void save()}>
              {saving ? t("repo_settings_page.validation_autostart_saving") : t("repo_settings_page.validation_autostart_save")}
            </Button>
          </div>
        </>
      )}
    </Card>
  );
}

function AgentRunActionBudgetSection({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [budget, setBudget] = useState<AgentRunActionBudget | null>(null);
  const [draft, setDraft] = useState({ low_actions: "", medium_actions: "", high_actions: "" });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);

  async function load() {
    try {
      const next = await getAgentRunActionBudget(repoId);
      setBudget(next);
      setDraft({
        low_actions: next.low_actions === null ? "" : String(next.low_actions),
        medium_actions: next.medium_actions === null ? "" : String(next.medium_actions),
        high_actions: next.high_actions === null ? "" : String(next.high_actions),
      });
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    setBudget(null);
    setError(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  function changed() {
    if (!budget) return false;
    return (["low_actions", "medium_actions", "high_actions"] as const)
      .some((key) => draft[key] !== (budget[key] === null ? "" : String(budget[key])));
  }

  function valid() {
    return (["low_actions", "medium_actions", "high_actions"] as const)
      .every((key) => draft[key] === "" || /^\d+$/.test(draft[key]));
  }

  async function save() {
    if (!valid()) return;
    setError(null);
    setSaving(true);
    try {
      setBudget(await setAgentRunActionBudget(repoId, {
        low_actions: draft.low_actions === "" ? null : Number(draft.low_actions),
        medium_actions: draft.medium_actions === "" ? null : Number(draft.medium_actions),
        high_actions: draft.high_actions === "" ? null : Number(draft.high_actions),
      }));
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  async function reset() {
    setError(null);
    setClearing(true);
    try {
      await clearAgentRunActionBudget(repoId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setClearing(false);
    }
  }

  const fields = [
    { key: "low_actions", risk: "low", effective: "effective_low_actions", source: "low_source" },
    { key: "medium_actions", risk: "medium", effective: "effective_medium_actions", source: "medium_source" },
    { key: "high_actions", risk: "high", effective: "effective_high_actions", source: "high_source" },
  ] as const;

  return (
    <Card className="mb-4 p-4">
      <div className="flex items-center gap-1.5 font-medium">
        <Shield className="size-4 text-muted-foreground" />
        {t("repo_settings_page.action_budget_title")}
      </div>
      <p className="mt-2 text-sm text-muted-foreground">{t("repo_settings_page.action_budget_desc")}</p>
      <p className="mt-1 text-sm text-muted-foreground">{t("repo_settings_page.action_budget_zero_note")}</p>

      {error && (
        <Alert variant="destructive" className="mt-3">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {budget === null && !error ? (
        <Skeleton className="mt-3 h-28 w-full rounded-lg" />
      ) : budget && (
        <>
          <div className="mt-3 grid gap-3 sm:grid-cols-3">
            {fields.map(({ key, risk, effective, source }) => (
              <div key={key} className="space-y-1.5">
                <label htmlFor={`agent-run-budget-${risk}`} className="text-sm font-medium">
                  {t(`repo_settings_page.action_budget_${risk}`)}
                </label>
                <Input
                  id={`agent-run-budget-${risk}`}
                  aria-label={t(`repo_settings_page.action_budget_${risk}`)}
                  type="number"
                  min="0"
                  step="1"
                  value={draft[key]}
                  onChange={(event) => setDraft((previous) => ({ ...previous, [key]: event.target.value }))}
                />
                <p className="text-xs text-muted-foreground" data-testid={`agent-run-budget-${risk}-effective`}>
                  {t("repo_settings_page.action_budget_effective", { count: budget[effective] })}
                </p>
                <p className="text-xs text-muted-foreground" data-testid={`agent-run-budget-${risk}-source`}>
                  {t("repo_settings_page.action_budget_source", { source: t(`repo_settings_page.action_budget_source_${budget[source]}`) })}
                </p>
              </div>
            ))}
          </div>
          <div className="mt-3 flex items-center gap-2">
            <Button size="sm" disabled={saving || !changed() || !valid()} onClick={() => void save()}>
              {saving ? t("repo_settings_page.action_budget_saving") : t("repo_settings_page.action_budget_save")}
            </Button>
            {(budget.low_source === "repository" || budget.medium_source === "repository" || budget.high_source === "repository") && (
              <Button variant="outline" size="sm" disabled={clearing} onClick={() => void reset()}>
                {clearing ? t("repo_settings_page.action_budget_resetting") : t("repo_settings_page.action_budget_reset")}
              </Button>
            )}
          </div>
        </>
      )}
    </Card>
  );
}

/// `repo-scoped-agent-path-policy` task 1.7 (REQ-AEP-002): the settings
/// surface for what used to be a single, global, restart-to-change env var
/// (`APP_AGENT_RUN_ALLOWED_PATH_GLOBS`) -- shows the *effective* glob list
/// for this repository (its own override, else the nearest organization
/// ancestor's, else the deployment default, else the caller's hardcoded
/// fallback) and which of those it came from, plus a form to set or clear
/// this repository's own override. Lives on the existing settings page
/// (design's own call, per its "a new section on an existing repo-settings
/// page if one exists" note) rather than a new route -- this is exactly
/// the kind of repo-wide structural toggle the rest of this page already
/// hosts.
function AgentRunPathPolicySection({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<AgentRunPathPolicy | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<string[]>([]);
  const [newGlob, setNewGlob] = useState("");
  const [saving, setSaving] = useState(false);
  const [clearing, setClearing] = useState(false);

  async function load() {
    try {
      const next = await getAgentRunPathPolicy(repoId);
      setPolicy(next);
      setDraft(next.allowed_path_globs);
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    setPolicy(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  function addGlob() {
    const value = newGlob.trim();
    if (!value || draft.includes(value)) return;
    setDraft((prev) => [...prev, value]);
    setNewGlob("");
  }

  function removeGlob(value: string) {
    setDraft((prev) => prev.filter((g) => g !== value));
  }

  async function save() {
    setError(null);
    setSaving(true);
    try {
      setPolicy(await setAgentRunPathPolicy(repoId, draft));
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  async function reset() {
    setError(null);
    setClearing(true);
    try {
      await clearAgentRunPathPolicy(repoId);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setClearing(false);
    }
  }

  const draftChanged = policy !== null && (draft.length !== policy.allowed_path_globs.length || draft.some((g, i) => g !== policy.allowed_path_globs[i]));

  return (
    <Card className="mb-4 p-4">
      <div className="flex items-center gap-1.5 font-medium">
        <Shield className="size-4 text-muted-foreground" />
        {t("repo_settings_page.path_policy_title")}
      </div>
      <p className="mt-2 text-sm text-muted-foreground">{t("repo_settings_page.path_policy_desc")}</p>

      {error && (
        <Alert variant="destructive" className="mt-3">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {policy === null && !error ? (
        <Skeleton className="mt-3 h-24 w-full rounded-lg" />
      ) : (
        <>
          {policy && (
            <p className="mt-3 text-xs text-muted-foreground">
              {t("repo_settings_page.path_policy_source", { source: t(`repo_settings_page.path_policy_source_${policy.source}`) })}
              {policy.source_org_path ? ` (${policy.source_org_path})` : ""}
            </p>
          )}
          <div className="mt-2 flex flex-wrap gap-1.5">
            {draft.map((glob) => (
              <Badge key={glob} variant="secondary" className="gap-1 font-mono">
                {glob}
                <button type="button" onClick={() => removeGlob(glob)} aria-label={t("repo_settings_page.path_policy_remove_glob", { glob })} className="hover:text-destructive">
                  <X className="size-3" />
                </button>
              </Badge>
            ))}
            {draft.length === 0 && <span className="text-sm text-muted-foreground">{t("repo_settings_page.path_policy_empty")}</span>}
          </div>
          <div className="mt-3 flex items-center gap-2">
            <Input
              value={newGlob}
              onChange={(e) => setNewGlob(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  addGlob();
                }
              }}
              placeholder={t("repo_settings_page.path_policy_add_placeholder")}
              className="h-8 font-mono"
            />
            <Button variant="outline" size="sm" onClick={addGlob} disabled={!newGlob.trim()}>
              <Plus className="size-3.5" />
              {t("repo_settings_page.path_policy_add")}
            </Button>
          </div>
          <div className="mt-3 flex items-center gap-2">
            <Button size="sm" disabled={saving || draft.length === 0 || !draftChanged} onClick={() => void save()}>
              {saving ? t("repo_settings_page.path_policy_saving") : t("repo_settings_page.path_policy_save")}
            </Button>
            {policy?.source === "repository" && (
              <Button variant="outline" size="sm" disabled={clearing} onClick={() => void reset()}>
                {clearing ? t("repo_settings_page.path_policy_resetting") : t("repo_settings_page.path_policy_reset")}
              </Button>
            )}
          </div>
        </>
      )}
    </Card>
  );
}
