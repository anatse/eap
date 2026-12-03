import type { ReactNode } from "react";
import { ArrowRight, Ban, CircleCheck, Copy, Globe, Lock, LockOpen, Pencil, Plus, Power, Trash2, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AdmissionRole, CatalogEntity, GatewayKeyStatus, OrgSummary, ProposeAdmission, RepoSummary, Verification } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { GatewayObservations } from "@/components/GatewayObservations";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";
import { cn } from "@/lib/utils";
import { AdmissionBadge, type BudgetState, DeploymentBudgetStatus, GatewayKeyBadge, VerificationBadge } from "./badges";
import { type CatalogGraph, type DeploymentChecks, chainBreak, displayName, isOn, misleadingWord, roleOf } from "./catalogGraph";
import { RoleChip } from "./CatalogSchema";
import { KIND_ICON } from "./catalogIcons";

export type ModelsView = "schema" | "models" | "workers" | "access";

export interface PanelActions {
  select: (entity: CatalogEntity) => void;
  open: (view: ModelsView, entity?: CatalogEntity) => void;
  edit: (entity: CatalogEntity) => void;
  toggle: (entity: CatalogEntity) => void;
  remove: (entity: CatalogEntity) => void;
  verify: (entity: CatalogEntity) => void;
  admit: (entity: CatalogEntity, role: AdmissionRole) => void;
  verifying: string | null;
  admitting: { id: string; role: AdmissionRole } | null;
}

export interface DeploymentStatus {
  verification: Verification | null;
  propose: ProposeAdmission | null;
  coding: ProposeAdmission | null;
  gatewayKey: GatewayKeyStatus | null | undefined;
  budget: BudgetState | undefined;
  /** One line of the deployment's settings: mode, response limit, skills, history. */
  settings: string;
}

const text = (body: Record<string, unknown>, key: string): string => (typeof body[key] === "string" ? (body[key] as string) : "");

/** A reference to another entity: clicking it selects that entity. */
export function EntityLink({ entity, onSelect, mono, extra, wrap }: { entity: CatalogEntity; onSelect: (e: CatalogEntity) => void; mono?: boolean; extra?: ReactNode; wrap?: boolean }) {
  const Icon = KIND_ICON[entity.kind] ?? Pencil;
  return (
    <button
      type="button"
      onClick={() => onSelect(entity)}
      className={cn("inline-flex max-w-full min-w-0 items-center gap-1.5 rounded-md text-left hover:underline", wrap && "items-start", !isOn(entity) && "opacity-55")}
      data-testid={`link-${entity.kind}-${entity.slug}`}
    >
      <Icon className={cn("size-3.5 shrink-0 text-muted-foreground", wrap && "mt-0.5")} />
      <span className={cn(wrap ? "min-w-0 break-all" : "truncate", mono && "font-mono")}>{displayName(entity)}</span>
      {extra}
    </button>
  );
}

function PanelSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-2 border-t pt-3">
      <h3 className="text-[10px] font-semibold tracking-wider text-muted-foreground uppercase">{title}</h3>
      {children}
    </section>
  );
}

/** One step of a vertical chain (registry → image → profile → runtime → model), connected to the next by a line. */
function Chain({ steps }: { steps: { label: string; node: ReactNode; here?: boolean }[] }) {
  return (
    <ol className="flex flex-col">
      {steps.map((step, i) => (
        <li key={i} className="flex flex-col">
          {i > 0 && <span className="ml-[17px] h-3 w-px bg-border" aria-hidden />}
          <div className={cn("flex min-w-0 flex-col gap-0.5 rounded-lg border px-3 py-2 text-sm", step.here ? "border-emerald-500/60 bg-emerald-500/5" : "bg-muted/30")}>
            <span className="text-[10.5px] text-muted-foreground">{step.label}</span>
            <div className="min-w-0">{step.node}</div>
          </div>
        </li>
      ))}
    </ol>
  );
}

/**
 * The selected entity: what it is, what it is connected to (each a link
 * that selects it), and every action on it. Actions live here and not on
 * list rows, so a row is a name and its relations, nothing else.
 */
