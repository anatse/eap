import type { CatalogEntity, CatalogKind } from "@/api";

/**
 * The relations between an organization's catalog entities, as the
 * controller follows them when it dispatches a run: a runtime binds a role
 * to a deployment (which names its provider and, optionally, a skill set)
 * and to a worker profile (which names its image, which lives in a
 * registry). Pure: the same entities always give the same graph, so the
 * schema, the panels and the role cards all read one answer.
 *
 * User report: the Models page listed nine kinds of entity one after
 * another with every reference written as text, so "which model does the
 * coding role use, and does it work?" had no answer on the page.
 */

export const ROLES = ["explore", "propose", "coding", "reviewer", "supervisor"] as const;
export type Role = (typeof ROLES)[number];

const text = (body: Record<string, unknown>, key: string): string => (typeof body[key] === "string" ? (body[key] as string) : "");
const flag = (body: Record<string, unknown>, key: string): boolean => body[key] === true;

export function isDeleted(entity: CatalogEntity): boolean {
  return flag(entity.body, "deleted");
}

/** A provider, deployment, runtime, registry or assignment is on when `enabled`; a profile when `ready`. */
export function isOn(entity: CatalogEntity): boolean {
  if (entity.kind === "profile") return flag(entity.body, "ready");
  if (entity.kind === "skillset" || entity.kind === "image") return true;
  return flag(entity.body, "enabled");
}

export function displayName(entity: CatalogEntity): string {
  return text(entity.body, "display_name") || entity.slug;
}

export function roleOf(runtime: CatalogEntity): Role | null {
  const role = text(runtime.body, "role");
  return (ROLES as readonly string[]).includes(role) ? (role as Role) : null;
}

export interface CatalogGraph {
  of: (kind: CatalogKind) => CatalogEntity[];
  byId: Map<string, CatalogEntity>;
  providerOf: (deployment: CatalogEntity) => CatalogEntity | undefined;
  skillsetOf: (deployment: CatalogEntity) => CatalogEntity | undefined;
  deploymentOf: (runtime: CatalogEntity) => CatalogEntity | undefined;
  profileOf: (runtime: CatalogEntity) => CatalogEntity | undefined;
  imageOf: (profile: CatalogEntity) => CatalogEntity | undefined;
  registryOf: (image: CatalogEntity) => CatalogEntity | undefined;
  deploymentsOf: (provider: CatalogEntity) => CatalogEntity[];
  deploymentsUsing: (skillset: CatalogEntity) => CatalogEntity[];
  runtimesOf: (entity: CatalogEntity) => CatalogEntity[];
  profilesUsing: (image: CatalogEntity) => CatalogEntity[];
  imagesIn: (registry: CatalogEntity) => CatalogEntity[];
  assignmentsOf: (profile: CatalogEntity) => CatalogEntity[];
}

export function buildGraph(entities: CatalogEntity[]): CatalogGraph {
  const live = entities.filter((e) => !isDeleted(e));
  const byKind = new Map<CatalogKind, CatalogEntity[]>();
  for (const e of live) byKind.set(e.kind, [...(byKind.get(e.kind) ?? []), e]);
  const of = (kind: CatalogKind) => byKind.get(kind) ?? [];
  const slugIndex = new Map<string, CatalogEntity>();
  for (const e of live) slugIndex.set(`${e.kind}:${e.slug}`, e);
  const find = (kind: CatalogKind, slug: string) => (slug ? slugIndex.get(`${kind}:${slug}`) : undefined);
  const skillSetSlug = (deployment: CatalogEntity) => (deployment.body.skills as { set?: string } | null | undefined)?.set ?? "";

  return {
    of,
    byId: new Map(live.map((e) => [e.id, e])),
    providerOf: (d) => find("provider", text(d.body, "provider")),
    skillsetOf: (d) => find("skillset", skillSetSlug(d)),
    deploymentOf: (r) => find("deployment", text(r.body, "deployment")),
    profileOf: (r) => find("profile", text(r.body, "profile_id")),
    imageOf: (p) => find("image", text(p.body, "image")),
    registryOf: (i) => find("registry", text(i.body, "registry")),
    deploymentsOf: (p) => of("deployment").filter((d) => text(d.body, "provider") === p.slug),
    deploymentsUsing: (s) => of("deployment").filter((d) => skillSetSlug(d) === s.slug),
    runtimesOf: (e) =>
      of("runtime").filter((r) => (e.kind === "deployment" ? text(r.body, "deployment") === e.slug : e.kind === "profile" ? text(r.body, "profile_id") === e.slug : false)),
    profilesUsing: (i) => of("profile").filter((p) => text(p.body, "image") === i.slug),
    imagesIn: (r) => of("image").filter((i) => text(i.body, "registry") === r.slug),
    assignmentsOf: (p) => of("assignment").filter((a) => text(a.body, "profile_id") === p.slug),
  };
}

