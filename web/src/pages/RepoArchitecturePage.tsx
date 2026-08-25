import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle, ArrowRight, Info, Lock, Network } from "lucide-react";
import { Link, useLocation, useParams } from "react-router";
import { type ArchitectureElementInfo, type ArchitectureInfo, getArchitecture, isNotFound } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { ArchitectureDiagram } from "@/components/ArchitectureDiagram";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

/// Task 8b: the read half of the architecture model (plan §2.2, tiers
/// 1/2 already enforced server-side by `GET /repos/{id}/architecture`
/// — this page never re-derives or second-guesses that decision, only
/// renders exactly what the response contains). Editing (writing
/// `architecture.yaml` back through a real MR) is real, separate,
/// not-yet-built scope — see this repo's own phase-8 task tracker.
export function RepoArchitecturePage() {
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [arch, setArch] = useState<ArchitectureInfo | null | "not-found">(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setArch(null);
    setError(null);
    void (async () => {
      try {
        const result = await getArchitecture(repoId);
        if (cancelled) return;
        setArch(isNotFound(result) ? "not-found" : result);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repoId]);

  return (
    <div className="mx-auto max-w-4xl px-4 py-8">
      <Breadcrumb className="mb-4 min-w-0">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/">Repositories</Link>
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
            <BreadcrumbPage>Architecture</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {arch === null && !error && (
        <div className="flex flex-col gap-3">
          <Skeleton className="h-64 w-full rounded-lg" />
          <Skeleton className="h-24 w-full rounded-lg" />
        </div>
      )}

      {arch === "not-found" && (
        <Card className="flex flex-col items-center gap-2 px-4 py-12 text-center">
          <Network className="size-8 text-muted-foreground" />
          <p className="text-sm font-medium">No architecture model declared</p>
          <p className="max-w-sm text-sm text-muted-foreground">
            This repository has no <code className="font-mono">architecture.yaml</code> on its default branch yet.
          </p>
        </Card>
      )}

      {arch && arch !== "not-found" && <ArchitectureModel arch={arch} />}
    </div>
  );
}

function ArchitectureModel({ arch }: { arch: ArchitectureInfo }) {
  const nodeByElement = new Map(arch.diagram.nodes.map((n) => [n.element_name, n]));
  const relationsByElement = new Map<string, { from: string; to: string; kind: string | null }[]>();
  for (const relation of arch.relations) {
    for (const key of [relation.from, relation.to]) {
      const list = relationsByElement.get(key) ?? [];
      list.push(relation);
      relationsByElement.set(key, list);
    }
  }

  return (
    <div className="flex flex-col gap-4">
      {arch.parse_error && (
        <Alert variant="destructive">
          <AlertTriangle />
          <AlertTitle>The current architecture.yaml failed to parse</AlertTitle>
          <AlertDescription>
            <p>Showing the last successfully parsed model instead. The latest push's own error:</p>
            <pre className="mt-1 overflow-x-auto rounded bg-destructive/10 p-2 text-xs">{arch.parse_error}</pre>
          </AlertDescription>
        </Alert>
      )}

      {arch.elements.length === 0 ? (
        <Card className="px-4 py-12 text-center text-sm text-muted-foreground">
          {arch.parse_error ? "No model has ever parsed successfully for this repository." : "architecture.yaml declares no elements."}
        </Card>
      ) : (
        <Card className="overflow-x-auto p-4">
          <ArchitectureDiagram mermaidSource={arch.diagram.mermaid_source} nodes={arch.diagram.nodes} />
        </Card>
      )}

      <div className="flex flex-col gap-3">
        {arch.elements.map((element) => (
          <ElementCard
            key={element.name}
            element={element}
            anchorId={nodeByElement.get(element.name)?.id ? `arch-node-${nodeByElement.get(element.name)!.id}` : undefined}
            relations={relationsByElement.get(element.name) ?? []}
          />
        ))}
      </div>
    </div>
  );
}

function ElementCard({ element, anchorId, relations }: { element: ArchitectureElementInfo; anchorId?: string; relations: { from: string; to: string; kind: string | null }[] }) {
  return (
    <Card id={anchorId} className="scroll-mt-4 p-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{element.name}</span>
        <Badge variant="outline" className="text-xs capitalize">
          {element.kind.replace("_", " ")}
        </Badge>
        {element.parent && <span className="text-xs text-muted-foreground">in {element.parent}</span>}
      </div>

      {element.bindings.length > 0 && (
        <ul className="mt-2 flex flex-col gap-1">
          {element.bindings.map((binding, i) => (
            <li key={i} className="flex items-center gap-1.5 text-xs text-muted-foreground">
              {binding.visible ? (
                <>
                  <span className="font-mono">{binding.repo}</span>
                  {binding.path_glob && <span className="font-mono">{binding.path_glob}</span>}
                </>
              ) : (
                <>
                  <Lock className="size-3" />
                  <span>a repository you can't read</span>
                </>
              )}
            </li>
          ))}
        </ul>
      )}

      {relations.length > 0 && (
        <ul className="mt-2 flex flex-col gap-1 border-t pt-2">
          {relations.map((relation, i) => (
            <li key={i} className="flex items-center gap-1.5 text-xs">
              <span className={relation.from === element.name ? "font-medium" : "text-muted-foreground"}>{relation.from}</span>
              <ArrowRight className="size-3 text-muted-foreground" />
              <span className={relation.to === element.name ? "font-medium" : "text-muted-foreground"}>{relation.to}</span>
              {relation.kind && (
                <Badge variant="outline" className="text-[10px]">
                  {relation.kind}
                </Badge>
              )}
            </li>
          ))}
        </ul>
      )}

      {element.bindings.length === 0 && relations.length === 0 && (
        <p className="mt-2 flex items-center gap-1.5 text-xs text-muted-foreground">
          <Info className="size-3" />
          No bindings or relations declared.
        </p>
      )}
    </Card>
  );
}