export function EntityPanel({
  entity,
  graph,
  checks,
  deployment,
  actions,
  secretLabel,
  className,
}: {
  entity: CatalogEntity | null;
  graph: CatalogGraph;
  checks: DeploymentChecks;
  deployment: (entity: CatalogEntity) => DeploymentStatus;
  actions: PanelActions;
  secretLabel: (entity: CatalogEntity) => string;
  className?: string;
}) {
  const { t } = useTranslation();
  const users = useUserDirectory();
  if (!entity) {
    return (
      <aside className={cn("rounded-xl border border-dashed p-5 text-sm text-muted-foreground", className)} data-testid="catalog-panel-empty">
        {t("org_models.graph.pick_hint")}
      </aside>
    );
  }
  const Icon = KIND_ICON[entity.kind] ?? Pencil;
  const switchable = ["provider", "deployment", "runtime", "registry", "assignment"].includes(entity.kind);
  const on = isOn(entity);
  const link = (e: CatalogEntity, mono = true, extra?: ReactNode) => <EntityLink entity={e} onSelect={actions.select} mono={mono} extra={extra} />;
  const runtimeLine = (r: CatalogEntity, target?: CatalogEntity) => (
    <li key={r.id} className={cn("flex min-w-0 flex-col gap-0.5 rounded-md border px-2.5 py-1.5", !isOn(r) && "border-dashed")}>
      <span className="flex min-w-0 flex-wrap items-center gap-2">
        <RoleChip role={String(r.body.role ?? "")} dim={!isOn(r)} />
        <span className="min-w-0 text-[13px]"><EntityLink entity={r} onSelect={actions.select} mono wrap /></span>
        {!isOn(r) && <span className="text-[11px] text-muted-foreground">{t("org_models.graph.off")}</span>}
      </span>
      {target && (
        <span className="flex min-w-0 items-center gap-1.5 pl-1 text-xs text-muted-foreground">
          <ArrowRight className="size-3 shrink-0" />
          {link(target, target.kind !== "profile")}
        </span>
      )}
    </li>
  );

  let relations: ReactNode = null;
  let details: ReactNode = null;
  switch (entity.kind) {
    case "provider": {
      const deployments = graph.deploymentsOf(entity);
      relations = (
        <>
          <p className="font-mono text-xs break-all text-muted-foreground">{text(entity.body, "base_url")}</p>
          {secretLabel(entity) && <p className="text-xs text-muted-foreground">{secretLabel(entity)}</p>}
          {deployments.length ? <ul className="flex flex-col gap-1.5 text-sm">{deployments.map((d) => <li key={d.id}>{link(d)}</li>)}</ul> : <p className="text-xs text-muted-foreground">{t("org_models.graph.no_models")}</p>}
        </>
      );
      break;
    }
    case "deployment": {
      const provider = graph.providerOf(entity);
      const skillset = graph.skillsetOf(entity);
      const runtimes = graph.runtimesOf(entity);
      const s = deployment(entity);
      relations = (
        <div className="flex flex-col gap-2 text-sm" data-testid="deployment-relations">
          <div className="flex items-center gap-2">
            <span className="w-24 shrink-0 text-xs text-muted-foreground">{t("org_models.graph.provider")}</span>
            {provider ? link(provider, false) : <span className="text-xs text-destructive">{t("org_models.graph.provider_missing")}</span>}
          </div>
          <div className="flex items-center gap-2">
            <span className="w-24 shrink-0 text-xs text-muted-foreground">{t("org_models.graph.skillset")}</span>
            {skillset ? link(skillset, false) : <span className="text-xs text-muted-foreground">{t("org_models.graph.own_notes")}</span>}
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-muted-foreground">{t("org_models.graph.used_by")}</span>
            {runtimes.length ? <ul className="flex min-w-0 flex-col gap-1.5">{runtimes.map((r) => runtimeLine(r, graph.profileOf(r)))}</ul> : <span className="text-xs text-amber-600 dark:text-amber-400">{t("org_models.graph.unused")}</span>}
          </div>
        </div>
      );
      const busy = (role: AdmissionRole) => actions.admitting?.id === entity.id && actions.admitting.role === role;
      details = (
        <>
          <PanelSection title={t("org_models.graph.checks")}>
            <div className="flex flex-wrap items-center gap-1">
              <VerificationBadge verification={s.verification} />
              <AdmissionBadge role="propose" admission={s.propose} />
              <AdmissionBadge role="coding" admission={s.coding} />
            </div>
            <GatewayKeyBadge status={s.gatewayKey} />
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="outline" onClick={() => actions.verify(entity)} disabled={actions.verifying === entity.id}>
                {actions.verifying === entity.id ? t("org_models.verifying") : t("org_models.verify")}
              </Button>
              <Button size="sm" variant="outline" onClick={() => actions.admit(entity, "propose")} disabled={busy("propose")} title={t("org_models.admit_propose_hint")}>
                {busy("propose") ? t("org_models.admitting") : s.propose?.admitted ? t("org_models.readmit_propose") : t("org_models.admit_propose")}
              </Button>
              <Button size="sm" variant="outline" onClick={() => actions.admit(entity, "coding")} disabled={busy("coding")} title={t("org_models.admit_coding_hint")}>
                {busy("coding") ? t("org_models.admitting") : s.coding?.admitted ? t("org_models.readmit_coding") : t("org_models.admit_coding")}
              </Button>
            </div>
            {(busy("propose") || busy("coding")) && (
              <p className="text-xs text-muted-foreground" data-testid="admission-progress-hint">{t("org_models.admission_progress_hint")}</p>
            )}
          </PanelSection>
          <PanelSection title={t("org_models.graph.settings")}>
            <p className="text-xs text-muted-foreground" data-testid="deployment-settings">{s.settings}</p>
            <DeploymentBudgetStatus state={s.budget} />
          </PanelSection>
          <GatewayObservations key={entity.id} deploymentId={entity.id} />
        </>
      );
      break;
    }
    case "runtime": {
      const d = graph.deploymentOf(entity);
      const provider = d && graph.providerOf(d);
      const p = graph.profileOf(entity);
      const image = p && graph.imageOf(p);
      const registry = image && graph.registryOf(image);
      const broken = isOn(entity) ? chainBreak(graph, entity, checks) : null;
      relations = (
        <>
          <Chain
            steps={[
              { label: t("org_models.graph.role"), node: <RoleChip role={String(entity.body.role ?? "")} />, here: true },
              { label: t("org_models.graph.model"), node: d ? <span className="flex flex-wrap items-center gap-2">{link(d)}{provider && <span className="text-xs text-muted-foreground">{displayName(provider)}</span>}</span> : <span className="text-xs text-destructive">{t("org_models.graph.break_deployment_missing")}</span> },
              { label: t("org_models.graph.worker"), node: p ? <span className="flex flex-wrap items-center gap-2">{link(p, false)}{image && <span className="flex items-center gap-1 text-xs text-muted-foreground">{link(image)}{registry && `· ${displayName(registry)}`}</span>}</span> : <span className="text-xs text-destructive">{t("org_models.graph.break_profile_missing")}</span> },
            ]}
          />
          {broken && <Warning>{t(`org_models.graph.break_${broken}`)}</Warning>}
          {d && misleadingWord(graph, entity) && <Warning tone="amber">{t("org_models.graph.name_mismatch", { word: misleadingWord(graph, entity), model: d.slug })}</Warning>}
        </>
      );
      break;
    }
    case "profile": {
      const image = graph.imageOf(entity);
      const registry = image && graph.registryOf(image);
      const runtimes = graph.runtimesOf(entity);
      const rules = graph.assignmentsOf(entity).filter(isOn);
      const anyRules = graph.of("assignment").some(isOn);
      relations = (
        <>
          <Chain
            steps={[
              ...(registry ? [{ label: t("org_models.graph.registry"), node: link(registry, false) }] : []),
              { label: t("org_models.graph.image"), node: image ? link(image) : <span className="text-xs text-destructive">{t("org_models.graph.no_image")}</span> },
              { label: t("org_models.graph.this_profile"), node: <span className="font-medium">{displayName(entity)}</span>, here: true },
            ]}
          />
          <div className="flex flex-col gap-1.5 text-sm">
            <span className="text-xs text-muted-foreground">{t("org_models.graph.used_by")}</span>
            {runtimes.length ? <ul className="flex min-w-0 flex-col gap-1.5">{runtimes.map((r) => runtimeLine(r, graph.deploymentOf(r)))}</ul> : <span className="text-xs text-amber-600 dark:text-amber-400">{t("org_models.graph.unused")}</span>}
          </div>
          <div className="flex items-center gap-2 text-xs">
            {anyRules ? <Lock className="size-3.5 text-muted-foreground" /> : <Globe className="size-3.5 text-amber-500" />}
            <span className="text-muted-foreground">{anyRules ? t("org_models.graph.rules_for_profile", { count: rules.length }) : t("org_models.graph.open_everywhere")}</span>
            <button type="button" className="ml-auto text-sky-600 hover:underline dark:text-sky-400" onClick={() => actions.open("access")}>{t("org_models.graph.to_access")}</button>
          </div>
        </>
      );
      details = (
        <PanelSection title={t("org_models.graph.launch")}>
          <dl className="grid grid-cols-[7rem_1fr] gap-x-3 gap-y-1 text-xs">
            <dt className="text-muted-foreground">{t("org_models.graph.purpose")}</dt>
            <dd>{text(entity.body, "purpose") || "—"}</dd>
            <dt className="text-muted-foreground">{t("org_models.graph.stack")}</dt>
            <dd>{((image?.body.stack_tags as string[] | undefined) ?? []).join(", ") || "—"}</dd>
          </dl>
        </PanelSection>
      );
      break;
    }
    case "skillset": {
      const users = graph.deploymentsUsing(entity);
      relations = (
        <>
          <p className="text-xs text-muted-foreground">{t("org_models.set_summary", { tools: ((entity.body.tools as string[] | undefined) ?? []).length, users: users.length })}</p>
          {users.length ? <ul className="flex flex-col gap-1 text-sm">{users.map((d) => <li key={d.id}>{link(d)}</li>)}</ul> : <p className="text-xs text-amber-600 dark:text-amber-400">{t("org_models.graph.skillset_unused")}</p>}
        </>
      );
      break;
    }
    case "image": {
      const registry = graph.registryOf(entity);
      const profiles = graph.profilesUsing(entity);
      relations = (
        <>
          {registry && <p className="text-sm">{link(registry, false)}</p>}
          <p className="font-mono text-xs break-all text-muted-foreground">{text(entity.body, "reference")}</p>
          {profiles.length ? <ul className="flex flex-col gap-1 text-sm">{profiles.map((p) => <li key={p.id}>{link(p, false)}</li>)}</ul> : <p className="text-xs text-amber-600 dark:text-amber-400">{t("org_models.graph.no_profiles")}</p>}
        </>
      );
      break;
    }
    case "registry": {
      const images = graph.imagesIn(entity);
      relations = (
        <>
          <p className="font-mono text-xs text-muted-foreground">{text(entity.body, "url")}</p>
          <ul className="flex flex-col gap-1 text-sm">{images.map((i) => <li key={i.id}>{link(i, true, <span className="text-[11px] text-muted-foreground">{graph.profilesUsing(i).length ? t("org_models.graph.profiles_count", { count: graph.profilesUsing(i).length }) : t("org_models.graph.unused")}</span>)}</li>)}</ul>
        </>
      );
      break;
    }
    default:
      break;
  }

  // Registries and images are edited in their own section, which owns their dialogs.
  const editedElsewhere = entity.kind === "image" || entity.kind === "registry";
  return (
    <aside className={cn("flex flex-col gap-4 rounded-xl border bg-card p-4", className)} data-testid="catalog-panel" data-kind={entity.kind} data-slug={entity.slug}>
      <div className="flex items-start gap-3">
        <span className={cn("flex size-9 shrink-0 items-center justify-center rounded-lg", on ? "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400" : "bg-muted text-muted-foreground")}>
          <Icon className="size-4.5" />
        </span>
        <div className="min-w-0 flex-1">
          <p className="font-heading text-base font-semibold break-words">{displayName(entity)}</p>
          <p className="text-xs break-all text-muted-foreground">
            {t(`org_models.graph.kind_${entity.kind}`, entity.kind)} · <span className="font-mono">{entity.slug}</span> · v{entity.version}
            {switchable && ` · ${on ? t("org_models.enabled") : t("org_models.disabled")}`}
          </p>
        </div>
      </div>

      <PanelSection title={t("org_models.graph.relations")}>{relations}</PanelSection>
      {details}

      <div className="flex flex-wrap items-center gap-2 border-t pt-3">
        {editedElsewhere ? (
          <Button size="sm" variant="outline" onClick={() => actions.open("workers", entity)}>
            {t("org_models.graph.open_in_workers")}
          </Button>
        ) : (
          <Button size="sm" variant="outline" onClick={() => actions.edit(entity)}>
            <Pencil className="size-3.5" />
            {t("org_models.edit")}
          </Button>
        )}
        {switchable && !editedElsewhere && (
          <Button size="sm" variant="outline" onClick={() => actions.toggle(entity)}>
            <Power className="size-3.5" />
            {on ? t("org_models.disable") : t("org_models.enable")}
          </Button>
        )}
        {!editedElsewhere && (
          <Button size="sm" variant="ghost" className="ml-auto text-destructive hover:text-destructive" onClick={() => actions.remove(entity)}>
            <Trash2 className="size-3.5" />
            {t("org_models.delete")}
          </Button>
        )}
      </div>
      <p className="text-[11px] text-muted-foreground">
        {t("org_models.changed_by", { who: resolveDisplayName(users, entity.changed_by) })}
        {entity.changed_at && ` · ${new Date(entity.changed_at).toLocaleString()}`}
      </p>
    </aside>
  );
}

