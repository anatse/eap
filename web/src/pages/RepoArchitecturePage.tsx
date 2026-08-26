import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle, ArrowRight, Info, Layers, Lock, Network, Pencil } from "lucide-react";
import { Link, useLocation, useNavigate, useParams } from "react-router";
import {
  type ArchitectureElementInfo,
  type ArchitectureEnvironmentInfo,
  type ArchitectureInfo,
  type ArchitectureRelationInfo,
  type ArchitectureSourceInfo,
  getArchitecture,
  getBlob,
  isNotFound,
  proposeArchitectureEdit,
  proposeSourceEdit,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { ArchitectureDiagram } from "@/components/ArchitectureDiagram";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

/// Task 8a-8/8b: reads the architecture model (plan §2.2, tiers 1/2
/// already enforced server-side by `GET /repos/{id}/architecture` — this
/// page never re-derives or second-guesses that decision, only renders
/// exactly what the response contains) and, since `8b`, proposes edits
/// back through a real MR (`POST .../architecture/edits`) via
/// [`EditArchitectureDialog`].
export function RepoArchitecturePage() {
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [arch, setArch] = useState<ArchitectureInfo | null | "not-found">(null);
  const [error, setError] = useState<string | null>(null);
  // Task 8g: one dialog instance, parameterized by which declared source
  // is being edited -- "architecture.yaml" for the top-level "Edit"
  // button, or a specific environment source's own path for one of
  // `EnvironmentsSection`'s own "Edit" buttons. `null` means closed.
  const [editingPath, setEditingPath] = useState<string | null>(null);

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
      <div className="mb-4 flex items-center justify-between gap-4">
        <Breadcrumb className="min-w-0">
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
        {arch && arch !== "not-found" && !arch.parse_error && (
          <Button variant="outline" size="sm" onClick={() => setEditingPath("architecture.yaml")}>
            <Pencil className="size-3.5" />
            Edit
          </Button>
        )}
      </div>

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

      {arch && arch !== "not-found" && (
        <ArchitectureModel arch={arch} onEditSource={setEditingPath} />
      )}

      {arch && arch !== "not-found" && editingPath !== null && (
        <EditArchitectureDialog
          repoId={repoId}
          sourceSha={arch.source_sha}
          path={editingPath}
          open={editingPath !== null}
          onOpenChange={(open) => setEditingPath(open ? editingPath : null)}
        />
      )}
    </div>
  );
}

