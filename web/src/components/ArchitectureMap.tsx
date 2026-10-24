import { useEffect, useMemo, useState } from "react";
import { ArrowLeft, ArrowRight, Blocks, Cloud, Lock, Network, Package } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ArchitectureDiagramNodeInfo, ArchitectureElementInfo, ArchitectureRelationInfo } from "@/api";
import { cn } from "@/lib/utils";

/**
 * The architecture page's main view, built for reading rather than for
 * completeness at a glance. User report: the mermaid graph with a
 * snake_case label on every edge, followed by one card per element that
 * listed every relation twice (once at each end), was "many blocks, many
 * letters, impossible to understand".
 *
 * So: elements sit in plain groups (a system with its own parts, other
 * parts, external systems) as quiet tiles with no edges drawn at all.
 * Picking one tile is the way to read relations: its neighbours stay
 * lit, the rest dim, and the side panel says in two short lists what it
 * talks to and what talks to it -- each relation once, from the selected
 * element's point of view. The full graph is still on the page, folded.
 */

const KIND_STYLE: Record<ArchitectureElementInfo["kind"], { icon: typeof Network; tint: string }> = {
  system: { icon: Network, tint: "text-sky-600 dark:text-sky-300 bg-sky-500/10" },
  container: { icon: Package, tint: "text-amber-600 dark:text-amber-300 bg-amber-500/10" },
  component: { icon: Blocks, tint: "text-violet-600 dark:text-violet-300 bg-violet-500/10" },
  external_system: { icon: Cloud, tint: "text-emerald-600 dark:text-emerald-300 bg-emerald-500/10" },
};

/** `ManagedAgentController` may wrap as `ManagedAgent·Controller`, never mid-word. */
function Breakable({ name }: { name: string }) {
  const parts = name.split(/(?<=[a-z0-9])(?=[A-Z])|(?<=[-_./])/);
  return (
    <>
      {parts.map((part, i) => (
        <span key={i}>
          {i > 0 && <wbr />}
          {part}
        </span>
      ))}
    </>
  );
}

/** `verifies_tokens_via` reads as "verifies tokens via". */
function humanVerb(kind: string | null): string {
  return (kind ?? "").replace(/[_-]+/g, " ").trim();
}

function endpoint(relation: ArchitectureRelationInfo): string | null {
  if (!relation.protocol && !relation.port) return null;
  return `${relation.protocol ?? ""}${relation.port ? `${relation.protocol ? ":" : ""}${relation.port}` : ""}`;
}

interface Group {
  key: string;
  title: string;
  /** The system this group stands for, when it is one. */
  owner?: ArchitectureElementInfo;
  members: ArchitectureElementInfo[];
}

