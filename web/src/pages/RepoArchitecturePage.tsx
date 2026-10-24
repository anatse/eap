import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle, ArrowLeft, ArrowRight, Blocks, Cloud, Info, Layers, Lock, Network, Package, Pencil } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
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
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// Task 8a-8/8b: reads the architecture model (plan §2.2, tiers 1/2
/// already enforced server-side by `GET /repos/{id}/architecture` — this
/// page never re-derives or second-guesses that decision, only renders
/// exactly what the response contains) and, since `8b`, proposes edits
/// back through a real MR (`POST .../architecture/edits`) via
/// [`EditArchitectureDialog`].
export function RepoArchitecturePage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);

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
              <BreadcrumbPage>{t("repo_nav.architecture")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        {arch && arch !== "not-found" && !arch.parse_error && (
          <Button variant="outline" size="sm" onClick={() => setEditingPath("architecture.yaml")}>
            <Pencil className="size-3.5" />
            {t("repo_architecture_page.edit")}
          </Button>
        )}
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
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
          <p className="text-sm font-medium">{t("repo_architecture_page.no_model_title")}</p>
          <p className="max-w-sm text-sm text-muted-foreground">
            {t("repo_architecture_page.no_model_desc_prefix")} <code className="font-mono">architecture.yaml</code> {t("repo_architecture_page.no_model_desc_suffix")}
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
  const { t } = useTranslation();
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
    setTitle(t("repo_architecture_page.edit_dialog.default_title", { path }));
    setDescription("");
    void (async () => {
      try {
        const blob = await getBlob(repoId, path);
        if (isNotFound(blob)) {
          setError(blob.reason);
          return;
        }
        if (blob.is_binary || blob.content === undefined) {
          setError(t("repo_architecture_page.edit_dialog.not_editable_here", { path }));
          return;
        }
        setContent(blob.content);
      } catch (e) {
        setError(String(e));
      }
    })();
  }, [open, repoId, path, t]);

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
          <DialogTitle>{t("repo_architecture_page.edit_dialog.title", { path })}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          {content === null && !error && <Skeleton className="h-64 w-full rounded-lg" />}
          {content !== null && (
            <Textarea value={content} onChange={(e) => setContent(e.target.value)} rows={16} className="font-mono text-xs" spellCheck={false} />
          )}
          <div className="grid grid-cols-2 gap-3">
            <div className="flex flex-col gap-1">
              <span className="text-xs text-muted-foreground">{t("repo_architecture_page.edit_dialog.branch")}</span>
              <Input value={branch} onChange={(e) => setBranch(e.target.value)} className="font-mono text-xs" />
            </div>
            <div className="flex flex-col gap-1">
              <span className="text-xs text-muted-foreground">{t("repo_architecture_page.edit_dialog.title_label")}</span>
              <Input value={title} onChange={(e) => setTitle(e.target.value)} />
            </div>
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-xs text-muted-foreground">{t("repo_architecture_page.edit_dialog.description_optional")}</span>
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
            {submitting ? t("repo_architecture_page.edit_dialog.proposing") : t("repo_architecture_page.edit_dialog.propose_changes")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ArchitectureModel({ arch, onEditSource }: { arch: ArchitectureInfo; onEditSource: (path: string) => void }) {
  const { t } = useTranslation();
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
          <AlertTitle>{t("repo_architecture_page.parse_error_title")}</AlertTitle>
          <AlertDescription>
            <p>{t("repo_architecture_page.parse_error_desc")}</p>
            <pre className="mt-1 overflow-x-auto rounded bg-destructive/10 p-2 text-xs">{arch.parse_error}</pre>
          </AlertDescription>
        </Alert>
      )}

      {arch.elements.length === 0 ? (
        <Card className="px-4 py-12 text-center text-sm text-muted-foreground">
          {arch.parse_error ? t("repo_architecture_page.no_model_ever_parsed") : t("repo_architecture_page.no_elements_declared")}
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

/// A quiet icon per element kind -- the card's shape tells the kind
/// before its label does (fewer words on the page, same information).
const KIND_STYLE: Record<ArchitectureElementInfo["kind"], { icon: typeof Network; tint: string }> = {
  system: { icon: Network, tint: "text-sky-600 dark:text-sky-300 bg-sky-500/10" },
  container: { icon: Package, tint: "text-amber-600 dark:text-amber-300 bg-amber-500/10" },
  component: { icon: Blocks, tint: "text-violet-600 dark:text-violet-300 bg-violet-500/10" },
  external_system: { icon: Cloud, tint: "text-emerald-600 dark:text-emerald-300 bg-emerald-500/10" },
};

function ElementCard({ element, anchorId, relations }: { element: ArchitectureElementInfo; anchorId?: string; relations: ArchitectureRelationInfo[] }) {
  const { t } = useTranslation();
  // The design's "fewer letters" pass on relation rows: the card IS the
  // element, so a row never repeats its name -- an outgoing relation is
  // "→ target", an incoming one is "source →". Protocol and port merge
  // into one chip ("https :8080" -> "https:8080"). Nothing is dropped.
  return (
    <Card id={anchorId} className="scroll-mt-4 p-4">
      <div className="flex flex-wrap items-center gap-2.5">
        {(() => {
          const { icon: KindIcon, tint } = KIND_STYLE[element.kind];
          return (
            <span className={`flex size-8 shrink-0 items-center justify-center rounded-lg ${tint}`}>
              <KindIcon className="size-4" />
            </span>
          );
        })()}
        <span className="font-heading text-base font-medium">{element.name}</span>
        <Badge variant="outline" className="text-[10px] uppercase tracking-wide text-muted-foreground">
          {element.kind.replace("_", " ")}
        </Badge>
        {element.parent && <span className="text-xs text-muted-foreground">{t("repo_architecture_page.in")} {element.parent}</span>}
      </div>

      {element.bindings.length > 0 && (
        <ul className="mt-3 flex flex-col gap-1">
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
                  <span>{t("repo_architecture_page.unreadable_repo")}</span>
                </>
              )}
            </li>
          ))}
        </ul>
      )}

      {relations.length > 0 && (
        <ul className="mt-3 flex flex-col gap-0.5 border-t pt-2">
          {relations.map((relation, i) => {
            const outgoing = relation.from === element.name;
            const counterpart = outgoing ? relation.to : relation.from;
            return (
              <li key={i} className="-mx-2 flex flex-wrap items-center gap-x-2 gap-y-1 rounded-md px-2 py-1 text-xs hover:bg-accent/40">
                {outgoing ? (
                  <ArrowRight className="size-3 shrink-0 text-muted-foreground" />
                ) : (
                  <ArrowLeft className="size-3 shrink-0 text-muted-foreground" />
                )}
                <span className="font-medium">{counterpart}</span>
                {relation.kind && <span className="font-mono text-[10px] text-muted-foreground">{relation.kind}</span>}
                {(relation.protocol || relation.port) && (
                  <Badge variant="secondary" className="font-mono text-[10px]">
                    {relation.protocol ?? ""}
                    {relation.port ? `${relation.protocol ? ":" : ""}${relation.port}` : ""}
                  </Badge>
                )}
                {relation.data && <span className="text-[10px] italic text-muted-foreground">{relation.data}</span>}
              </li>
            );
          })}
        </ul>
      )}

      {element.bindings.length === 0 && relations.length === 0 && (
        <p className="mt-2 flex items-center gap-1.5 text-xs text-muted-foreground">
          <Info className="size-3" />
          {t("repo_architecture_page.no_bindings_or_relations")}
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
  const { t } = useTranslation();
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-1.5 text-sm font-medium">
        <Layers className="size-4 text-muted-foreground" />
        {t("repo_architecture_page.environments")}
      </div>
      {environments.map((env) => (
        <Card key={env.name} className="p-4">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-medium">{env.name}</span>
            <Badge variant="outline" className="text-xs">
              {t("repo_architecture_page.sources", { count: env.sources.length })}
            </Badge>
            {env.deployment && (
              <Badge variant="secondary" className="text-xs">
                {env.deployment.adapter}{env.deployment.job ? ` · ${env.deployment.job}` : ""}
              </Badge>
            )}
          </div>
          {env.sources.length === 0 ? (
            <p className="mt-2 flex items-center gap-1.5 text-xs text-muted-foreground">
              <Info className="size-3" />
              {t("repo_architecture_page.no_sources_declared")}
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
  const { t } = useTranslation();
  if (!source.visible) {
    return (
      <li className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <Lock className="size-3" />
        <span>{t("repo_architecture_page.unreadable_repo")}</span>
      </li>
    );
  }
  return (
    <li className="flex flex-wrap items-center gap-2 text-xs">
      <span className="font-mono">{source.path}</span>
      <Badge variant="outline" className="text-[10px]">
        {source.dialect}
      </Badge>
      {source.repo && (
        <span className="text-muted-foreground">
          {t("repo_architecture_page.in")} {source.repo}
        </span>
      )}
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
          {t("repo_architecture_page.edit")}
        </Button>
      ) : (
        <span className="text-muted-foreground">{t("repo_architecture_page.not_editable_here")}</span>
      )}
    </li>
  );
}
