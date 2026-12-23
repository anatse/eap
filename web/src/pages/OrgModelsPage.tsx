import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, Cpu } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams, useSearchParams } from "react-router";
import {
  type CatalogEntity,
  type CatalogKind,
  type CatalogSecretRef,
  type GatewayKeyStatus,
  createCatalogEntity,
  deleteCatalogEntity,
  getDeploymentTokenBudget,
  getGatewayKeyStatus,
  getDeploymentVerification,
  getOrg,
  getOrgDescendants,
  listCatalog,
  listCatalogHistory,
  listCatalogSecrets,
  listProviderModels,
  listRepos,
  type OrgSummary,
  type RepoSummary,
  putCatalogSecret,
  updateCatalogEntity,
  type Verification,
  verifyDeployment,
  admitToCoding,
  admitToPropose,
  getCodingAdmission,
  getProposeAdmission,
  type AdmissionRole,
  type ProposeAdmission,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { ImagePicker, OrgImagesSections } from "@/components/OrgImages";
import { type BudgetState } from "@/components/models/badges";
import { ROLES, type DeploymentChecks, buildGraph, lineage, roleStatus, unlinked } from "@/components/models/catalogGraph";
import { CatalogSchema, RoleCards } from "@/components/models/CatalogSchema";
import { AccessMatrix, type DeploymentStatus, EntityPanel, type ModelsView, type PanelActions, ProvidersList, ProfilesList, UnlinkedCard } from "@/components/models/ModelsPanels";
import { cn } from "@/lib/utils";
import { Textarea } from "@/components/ui/textarea";
import { Skeleton } from "@/components/ui/skeleton";

/// `model-provider-admin` task 4.1: providers, model deployments and runtimes
/// of one organization, edited from the UI. Every save is a new immutable
/// version (an edit made from a stale copy is refused, not merged), every
/// action is audited server-side, and a provider key is typed once and never
/// shown again: after saving, the page only knows its name and version.

const COMPATIBILITY = ["ollama-json-content-v1", "openai-chat-completions-v1"] as const;
const SELECT_CLASS = "h-8 w-full rounded-lg border border-input bg-transparent px-2.5 text-sm outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50";

/// A provider outside the platform's own network: data from the repository
/// leaves it in every request, so the UI says so and asks before enabling.
export function isExternalUrl(url: string): boolean {
  let host: string;
  try {
    host = new URL(url).hostname.toLowerCase();
  } catch {
    return false;
  }
  if (host === "localhost" || host.endsWith(".local") || host.endsWith(".svc") || host.endsWith(".internal") || host.includes(".svc.")) return false;
  if (!host.includes(".")) return false;
  const parts = host.split(".").map(Number);
  if (parts.length === 4 && parts.every((p) => Number.isInteger(p))) {
    const [a, b] = parts;
    return !(a === 10 || a === 127 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b <= 31));
  }
  return true;
}

/// Catalog slugs become platform-secret names for a newly entered provider key.
/// Keep this aligned with the server validation so the form refuses an invalid
/// value before it can issue a secret write.
export function isValidCatalogSlug(value: string): boolean {
  return /^[a-z0-9][a-z0-9-]{0,62}$/.test(value);
}

const text = (body: Record<string, unknown>, key: string): string => (typeof body[key] === "string" ? (body[key] as string) : "");
const num = (body: Record<string, unknown>, key: string, fallback: number): number => (typeof body[key] === "number" ? (body[key] as number) : fallback);
const flag = (body: Record<string, unknown>, key: string): boolean => body[key] === true;

/// REQ-MCC-001: what a choice may offer. An entity that is switched off (`enabled`, or `ready` for a profile) or deleted is not
/// something a new reference should point at. Skill sets and processes have no switch: they are available unless deleted.
function isAvailable(entity: CatalogEntity): boolean {
  if (flag(entity.body, "deleted")) return false;
  if (entity.kind === "profile") return flag(entity.body, "ready");
  if (entity.kind === "provider" || entity.kind === "deployment" || entity.kind === "runtime" || entity.kind === "assignment") return flag(entity.body, "enabled");
  return true;
}