/** What the page knows about a deployment beyond its body: the standing verification and the role admissions. */
export interface DeploymentChecks {
  ready: (deployment: CatalogEntity) => boolean;
  admitted: (deployment: CatalogEntity, role: "propose" | "coding") => boolean;
}

export type BreakReason =
  | "deployment_missing"
  | "deployment_off"
  | "provider_off"
  | "not_verified"
  | "not_admitted"
  | "profile_missing"
  | "profile_not_ready";

export interface RoleStatus {
  role: Role;
  /** `ok`: some enabled runtime has a whole chain; `broken`: enabled runtimes exist, none whole; `none`: no enabled runtime. */
  state: "ok" | "broken" | "none";
  runtime?: CatalogEntity;
  deployment?: CatalogEntity;
  profile?: CatalogEntity;
  reason?: BreakReason;
  /** Runtimes of this role that are switched off. */
  disabled: number;
}

/** Why a runtime's chain cannot serve its role, or null when it can. Mirrors what the controller's catalog leaves out. */
export function chainBreak(graph: CatalogGraph, runtime: CatalogEntity, checks: DeploymentChecks): BreakReason | null {
  const deployment = graph.deploymentOf(runtime);
  if (!deployment) return "deployment_missing";
  if (!isOn(deployment)) return "deployment_off";
  const provider = graph.providerOf(deployment);
  if (!provider || !isOn(provider)) return "provider_off";
  if (!checks.ready(deployment)) return "not_verified";
  const role = roleOf(runtime);
  if ((role === "propose" || role === "coding") && !checks.admitted(deployment, role)) return "not_admitted";
  const profile = graph.profileOf(runtime);
  if (!profile) return "profile_missing";
  if (!isOn(profile)) return "profile_not_ready";
  return null;
}

export function roleStatus(graph: CatalogGraph, role: Role, checks: DeploymentChecks): RoleStatus {
  const runtimes = graph.of("runtime").filter((r) => roleOf(r) === role);
  const enabled = runtimes.filter(isOn);
  const disabled = runtimes.length - enabled.length;
  const pick = (runtime: CatalogEntity) => ({ runtime, deployment: graph.deploymentOf(runtime), profile: graph.profileOf(runtime) });
  const whole = enabled.find((r) => chainBreak(graph, r, checks) === null);
  if (whole) return { role, state: "ok", disabled, ...pick(whole) };
  if (enabled.length > 0) return { role, state: "broken", disabled, reason: chainBreak(graph, enabled[0]!, checks) ?? undefined, ...pick(enabled[0]!) };
  return { role, state: "none", disabled };
}

/** Entities nothing refers to and that refer to nothing a role uses: candidates to switch off or delete. */
export function unlinked(graph: CatalogGraph): CatalogEntity[] {
  return [
    ...graph.of("deployment").filter((d) => graph.runtimesOf(d).length === 0),
    ...graph.of("provider").filter((p) => graph.deploymentsOf(p).length === 0),
    ...graph.of("skillset").filter((s) => graph.deploymentsUsing(s).length === 0),
    ...graph.of("profile").filter((p) => graph.runtimesOf(p).length === 0),
    ...graph.of("image").filter((i) => graph.profilesUsing(i).length === 0),
  ];
}

