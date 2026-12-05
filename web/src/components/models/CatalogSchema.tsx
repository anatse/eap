import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, Box, Cloud, Cpu, Database, Layers, PowerOff, Workflow } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { CatalogEntity, CatalogKind } from "@/api";
import { cn } from "@/lib/utils";
import { type CatalogGraph, type DeploymentChecks, type Role, type RoleStatus, ROLES, displayName, isOn, roleOf } from "./catalogGraph";

export const KIND_ICON: Record<string, typeof Cpu> = {
  provider: Cloud,
  deployment: Cpu,
  runtime: Workflow,
  profile: Box,
  image: Layers,
  registry: Database,
};

export const ROLE_TONE: Record<Role, string> = {
  explore: "border-sky-500/60 text-sky-600 dark:text-sky-300",
  propose: "border-violet-500/60 text-violet-600 dark:text-violet-300",
  coding: "border-amber-500/60 text-amber-600 dark:text-amber-300",
  reviewer: "border-emerald-500/60 text-emerald-600 dark:text-emerald-300",
  supervisor: "border-teal-500/60 text-teal-600 dark:text-teal-300",
};

export function RoleChip({ role, dim }: { role: string; dim?: boolean }) {
  return (
    <span className={cn("rounded border px-1.5 font-mono text-[10px] leading-4", ROLE_TONE[role as Role] ?? "border-border text-muted-foreground", dim && "opacity-50")}>
      {role}
    </span>
  );
}

/** First index of each entity in a list, for ordering the next column after the previous one. */
function firstIndex<T>(items: T[], keyOf: (item: T) => string | undefined): Map<string, number> {
  const out = new Map<string, number>();
  items.forEach((item, i) => {
    const key = keyOf(item);
    if (key && !out.has(key)) out.set(key, i);
  });
  return out;
}

const byIndex = (index: Map<string, number>) => (a: CatalogEntity, b: CatalogEntity) => (index.get(a.id) ?? 1e9) - (index.get(b.id) ?? 1e9) || a.slug.localeCompare(b.slug);