function Warning({ children, tone = "red" }: { children: ReactNode; tone?: "red" | "amber" }) {
  return (
    <p className={cn("flex items-start gap-2 rounded-md px-2.5 py-2 text-xs", tone === "red" ? "bg-destructive/10 text-destructive" : "bg-amber-500/10 text-amber-700 dark:text-amber-400")}>
      <TriangleAlert className="mt-px size-3.5 shrink-0" />
      <span>{children}</span>
    </p>
  );
}

/** A row of a list: selectable, named, with its relations under the name. Actions are in the panel. */
export function ListRow({ entity, selected, onSelect, children, className }: { entity: CatalogEntity; selected: boolean; onSelect: () => void; children?: ReactNode; className?: string }) {
  return (
    <li
      className={cn("cursor-pointer border-l-2 border-transparent px-4 py-3 text-sm transition-colors hover:bg-muted/40", selected && "border-l-emerald-500 bg-emerald-500/5", !isOn(entity) && "text-muted-foreground", className)}
      onClick={onSelect}
      data-testid={`row-${entity.kind}-${entity.slug}`}
      aria-selected={selected}
    >
      {children}
    </li>
  );
}

/** Providers as cards, their deployments inside, each with the roles that run on it. */
export function ProvidersList({ graph, checks, selectedId, onSelect, onAdd, secretLabel }: { graph: CatalogGraph; checks: DeploymentChecks; selectedId: string | null; onSelect: (e: CatalogEntity) => void; onAdd: (kind: "provider" | "deployment" | "skillset") => void; secretLabel: (e: CatalogEntity) => string }) {
  const { t } = useTranslation();
  const orphans = graph.of("deployment").filter((d) => !graph.providerOf(d));
  const skillsets = graph.of("skillset");
  const deploymentRow = (d: CatalogEntity) => {
    const runtimes = graph.runtimesOf(d);
    const roles = [...new Set(runtimes.map((r) => `${roleOf(r) ?? "?"}:${isOn(r) ? 1 : 0}`))].sort().reverse();
    const ready = checks.ready(d);
    return (
      <ListRow key={d.id} entity={d} selected={d.id === selectedId} onSelect={() => onSelect(d)} className="pl-14">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <span className="font-mono font-medium text-foreground">{d.slug}</span>
          {text(d.body, "model_id") && text(d.body, "model_id") !== d.slug && <span className="font-mono text-xs text-muted-foreground">{text(d.body, "model_id")}</span>}
          <Badge variant="outline" className="font-normal">{String(d.body.gateway_mode ?? "shadow")}</Badge>
          <span className={cn("flex items-center gap-1 text-xs", ready ? "text-muted-foreground" : "text-amber-600 dark:text-amber-400")}>
            {ready ? <CircleCheck className="size-3 text-emerald-500" /> : <TriangleAlert className="size-3" />}
            {ready ? t("org_models.graph.verified") : t("org_models.graph.not_verified")}
          </span>
          {!isOn(d) && <Badge variant="secondary">{t("org_models.disabled")}</Badge>}
        </div>
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
          <span>{t("org_models.graph.used_by_short")}</span>
          {roles.map((key) => {
            const [role, live] = key.split(":");
            return <RoleChip key={key} role={role!} dim={live === "0"} />;
          })}
          <span className={cn(runtimes.length === 0 && "text-amber-600 dark:text-amber-400")}>
            {runtimes.length ? t("org_models.graph.runtimes_summary", { count: runtimes.length, off: runtimes.filter((r) => !isOn(r)).length }) : t("org_models.graph.unused")}
          </span>
        </div>
      </ListRow>
    );
  };
  return (
    <div className="flex flex-col gap-3" data-testid="providers-list">
      <div className="flex items-center gap-2">
        <h2 className="text-sm font-semibold">{t("org_models.graph.providers_title")}</h2>
        <div className="ml-auto flex gap-2">
          <Button size="sm" variant="outline" onClick={() => onAdd("provider")} data-testid="add-provider"><Plus className="size-3.5" />{t("org_models.graph.add_provider")}</Button>
          <Button size="sm" variant="outline" onClick={() => onAdd("deployment")} disabled={graph.of("provider").length === 0} title={graph.of("provider").length === 0 ? t("org_models.need_provider") : undefined} data-testid="add-deployment"><Plus className="size-3.5" />{t("org_models.graph.add_deployment")}</Button>
        </div>
      </div>
      {graph.of("provider").length === 0 && <p className="rounded-xl border border-dashed px-4 py-6 text-center text-sm text-muted-foreground">{t("org_models.none_yet")}</p>}
      {graph.of("provider").map((p) => {
        const deployments = graph.deploymentsOf(p);
        const Icon = KIND_ICON.provider!;
        return (
          <div key={p.id} className="overflow-hidden rounded-xl border bg-card">
            <ul className="divide-y">
              <ListRow entity={p} selected={p.id === selectedId} onSelect={() => onSelect(p)}>
                <div className="flex items-center gap-3">
                  <span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-muted"><Icon className="size-4 text-muted-foreground" /></span>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium text-foreground">{displayName(p)}</span>
                      {displayName(p) !== p.slug && <span className="font-mono text-xs text-muted-foreground">{p.slug}</span>}
                      {p.body.external === true && <Badge variant="destructive">{t("org_models.external")}</Badge>}
                      {!isOn(p) && <Badge variant="secondary">{t("org_models.disabled")}</Badge>}
                    </div>
                    <p className="truncate font-mono text-[11px] text-muted-foreground">{String(p.body.base_url ?? "")}{secretLabel(p) && ` · ${secretLabel(p)}`}</p>
                  </div>
                </div>
              </ListRow>
              {deployments.map(deploymentRow)}
              {deployments.length === 0 && <li className="px-4 py-2.5 pl-14 text-xs text-muted-foreground">{t("org_models.graph.no_models_hint")}</li>}
            </ul>
          </div>
        );
      })}
      {orphans.length > 0 && <div className="overflow-hidden rounded-xl border border-dashed"><ul className="divide-y">{orphans.map(deploymentRow)}</ul></div>}

      <div className="mt-2 flex items-center gap-2">
        <h2 className="text-sm font-semibold">{t("org_models.skillsets")}</h2>
        <span className="text-xs text-muted-foreground">{t("org_models.graph.skillsets_hint")}</span>
        <Button size="sm" variant="outline" className="ml-auto" onClick={() => onAdd("skillset")} data-testid="add-skillset"><Plus className="size-3.5" />{t("org_models.add")}</Button>
      </div>
      <div className="overflow-hidden rounded-xl border bg-card">
        {skillsets.length === 0 ? <p className="px-4 py-3 text-sm text-muted-foreground">{t("org_models.none_yet")}</p> : (
          <ul className="divide-y">
            {skillsets.map((s) => {
              const users = graph.deploymentsUsing(s);
              return (
                <ListRow key={s.id} entity={s} selected={s.id === selectedId} onSelect={() => onSelect(s)}>
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{displayName(s)}</span>
                    <span className="font-mono text-xs text-muted-foreground">{s.slug}</span>
                    <span className={cn("ml-auto text-xs", users.length ? "text-muted-foreground" : "text-amber-600 dark:text-amber-400")}>
                      {users.length ? users.map((d) => d.slug).join(", ") : t("org_models.graph.skillset_unused")}
                    </span>
                  </div>
                </ListRow>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
}

/** Worker profiles, each with the chain it starts: image → runtime and role → model. */
export function ProfilesList({ graph, selectedId, onSelect, onAdd }: { graph: CatalogGraph; selectedId: string | null; onSelect: (e: CatalogEntity) => void; onAdd: () => void }) {
  const { t } = useTranslation();
  const profiles = graph.of("profile");
  const names = new Map<string, number>();
  for (const p of profiles) names.set(displayName(p), (names.get(displayName(p)) ?? 0) + 1);
  return (
    <div className="flex flex-col gap-3" data-testid="profiles-list">
      <div className="flex items-center gap-2">
        <h2 className="text-sm font-semibold">{t("org_models.profiles")}</h2>
        <span className="text-xs text-muted-foreground">{t("org_models.graph.profiles_hint")}</span>
        <Button size="sm" variant="outline" className="ml-auto" onClick={onAdd} data-testid="add-profile"><Plus className="size-3.5" />{t("org_models.add")}</Button>
      </div>
      <div className="overflow-hidden rounded-xl border bg-card">
        {profiles.length === 0 ? <p className="px-4 py-3 text-sm text-muted-foreground">{t("org_models.none_yet")}</p> : (
          <ul className="divide-y">
            {profiles.map((p) => {
              const image = graph.imageOf(p);
              const runtimes = graph.runtimesOf(p);
              const Icon = KIND_ICON.profile!;
              return (
                <ListRow key={p.id} entity={p} selected={p.id === selectedId} onSelect={() => onSelect(p)}>
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <Icon className="size-3.5 text-muted-foreground" />
                    <span className="font-medium text-foreground">{displayName(p)}</span>
                    <span className="font-mono text-[11px] text-muted-foreground">{p.slug} · v{p.version}</span>
                    {(names.get(displayName(p)) ?? 0) > 1 && <span className="flex items-center gap-1 text-[11px] text-amber-600 dark:text-amber-400"><Copy className="size-3" />{t("org_models.graph.same_name")}</span>}
                    {!isOn(p) && <Badge variant="secondary">{t("org_models.profile_not_ready")}</Badge>}
                  </div>
                  <div className="mt-1.5 flex flex-col gap-1 pl-5.5 text-xs text-muted-foreground">
                    {(runtimes.length ? runtimes : [null]).map((r, i) => (
                      <div key={r?.id ?? i} className={cn("flex min-w-0 flex-wrap items-center gap-1.5", r && !isOn(r) && "opacity-55")}>
                        <span className="font-mono">{image?.slug ?? text(p.body, "image") ?? "—"}</span>
                        <ArrowRight className="size-3" />
                        {r ? (
                          <>
                            <span>{r.slug}</span>
                            <RoleChip role={String(r.body.role ?? "")} />
                            <ArrowRight className="size-3" />
                            <span className="font-mono">{graph.deploymentOf(r)?.slug ?? "—"}</span>
                            {!isOn(r) && <span>· {t("org_models.graph.runtime_off")}</span>}
                          </>
                        ) : (
                          <span className="text-amber-600 dark:text-amber-400">{t("org_models.graph.no_runtime")}</span>
                        )}
                      </div>
                    ))}
                  </div>
                </ListRow>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
}

type Cell = "open" | "allowed" | "denied" | "closed";

/**
 * Who may run each profile, as a matrix. With no rule every profile runs
 * everywhere; the first allowing rule closes whatever it does not name, and
 * a deny is stronger than an allow -- said on the page, not only in the
 * rule dialog.
 */
export function AccessMatrix({ graph, org, repos, onAdd, onToggle, onDelete, scopeName }: { graph: CatalogGraph; org: OrgSummary | null; repos: RepoSummary[]; onAdd: () => void; onToggle: (e: CatalogEntity) => void; onDelete: (e: CatalogEntity) => void; scopeName: (rule: CatalogEntity) => string }) {
  const { t } = useTranslation();
  const rules = graph.of("assignment");
  const live = rules.filter(isOn);
  const profiles = graph.of("profile");
  const scope = (r: CatalogEntity) => (r.body.scope as { kind?: string; id?: string } | undefined) ?? {};
  const cell = (profile: CatalogEntity, repoId: string | null): Cell => {
    if (live.length === 0) return "open";
    const mine = live.filter((r) => text(r.body, "profile_id") === profile.slug && (scope(r).kind === "organization" || scope(r).kind === "subtree" || (repoId !== null && scope(r).id === repoId)));
    if (mine.some((r) => text(r.body, "effect") === "deny")) return "denied";
    if (mine.some((r) => text(r.body, "effect") === "allow")) return "allowed";
    return "closed";
  };
  const CELL: Record<Cell, { icon: typeof Lock; className: string }> = {
    open: { icon: LockOpen, className: "border-amber-500/40 text-amber-700 dark:text-amber-400" },
    allowed: { icon: CircleCheck, className: "border-emerald-500/40 text-emerald-600 dark:text-emerald-400" },
    denied: { icon: Ban, className: "border-destructive/40 text-destructive" },
    closed: { icon: Lock, className: "border-border text-muted-foreground" },
  };
  const chip = (c: Cell) => {
    const { icon: I, className } = CELL[c];
    return <span className={cn("inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 text-[11px] whitespace-nowrap", className)} data-cell={c}><I className="size-3" />{t(`org_models.graph.cell_${c}`)}</span>;
  };
  return (
    <div className="flex flex-col gap-4" data-testid="access-view">
      <div className={cn("flex items-center gap-3 rounded-xl border px-4 py-3", live.length ? "bg-card" : "border-amber-500/40 bg-amber-500/5")}>
        {live.length ? <Lock className="size-4 text-muted-foreground" /> : <LockOpen className="size-4 text-amber-500" />}
        <div className="min-w-0 flex-1">
          <p className="text-sm font-medium">{live.length ? t("org_models.graph.rules_active", { count: live.length }) : t("org_models.graph.no_rules")}</p>
          <p className="text-xs text-muted-foreground">{live.length ? t("org_models.closed_by_default") : t("org_models.graph.no_rules_hint")}</p>
        </div>
        <Button size="sm" variant="outline" onClick={onAdd} disabled={profiles.length === 0} title={profiles.length === 0 ? t("org_models.need_profile") : undefined} data-testid="add-assignment"><Plus className="size-3.5" />{t("org_models.graph.rule")}</Button>
      </div>
      <div className="overflow-x-auto rounded-xl border bg-card">
        <table className="w-full text-sm">
          <thead className="bg-muted/40 text-left text-[11px] text-muted-foreground">
            <tr>
              <th className="px-4 py-2.5 font-medium">{t("org_models.graph.matrix_profile")}</th>
              <th className="px-4 py-2.5 font-medium">{t("org_models.scope_org_named", { name: org?.name ?? "" })}</th>
              {repos.map((r) => <th key={r.id} className="px-4 py-2.5 font-mono font-medium">{r.path}</th>)}
            </tr>
          </thead>
          <tbody className="divide-y">
            {profiles.map((p) => (
              <tr key={p.id} data-testid={`access-row-${p.slug}`}>
                <td className="px-4 py-2.5">
                  <span className="flex flex-wrap items-center gap-2">
                    {displayName(p)}
                    {[...new Set(graph.runtimesOf(p).map((r) => roleOf(r)).filter(Boolean))].map((role) => <RoleChip key={role} role={role!} />)}
                  </span>
                </td>
                <td className="px-4 py-2.5">{chip(cell(p, null))}</td>
                {repos.map((r) => <td key={r.id} className="px-4 py-2.5">{chip(cell(p, r.id))}</td>)}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {rules.length > 0 && (
        <section>
          <h2 className="mb-2 text-sm font-semibold">{t("org_models.availability")}</h2>
          <div className="overflow-hidden rounded-xl border bg-card">
            <ul className="divide-y">
              {rules.map((e) => {
                const allow = text(e.body, "effect") === "allow";
                return (
                  <li key={e.id} className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 text-sm">
                    <div className="flex min-w-0 flex-wrap items-center gap-2">
                      <Badge variant={allow ? "default" : "destructive"}>{allow ? t("org_models.allow") : t("org_models.deny")}</Badge>
                      <span className="font-mono">{text(e.body, "profile_id")}</span>
                      <span className="text-muted-foreground">→ {scopeName(e)}</span>
                      {!isOn(e) && <Badge variant="secondary">{t("org_models.disabled")}</Badge>}
                    </div>
                    <div className="flex items-center gap-2">
                      <Button size="sm" variant="ghost" onClick={() => onToggle(e)}>{isOn(e) ? t("org_models.disable") : t("org_models.enable")}</Button>
                      <Button size="sm" variant="ghost" onClick={() => onDelete(e)}>{t("org_models.delete")}</Button>
                    </div>
                  </li>
                );
              })}
            </ul>
          </div>
        </section>
      )}
    </div>
  );
}

/** What no role reaches: candidates to switch off or delete. */
export function UnlinkedCard({ entities, onSelect }: { entities: CatalogEntity[]; onSelect: (e: CatalogEntity) => void }) {
  const { t } = useTranslation();
  if (entities.length === 0) return null;
  return (
    <aside className="flex flex-col gap-2 rounded-xl border bg-card p-4" data-testid="unlinked">
      <h3 className="text-sm font-semibold">{t("org_models.graph.unlinked_title")}</h3>
      <p className="text-xs text-muted-foreground">{t("org_models.graph.unlinked_hint")}</p>
      <ul className="mt-1 flex flex-col gap-1.5 text-sm">
        {entities.map((e) => (
          <li key={e.id} className="flex min-w-0 items-center gap-2">
            <EntityLink entity={e} onSelect={onSelect} mono={e.kind === "deployment"} />
            <span className="ml-auto shrink-0 text-[11px] text-muted-foreground">{t(`org_models.graph.kind_${e.kind}`, e.kind)}</span>
          </li>
        ))}
      </ul>
    </aside>
  );
}