/**
 * The entities on the selected entity's chain: everything it reaches
 * towards the provider and everything it reaches towards the registry,
 * without turning back -- selecting a deployment lights its provider and
 * the runtimes, profiles and images behind them, not the other
 * deployments those runtimes' profiles happen to share an image with.
 */
export function lineage(graph: CatalogGraph, selected: CatalogEntity): Set<string> {
  const out = new Set<string>([selected.id]);
  const add = (e: CatalogEntity | undefined) => {
    if (e) out.add(e.id);
    return e;
  };
  // Towards the provider.
  const upFromRuntime = (r: CatalogEntity) => {
    const d = add(graph.deploymentOf(r));
    if (d) {
      add(graph.providerOf(d));
      add(graph.skillsetOf(d));
    }
  };
  // Towards the registry.
  const downFromRuntime = (r: CatalogEntity) => {
    const p = add(graph.profileOf(r));
    const i = p && add(graph.imageOf(p));
    if (i) add(graph.registryOf(i));
  };
  const behindProfile = (p: CatalogEntity) => {
    add(p);
    for (const r of graph.runtimesOf(p)) {
      add(r);
      upFromRuntime(r);
    }
  };
  const behindDeployment = (d: CatalogEntity) => {
    add(d);
    for (const r of graph.runtimesOf(d)) {
      add(r);
      downFromRuntime(r);
    }
  };
  switch (selected.kind) {
    case "provider":
      graph.deploymentsOf(selected).forEach(behindDeployment);
      break;
    case "skillset":
      for (const d of graph.deploymentsUsing(selected)) {
        add(graph.providerOf(d));
        behindDeployment(d);
      }
      break;
    case "deployment":
      add(graph.providerOf(selected));
      add(graph.skillsetOf(selected));
      behindDeployment(selected);
      break;
    case "runtime":
      upFromRuntime(selected);
      downFromRuntime(selected);
      break;
    case "profile": {
      const i = add(graph.imageOf(selected));
      if (i) add(graph.registryOf(i));
      behindProfile(selected);
      break;
    }
    case "image":
      add(graph.registryOf(selected));
      graph.profilesUsing(selected).forEach(behindProfile);
      break;
    case "registry":
      for (const i of graph.imagesIn(selected)) {
        add(i);
        graph.profilesUsing(i).forEach(behindProfile);
      }
      break;
    default:
      break;
  }
  return out;
}

const GENERIC_WORDS = new Set(["coding", "coder", "worker", "explore", "explorer", "propose", "runtime", "openai", "compatible", "model", "provider", "platform", "default", "local", "dev", "svc", "demo"]);
const words = (slug: string) => slug.toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length >= 3 && !GENERIC_WORDS.has(w) && !/^\d+$/.test(w));

/**
 * A word of another model or provider in a runtime's slug that its own model and provider do not have: the name says one model and
 * the runtime calls another (live case: `…-coding-qwen-propose` runs on `deepseek-v4-flash`). Slugs are fixed once created, so a
 * runtime moved to another deployment keeps the old model's name.
 */
export function misleadingWord(graph: CatalogGraph, runtime: CatalogEntity): string | null {
  const deployment = graph.deploymentOf(runtime);
  if (!deployment) return null;
  const own = new Set([...words(deployment.slug), ...words(graph.providerOf(deployment)?.slug ?? "")]);
  const others = new Set<string>();
  for (const d of graph.of("deployment")) if (d.id !== deployment.id) for (const w of words(d.slug)) if (!own.has(w)) others.add(w);
  for (const p of graph.of("provider")) for (const w of words(p.slug)) if (!own.has(w)) others.add(w);
  return words(runtime.slug).find((w) => others.has(w)) ?? null;
}