export function ArchitectureMap({
  elements,
  relations,
  nodes,
}: {
  elements: ArchitectureElementInfo[];
  relations: ArchitectureRelationInfo[];
  nodes: ArchitectureDiagramNodeInfo[];
}) {
  const { t } = useTranslation();

  const degree = useMemo(() => {
    const counts = new Map<string, number>();
    for (const r of relations) {
      counts.set(r.from, (counts.get(r.from) ?? 0) + 1);
      counts.set(r.to, (counts.get(r.to) ?? 0) + 1);
    }
    return counts;
  }, [relations]);

  // Opens on the busiest element: the one a reader most likely came for.
  const [selected, setSelected] = useState<string | null>(() => {
    let best: string | null = null;
    for (const e of elements) if (best === null || (degree.get(e.name) ?? 0) > (degree.get(best) ?? 0)) best = e.name;
    return best;
  });

  // A click on a node of the folded graph (its href is `#arch-node-<id>`)
  // selects that element here instead of scrolling to a card.
  useEffect(() => {
    const byAnchor = new Map(nodes.map((n) => [`#arch-node-${n.id}`, n.element_name]));
    const sync = () => {
      const name = byAnchor.get(window.location.hash);
      if (name) setSelected(name);
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, [nodes]);

  const groups: Group[] = useMemo(() => {
    const systems = elements.filter((e) => e.kind === "system");
    const childrenOf = (name: string) => elements.filter((e) => e.parent === name && e.kind !== "external_system");
    const result: Group[] = [];
    const placed = new Set<string>();
    for (const system of systems) {
      const members = childrenOf(system.name);
      if (members.length === 0) continue;
      result.push({ key: `system:${system.name}`, title: system.name, owner: system, members });
      placed.add(system.name);
      members.forEach((m) => placed.add(m.name));
    }
    const internal = elements.filter((e) => e.kind !== "external_system" && !placed.has(e.name));
    if (internal.length) result.push({ key: "internal", title: t("repo_architecture_page.group_internal"), members: internal });
    const external = elements.filter((e) => e.kind === "external_system");
    if (external.length) result.push({ key: "external", title: t("repo_architecture_page.group_external"), members: external });
    return result;
  }, [elements, t]);

  const outgoing = relations.filter((r) => r.from === selected);
  const incoming = relations.filter((r) => r.to === selected);
  const neighbours = new Set([...outgoing.map((r) => r.to), ...incoming.map((r) => r.from)]);
  const current = elements.find((e) => e.name === selected) ?? null;
  const anchorOf = new Map(nodes.map((n) => [n.element_name, `arch-node-${n.id}`]));

  return (
    <div className="flex flex-col gap-4 lg:flex-row lg:items-start">
      <div className="flex min-w-0 flex-1 flex-col gap-4">
        <p className="text-xs text-muted-foreground">
          {t("repo_architecture_page.summary", { elements: elements.length, relations: relations.length })}
          {" · "}
          {t("repo_architecture_page.pick_hint")}
        </p>
        {groups.map((group) => (
          <section
            key={group.key}
            className={cn("rounded-xl border p-3", group.owner ? "border-sky-500/30 bg-sky-500/[0.03]" : "border-dashed")}
          >
            <h3 className="mb-2 flex items-center gap-2 px-1 text-xs font-medium text-muted-foreground">
              {group.owner ? (
                <button
                  type="button"
                  onClick={() => setSelected(group.owner!.name)}
                  className={cn("flex items-center gap-1.5 hover:text-foreground", selected === group.owner.name && "text-foreground")}
                >
                  <Network className="size-3.5 text-sky-500" />
                  {group.title}
                  <span className="font-normal text-muted-foreground/70">· {t("repo_architecture_page.kind_system")}</span>
                </button>
              ) : (
                group.title
              )}
            </h3>
            <div className="grid grid-cols-[repeat(auto-fill,minmax(11rem,1fr))] gap-2">
              {group.members.map((element) => {
                const { icon: KindIcon, tint } = KIND_STYLE[element.kind];
                const isSelected = element.name === selected;
                const isNeighbour = neighbours.has(element.name);
                const direction = outgoing.some((r) => r.to === element.name) ? "out" : incoming.some((r) => r.from === element.name) ? "in" : null;
                return (
                  <button
                    key={element.name}
                    id={anchorOf.get(element.name)}
                    type="button"
                    onClick={() => setSelected(element.name)}
                    aria-pressed={isSelected}
                    data-testid="arch-tile"
                    className={cn(
                      "flex scroll-mt-20 items-center gap-2.5 rounded-lg border bg-card px-3 py-2.5 text-left transition-[opacity,box-shadow,border-color]",
                      isSelected && "border-primary ring-2 ring-primary/30",
                      !isSelected && selected && !isNeighbour && "opacity-35",
                      !isSelected && isNeighbour && "border-foreground/25",
                    )}
                  >
                    <span className={cn("flex size-7 shrink-0 items-center justify-center rounded-md", tint)}>
                      <KindIcon className="size-3.5" />
                    </span>
                    <span className="min-w-0 flex-1 text-sm leading-snug font-medium break-words"><Breakable name={element.name} /></span>
                    {direction === "out" && <ArrowRight className="size-3.5 shrink-0 text-muted-foreground" aria-label={t("repo_architecture_page.outgoing")} />}
                    {direction === "in" && <ArrowLeft className="size-3.5 shrink-0 text-muted-foreground" aria-label={t("repo_architecture_page.incoming")} />}
                  </button>
                );
              })}
            </div>
          </section>
        ))}
      </div>

      {current && (
        <aside className="flex flex-col gap-3 rounded-xl border bg-card p-4 lg:sticky lg:top-16 lg:w-[22rem] lg:shrink-0" data-testid="arch-detail">
          <div className="flex items-center gap-2.5">
            {(() => {
              const { icon: KindIcon, tint } = KIND_STYLE[current.kind];
              return (
                <span className={cn("flex size-8 shrink-0 items-center justify-center rounded-lg", tint)}>
                  <KindIcon className="size-4" />
                </span>
              );
            })()}
            <div className="min-w-0">
              <p className="font-heading text-base font-semibold break-words"><Breakable name={current.name} /></p>
              <p className="text-xs text-muted-foreground">
                {t(`repo_architecture_page.kind_${current.kind}`)}
                {current.parent && ` · ${t("repo_architecture_page.in")} ${current.parent}`}
              </p>
            </div>
          </div>

          {current.bindings.length > 0 && (
            <div className="flex flex-col gap-1 text-xs">
              <p className="text-muted-foreground">{t("repo_architecture_page.code_location")}</p>
              {current.bindings.map((binding, i) =>
                binding.visible ? (
                  <p key={i} className="truncate font-mono">
                    {binding.repo}
                    {binding.path_glob && <span className="text-muted-foreground"> {binding.path_glob}</span>}
                  </p>
                ) : (
                  <p key={i} className="flex items-center gap-1.5 text-muted-foreground">
                    <Lock className="size-3" />
                    {t("repo_architecture_page.unreadable_repo")}
                  </p>
                ),
              )}
            </div>
          )}

          <RelationList title={t("repo_architecture_page.outgoing")} relations={outgoing} counterpart={(r) => r.to} onPick={setSelected} />
          <RelationList title={t("repo_architecture_page.incoming")} relations={incoming} counterpart={(r) => r.from} onPick={setSelected} />
          {outgoing.length === 0 && incoming.length === 0 && (
            <p className="text-xs text-muted-foreground">{t("repo_architecture_page.no_bindings_or_relations")}</p>
          )}
        </aside>
      )}
    </div>
  );
}

function RelationList({
  title,
  relations,
  counterpart,
  onPick,
}: {
  title: string;
  relations: ArchitectureRelationInfo[];
  counterpart: (r: ArchitectureRelationInfo) => string;
  onPick: (name: string) => void;
}) {
  if (relations.length === 0) return null;
  return (
    <div className="flex flex-col gap-1">
      <p className="text-xs text-muted-foreground">
        {title} · {relations.length}
      </p>
      <ul className="flex flex-col">
        {relations.map((r, i) => {
          const via = endpoint(r);
          return (
            <li key={i} className="border-t py-2 first:border-t-0">
              <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                <button type="button" className="text-left text-sm font-medium break-words hover:underline" onClick={() => onPick(counterpart(r))}>
                  <Breakable name={counterpart(r)} />
                </button>
                {r.kind && <span className="text-xs text-muted-foreground">{humanVerb(r.kind)}</span>}
              </div>
              {(r.data || via) && (
                <p className="mt-0.5 text-xs text-muted-foreground">
                  {r.data}
                  {via && <span className="ml-1.5 font-mono text-[10px] whitespace-nowrap text-muted-foreground/70">{via}</span>}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