/// Task 8b/8g: proposes a new version of a declared file through a real
/// MR. Loads the *raw* file text lazily on open via the existing blob
/// route (`getBlob` — no new read endpoint needed; `GET .../architecture`
/// itself only ever returns the *parsed* shape). `sourceSha` is the CAS
/// anchor this dialog was opened with — if the model changed underneath
/// it, the backend's own `409` message (surfaced via `expectOk`) already
/// says so in plain language; this dialog just displays it and lets the
/// user retry after reloading the page.
///
/// Generalized (8g) to any `path`, not just `architecture.yaml` — an
/// environment source (e.g. `docker-compose.yml`) goes through the
/// separate `POST .../architecture/sources/edit` route instead, since
/// only that route validates `path` against this repo's own declared
/// sources; `architecture.yaml` keeps using the original route (it isn't
/// itself a declared `environment_source`).
function EditArchitectureDialog({ repoId, sourceSha, path, open, onOpenChange }: { repoId: string; sourceSha: string; path: string; open: boolean; onOpenChange: (open: boolean) => void }) {
  const navigate = useNavigate();
  const [content, setContent] = useState<string | null>(null);
  const [branch, setBranch] = useState("");
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setError(null);
    setContent(null);
    setBranch(`edit-${path.replace(/[^a-zA-Z0-9]+/g, "-")}-${Date.now().toString(36)}`);
    setTitle(`Update ${path}`);
    setDescription("");
    void (async () => {
      try {
        const blob = await getBlob(repoId, path);
        if (isNotFound(blob)) {
          setError(blob.reason);
          return;
        }
        if (blob.is_binary || blob.content === undefined) {
          setError(`${path} is reported as binary or empty of readable content -- can't be edited here.`);
          return;
        }
        setContent(blob.content);
      } catch (e) {
        setError(String(e));
      }
    })();
  }, [open, repoId, path]);

  async function submit() {
    if (content === null) return;
    setSubmitting(true);
    setError(null);
    try {
      const result =
        path === "architecture.yaml"
          ? await proposeArchitectureEdit(repoId, { sourceSha, content, branch, title, description })
          : await proposeSourceEdit(repoId, { sourceSha, path, content, branch, title, description });
      onOpenChange(false);
      navigate(`/repos/${repoId}/merge-requests/${result.mr_id}`);
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>Edit {path}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {content === null && !error && <Skeleton className="h-64 w-full rounded-lg" />}
          {content !== null && (
            <Textarea value={content} onChange={(e) => setContent(e.target.value)} rows={16} className="font-mono text-xs" spellCheck={false} />
          )}
          <div className="grid grid-cols-2 gap-3">
            <div className="flex flex-col gap-1">
              <span className="text-xs text-muted-foreground">Branch</span>
              <Input value={branch} onChange={(e) => setBranch(e.target.value)} className="font-mono text-xs" />
            </div>
            <div className="flex flex-col gap-1">
              <span className="text-xs text-muted-foreground">Title</span>
              <Input value={title} onChange={(e) => setTitle(e.target.value)} />
            </div>
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-xs text-muted-foreground">Description (optional)</span>
            <Textarea value={description} onChange={(e) => setDescription(e.target.value)} rows={2} />
          </div>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || content === null || !branch.trim() || !title.trim()}>
            {submitting ? "Proposing…" : "Propose changes"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ArchitectureModel({ arch, onEditSource }: { arch: ArchitectureInfo; onEditSource: (path: string) => void }) {
  const nodeByElement = new Map(arch.diagram.nodes.map((n) => [n.element_name, n]));
  const relationsByElement = new Map<string, ArchitectureRelationInfo[]>();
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

      {arch.environments.length > 0 && <EnvironmentsSection environments={arch.environments} onEdit={onEditSource} />}
    </div>
  );
}

function ElementCard({ element, anchorId, relations }: { element: ArchitectureElementInfo; anchorId?: string; relations: ArchitectureRelationInfo[] }) {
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
            <li key={i} className="flex flex-wrap items-center gap-1.5 text-xs">
              <span className={relation.from === element.name ? "font-medium" : "text-muted-foreground"}>{relation.from}</span>
              <ArrowRight className="size-3 text-muted-foreground" />
              <span className={relation.to === element.name ? "font-medium" : "text-muted-foreground"}>{relation.to}</span>
              {relation.kind && (
                <Badge variant="outline" className="text-[10px]">
                  {relation.kind}
                </Badge>
              )}
              {relation.protocol && (
                <Badge variant="secondary" className="text-[10px]">
                  {relation.protocol}
                </Badge>
              )}
              {relation.port && (
                <Badge variant="secondary" className="text-[10px]">
                  :{relation.port}
                </Badge>
              )}
              {relation.data && <span className="text-[10px] text-muted-foreground italic">{relation.data}</span>}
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

/// Task 8g: real per-stand inventory, listed in layer order (as the
/// server already returns it — lowest precedence first). Addresses the
/// real user report that a stand used to show as a bare name with no
/// visible content ("стенды даже не ссылки на инвентори") and that
/// inventory couldn't be edited from within the architecture page.
function EnvironmentsSection({ environments, onEdit }: { environments: ArchitectureEnvironmentInfo[]; onEdit: (path: string) => void }) {
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-1.5 text-sm font-medium">
        <Layers className="size-4 text-muted-foreground" />
        Environments
      </div>
      {environments.map((env) => (
        <Card key={env.name} className="p-4">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-medium">{env.name}</span>
            <Badge variant="outline" className="text-xs">
              {env.sources.length} source{env.sources.length === 1 ? "" : "s"}
            </Badge>
          </div>
          {env.sources.length === 0 ? (
            <p className="mt-2 flex items-center gap-1.5 text-xs text-muted-foreground">
              <Info className="size-3" />
              No sources declared for this environment.
            </p>
          ) : (
            <ul className="mt-2 flex flex-col gap-2 border-t pt-2">
              {env.sources.map((source, i) => (
                <SourceRow key={i} source={source} onEdit={onEdit} />
              ))}
            </ul>
          )}
        </Card>
      ))}
    </div>
  );
}

function SourceRow({ source, onEdit }: { source: ArchitectureSourceInfo; onEdit: (path: string) => void }) {
  if (!source.visible) {
    return (
      <li className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <Lock className="size-3" />
        <span>a repository you can't read</span>
      </li>
    );
  }
  return (
    <li className="flex flex-wrap items-center gap-2 text-xs">
      <span className="font-mono">{source.path}</span>
      <Badge variant="outline" className="text-[10px]">
        {source.dialect}
      </Badge>
      {source.repo && <span className="text-muted-foreground">in {source.repo}</span>}
      {source.git_ref && <span className="text-muted-foreground">@{source.git_ref}</span>}
      {source.last_import_error && (
        <span className="flex items-center gap-1 text-destructive">
          <AlertCircle className="size-3" />
          {source.last_import_error}
        </span>
      )}
      {source.editable ? (
        <Button variant="ghost" size="sm" className="h-6 px-2 text-[10px]" onClick={() => onEdit(source.path)}>
          <Pencil className="size-3" />
          Edit
        </Button>
      ) : (
        <span className="text-muted-foreground">not editable here</span>
      )}
    </li>
  );
}