export function RoleCards({ statuses, onPick }: { statuses: RoleStatus[]; onPick: (status: RoleStatus) => void }) {
  const { t } = useTranslation();
  return (
    <div className="grid gap-3 md:grid-cols-3" data-testid="role-cards">
      {statuses.map((s) => {
        const ok = s.state === "ok";
        return (
          <button
            key={s.role}
            type="button"
            onClick={() => onPick(s)}
            data-testid={`role-card-${s.role}`}
            data-state={s.state}
            className={cn(
              "flex flex-col gap-2.5 rounded-xl border bg-card px-4 py-3.5 text-left transition-colors hover:border-foreground/25",
              !ok && "border-destructive/40",
            )}
          >
            <div className="flex w-full items-center gap-2">
              <span className="font-mono text-sm font-semibold">{s.role}</span>
              <span
                className={cn(
                  "ml-auto flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-medium",
                  ok ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" : "bg-destructive/10 text-destructive",
                )}
              >
                <span className={cn("size-1.5 rounded-full", ok ? "bg-emerald-500" : "bg-destructive")} />
                {t(`org_models.graph.role_state_${s.state}`)}
              </span>
            </div>
            <p className="text-xs text-muted-foreground">{t(`org_models.graph.role_about_${s.role}`)}</p>
            <div className="flex w-full flex-col gap-1 border-t pt-2.5 text-xs">
              {s.state === "none" ? (
                <>
                  <span className="flex items-center gap-2 text-destructive">
                    <PowerOff className="size-3.5" />
                    {t("org_models.graph.no_enabled_runtime")}
                  </span>
                  {s.disabled > 0 && <span className="pl-5.5 text-muted-foreground">{t("org_models.graph.runtimes_off", { count: s.disabled })}</span>}
                </>
              ) : (
                <>
                  <span className="flex min-w-0 items-center gap-2">
                    <Cpu className="size-3.5 shrink-0 text-muted-foreground" />
                    <span className="truncate font-mono">{s.deployment?.slug ?? "—"}</span>
                  </span>
                  <span className="flex min-w-0 items-center gap-2">
                    <Box className="size-3.5 shrink-0 text-muted-foreground" />
                    <span className="truncate">{s.profile ? displayName(s.profile) : "—"}</span>
                  </span>
                  {s.state === "broken" && s.reason && <span className="text-destructive">{t(`org_models.graph.break_${s.reason}`)}</span>}
                </>
              )}
            </div>
            {!ok && (
              <span className="flex items-center gap-1 text-xs font-medium text-sky-600 dark:text-sky-400">
                {t(s.state === "none" && s.disabled > 0 ? "org_models.graph.pick_runtime" : "org_models.graph.show_chain")}
                <ArrowRight className="size-3" />
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

interface Edge {
  from: string;
  to: string;
  on: boolean;
}

/**
 * Four columns -- providers with their models, runtimes, worker profiles,
 * registries with their images -- and the references between them drawn as
 * lines. Containment (a model in its provider, an image in its registry) is
 * a box, not a line, so only the three many-to-many hops are drawn.
 */
export function CatalogSchema({
  graph,
  checks,
  selectedId,
  lit,
  onSelect,
  onAdd,
}: {
  graph: CatalogGraph;
  checks: DeploymentChecks;
  selectedId: string | null;
  lit: Set<string>;
  onSelect: (entity: CatalogEntity) => void;
  onAdd: (kind: CatalogKind) => void;
}) {
  const { t } = useTranslation();
  const [showSpare, setShowSpare] = useState(false);

  const layout = useMemo(() => {
    const roleOrder = (r: CatalogEntity) => ROLES.indexOf(roleOf(r) ?? "coding") * 2 + (isOn(r) ? 0 : 1);
    const runtimes = [...graph.of("runtime")].sort((a, b) => roleOrder(a) - roleOrder(b) || a.slug.localeCompare(b.slug));
    const profileIndex = firstIndex(runtimes, (r) => graph.profileOf(r)?.id);
    const profiles = [...graph.of("profile")].sort(byIndex(profileIndex));
    const deploymentIndex = firstIndex(runtimes, (r) => graph.deploymentOf(r)?.id);
    const providers = [...graph.of("provider")]
      .map((p) => ({ provider: p, deployments: graph.deploymentsOf(p).sort(byIndex(deploymentIndex)) }))
      .sort((a, b) => Math.min(...a.deployments.map((d) => deploymentIndex.get(d.id) ?? 1e9), 1e9) - Math.min(...b.deployments.map((d) => deploymentIndex.get(d.id) ?? 1e9), 1e9));
    const orphanDeployments = graph.of("deployment").filter((d) => !graph.providerOf(d));
    const imageIndex = firstIndex(profiles, (p) => graph.imageOf(p)?.id);
    const registries = [...graph.of("registry")]
      .map((r) => {
        const images = graph.imagesIn(r).sort(byIndex(imageIndex));
        return { registry: r, used: images.filter((i) => graph.profilesUsing(i).length > 0), spare: images.filter((i) => graph.profilesUsing(i).length === 0) };
      })
      .sort((a, b) => Math.min(...a.used.map((i) => imageIndex.get(i.id) ?? 1e9), 1e9) - Math.min(...b.used.map((i) => imageIndex.get(i.id) ?? 1e9), 1e9));
    const edges: Edge[] = [];
    for (const r of runtimes) {
      const d = graph.deploymentOf(r);
      const p = graph.profileOf(r);
      if (d) edges.push({ from: d.id, to: r.id, on: isOn(r) && isOn(d) });
      if (p) edges.push({ from: r.id, to: p.id, on: isOn(r) && isOn(p) });
    }
    for (const p of profiles) {
      const i = graph.imageOf(p);
      if (i) edges.push({ from: p.id, to: i.id, on: isOn(p) });
    }
    return { runtimes, profiles, providers, orphanDeployments, registries, edges };
  }, [graph]);

  const container = useRef<HTMLDivElement>(null);
  const nodes = useRef(new Map<string, HTMLElement>());
  const [paths, setPaths] = useState<{ d: string; tone: "lit" | "on" | "off"; key: string }[]>([]);
  const [size, setSize] = useState({ w: 0, h: 0 });

  useLayoutEffect(() => {
    const box = container.current;
    if (!box) return;
    const measure = () => {
      const origin = box.getBoundingClientRect();
      setSize({ w: origin.width, h: origin.height });
      const next: typeof paths = [];
      for (const edge of layout.edges) {
        const a = nodes.current.get(edge.from)?.getBoundingClientRect();
        const b = nodes.current.get(edge.to)?.getBoundingClientRect();
        if (!a || !b) continue;
        const x1 = a.right - origin.left;
        const y1 = a.top + a.height / 2 - origin.top;
        const x2 = b.left - origin.left;
        const y2 = b.top + b.height / 2 - origin.top;
        const dx = Math.max(16, (x2 - x1) / 2);
        const tone = lit.has(edge.from) && lit.has(edge.to) && selectedId ? "lit" : edge.on ? "on" : "off";
        next.push({ key: `${edge.from}-${edge.to}`, d: `M${x1} ${y1} C${x1 + dx} ${y1} ${x2 - dx} ${y2} ${x2} ${y2}`, tone });
      }
      // Lit lines last, so they are drawn over the rest.
      next.sort((p, q) => ["off", "on", "lit"].indexOf(p.tone) - ["off", "on", "lit"].indexOf(q.tone));
      setPaths(next);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [layout, lit, selectedId, showSpare]);

  const node = (entity: CatalogEntity, meta: React.ReactNode, opts: { warn?: boolean; role?: string } = {}) => {
    const Icon = KIND_ICON[entity.kind] ?? Box;
    const selected = entity.id === selectedId;
    const inPath = lit.has(entity.id) && selectedId !== null;
    return (
      <button
        key={entity.id}
        type="button"
        ref={(el) => {
          if (el) nodes.current.set(entity.id, el);
          else nodes.current.delete(entity.id);
        }}
        onClick={() => onSelect(entity)}
        aria-pressed={selected}
        data-testid={`schema-node-${entity.kind}-${entity.slug}`}
        title={entity.slug}
        className={cn(
          "relative z-10 flex w-full min-w-0 flex-col gap-1 rounded-lg border bg-card px-3 py-2 text-left transition-[border-color,box-shadow,opacity]",
          "hover:border-foreground/30",
          !isOn(entity) && "opacity-55",
          inPath && "border-emerald-500/70",
          selected && "border-emerald-500 ring-2 ring-emerald-500/25",
          opts.warn && !inPath && "border-destructive/50",
        )}
      >
        <span className="flex min-w-0 items-center gap-2">
          <Icon className={cn("size-3.5 shrink-0", inPath ? "text-emerald-500" : "text-muted-foreground")} />
          <span className="truncate text-[13px] font-medium">{displayName(entity)}</span>
          {opts.warn && <span className="ml-auto size-1.5 shrink-0 rounded-full bg-destructive" />}
        </span>
        <span className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground">
          {opts.role && <RoleChip role={opts.role} />}
          <span className="truncate">{meta}</span>
        </span>
      </button>
    );
  };

  const group = (key: string, entity: CatalogEntity | null, label: React.ReactNode, children: React.ReactNode, off?: boolean) => {
    const Icon = entity ? (KIND_ICON[entity.kind] ?? Box) : Box;
    const selected = entity?.id === selectedId;
    return (
      <div key={key} className={cn("flex flex-col gap-2 rounded-xl border p-2", off ? "border-dashed" : "border-border", selected && "border-emerald-500")}>
        {entity ? (
          <button
            type="button"
            onClick={() => onSelect(entity)}
            aria-pressed={selected}
            data-testid={`schema-node-${entity.kind}-${entity.slug}`}
            className="flex min-w-0 items-center gap-1.5 px-1 text-left text-[11px] font-medium text-muted-foreground hover:text-foreground"
          >
            <Icon className="size-3 shrink-0" />
            {label}
          </button>
        ) : (
          <span className="px-1 text-[11px] text-muted-foreground">{label}</span>
        )}
        {children}
      </div>
    );
  };

  const deploymentMeta = (d: CatalogEntity) => {
    const used = graph.runtimesOf(d).length;
    return [
      String(d.body.gateway_mode ?? "shadow"),
      checks.ready(d) ? t("org_models.graph.verified") : t("org_models.graph.not_verified"),
      used ? t("org_models.graph.runtimes_count", { count: used }) : t("org_models.graph.unused"),
    ].join(" · ");
  };

  const column = (title: string, count: string, kind: CatalogKind | null, children: React.ReactNode) => (
    <div className="flex min-w-0 flex-col gap-2">
      <div className="flex items-center gap-2 px-1 text-[10px] font-semibold tracking-wider text-muted-foreground uppercase">
        {title}
        <span className="font-normal">{count}</span>
        {kind && (
          <button type="button" onClick={() => onAdd(kind)} className="ml-auto rounded px-1 font-normal normal-case hover:text-foreground" data-testid={`schema-add-${kind}`}>
            + {t("org_models.add")}
          </button>
        )}
      </div>
      {children}
    </div>
  );

  const empty = <p className="rounded-lg border border-dashed px-3 py-2 text-xs text-muted-foreground">{t("org_models.none_yet")}</p>;
  const sparesTotal = layout.registries.reduce((n, r) => n + r.spare.length, 0);

  return (
    <div className="relative" ref={container} data-testid="catalog-schema">
      <svg className="pointer-events-none absolute inset-0 z-0" width={size.w} height={size.h} aria-hidden>
        {paths.map((p) => (
          <path
            key={p.key}
            d={p.d}
            fill="none"
            strokeLinecap="round"
            strokeWidth={p.tone === "lit" ? 2 : 1.25}
            strokeDasharray={p.tone === "off" ? "3 4" : undefined}
            className={p.tone === "lit" ? "stroke-emerald-500" : p.tone === "on" ? "stroke-muted-foreground/60" : "stroke-muted-foreground/25"}
          />
        ))}
      </svg>
      <div className="grid grid-cols-4 gap-x-12">
        {column(t("org_models.graph.col_models"), `${layout.providers.length} · ${graph.of("deployment").length}`, "deployment", (
          <>
            {layout.providers.map(({ provider, deployments }) =>
              group(
                provider.id,
                provider,
                <>
                  <span className="truncate">{displayName(provider)}</span>
                  {provider.body.external === true && <span className="text-destructive">{t("org_models.external")}</span>}
                  {!isOn(provider) && <span>· {t("org_models.graph.off")}</span>}
                </>,
                deployments.length ? deployments.map((d) => node(d, deploymentMeta(d), { warn: !isOn(provider) || (isOn(d) && !checks.ready(d)) })) : <span className="px-1 pb-1 text-xs text-muted-foreground">{t("org_models.graph.no_models")}</span>,
                !isOn(provider),
              ),
            )}
            {layout.orphanDeployments.map((d) => node(d, t("org_models.graph.provider_missing"), { warn: true }))}
            {layout.providers.length === 0 && empty}
          </>
        ))}
        {column(t("org_models.graph.col_runtimes"), String(layout.runtimes.length), "runtime", (
          <>
            {layout.runtimes.map((r) => node(r, `v${r.version} · ${isOn(r) ? t("org_models.graph.on") : t("org_models.graph.off")}`, { role: String(r.body.role ?? "") }))}
            {layout.runtimes.length === 0 && empty}
          </>
        ))}
        {column(t("org_models.graph.col_profiles"), String(layout.profiles.length), "profile", (
          <>
            {layout.profiles.map((p) => node(p, `${p.slug} · v${p.version}${isOn(p) ? "" : ` · ${t("org_models.profile_not_ready")}`}`, { warn: !graph.imageOf(p) }))}
            {layout.profiles.length === 0 && empty}
          </>
        ))}
        {column(t("org_models.graph.col_images"), `${layout.registries.length} · ${graph.of("image").length}`, null, (
          <>
            {layout.registries.map(({ registry, used, spare }) =>
              group(
                registry.id,
                registry,
                <>
                  <span className="truncate">{displayName(registry)}</span>
                  <span className="truncate font-normal">{String(registry.body.url ?? "").replace(/^https?:\/\//, "")}</span>
                </>,
                <>
                  {used.map((i) => node(i, `${(i.body.stack_tags as string[] | undefined)?.length ?? 0} ${t("org_models.graph.stacks")} · ${String(i.body.reference ?? "").split("@sha256:")[1]?.slice(0, 8) ?? ""}`))}
                  {showSpare && spare.map((i) => node(i, t("org_models.graph.no_profiles")))}
                </>,
                !isOn(registry),
              ),
            )}
            {sparesTotal > 0 && (
              <button type="button" onClick={() => setShowSpare((v) => !v)} className="rounded-lg border border-dashed px-3 py-2 text-left text-xs text-muted-foreground hover:text-foreground">
                {showSpare ? t("org_models.graph.hide_spare") : t("org_models.graph.show_spare", { count: sparesTotal })}
              </button>
            )}
            {layout.registries.length === 0 && empty}
          </>
        ))}
      </div>
    </div>
  );
}