/// A selection list of catalog entities (REQ-MCC-001): only the available ones are offered. The value an existing entity already
/// holds stays visible as a read-only line when it has stopped being available, so a form never shows a blank where a reference is,
/// and when nothing is available a hint says what to do instead of an empty field.
function EntitySelect({ all, value, onChange, label, emptyHint, leading, disabled }: {
  all: CatalogEntity[];
  value: string;
  onChange: (next: string) => void;
  label: (entity: CatalogEntity) => string;
  emptyHint: string;
  leading?: { value: string; label: string };
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  const available = all.filter(isAvailable);
  const current = value ? all.find((entity) => entity.slug === value) : undefined;
  const staleCurrent = value !== "" && !available.some((entity) => entity.slug === value);
  return (
    <>
      <select className={SELECT_CLASS} value={value} disabled={disabled} onChange={(e) => onChange(e.target.value)}>
        {leading && <option value={leading.value}>{leading.label}</option>}
        {staleCurrent && (
          <option value={value} disabled>
            {value} ({current && !flag(current.body, "deleted") ? t("org_models.now_unavailable") : t("org_models.now_deleted")})
          </option>
        )}
        {available.map((entity) => <option key={entity.id} value={entity.slug}>{label(entity)}</option>)}
      </select>
      {available.length === 0 && <p className="mt-1 text-xs text-muted-foreground" data-testid="entity-select-empty">{emptyHint}</p>}
    </>
  );
}
const list = (body: Record<string, unknown>, key: string): string[] => (Array.isArray(body[key]) ? (body[key] as unknown[]).filter((x): x is string => typeof x === "string") : []);

type DialogState = { kind: CatalogKind; entity?: CatalogEntity } | null;

/// `embeddedOrgId`: the page is a tab of the organization's own page, which supplies the breadcrumb, the header and the tab bar.
export function OrgModelsPage({ embeddedOrgId }: { embeddedOrgId?: string } = {}) {
  const { t } = useTranslation();
  const routeParams = useParams<{ orgId: string }>();
  const orgId = embeddedOrgId ?? routeParams.orgId ?? "";
  const embedded = embeddedOrgId !== undefined;
  const [org, setOrg] = useState<OrgSummary | null>(null);
  const [entities, setEntities] = useState<CatalogEntity[] | null>(null);
  const [secrets, setSecrets] = useState<CatalogSecretRef[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<DialogState>(null);
  // The standing verification of each deployment's current configuration (null: none stands).
  const [verifications, setVerifications] = useState<Record<string, Verification | null>>({});
  const [verifying, setVerifying] = useState<string | null>(null);
  const [result, setResult] = useState<{ slug: string; verification: Verification } | null>(null);
  const [enableFor, setEnableFor] = useState<CatalogEntity | null>(null);
  // Which deployments may write proposals (null: none stands for the current configuration).
  const [admissions, setAdmissions] = useState<Record<string, ProposeAdmission | null>>({});
  // Which deployments the controller may offer to the `coding` role (REQ-ACI-024).
  const [codingAdmissions, setCodingAdmissions] = useState<Record<string, ProposeAdmission | null>>({});
  const [deploymentBudgets, setDeploymentBudgets] = useState<Record<string, BudgetState>>({});
  // Whether the Model Gateway admits each deployment's calls (REQ-MGW-007); null: the status could not be read.
  const [gatewayKeys, setGatewayKeys] = useState<Record<string, GatewayKeyStatus | null>>({});
  const [admitting, setAdmitting] = useState<{ id: string; role: AdmissionRole } | null>(null);
  const [admissionResult, setAdmissionResult] = useState<{ slug: string; role: AdmissionRole; admission: ProposeAdmission } | null>(null);
  const [repos, setRepos] = useState<RepoSummary[]>([]);
  const [orgDescendants, setOrgDescendants] = useState<OrgSummary[]>([]);
  const [assignOpen, setAssignOpen] = useState(false);

  async function load() {
    try {
      const loaded = await listCatalog(orgId);
      const standing = await Promise.all(
        loaded.filter((e) => e.kind === "deployment").map(async (e) => [e.id, await getDeploymentVerification(e.id).catch(() => null)] as const),
      );
      // Together, so a row never shows a new state with the previous verdict.
      setVerifications(Object.fromEntries(standing));
      const admitted = await Promise.all(
        loaded.filter((e) => e.kind === "deployment").map(async (e) => [e.id, await getProposeAdmission(e.id).catch(() => null)] as const),
      );
      setAdmissions(Object.fromEntries(admitted));
      const admittedCoding = await Promise.all(
        loaded.filter((e) => e.kind === "deployment").map(async (e) => [e.id, await getCodingAdmission(e.id).catch(() => null)] as const),
      );
      setCodingAdmissions(Object.fromEntries(admittedCoding));
      setDeploymentBudgets({});
      setGatewayKeys(Object.fromEntries(await Promise.all(
        loaded.filter((e) => e.kind === "deployment").map(async (e) => [e.id, await getGatewayKeyStatus(e.id).catch(() => null)] as const),
      )));
      setEntities(loaded);
      // The key registry is a separate endpoint; the page still works without it.
      setSecrets(await listCatalogSecrets(orgId).catch(() => []));
    } catch (e) {
      setError(String(e));
    }
  }

  const refreshDeploymentBudgets = useCallback(async () => {
    const current = entities ?? [];
    const results = await Promise.all(current.filter((e) => e.kind === "deployment").map(async (entity) => {
      try {
        return [entity.id, { budget: await getDeploymentTokenBudget(entity.id), checkedAt: new Date().toISOString(), error: null }] as const;
      } catch (error) {
        return [entity.id, { budget: null, checkedAt: new Date().toISOString(), error: String(error) }] as const;
      }
    }));
    setDeploymentBudgets(Object.fromEntries(results));
  }, [entities]);
  const refreshDeploymentBudgetsRef = useRef(refreshDeploymentBudgets);
  refreshDeploymentBudgetsRef.current = refreshDeploymentBudgets;

  useEffect(() => {
    if (!entities) return;
    void refreshDeploymentBudgets();
    const interval = window.setInterval(() => void refreshDeploymentBudgetsRef.current(), 15_000);
    return () => window.clearInterval(interval);
  }, [entities, refreshDeploymentBudgets]);

  useEffect(() => {
    const timers = Object.values(deploymentBudgets).flatMap(({ budget }) => {
      if (!budget?.next_expiry_at) return [];
      const delay = Date.parse(budget.next_expiry_at) - Date.now();
      if (!Number.isFinite(delay) || delay <= 0) return [];
      return [window.setTimeout(() => void refreshDeploymentBudgetsRef.current(), delay + 100)];
    });
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, [deploymentBudgets]);

  useEffect(() => {
    getOrg(orgId).then(setOrg).catch(() => undefined);
    getOrgDescendants(orgId).then(setOrgDescendants).catch(() => setOrgDescendants([]));
    listRepos(orgId).then(setRepos).catch(() => setRepos([]));
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);


  async function toggle(entity: CatalogEntity) {
    setError(null);
    try {
      await updateCatalogEntity(entity.id, entity.version, { ...entity.body, enabled: !flag(entity.body, "enabled") });
      await load();
    } catch (e) {
      // Enabling a deployment nobody has verified is refused; offer the two ways forward.
      if (entity.kind === "deployment" && isVerificationRefusal(e)) setEnableFor(entity);
      else setError(String(e));
    }
  }

  /// REQ-MCC-004: a deletion is confirmed, and a refusal says what still refers to the entity (the server's 409 names them).
  async function removeEntity(entity: CatalogEntity) {
    if (!window.confirm(t("org_models.delete_confirm", { kind: t(`org_models.kinds.${entity.kind}`, entity.kind), slug: entity.slug }))) return;
    setError(null);
    try {
      await deleteCatalogEntity(entity.id);
      await load();
    } catch (e) {
      setError(t("org_models.delete_refused", { slug: entity.slug, reason: String(e).replace(/^.*HTTP \d+:\s*/, "") }));
    }
  }

  async function runVerify(entity: CatalogEntity): Promise<Verification | null> {
    setError(null);
    setVerifying(entity.id);
    try {
      const verification = await verifyDeployment(entity.id);
      // A request the budget refused is no verdict: the standing verification badge stays as it was.
      if (verification.request_sent !== false) setVerifications((v) => ({ ...v, [entity.id]: verification }));
      setResult({ slug: entity.slug, verification });
      return verification;
    } catch (e) {
      setError(String(e));
      return null;
    } finally {
      setVerifying(null);
    }
  }

  async function runAdmit(entity: CatalogEntity, role: AdmissionRole) {
    setError(null);
    setAdmitting({ id: entity.id, role });
    try {
      const admission = role === "coding" ? await admitToCoding(entity.id) : await admitToPropose(entity.id);
      (role === "coding" ? setCodingAdmissions : setAdmissions)((a) => ({ ...a, [entity.id]: admission }));
      setAdmissionResult({ slug: entity.slug, role, admission });
    } catch (e) {
      setError(String(e));
    } finally {
      setAdmitting(null);
    }
  }

  const graph = useMemo(() => buildGraph(entities ?? []), [entities]);
  const checks: DeploymentChecks = useMemo(() => ({
    ready: (d) => {
      const v = verifications[d.id];
      return !!v && (v.ok || !!v.accepted_by);
    },
    admitted: (d, role) => (role === "coding" ? codingAdmissions : admissions)[d.id]?.admitted === true,
  }), [verifications, admissions, codingAdmissions]);
  const roles = useMemo(() => ROLES.map((role) => roleStatus(graph, role, checks)), [graph, checks]);

  const [params, setParams] = useSearchParams();
  const view: ModelsView = (["schema", "models", "workers", "access"] as const).find((v) => v === params.get("view")) ?? "schema";
  const [selectedId, setSelectedId] = useState<string | null>(null);
  // A selection the current view does not list falls back to that view's natural first choice.
  const fallback = useMemo(() => {
    if (view === "models") return graph.of("deployment")[0] ?? graph.of("provider")[0] ?? null;
    if (view === "workers") return roles.find((r) => r.state === "ok")?.profile ?? graph.of("profile")[0] ?? null;
    if (view === "schema") return roles.find((r) => r.state === "ok")?.runtime ?? graph.of("runtime")[0] ?? null;
    return null;
  }, [view, graph, roles]);
  const fitsView = (e: CatalogEntity) =>
    view === "schema" || (view === "models" ? ["provider", "deployment", "skillset"].includes(e.kind) : view === "workers" ? e.kind === "profile" : false);
  const chosen = selectedId ? graph.byId.get(selectedId) : undefined;
  const selected = chosen && fitsView(chosen) ? chosen : fallback;
  const lit = useMemo(() => (selected ? lineage(graph, selected) : new Set<string>()), [graph, selected]);
  const openView = (next: ModelsView, e?: CatalogEntity) => {
    if (e) setSelectedId(e.id);
    const base: Record<string, string> = embedded ? { tab: "models" } : {};
    setParams(next === "schema" ? base : { ...base, view: next });
  };
  // Following a link to something this view does not list moves to the view that lists it.
  const select = (e: CatalogEntity) => {
    setSelectedId(e.id);
    if (fitsView(e)) return;
    const home: ModelsView = ["provider", "deployment", "skillset"].includes(e.kind) ? "models" : e.kind === "profile" ? "workers" : "schema";
    openView(home);
  };

  const deploymentStatus = (e: CatalogEntity): DeploymentStatus => {
    const skills = e.body.skills as { set?: string; notes?: string } | null | undefined;
    return {
      verification: verifications[e.id] ?? null,
      propose: admissions[e.id] ?? null,
      coding: codingAdmissions[e.id] ?? null,
      gatewayKey: gatewayKeys[e.id],
      budget: deploymentBudgets[e.id],
      settings: [
        t("org_models.gateway_mode_value", { mode: text(e.body, "gateway_mode") || "shadow" }),
        t("org_models.output_cap_value", { name: text(e.body, "output_cap_parameter") || "max_tokens" }),
        skills ? t("org_models.skills_on") : t("org_models.skills_off"),
        skills?.set ? t("org_models.uses_set", { set: skills.set }) : skills?.notes ? t("org_models.notes_on") : null,
        e.body.history ? t("org_models.history_on") : t("org_models.history_off"),
      ].filter(Boolean).join(" · "),
    };
  };
  const actions: PanelActions = {
    select,
    open: openView,
    edit: (e) => setDialog({ kind: e.kind, entity: e }),
    toggle: (e) => void toggle(e),
    remove: (e) => void removeEntity(e),
    verify: (e) => void runVerify(e),
    admit: (e, role) => void runAdmit(e, role),
    verifying,
    admitting,
  };
  const secretOf = (e: CatalogEntity) => secretLabel(e.body, secrets, t);
  const scopeName = (e: CatalogEntity) => {
    const scope = e.body.scope as { kind?: string; id?: string } | undefined;
    const repo = scope?.kind === "repository" ? repos.find((r) => r.id === scope.id) : undefined;
    const subtree = scope?.kind === "subtree" ? [org, ...orgDescendants].find((entry) => entry?.id === scope.id) : undefined;
    return scope?.kind === "organization" ? t("org_models.scope_org") : subtree ? t("org_models.scope_subtree", { name: subtree.name }) : repo?.path ?? `${scope?.id ?? ""}`;
  };
  const panel = (className?: string) => <EntityPanel entity={selected ?? null} graph={graph} checks={checks} deployment={deploymentStatus} actions={actions} secretLabel={secretOf} className={className} />;
  const counts: Partial<Record<ModelsView, number>> = { models: graph.of("deployment").length, workers: graph.of("profile").length };

  return (
    <div className={embedded ? undefined : "mx-auto max-w-7xl px-4 py-8"}>
      {!embedded && (
      <>
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/orgs">{t("app_header.organizations")}</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to={`/orgs/${orgId}`} className="font-mono">{org?.name ?? `${orgId.slice(0, 8)}…`}</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage>{t("org_models.title")}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      <div className="mb-4 flex items-center gap-3">
        <div className="flex size-10 items-center justify-center rounded-lg bg-primary text-primary-foreground">
          <Cpu className="size-5" />
        </div>
        <div>
          <h1 className="font-heading text-lg font-medium">{t("org_models.title")}</h1>
          <p className="text-xs text-muted-foreground">{t("org_models.subtitle")}</p>
        </div>
      </div>
      </>
      )}

      <nav className="mb-5 flex flex-wrap items-center gap-3" aria-label={t("org_models.graph.views")}>
        <div className="flex gap-0.5 rounded-lg border bg-card p-0.5">
          {(["schema", "models", "workers", "access"] as const).map((v) => (
            <button
              key={v}
              type="button"
              onClick={() => openView(v)}
              aria-current={view === v ? "page" : undefined}
              data-testid={`models-view-${v}`}
              className={cn("flex items-center gap-1.5 rounded-md px-3 py-1.5 text-sm transition-colors", view === v ? "bg-muted font-medium text-foreground" : "text-muted-foreground hover:text-foreground")}
            >
              {t(`org_models.graph.view_${v}`)}
              {counts[v] !== undefined && <span className="text-xs text-muted-foreground">{counts[v]}</span>}
            </button>
          ))}
          <Link to={`/orgs/${orgId}/mcp-connections`} className="rounded-md px-3 py-1.5 text-sm text-muted-foreground hover:text-foreground">{t("org_mcp.title")}</Link>
        </div>
        {embedded && <p className="ml-auto text-xs text-muted-foreground">{t("org_models.subtitle")}</p>}
      </nav>

      {error && (
        <Alert variant="destructive" className="my-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error.includes("HTTP 409") ? t("org_models.stale") : error.includes("HTTP 403") ? t("org_models.forbidden") : error}</AlertDescription>
        </Alert>
      )}
      {!entities && !error && <Skeleton className="my-4 h-24 w-full" />}

      {entities && view === "schema" && (
        <div className="flex flex-col gap-4">
          <RoleCards
            statuses={roles}
            onPick={(s) => {
              const target = s.runtime ?? graph.of("runtime").find((r) => r.body.role === s.role);
              if (target) setSelectedId(target.id);
              else setDialog({ kind: "runtime" });
            }}
          />
          <section className="overflow-x-auto rounded-xl border bg-card p-4">
            <div className="mb-3 flex flex-wrap items-center gap-4">
              <h2 className="text-sm font-semibold">{t("org_models.graph.schema_title")}</h2>
              <span className="ml-auto flex items-center gap-4 text-[11px] text-muted-foreground">
                <span className="flex items-center gap-1.5"><span className="h-0.5 w-4 bg-emerald-500" />{t("org_models.graph.legend_selected")}</span>
                <span className="flex items-center gap-1.5"><span className="h-0.5 w-4 bg-muted-foreground/60" />{t("org_models.graph.legend_on")}</span>
                <span className="flex items-center gap-1.5"><span className="h-0 w-4 border-t border-dashed border-muted-foreground/40" />{t("org_models.graph.legend_off")}</span>
              </span>
            </div>
            <div className="min-w-[900px]">
              <CatalogSchema graph={graph} checks={checks} selectedId={selected?.id ?? null} lit={lit} onSelect={(e) => setSelectedId(e.id)} onAdd={(kind) => setDialog({ kind })} />
            </div>
          </section>
          <div className="grid gap-4 lg:grid-cols-[1fr_22rem] lg:items-start">
            {panel()}
            <UnlinkedCard entities={unlinked(graph)} onSelect={(e) => setSelectedId(e.id)} />
          </div>
        </div>
      )}

      {entities && view === "models" && (
        <div className="grid gap-5 lg:grid-cols-[1fr_26rem] lg:items-start">
          <ProvidersList graph={graph} checks={checks} selectedId={selected?.id ?? null} onSelect={(e) => setSelectedId(e.id)} onAdd={(kind) => setDialog({ kind })} secretLabel={secretOf} />
          {panel("lg:sticky lg:top-4")}
        </div>
      )}

      {entities && view === "workers" && (
        <div className="grid gap-5 lg:grid-cols-[1fr_26rem] lg:items-start">
          <div className="flex min-w-0 flex-col gap-6">
            <ProfilesList graph={graph} selectedId={selected?.id ?? null} onSelect={(e) => setSelectedId(e.id)} onAdd={() => setDialog({ kind: "profile" })} />
            <OrgImagesSections orgId={orgId} entities={entities} usage={(image) => graph.profilesUsing(image).length} onChanged={() => void load()} onDelete={(e) => void removeEntity(e)} onToggle={(e) => void toggle(e)} />
          </div>
          {panel("lg:sticky lg:top-4")}
        </div>
      )}

      {entities && view === "access" && (
        <AccessMatrix graph={graph} org={org} repos={repos} onAdd={() => setAssignOpen(true)} onToggle={(e) => void toggle(e)} onDelete={(e) => void removeEntity(e)} scopeName={scopeName} />
      )}

      {assignOpen && entities && (
        <AssignmentDialog orgId={orgId} org={org} orgDescendants={orgDescendants} profiles={entities.filter((e) => e.kind === "profile")} repos={repos} hasAssignments={entities.some((e) => e.kind === "assignment" && flag(e.body, "enabled"))} onClose={() => setAssignOpen(false)} onSaved={() => { setAssignOpen(false); void load(); }} />
      )}
      {admissionResult && <AdmissionResultDialog slug={admissionResult.slug} role={admissionResult.role} admission={admissionResult.admission} onClose={() => setAdmissionResult(null)} />}
      {result && <VerificationResultDialog slug={result.slug} verification={result.verification} onClose={() => setResult(null)} />}
      {enableFor && (
        <EnableAnywayDialog
          entity={enableFor}
          verifying={verifying === enableFor.id}
          onClose={() => setEnableFor(null)}
          onVerify={async () => {
            const verification = await runVerify(enableFor);
            if (verification?.ok) {
              // Passed: the refusal no longer applies, so enable it now.
              try {
                await updateCatalogEntity(enableFor.id, enableFor.version, { ...enableFor.body, enabled: true });
                setEnableFor(null);
                await load();
              } catch (e) {
                setError(String(e));
              }
            }
          }}
          onAccept={async (reason) => {
            try {
              await updateCatalogEntity(enableFor.id, enableFor.version, { ...enableFor.body, enabled: true }, { acceptUnverified: true, reason });
              setEnableFor(null);
              await load();
            } catch (e) {
              setError(String(e));
              setEnableFor(null);
            }
          }}
        />
      )}
      {dialog && entities && (
        <EntityDialog orgId={orgId} state={dialog} entities={entities} onClose={() => setDialog(null)} onSaved={() => { setDialog(null); void load(); }} />
      )}
    </div>
  );
}

function secretLabel(body: Record<string, unknown>, secrets: CatalogSecretRef[], t: (k: string, o?: Record<string, unknown>) => string): string {
  const ref = body.secret_ref as { store?: string; name?: string } | undefined;
  if (!ref) return "";
  if (ref.store === "platform") {
    const known = secrets.find((s) => s.name === ref.name);
    return t("org_models.key_platform", { name: ref.name, version: known?.version ?? "?" });
  }
  return t("org_models.key_external", { store: ref.store, name: ref.name });
}

/// The server's refusal to enable a deployment nobody has verified.
function isVerificationRefusal(e: unknown): boolean {
  const message = String(e);
  return message.includes("HTTP 400") && message.includes("passed verification");
}

function AdmissionResultDialog({ slug, role, admission, onClose }: { slug: string; role: AdmissionRole; admission: ProposeAdmission; onClose: () => void }) {
  const { t } = useTranslation();
  const passedKey = role === "coding" ? "org_models.coding_admission_passed" : "org_models.admission_passed";
  const failedKey = role === "coding" ? "org_models.coding_admission_not_passed" : "org_models.admission_not_passed";
  const checksKey = role === "coding" ? "org_models.coding_admission_checks" : "org_models.admission_checks";
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t(role === "coding" ? "org_models.coding_admission_of" : "org_models.admission_of", { slug })}</DialogTitle>
        </DialogHeader>
        <Alert variant={admission.status === "temporarily_unavailable" || admission.status === "not_sent" ? "default" : admission.admitted ? "default" : "destructive"}>
          <AlertCircle />
          <AlertTitle>{admission.status === "not_sent" ? t("org_models.admission_not_sent") : admission.status === "temporarily_unavailable" ? t("org_models.admission_temporary") : admission.admitted ? t(passedKey) : t(failedKey)}</AlertTitle>
          {admission.status === "not_sent" && <AlertDescription>{t("org_models.admission_not_sent_detail", { admitted: admission.admitted ? t(`org_models.${role}_admitted`) : t(`org_models.${role}_not_admitted_yet`) })}</AlertDescription>}
          {admission.status === "temporarily_unavailable" && <AlertDescription>{t("org_models.admission_temporary_detail", { admitted: admission.admitted ? t(`org_models.${role}_admitted`) : t(`org_models.${role}_not_admitted_yet`) })}</AlertDescription>}
        </Alert>
        <p className="text-sm" data-testid="admission-checks">{t(checksKey, { passed: admission.passed, required: admission.required })}</p>
        <ul className="flex flex-col gap-2 text-sm" data-testid="admission-problems">
          {admission.problems.map((problem, index) => (
            <li key={`${problem.code}-${index}`} className="flex gap-2">
              <span className="text-destructive" aria-label="failed">✗</span>
              <div>
                <div className="font-medium">{problem.code}{problem.subject ? ` · ${problem.subject}` : ""}</div>
                <div className="break-words text-xs text-muted-foreground">{problem.detail}</div>
              </div>
            </li>
          ))}
        </ul>
        {admission.diagnostic && <details className="rounded border p-3 text-sm" data-testid="admission-diagnostic">
          <summary className="cursor-pointer font-medium">{t("org_models.admission_diagnostic")}</summary>
          <p className="mt-2 text-xs text-muted-foreground">{t("org_models.admission_diagnostic_meta", { rounds: admission.diagnostic.rounds, finish: admission.diagnostic.finish_reason ?? "unknown" })}</p>
          {admission.diagnostic.provider_rounds?.map((round, index) => <div key={`${round.round}-${index}`} className="mt-2 rounded bg-muted p-2 text-xs" data-testid="admission-provider-round">
            <div>{t("org_models.admission_provider_round", { round: round.round, status: round.http_status, generation: round.generation_id ?? "—" })}</div>
            {round.stream && <div className="text-muted-foreground">{t("org_models.admission_stream_shape", { choices: round.stream.choices, frames: round.stream.frames, fragments: round.stream.tool_call_fragments, reasoning: round.stream.reasoning_chars, fields: round.stream.delta_fields.join(", ") || "—" })}</div>}
            {round.usage !== undefined && <pre className="whitespace-pre-wrap break-words">{t("org_models.admission_usage", { usage: JSON.stringify(round.usage) })}</pre>}
            {round.provider_error && <div className="text-destructive">{round.provider_error}</div>}
            {round.stream_error && <div className="text-destructive">{round.stream_error}</div>}
          </div>)}
          {admission.diagnostic.response_text && <pre className="mt-2 max-h-64 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 text-xs">{admission.diagnostic.response_text}</pre>}
          {admission.diagnostic.tool_calls.map((call, index) => <div key={`${call.name}-${index}`} className="mt-2">
            <div className="font-mono text-xs">{call.name}</div>
            <p className="text-xs text-muted-foreground">{t("org_models.admission_diagnostic_tool_shape", { keys: call.argument_keys.join(", ") || "—", bytes: call.argument_bytes })}</p>
          </div>)}
        </details>}
        {admission.note && <p className="text-xs text-muted-foreground">{admission.note}</p>}
        <DialogFooter>
          <Button onClick={onClose}>{t("org_models.close")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function VerificationResultDialog({ slug, verification, onClose }: { slug: string; verification: Verification; onClose: () => void }) {
  const { t } = useTranslation();
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("org_models.verification_of", { slug })}</DialogTitle>
        </DialogHeader>
        <Alert variant={verification.request_sent === false ? "default" : verification.ok ? "default" : "destructive"} data-testid={verification.request_sent === false ? "verification-not-sent" : undefined}>
          <AlertCircle />
          <AlertTitle>{verification.request_sent === false ? t("org_models.verification_not_sent") : verification.ok ? t("org_models.verification_passed") : t("org_models.verification_not_passed")}</AlertTitle>
          {verification.request_sent === false && <AlertDescription>{t(`org_models.not_sent_${verification.not_sent?.code ?? "token_budget"}`, { defaultValue: t("org_models.not_sent_token_budget") })} {verification.not_sent?.reason}</AlertDescription>}
        </Alert>
        <ul className="flex flex-col gap-2 text-sm" data-testid="verification-checks">
          {verification.checks.map((check) => (
            <li key={check.name} className="flex gap-2">
              <span className={check.ok ? "text-green-600" : "text-destructive"} aria-label={check.ok ? "passed" : "failed"}>{check.ok ? "✓" : "✗"}</span>
              <div>
                <div className="font-medium">{t(`org_models.check_${check.name}`, { defaultValue: check.name })}</div>
                <div className="break-words text-xs text-muted-foreground">{check.detail}</div>
              </div>
            </li>
          ))}
        </ul>
        {verification.note && <p className="text-xs text-muted-foreground">{verification.note}</p>}
        <DialogFooter>
          <Button onClick={onClose}>{t("org_models.close")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// Shown when enabling was refused: verify now, or accept the risk on record.
function EnableAnywayDialog({ entity, verifying, onClose, onVerify, onAccept }: { entity: CatalogEntity; verifying: boolean; onClose: () => void; onVerify: () => Promise<void>; onAccept: (reason: string) => Promise<void> }) {
  const { t } = useTranslation();
  const [accept, setAccept] = useState(false);
  const [reason, setReason] = useState("");
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("org_models.enable_needs_verification", { slug: entity.slug })}</DialogTitle>
        </DialogHeader>
        <p className="text-sm text-muted-foreground">{t("org_models.enable_needs_verification_hint")}</p>
        <Button onClick={() => void onVerify()} disabled={verifying}>{verifying ? t("org_models.verifying") : t("org_models.verify_and_enable")}</Button>
        <div className="flex flex-col gap-2 border-t pt-3">
          <label className="flex items-center gap-2 text-sm text-destructive">
            <input type="checkbox" checked={accept} onChange={(e) => setAccept(e.target.checked)} />
            {t("org_models.accept_risk")}
          </label>
          {accept && (
            <Field label={t("org_models.accept_reason")}>
              <Input value={reason} onChange={(e) => setReason(e.target.value)} />
            </Field>
          )}
          <Button variant="outline" disabled={!accept || reason.trim() === "" || verifying} onClick={() => void onAccept(reason.trim())}>{t("org_models.enable_anyway")}</Button>
        </div>
        <DialogFooter>
          <Button variant="ghost" onClick={onClose}>{t("org_models.cancel")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// Who may use a worker profile. The first assignment changes what every other
/// profile can do (the controller treats the list as closed by default), so the
/// dialog says so before it is saved.
function AssignmentDialog({ orgId, org, orgDescendants, profiles, repos, hasAssignments, onClose, onSaved }: { orgId: string; org: OrgSummary | null; orgDescendants: OrgSummary[]; profiles: CatalogEntity[]; repos: RepoSummary[]; hasAssignments: boolean; onClose: () => void; onSaved: () => void }) {
  const { t } = useTranslation();
  const [profileSlug, setProfileSlug] = useState(profiles.find(isAvailable)?.slug ?? "");
  const [scope, setScope] = useState<string>("organization");
  const [effect, setEffect] = useState("allow");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function save() {
    const profile = profiles.find((p) => p.slug === profileSlug);
    if (!profile) return;
    setBusy(true);
    setError(null);
    try {
      const scopeBody = scope === "organization"
        ? { kind: "organization", id: orgId }
        : scope.startsWith("subtree:")
          ? { kind: "subtree", id: scope.slice("subtree:".length) }
          : { kind: "repository", id: scope };
      await createCatalogEntity(orgId, "assignment", "", { profile_id: profile.slug, profile_version: profile.version, scope: scopeBody, effect, enabled: true });
      onSaved();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("org_models.new_assignment")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Field label={t("org_models.worker_profile")}>
            <EntitySelect all={profiles} value={profileSlug} onChange={setProfileSlug} label={(p) => `${p.slug} (v${p.version})`} emptyHint={t("org_models.no_ready_profile")} />
          </Field>
          <Field label={t("org_models.scope")}>
            <select className={SELECT_CLASS} value={scope} onChange={(e) => setScope(e.target.value)}>
              <option value="organization">{t("org_models.scope_org_named", { name: org?.name ?? "" })}</option>
              {[org, ...orgDescendants].filter((entry): entry is OrgSummary => entry !== null).map((entry) => (
                <option key={`subtree:${entry.id}`} value={`subtree:${entry.id}`}>{t("org_models.scope_subtree", { name: entry.name })}</option>
              ))}
              {repos.map((r) => <option key={r.id} value={r.id}>{r.path}</option>)}
            </select>
          </Field>
          <Field label={t("org_models.effect")}>
            <select className={SELECT_CLASS} value={effect} onChange={(e) => setEffect(e.target.value)}>
              <option value="allow">{t("org_models.allow")}</option>
              <option value="deny">{t("org_models.deny")}</option>
            </select>
          </Field>
          <Alert variant={hasAssignments ? "default" : "destructive"}>
            <AlertCircle />
            <AlertDescription>{hasAssignments ? t("org_models.deny_wins") : t("org_models.first_assignment_warning")}</AlertDescription>
          </Alert>
          {error && <Alert variant="destructive"><AlertCircle /><AlertDescription>{error}</AlertDescription></Alert>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>{t("org_models.cancel")}</Button>
          <Button onClick={() => void save()} disabled={busy || !profileSlug}>{t("org_models.save")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function Field({ label, children, hint }: { label: string; children: React.ReactNode; hint?: string }) {
  return (
    <label className="flex flex-col gap-1 text-sm">
      <span className="font-medium">{label}</span>
      {children}
      {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
    </label>
  );
}

type ReviewSkillsetPin = { skillset: string; version: number };

function EntityDialog({ orgId, state, entities, onClose, onSaved }: { orgId: string; state: NonNullable<DialogState>; entities: CatalogEntity[]; onClose: () => void; onSaved: () => void }) {
  const { t } = useTranslation();
  const { kind, entity } = state;
  const body = entity?.body ?? {};
  const editing = !!entity;
  const providers = useMemo(() => entities.filter((e) => e.kind === "provider"), [entities]);
  const deployments = useMemo(() => entities.filter((e) => e.kind === "deployment"), [entities]);
  const skillSets = useMemo(() => entities.filter((e) => e.kind === "skillset"), [entities]);
  const profiles = useMemo(() => entities.filter((e) => e.kind === "profile"), [entities]);

  const [slug, setSlug] = useState(entity?.slug ?? "");
  const [enabled, setEnabled] = useState(entity ? flag(body, "enabled") : false);
  // provider
  const [displayName, setDisplayName] = useState(text(body, "display_name") || (kind === "profile" ? entity?.slug ?? "" : ""));
  const [profilePurpose, setProfilePurpose] = useState(text(body, "purpose"));
  const [profileInstructions, setProfileInstructions] = useState(text(body, "instructions"));
  const [profileReviewSkillsets, setProfileReviewSkillsets] = useState<ReviewSkillsetPin[]>(() => Array.isArray(body.review_skillsets)
    ? body.review_skillsets.filter((pin): pin is ReviewSkillsetPin => typeof pin?.skillset === "string" && Number.isInteger(pin?.version) && pin.version > 0)
    : []);
  const [reviewSkillsetVersions, setReviewSkillsetVersions] = useState<CatalogEntity[]>([]);
  const [reviewSkillsetVersionsError, setReviewSkillsetVersionsError] = useState(false);
  useEffect(() => {
    if (kind !== "profile") return;
    let cancelled = false;
    Promise.all(skillSets.map((set) => listCatalogHistory(set.id))).then(
      (histories) => {
        if (!cancelled) {
          setReviewSkillsetVersions(histories.flat().filter((version) => version.body.deleted !== true));
          setReviewSkillsetVersionsError(false);
        }
      },
      () => {
        if (!cancelled) setReviewSkillsetVersionsError(true);
      },
    );
    return () => { cancelled = true; };
  }, [kind, skillSets]);
  const reviewSkillsetOptions = reviewSkillsetVersions.length ? reviewSkillsetVersions : skillSets;
  const [profileReady, setProfileReady] = useState(flag(body, "ready"));
  const [profileCapabilities, setProfileCapabilities] = useState(list(body, "capabilities").join(","));
  const [profileTools, setProfileTools] = useState(list(body, "allowed_tools").join(","));
  const [profileAgentIdentity, setProfileAgentIdentity] = useState(text(body, "agent_identity_id"));
  const profileAgentIdentityLocked = text(body, "agent_identity_id") !== "";
  const [profileIsolation, setProfileIsolation] = useState(text(body, "isolation") || "standard");
  // REQ-ARI-003 / D17: the image is chosen from the organization's images; a reference is never typed here. A profile written before
  // images existed has no image and does not run: it is saved again only with an image chosen.
  const [profileImage, setProfileImage] = useState(text(body, "image"));
  const legacyImageDigest = text(body, "image_digest");
  const [profileServiceAccount, setProfileServiceAccount] = useState(text(body, "service_account"));
  const [profileCpu, setProfileCpu] = useState(text(body, "cpu_limit") || "1");
  const [profileMemory, setProfileMemory] = useState(text(body, "memory_limit") || "1Gi");
  const [profileDeadline, setProfileDeadline] = useState(String(num(body, "deadline_seconds", 900)));
  const [maxAttempts, setMaxAttempts] = useState(String(num(body, "max_attempts", 3)));
  const [maxProviderAttempts, setMaxProviderAttempts] = useState(body.max_provider_attempts == null ? (entity ? "" : "5") : String(num(body, "max_provider_attempts", 5)));
  const [escalationDepth, setEscalationDepth] = useState(String(num(body, "escalation_depth", 1)));
  const [advisorConsultations, setAdvisorConsultations] = useState(String(num(body, "advisor_consultations_per_attempt", 1)));
  const [advisorDeployment, setAdvisorDeployment] = useState(text(body, "advisor_deployment"));
  const [providerRetryDelay, setProviderRetryDelay] = useState(String(num(body, "provider_retry_delay_seconds", 300)));
  const [baseUrl, setBaseUrl] = useState(text(body, "base_url"));
  const [dataResidency, setDataResidency] = useState(text(body, "data_residency"));
  const existingRef = body.secret_ref as { store?: string; name?: string } | undefined;
  const [keyMode, setKeyMode] = useState<"new" | "reference">(existingRef && existingRef.store !== "platform" ? "reference" : "new");
  const [apiKey, setApiKey] = useState("");
  const [refStore, setRefStore] = useState(existingRef && existingRef.store !== "platform" ? existingRef.store ?? "" : "kubernetes");
  const [refName, setRefName] = useState(existingRef && existingRef.store !== "platform" ? existingRef.name ?? "" : "");
  const [confirmExternal, setConfirmExternal] = useState(false);
  // deployment
  const [providerSlug, setProviderSlug] = useState(text(body, "provider") || providers.find(isAvailable)?.slug || "");
  const [modelId, setModelId] = useState(text(body, "model_id"));
  const [providerModels, setProviderModels] = useState<string[] | null>(null);
  const [loadingProviderModels, setLoadingProviderModels] = useState(false);
  const [providerModelsError, setProviderModelsError] = useState<string | null>(null);
  const providerModelsRequest = useRef(0);
  const [compat, setCompat] = useState(text(body, "compatibility_profile") || COMPATIBILITY[0]);
  const [tokenBudgetEnabled, setTokenBudgetEnabled] = useState(typeof body.token_limit === "number" && typeof body.token_window_seconds === "number");
  const [tokenLimit, setTokenLimit] = useState(body.token_limit == null ? "" : String(body.token_limit));
  const [tokenWindowSeconds, setTokenWindowSeconds] = useState(body.token_window_seconds == null ? "" : String(body.token_window_seconds));
  const [maxOutputTokens, setMaxOutputTokens] = useState(body.max_output_tokens == null ? "" : String(body.max_output_tokens));
  // How long a worker waits for the provider to send anything before it gives the model request up. Empty: the worker's 180 s.
  const [requestTimeout, setRequestTimeout] = useState(body.request_timeout_seconds == null ? "" : String(body.request_timeout_seconds));
  // REQ-PLW-017: after this many transient provider failures in a row the deployment pauses for the cooldown. Both empty: no breaker.
  const breaker = body.provider_circuit_breaker as { failure_threshold?: number; cooldown_seconds?: number } | null | undefined;
  const [breakerThreshold, setBreakerThreshold] = useState(breaker?.failure_threshold == null ? "" : String(breaker.failure_threshold));
  const [breakerCooldown, setBreakerCooldown] = useState(breaker?.cooldown_seconds == null ? "" : String(breaker.cooldown_seconds));
  const [gatewayMode, setGatewayMode] = useState(text(body, "gateway_mode") || "shadow");
  const promptCache = body.prompt_cache as { mode?: string; retention?: string } | null | undefined;
  const [promptCacheMode, setPromptCacheMode] = useState(promptCache?.mode || "unknown");
  const [promptCacheRetention, setPromptCacheRetention] = useState(promptCache?.retention === "24h");
  // REQ-MGW-006: the name under which the gateway sends the response limit. A deployment saved before the setting existed sends max_tokens.
  const [outputCap, setOutputCap] = useState(text(body, "output_cap_parameter") || "max_tokens");
  const skills = body.skills as { max_chars?: number; form?: string; notes?: string | null; tools?: string[] | null; set?: string | null } | null | undefined;
  const [skillForm, setSkillForm] = useState<string>(skills?.form ?? "json-call");
  const [skillChars, setSkillChars] = useState(String(skills?.max_chars ?? 4000));
  // Notes for this model and the tools it is shown (one per line, in order): the
  // administrator's binding of skills to the model.
  const [skillNotes, setSkillNotes] = useState(kind === "skillset" ? text(body, "notes") : skills?.notes ?? "");
  const [skillTools, setSkillTools] = useState(((kind === "skillset" ? (body.tools as string[] | null | undefined) : skills?.tools) ?? []).join("\n"));
  // A deployment uses a skill set of its organization, or its own notes and tools.
  const [skillSet, setSkillSet] = useState(skills?.set ?? "");
  const history = body.history as { max_chars?: number } | null | undefined;
  const [historyChars, setHistoryChars] = useState(history?.max_chars ? String(history.max_chars) : "");
  // REQ-HTE-001: when an old read-only result is replaced by a pointer in the request. Both empty: no masking.
  const masking = body.masking as { window_rounds?: number; min_chars?: number } | null | undefined;
  const [maskWindow, setMaskWindow] = useState(masking?.window_rounds ? String(masking.window_rounds) : "");
  const [maskMinChars, setMaskMinChars] = useState(masking?.min_chars ? String(masking.min_chars) : "");
  // REQ-MAR-006: the marks of the input of a coding request. Both empty: the default marks.
  const inputBudget = body.input_budget as { high_chars?: number; low_chars?: number } | null | undefined;
  const [inputHigh, setInputHigh] = useState(inputBudget?.high_chars ? String(inputBudget.high_chars) : "");
  const [inputLow, setInputLow] = useState(inputBudget?.low_chars ? String(inputBudget.low_chars) : "");
  // REQ-HTE-005: the cut of the output of a command the model asks for. Empty: the default limit.
  const commandOutput = body.command_output as { max_bytes?: number } | null | undefined;
  const [commandOutputBytes, setCommandOutputBytes] = useState(commandOutput?.max_bytes ? String(commandOutput.max_bytes) : "");
  const [capabilities, setCapabilities] = useState(list(body, "capabilities").join(",") || "tool_calling,streaming");
  const [concurrency, setConcurrency] = useState(String(num(body, "max_concurrency", 1)));
  // runtime
  const [profileId, setProfileId] = useState(text(body, "profile_id") || profiles.find(isAvailable)?.slug || "");
  const [role, setRole] = useState(text(body, "role") || "explore");
  const [deploymentSlug, setDeploymentSlug] = useState(text(body, "deployment") || deployments.find(isAvailable)?.slug || "");
  const [priority, setPriority] = useState(String(num(body, "priority", 100)));
  const [networks, setNetworks] = useState(list(body, "allowed_networks").join(",") || "platform-api,model-endpoint");

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const external = kind === "provider" && isExternalUrl(baseUrl);
  const needsConfirm = external && enabled && !(editing && flag(body, "enabled") && text(body, "base_url") === baseUrl);
  const csv = (value: string) => value.split(",").map((s) => s.trim()).filter(Boolean);

  async function loadModelsForProvider() {
    const request = ++providerModelsRequest.current;
    setProviderModels(null);
    setProviderModelsError(null);
    setLoadingProviderModels(true);
    try {
      const models = await listProviderModels(orgId, providerSlug);
      if (request === providerModelsRequest.current) setProviderModels(models);
    } catch (e) {
      if (request === providerModelsRequest.current) {
        setProviderModelsError(t("org_models.provider_models_error", { reason: String(e).replace(/^Error:\s*/, "") }));
      }
    } finally {
      if (request === providerModelsRequest.current) setLoadingProviderModels(false);
    }
  }

  async function save() {
    if (!editing && !isValidCatalogSlug(slug)) {
      setError(t("org_models.slug_invalid"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      let next: Record<string, unknown>;
      if (kind === "provider") {
        let secretRef: Record<string, unknown>;
        if (keyMode === "new") {
          const name = existingRef?.store === "platform" ? String(existingRef.name) : `${slug}-key`;
          if (apiKey) {
            const stored = await putCatalogSecret(orgId, name, apiKey);
            secretRef = { store: "platform", name, version: stored.version };
          } else if (existingRef?.store === "platform") {
            secretRef = existingRef as Record<string, unknown>;
          } else {
            throw new Error(t("org_models.key_required"));
          }
          setApiKey("");
        } else {
          secretRef = { store: refStore, name: refName, version: 1 };
        }
        next = { display_name: displayName, kind: "openai-compatible", base_url: baseUrl, secret_ref: secretRef, external, enabled, ...(dataResidency.trim() ? { data_residency: dataResidency.trim().toLowerCase() } : {}) };
      } else if (kind === "deployment") {
        if (tokenBudgetEnabled && !validTokenBudget) {
          setError(t("org_models.budget_validation"));
          setBusy(false);
          return;
        }
        if (budgetConflict) {
          setError(t("org_models.budget_conflict", { max_output: Number(maxOutputTokens), limit: Number(tokenLimit) }));
          setBusy(false);
          return;
        }
        if (!validMaxOutput) {
          setError(t("org_models.max_output_invalid"));
          setBusy(false);
          return;
        }
        if (!validRequestTimeout) {
          setError(t("org_models.request_timeout_invalid"));
          setBusy(false);
          return;
        }
        if (!validBreaker) {
          setError(t("org_models.breaker_invalid"));
          setBusy(false);
          return;
        }
        if (!validMasking) {
          setError(t("org_models.mask_invalid"));
          setBusy(false);
          return;
        }
        if (!validInputBudget) {
          setError(t("org_models.input_budget_invalid"));
          setBusy(false);
          return;
        }
        if (!validCommandOutput) {
          setError(t("org_models.command_output_invalid"));
          setBusy(false);
          return;
        }
        next = {
          provider: providerSlug,
          model_id: modelId,
          compatibility_profile: compat,
          skills: skillForm === "none" ? null : buildSkills(skills, Number(skillChars), skillForm, skillNotes, skillTools, skillSet),
          history: historyChars.trim() === "" ? null : { max_chars: Number(historyChars) },
          masking: buildMasking(maskWindow, maskMinChars),
          input_budget: buildInputBudget(inputHigh, inputLow),
          command_output: buildCommandOutput(commandOutputBytes),
          capabilities: csv(capabilities),
          max_concurrency: Number(concurrency),
          token_limit: tokenBudgetEnabled ? Number(tokenLimit) : null,
          token_window_seconds: tokenBudgetEnabled ? Number(tokenWindowSeconds) : null,
          max_output_tokens: maxOutputTokens.trim() === "" ? null : Number(maxOutputTokens),
          ...(requestTimeout.trim() === "" ? {} : { request_timeout_seconds: Number(requestTimeout) }),
          ...(breakerThreshold.trim() === "" ? {} : { provider_circuit_breaker: { failure_threshold: Number(breakerThreshold), cooldown_seconds: Number(breakerCooldown) } }),
          gateway_mode: gatewayMode,
          prompt_cache: { mode: promptCacheMode, ...(promptCacheMode === "explicit" && promptCacheRetention ? { retention: "24h" } : {}) },
          output_cap_parameter: outputCap,
          enabled,
        };
      } else if (kind === "skillset") {
        next = buildSkillset(displayName, skillNotes, skillTools);
      } else if (kind === "profile") {
        next = { display_name: displayName.trim(), purpose: profilePurpose.trim(), instructions: profileInstructions, review_skillsets: profileReviewSkillsets, ready: profileReady, capabilities: csv(profileCapabilities), allowed_tools: csv(profileTools), isolation: profileIsolation, image: profileImage, ...(profileAgentIdentity.trim() ? { agent_identity_id: profileAgentIdentity.trim() } : {}), service_account: profileServiceAccount.trim(), cpu_limit: profileCpu.trim(), memory_limit: profileMemory.trim(), deadline_seconds: Number(profileDeadline), max_attempts: Number(maxAttempts), ...(maxProviderAttempts.trim() === "" ? {} : { max_provider_attempts: Number(maxProviderAttempts) }), escalation_depth: Number(escalationDepth), advisor_consultations_per_attempt: Number(advisorConsultations), ...(advisorDeployment ? { advisor_deployment: advisorDeployment } : {}), provider_retry_delay_seconds: Number(providerRetryDelay) };
      } else {
        const profile = profiles.find((p) => p.slug === profileId);
        next = { profile_id: profileId, profile_version: profile?.version ?? num(body, "profile_version", 1), role, deployment: deploymentSlug, priority: Number(priority), max_concurrency: Number(concurrency), allowed_networks: csv(networks), enabled };
      }
      if (editing) await updateCatalogEntity(entity!.id, entity!.version, next);
      else await createCatalogEntity(orgId, kind, slug, next);
      onSaved();
    } catch (e) {
      const message = String(e);
      setError(message.includes("HTTP 409") ? t("org_models.stale") : isVerificationRefusal(e) ? t("org_models.reverify_needed") : message);
      setBusy(false);
    }
  }

  const validProviderLimit = maxProviderAttempts.trim() === "" || (Number.isInteger(Number(maxProviderAttempts)) && Number(maxProviderAttempts) >= 1 && Number(maxProviderAttempts) <= 100);
  const validProfileLimits = Number.isInteger(Number(maxAttempts)) && Number(maxAttempts) >= 1 && validProviderLimit && Number.isInteger(Number(escalationDepth)) && Number(escalationDepth) >= 0 && Number(escalationDepth) <= 1 && Number.isInteger(Number(advisorConsultations)) && Number(advisorConsultations) >= 0;
  const validProfileAgentIdentity = profileAgentIdentity.trim() === "" || /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(profileAgentIdentity.trim());
  const validRequestTimeout = requestTimeout.trim() === "" || (Number.isInteger(Number(requestTimeout)) && Number(requestTimeout) >= 10 && Number(requestTimeout) <= 3600);
  const validPromptCache = promptCacheMode !== "explicit" || gatewayMode === "enforce";
  const breakerEmpty = breakerThreshold.trim() === "" && breakerCooldown.trim() === "";
  const validMasking = maskWindow.trim() === "" === (maskMinChars.trim() === "");
  const validInputBudget = (inputHigh.trim() === "" && inputLow.trim() === "")
    || (Number.isInteger(Number(inputHigh)) && Number.isInteger(Number(inputLow)) && inputHigh.trim() !== "" && inputLow.trim() !== "" && Number(inputLow) > 0 && Number(inputHigh) > Number(inputLow));
  const validCommandOutput = commandOutputBytes.trim() === "" || (Number.isSafeInteger(Number(commandOutputBytes)) && Number(commandOutputBytes) > 0);
  const validBreaker = breakerEmpty || (Number.isInteger(Number(breakerThreshold)) && breakerThreshold.trim() !== "" && Number(breakerThreshold) >= 1 && Number(breakerThreshold) <= 100
    && Number.isInteger(Number(breakerCooldown)) && breakerCooldown.trim() !== "" && Number(breakerCooldown) >= 1 && Number(breakerCooldown) <= 3600);
  const positiveWhole = (value: string) => value.trim() !== "" && Number.isSafeInteger(Number(value)) && Number(value) > 0;
  // The response limit stands on its own; only a budget needs one, to know what a request can cost (REQ-PLW-019).
  const validMaxOutput = maxOutputTokens.trim() === "" || positiveWhole(maxOutputTokens);
  const validTokenBudget = [tokenLimit, tokenWindowSeconds, maxOutputTokens].every(positiveWhole);
  // REQ-PLW-020: one response cannot be larger than the whole window; the server refuses it too.
  const budgetConflict = tokenBudgetEnabled && validTokenBudget && Number(maxOutputTokens) > Number(tokenLimit);
  const validSlug = isValidCatalogSlug(slug);
  const slugInvalid = !editing && slug.length > 0 && !validSlug;
  const canSave = !busy && (editing || validSlug) && (kind !== "skillset" || displayName.trim() !== "") && (kind !== "profile" || (displayName.trim() !== "" && profilePurpose.trim() !== "" && validProfileLimits && validProfileAgentIdentity && profileImage !== "")) && (kind !== "deployment" || ((!tokenBudgetEnabled || validTokenBudget) && !budgetConflict && validMaxOutput && validRequestTimeout && validBreaker && validMasking && validPromptCache && validInputBudget && validCommandOutput)) && (!needsConfirm || confirmExternal);

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t(editing ? `org_models.edit_${kind}` : `org_models.new_${kind}`)}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {!editing && (
            <Field label={t("org_models.slug")} hint={t("org_models.slug_hint")}>
              <Input value={slug} aria-invalid={slugInvalid} onChange={(e) => setSlug(e.target.value.toLowerCase())} placeholder="qwen-explorer" />
              {slugInvalid && <span className="text-xs text-destructive">{t("org_models.slug_invalid")}</span>}
            </Field>
          )}

          {kind === "provider" && (
            <>
              <Field label={t("org_models.display_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} /></Field>
              <Field label={t("org_models.base_url")}><Input value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder="http://qwen-ollama:11434/v1" /></Field>
              <Field label={t("org_models.data_residency")} hint={t("org_models.data_residency_hint")}><Input value={dataResidency} onChange={(e) => setDataResidency(e.target.value)} placeholder="eu-west" /></Field>
              {external && <Alert variant="destructive"><AlertCircle /><AlertDescription>{t("org_models.external_warning")}</AlertDescription></Alert>}
              <div className="flex gap-4 text-sm">
                <label className="flex items-center gap-1.5"><input type="radio" checked={keyMode === "new"} onChange={() => setKeyMode("new")} />{t("org_models.key_mode_new")}</label>
                <label className="flex items-center gap-1.5"><input type="radio" checked={keyMode === "reference"} onChange={() => setKeyMode("reference")} />{t("org_models.key_mode_ref")}</label>
              </div>
              {keyMode === "new" ? (
                <Field label={t("org_models.api_key")} hint={existingRef?.store === "platform" ? t("org_models.key_keep") : t("org_models.key_once")}>
                  <Input type="password" autoComplete="off" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder={existingRef?.store === "platform" ? "••••••••" : ""} />
                </Field>
              ) : (
                <div className="grid grid-cols-2 gap-2">
                  <Field label={t("org_models.ref_store")}><Input value={refStore} onChange={(e) => setRefStore(e.target.value)} /></Field>
                  <Field label={t("org_models.ref_name")}><Input value={refName} onChange={(e) => setRefName(e.target.value)} /></Field>
                </div>
              )}
            </>
          )}

          {kind === "skillset" && (
            <>
              <Field label={t("org_models.set_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} /></Field>
              <Field label={t("org_models.skills_notes")}>
                <Textarea rows={4} value={skillNotes} maxLength={1500} placeholder={t("org_models.skills_notes_hint")} onChange={(e) => setSkillNotes(e.target.value)} />
              </Field>
              <Field label={t("org_models.skills_tools")}>
                <Textarea rows={4} className="font-mono" value={skillTools} placeholder={t("org_models.skills_tools_hint")} onChange={(e) => setSkillTools(e.target.value)} />
              </Field>
            </>
          )}

          {kind === "profile" && (
            <>
              <Field label={t("org_models.display_name")}><Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} /></Field>
              <Field label={t("org_models.profile_purpose")}><Textarea rows={3} value={profilePurpose} onChange={(e) => setProfilePurpose(e.target.value)} /></Field>
              <Field label={t("org_models.profile_instructions")} hint={t("org_models.profile_instructions_hint")}>
                <Textarea rows={8} maxLength={32000} value={profileInstructions} onChange={(e) => setProfileInstructions(e.target.value)} />
              </Field>
              <fieldset className="rounded-md border p-3">
                <legend className="px-1 text-sm font-medium">{t("org_models.profile_review_skillsets")}</legend>
                <div className="flex flex-col gap-2">
                  {reviewSkillsetVersionsError && <p role="alert" className="text-sm">{t("org_models.profile_skillset_history_failed")}</p>}
                  {profileReviewSkillsets.filter((pin) => !reviewSkillsetOptions.some((set) => set.slug === pin.skillset && set.version === pin.version)).map((pin) => (
                    <label key={`${pin.skillset}@${pin.version}`} className="flex items-center gap-2 text-sm">
                      <input type="checkbox" checked onChange={() => setProfileReviewSkillsets((current) => current.filter((item) => item.skillset !== pin.skillset || item.version !== pin.version))} />
                      {pin.skillset}@{pin.version} ({t("org_models.profile_pinned_skillset")})
                    </label>
                  ))}
                  {reviewSkillsetOptions.map((set) => {
                    const checked = profileReviewSkillsets.some((pin) => pin.skillset === set.slug && pin.version === set.version);
                    return <label key={`${set.slug}@${set.version}`} className="flex items-center gap-2 text-sm">
                      <input type="checkbox" checked={checked} onChange={() => setProfileReviewSkillsets((current) => checked
                        ? current.filter((pin) => pin.skillset !== set.slug || pin.version !== set.version)
                        : [...current, { skillset: set.slug, version: set.version }])} />
                      {set.slug}@{set.version}
                    </label>;
                  })}
                </div>
              </fieldset>
              <Field label={t("org_models.profile_capabilities")}><Input value={profileCapabilities} onChange={(e) => setProfileCapabilities(e.target.value)} /></Field>
              <Field label={t("org_models.profile_tools")}><Input value={profileTools} onChange={(e) => setProfileTools(e.target.value)} /></Field>
              <Field label={t("org_models.profile_agent_identity")} hint={t("org_models.profile_agent_identity_hint")}>
                <div className="flex gap-2">
                  <Input value={profileAgentIdentity} aria-invalid={!validProfileAgentIdentity} disabled={profileAgentIdentityLocked} onChange={(e) => setProfileAgentIdentity(e.target.value)} />
                  {!profileAgentIdentityLocked && <Button type="button" size="sm" variant="outline" onClick={() => setProfileAgentIdentity(crypto.randomUUID())}>{t("org_models.profile_identity_generate")}</Button>}
                </div>
                {!validProfileAgentIdentity && <span className="text-xs text-destructive">{t("org_models.profile_identity_invalid")}</span>}
              </Field>
              <Field label={t("org_models.profile_isolation")}><select className={SELECT_CLASS} value={profileIsolation} onChange={(e) => setProfileIsolation(e.target.value)}><option value="standard">standard</option><option value="kata">kata</option></select></Field>
              <Field label={t("org_models.profile_image")}>
                <>
                  {!profileImage && legacyImageDigest && <p className="text-xs text-muted-foreground" data-testid="profile-legacy-image">{t("org_images.legacy_image", { reference: legacyImageDigest })}</p>}
                  <ImagePicker orgId={orgId} value={profileImage} onChange={setProfileImage} />
                </>
              </Field>
              <Field label={t("org_models.profile_service_account")}><Input value={profileServiceAccount} onChange={(e) => setProfileServiceAccount(e.target.value)} /></Field>
              <div className="grid grid-cols-3 gap-2">
                <Field label={t("org_models.profile_cpu")}><Input value={profileCpu} onChange={(e) => setProfileCpu(e.target.value)} /></Field>
                <Field label={t("org_models.profile_memory")}><Input value={profileMemory} onChange={(e) => setProfileMemory(e.target.value)} /></Field>
                <Field label={t("org_models.profile_deadline")}><Input type="number" min={1} value={profileDeadline} onChange={(e) => setProfileDeadline(e.target.value)} /></Field>
              </div>
              <div className="grid grid-cols-3 gap-2">
                <Field label={t("org_models.profile_max_attempts")}><Input type="number" min={1} step={1} value={maxAttempts} onChange={(e) => setMaxAttempts(e.target.value)} /></Field>
                <Field label={t("org_models.profile_escalation_depth")}><Input type="number" min={0} max={1} step={1} value={escalationDepth} onChange={(e) => setEscalationDepth(e.target.value)} /></Field>
                <Field label={t("org_models.profile_advisor_consultations")}><Input type="number" min={0} step={1} value={advisorConsultations} onChange={(e) => setAdvisorConsultations(e.target.value)} /></Field>
                <Field label={t("org_models.profile_provider_retry_delay")}><Input type="number" min={0} max={3600} step={1} value={providerRetryDelay} onChange={(e) => setProviderRetryDelay(e.target.value)} /></Field>
              </div>
              <Field label={t("org_models.profile_max_provider_attempts")} hint={t("org_models.profile_max_provider_attempts_hint")}><Input type="number" min={1} max={100} step={1} value={maxProviderAttempts} onChange={(e) => setMaxProviderAttempts(e.target.value)} /></Field>
              <Field label={t("org_models.profile_advisor_deployment")}>
                <EntitySelect all={deployments} value={advisorDeployment} onChange={setAdvisorDeployment} label={(d) => `${d.slug} — ${text(d.body, "model_id")}`} emptyHint={t("org_models.no_enabled_deployment")} leading={{ value: "", label: t("org_models.profile_no_advisor") }} />
              </Field>
              <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={profileReady} onChange={(e) => setProfileReady(e.target.checked)} />{t("org_models.profile_ready")}</label>
              <p className="text-xs text-muted-foreground">{t("org_models.profile_version_note")}</p>
            </>
          )}

          {kind === "deployment" && (
            <>
              <Field label={t("org_models.provider")}>
                <EntitySelect all={providers} value={providerSlug} onChange={(next) => {
                  providerModelsRequest.current += 1;
                  setProviderSlug(next);
                  setProviderModels(null);
                  setProviderModelsError(null);
                  setLoadingProviderModels(false);
                }} label={(p) => p.slug} emptyHint={t("org_models.no_enabled_provider")} />
              </Field>
              <Field label={t("org_models.model_id")}><Input value={modelId} onChange={(e) => setModelId(e.target.value)} placeholder="qwen2.5-coder:7b-instruct" /></Field>
              <div className="flex flex-wrap items-center gap-2">
                <Button type="button" variant="outline" size="sm" disabled={!providerSlug || loadingProviderModels} onClick={() => void loadModelsForProvider()}>
                  {t(loadingProviderModels ? "org_models.loading_provider_models" : "org_models.load_provider_models")}
                </Button>
                {providerModels && providerModels.length > 0 && (
                  <select
                    aria-label={t("org_models.provider_model_options")}
                    className={SELECT_CLASS}
                    data-testid="provider-model-options"
                    value={providerModels.includes(modelId) ? modelId : ""}
                    onChange={(e) => e.target.value && setModelId(e.target.value)}
                  >
                    <option value="">{t("org_models.choose_provider_model")}</option>
                    {providerModels.map((model) => <option key={model} value={model}>{model}</option>)}
                  </select>
                )}
              </div>
              {providerModelsError && <p className="text-xs text-destructive" role="alert">{providerModelsError}</p>}
              {providerModels && providerModels.length === 0 && <p className="text-xs text-muted-foreground" data-testid="provider-models-empty">{t("org_models.provider_models_empty")}</p>}
              <label className="flex items-center gap-2 text-sm">
                <input type="checkbox" checked={tokenBudgetEnabled} onChange={(e) => setTokenBudgetEnabled(e.target.checked)} />
                {t("org_models.budget_enabled")}
              </label>
              <Field label={t("org_models.max_output_label")} hint={t(tokenBudgetEnabled ? "org_models.max_output_hint_budget" : "org_models.max_output_hint")}>
                <Input aria-label={t("org_models.max_output_label")} type="number" min={1} step={1} placeholder={t("org_models.max_output_none")} value={maxOutputTokens} onChange={(e) => setMaxOutputTokens(e.target.value)} />
              </Field>
              {!validMaxOutput && <p className="text-xs text-destructive" role="alert">{t("org_models.max_output_invalid")}</p>}
              {tokenBudgetEnabled && (
                <>
                  <div className="grid grid-cols-2 gap-2">
                    <Field label={t("org_models.budget_limit_label")}>
                      <Input aria-label={t("org_models.budget_limit_label")} type="number" min={1} step={1} value={tokenLimit} onChange={(e) => setTokenLimit(e.target.value)} />
                    </Field>
                    <Field label={t("org_models.budget_window_label")}>
                      <Input aria-label={t("org_models.budget_window_label")} type="number" min={1} step={1} value={tokenWindowSeconds} onChange={(e) => setTokenWindowSeconds(e.target.value)} />
                    </Field>
                  </div>
                  <Alert>
                    <AlertCircle />
                    <AlertDescription>{t("org_models.budget_enable_warning")}</AlertDescription>
                  </Alert>
                  {!validTokenBudget && <p className="text-xs text-destructive" role="alert">{t("org_models.budget_validation")}</p>}
                  {budgetConflict && <p className="text-xs text-destructive" role="alert">{t("org_models.budget_conflict", { max_output: Number(maxOutputTokens), limit: Number(tokenLimit) })}</p>}
                </>
              )}
              <Field label={t("org_models.request_timeout_label")} hint={t("org_models.request_timeout_hint")}>
                <Input aria-label={t("org_models.request_timeout_label")} type="number" min={10} max={3600} step={1} placeholder="180" value={requestTimeout} onChange={(e) => setRequestTimeout(e.target.value)} />
              </Field>
              {!validRequestTimeout && <p className="text-xs text-destructive" role="alert">{t("org_models.request_timeout_invalid")}</p>}
              <Field label={t("org_models.breaker_threshold_label")} hint={t("org_models.breaker_hint")}>
                <Input aria-label={t("org_models.breaker_threshold_label")} type="number" min={1} max={100} step={1} value={breakerThreshold} onChange={(e) => setBreakerThreshold(e.target.value)} />
              </Field>
              <Field label={t("org_models.breaker_cooldown_label")}>
                <Input aria-label={t("org_models.breaker_cooldown_label")} type="number" min={1} max={3600} step={1} value={breakerCooldown} onChange={(e) => setBreakerCooldown(e.target.value)} />
              </Field>
              {!validBreaker && <p className="text-xs text-destructive" role="alert">{t("org_models.breaker_invalid")}</p>}
              <Field label={t("org_models.gateway_mode_label")} hint={t("org_models.gateway_mode_hint")}>
                <select aria-label={t("org_models.gateway_mode_label")} className={SELECT_CLASS} value={gatewayMode} onChange={(e) => setGatewayMode(e.target.value)}>
                  <option value="shadow">{t("org_models.gateway_mode_shadow")}</option>
                  <option value="enforce">{t("org_models.gateway_mode_enforce")}</option>
                </select>
              </Field>
              <Field label={t("org_models.prompt_cache_mode_label")} hint={t("org_models.prompt_cache_mode_hint")}>
                <select aria-label={t("org_models.prompt_cache_mode_label")} className={SELECT_CLASS} value={promptCacheMode} onChange={(e) => setPromptCacheMode(e.target.value)}>
                  <option value="unknown">{t("org_models.prompt_cache_unknown")}</option>
                  <option value="automatic">{t("org_models.prompt_cache_automatic")}</option>
                  <option value="explicit">{t("org_models.prompt_cache_explicit")}</option>
                  <option value="unsupported">{t("org_models.prompt_cache_unsupported")}</option>
                </select>
              </Field>
              {promptCacheMode === "explicit" && (
                <>
                  <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={promptCacheRetention} onChange={(e) => setPromptCacheRetention(e.target.checked)} />{t("org_models.prompt_cache_retention_24h")}</label>
                  {!validPromptCache && <p className="text-xs text-destructive" role="alert">{t("org_models.prompt_cache_requires_gateway")}</p>}
                </>
              )}
              <Field label={t("org_models.output_cap_label")} hint={t("org_models.output_cap_hint")}>
                <select aria-label={t("org_models.output_cap_label")} className={SELECT_CLASS} value={outputCap} onChange={(e) => setOutputCap(e.target.value)}>
                  <option value="max_tokens">{t("org_models.output_cap_max_tokens")}</option>
                  <option value="max_completion_tokens">{t("org_models.output_cap_max_completion_tokens")}</option>
                  <option value="none">{t("org_models.output_cap_none")}</option>
                </select>
              </Field>
              <Field label={t("org_models.compatibility")} hint={t("org_models.compatibility_hint")}>
                <select className={SELECT_CLASS} value={compat} onChange={(e) => setCompat(e.target.value)}>
                  {COMPATIBILITY.map((c) => <option key={c} value={c}>{c}</option>)}
                </select>
              </Field>
              <div className="grid grid-cols-2 gap-2">
                <Field label={t("org_models.skills_form")}>
                  <select className={SELECT_CLASS} value={skillForm} onChange={(e) => setSkillForm(e.target.value)}>
                    <option value="none">{t("org_models.skills_none")}</option>
                    <option value="json-call">json-call</option>
                    <option value="native">native</option>
                  </select>
                </Field>
                <Field label={t("org_models.skills_chars")}><Input type="number" value={skillChars} disabled={skillForm === "none"} onChange={(e) => setSkillChars(e.target.value)} /></Field>
              </div>
              <Field label={t("org_models.skills_set")} hint={t("org_models.skills_set_hint")}>
                <EntitySelect all={skillSets} value={skillSet} onChange={setSkillSet} label={(s) => `${s.slug} · ${text(s.body, "display_name")}`} emptyHint="" leading={{ value: "", label: t("org_models.skills_set_none") }} disabled={skillForm === "none"} />
              </Field>
              <Field label={t("org_models.skills_notes")}>
                <Textarea rows={3} value={skillNotes} disabled={skillForm === "none" || skillSet !== ""} maxLength={1500} placeholder={t("org_models.skills_notes_hint")} onChange={(e) => setSkillNotes(e.target.value)} />
              </Field>
              <Field label={t("org_models.skills_tools")}>
                <Textarea rows={3} className="font-mono" value={skillTools} disabled={skillForm === "none" || skillSet !== ""} placeholder={t("org_models.skills_tools_hint")} onChange={(e) => setSkillTools(e.target.value)} />
              </Field>
              <Field label={t("org_models.history_chars")}>
                <Input type="number" min={1} value={historyChars} placeholder={t("org_models.history_off")} onChange={(e) => setHistoryChars(e.target.value)} />
              </Field>
              <Field label={t("org_models.mask_window")}>
                <Input type="number" min={1} value={maskWindow} placeholder={t("org_models.mask_off")} onChange={(e) => setMaskWindow(e.target.value)} />
              </Field>
              <Field label={t("org_models.mask_min_chars")}>
                <Input type="number" min={1} value={maskMinChars} placeholder={t("org_models.mask_off")} onChange={(e) => setMaskMinChars(e.target.value)} />
              </Field>
              {!validMasking && <p className="text-xs text-destructive" role="alert">{t("org_models.mask_invalid")}</p>}
              <Field label={t("org_models.input_high")}>
                <Input type="number" min={2} value={inputHigh} placeholder={t("org_models.input_default", { value: 400000 })} onChange={(e) => setInputHigh(e.target.value)} />
              </Field>
              <Field label={t("org_models.input_low")}>
                <Input type="number" min={1} value={inputLow} placeholder={t("org_models.input_default", { value: 300000 })} onChange={(e) => setInputLow(e.target.value)} />
              </Field>
              {!validInputBudget && <p className="text-xs text-destructive" role="alert">{t("org_models.input_budget_invalid")}</p>}
              <Field label={t("org_models.command_output")}>
                <Input type="number" min={1} value={commandOutputBytes} placeholder={t("org_models.input_default", { value: 65536 })} onChange={(e) => setCommandOutputBytes(e.target.value)} />
              </Field>
              {!validCommandOutput && <p className="text-xs text-destructive" role="alert">{t("org_models.command_output_invalid")}</p>}
              <Field label={t("org_models.capabilities")}><Input value={capabilities} onChange={(e) => setCapabilities(e.target.value)} /></Field>
              <Field label={t("org_models.concurrency")}><Input type="number" value={concurrency} onChange={(e) => setConcurrency(e.target.value)} /></Field>
            </>
          )}

          {kind === "runtime" && (
            <>
              <Field label={t("org_models.role")}>
                <select className={SELECT_CLASS} value={role} onChange={(e) => setRole(e.target.value)}>
                  <option value="explore">explore</option>
                  <option value="coding">coding</option>
                  <option value="propose">propose</option>
                  <option value="reviewer">reviewer</option>
                  <option value="supervisor">supervisor</option>
                </select>
              </Field>
              <Field label={t("org_models.worker_profile")}>
                <EntitySelect all={profiles} value={profileId} onChange={setProfileId} label={(p) => `${p.slug} (v${p.version})`} emptyHint={t("org_models.no_ready_profile")} />
              </Field>
              <Field label={t("org_models.deployment")}>
                <EntitySelect all={deployments} value={deploymentSlug} onChange={setDeploymentSlug} label={(d) => `${d.slug} — ${text(d.body, "model_id")}`} emptyHint={t("org_models.no_enabled_deployment")} />
              </Field>
              <div className="grid grid-cols-2 gap-2">
                <Field label={t("org_models.priority")}><Input type="number" value={priority} onChange={(e) => setPriority(e.target.value)} /></Field>
                <Field label={t("org_models.concurrency")}><Input type="number" value={concurrency} onChange={(e) => setConcurrency(e.target.value)} /></Field>
              </div>
              <Field label={t("org_models.networks")}><Input value={networks} onChange={(e) => setNetworks(e.target.value)} /></Field>
            </>
          )}

          {kind === "skillset" || kind === "profile" ? null : kind === "deployment" && !editing ? (
            <p className="text-xs text-muted-foreground">{t("org_models.starts_disabled")}</p>
          ) : (
            <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />{t("org_models.enabled")}</label>
          )}
          {needsConfirm && (
            <label className="flex items-center gap-2 text-sm text-destructive"><input type="checkbox" checked={confirmExternal} onChange={(e) => setConfirmExternal(e.target.checked)} />{t("org_models.external_confirm")}</label>
          )}
          {error && <Alert variant="destructive"><AlertCircle /><AlertDescription>{error}</AlertDescription></Alert>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>{t("org_models.cancel")}</Button>
          <Button onClick={() => void save()} disabled={!canSave}>{t("org_models.save")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// The skills profile to save. It starts from what the deployment already had, so a
/// field this form does not edit (or does not know yet) is kept rather than dropped;
/// notes and tools are set when filled in and removed when cleared.
export function buildSkills(
  existing: Record<string, unknown> | null | undefined,
  maxChars: number,
  form: string,
  notes: string,
  tools: string,
  set: string,
): Record<string, unknown> {
  const next: Record<string, unknown> = { ...(existing ?? {}), max_chars: maxChars, form };
  // A skill set stands in for the deployment's own notes and tools: never both.
  if (set) {
    next.set = set;
    delete next.notes;
    delete next.tools;
    return next;
  }
  delete next.set;
  const trimmedNotes = notes.trim();
  if (trimmedNotes) next.notes = trimmedNotes;
  else delete next.notes;
  const names = tools.split("\n").map((line) => line.trim()).filter(Boolean);
  if (names.length > 0) next.tools = names;
  else delete next.tools;
  return next;
}

/// The masking window to save: nothing when both fields are empty (no masking); otherwise both values. The form
/// refuses a half-filled window (`validMasking`), so no default stands in for the missing field.
function buildMasking(windowRounds: string, minChars: string): { window_rounds: number; min_chars: number } | null {
  if (windowRounds.trim() === "" || minChars.trim() === "") return null;
  return { window_rounds: Number(windowRounds), min_chars: Number(minChars) };
}

/// The input marks to save: nothing when both fields are empty (the default marks apply); otherwise both values. The form
/// refuses a half-filled pair or a low mark that is not under the high one (`validInputBudget`).
function buildInputBudget(highChars: string, lowChars: string): { high_chars: number; low_chars: number } | null {
  if (highChars.trim() === "" || lowChars.trim() === "") return null;
  return { high_chars: Number(highChars), low_chars: Number(lowChars) };
}

/// The command output limit to save: nothing when the field is empty (the default limit applies), otherwise the number of bytes.
/// The form refuses a value that is not a whole number above zero (`validCommandOutput`).
function buildCommandOutput(maxBytes: string): { max_bytes: number } | null {
  if (maxBytes.trim() === "") return null;
  return { max_bytes: Number(maxBytes) };
}

/// The body of a skill set: a name, and notes and tools when filled in.
export function buildSkillset(displayName: string, notes: string, tools: string): Record<string, unknown> {
  const next: Record<string, unknown> = { display_name: displayName.trim() };
  if (notes.trim()) next.notes = notes.trim();
  const names = tools.split("\n").map((line) => line.trim()).filter(Boolean);
  if (names.length > 0) next.tools = names;
  return next;
}
