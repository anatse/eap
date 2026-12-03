import { useEffect, useState } from "react";
import { AlertCircle, GitBranch, GitBranchPlus, GitPullRequest, Plus, Search as SearchIcon, Star, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import { type BranchInfo, createBranch, deleteBranch, listBranches, setDefaultBranch } from "@/api";
import { BranchGraphView } from "@/components/BranchGraphView";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";

/// UI-15: branch management (`GET/POST/DELETE /repos/{id}/branches`,
/// `PATCH /repos/{id}` for `default_branch`), all over `NF-16`'s new
/// routes. Structure mirrors `RepoWebhooksPage`/`RepoMirrorsPage`
/// (centered `max-w-3xl`, breadcrumb, header `Plus` button, `Card p-0` +
/// `ul.divide-y`, `Skeleton`, empty state); delete is `RoleBindingsPanel`'s
/// bare-ghost-icon-button precedent, immediate + reload, no confirm
/// dialog.
///
/// **Hard precondition honored, not just documented**: create/delete
/// both go through `NF-16`'s REST routes, which themselves route through
/// `branch_protection::evaluate_ref_updates` (`NF-14`) server-side — this
/// page never had to (and structurally couldn't) invent its own copy of
/// that policy; a `403` from either action just surfaces as a real error
/// message.
///
/// The current default branch's own delete button is intentionally never
/// offered here — deleting it would leave the repository defaultless
/// (an "unborn HEAD" state `resolve_head` already treats as normal, but
/// not a state this UI should invite a click into) — pick a new default
/// first.
export function RepoBranchesPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const repoName = useRepoDisplayName(repoId);
  const viewMode = searchParams.get("view") === "graph" ? "graph" : "list";
  // User-reported: with many branches (this repo's own dogfood history is
  // a real example), a plain unfiltered list made finding one by scroll
  // alone impractical, and the truncated name had no way to reveal itself
  // even on hover.
  const query = searchParams.get("q") ?? "";
  function setQuery(next: string) {
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (next.trim()) params.set("q", next);
        else params.delete("q");
        return params;
      },
      { replace: true, state: location.state }
    );
  }

  const [branches, setBranches] = useState<BranchInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  // User-requested (backlog item 7): branch creation reachable as a
  // button *from* a specific existing branch, not only the standalone
  // header button + manually finding it again in the "from" dropdown.
  // `null` means the header button's own default (the repo's default
  // branch); a real branch name means "this row's own button was
  // clicked", pre-filling that exact branch as the source.
  const [createFromBranch, setCreateFromBranch] = useState<string | null>(null);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  const [pendingDefault, setPendingDefault] = useState<string | null>(null);

  async function load() {
    try {
      setBranches(await listBranches(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  /// `name` is the full ref name (`b.name`, matching `pendingDelete`'s
  /// own comparisons in the row below) -- converted to the short form
  /// `deleteBranch`'s own route actually expects only right here, the
  /// one place that needs to know the difference.
  async function remove(name: string) {
    setError(null);
    setPendingDelete(name);
    try {
      await deleteBranch(repoId, shortName(name));
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDelete(null);
    }
  }

  /// `name` is the full ref name, same reasoning as `remove` above --
  /// converted to the short form `setDefaultBranch` actually expects
  /// right here.
  async function makeDefault(name: string) {
    setError(null);
    setPendingDefault(name);
    try {
      await setDefaultBranch(repoId, shortName(name));
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPendingDefault(null);
    }
  }

  const defaultBranchName = branches?.find((b) => b.is_default)?.name;
  const normalizedQuery = query.trim().toLowerCase();
  const filteredBranches = normalizedQuery ? (branches ?? []).filter((b) => shortName(b.name).toLowerCase().includes(normalizedQuery)) : branches;

  return (
    <div className={`mx-auto px-4 py-8 ${viewMode === "graph" ? "max-w-6xl" : "max-w-3xl"}`}>
      <div className="mb-4 flex flex-wrap items-center justify-between gap-4">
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
              <BreadcrumbPage>{t("repo_nav.branches")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <div className="flex shrink-0 items-center gap-2">
          <Tabs
            value={viewMode}
            onValueChange={(v) =>
              setSearchParams(
                (prev) => {
                  const params = new URLSearchParams(prev);
                  if (v === "graph") params.set("view", "graph");
                  else params.delete("view");
                  return params;
                },
                { state: location.state }
              )
            }
          >
            <TabsList>
              <TabsTrigger value="list">{t("repo_branches_page.view_list")}</TabsTrigger>
              <TabsTrigger value="graph">{t("repo_branches_page.view_graph")}</TabsTrigger>
            </TabsList>
          </Tabs>
          <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="size-3.5" />
            {t("repo_branches_page.new_branch")}
          </Button>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {viewMode === "graph" && <BranchGraphView repoId={repoId} />}

      {viewMode === "list" && branches === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {viewMode === "list" && branches && (
        <>
          <div className="relative mb-3">
            <SearchIcon className="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t("repo_branches_page.search_placeholder")} className="pl-8" />
          </div>
          <Card className="p-0">
          <ul className="divide-y">
            {(filteredBranches ?? []).map((b) => (
              <li key={b.name} className="flex items-center gap-3 px-4 py-3">
                <GitBranch className="size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1">
                  <p className="truncate font-mono text-sm" title={shortName(b.name)}>{shortName(b.name)}</p>
                  <p className="mt-0.5 truncate font-mono text-xs text-muted-foreground" title={b.target}>{b.target.slice(0, 12)}</p>
                </div>
                {b.is_default ? (
                  <Badge variant="outline" className="gap-1 text-amber-700">
                    <Star className="size-3.5" />
                    {t("repo_branches_page.default")}
                  </Badge>
                ) : (
                  <span className="text-xs text-muted-foreground">
                    <span title={t("repo_branches_page.ahead", { count: b.ahead, base: defaultBranchName ? shortName(defaultBranchName) : t("repo_branches_page.the_default_branch") })}>
                      ↑{b.ahead}
                    </span>{" "}
                    <span title={t("repo_branches_page.behind", { count: b.behind, base: defaultBranchName ? shortName(defaultBranchName) : t("repo_branches_page.the_default_branch") })}>
                      ↓{b.behind}
                    </span>
                  </span>
                )}
                <Button
                  variant="ghost"
                  size="sm"
                  title={t("repo_branches_page.new_merge_request_from_here")}
                  onClick={() => navigate(`/repos/${repoId}/merge-requests?new_from=${encodeURIComponent(shortName(b.name))}`, { state: { repoPath: repoName } })}
                >
                  <GitPullRequest className="size-3.5" />
                </Button>
                <Button variant="ghost" size="sm" title={t("repo_branches_page.new_branch_from_here")} onClick={() => setCreateFromBranch(shortName(b.name))}>
                  <GitBranchPlus className="size-3.5" />
                </Button>
                {!b.is_default && (
                  <Button
                    variant="ghost"
                    size="sm"
                    title={t("repo_branches_page.set_as_default")}
                    disabled={pendingDefault === b.name}
                    onClick={() => void makeDefault(b.name)}
                  >
                    <Star className="size-3.5" />
                  </Button>
                )}
                {!b.is_default && (
                  <Button variant="ghost" size="sm" title={t("repo_branches_page.delete_branch")} disabled={pendingDelete === b.name} onClick={() => void remove(b.name)}>
                    <Trash2 className="size-3.5" />
                  </Button>
                )}
              </li>
            ))}
            {branches.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_branches_page.no_branches")}</li>}
            {branches.length > 0 && (filteredBranches ?? []).length === 0 && (
              <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("repo_branches_page.no_search_matches", { query })}</li>
            )}
          </ul>
        </Card>
        </>
      )}

      <CreateBranchDialog
        repoId={repoId}
        branches={branches ?? []}
        defaultFrom={createFromBranch ?? (defaultBranchName ? shortName(defaultBranchName) : "")}
        open={createOpen || createFromBranch !== null}
        onOpenChange={(open) => {
          if (!open) {
            setCreateOpen(false);
            setCreateFromBranch(null);
          }
        }}
        onCreated={load}
      />
    </div>
  );
}

function shortName(fullRefName: string): string {
  return fullRefName.replace(/^refs\/(heads|tags)\//, "");
}

function CreateBranchDialog({
  repoId,
  branches,
  defaultFrom,
  open,
  onOpenChange,
  onCreated,
}: {
  repoId: string;
  branches: BranchInfo[];
  defaultFrom: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [from, setFrom] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const sourceBranches = branches.filter((branch) => branch.name.startsWith("refs/heads/")).map((branch) => shortName(branch.name));
  const firstSourceBranch = sourceBranches[0] ?? "";

  useEffect(() => {
    if (open) setFrom(defaultFrom || firstSourceBranch);
  }, [open, defaultFrom, firstSourceBranch]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createBranch(repoId, name.trim(), from.trim());
      setName("");
      onOpenChange(false);
      await onCreated();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("repo_branches_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_branches_page.create_dialog.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />
          <div className="flex flex-col gap-1.5">
            <span className="text-sm font-medium">{t("repo_branches_page.create_dialog.from_label")}</span>
            <Select value={from || undefined} onValueChange={setFrom} disabled={sourceBranches.length === 0}>
              <SelectTrigger aria-label={t("repo_branches_page.create_dialog.from_label")}>
                <SelectValue placeholder={t("repo_branches_page.create_dialog.from_placeholder")} />
              </SelectTrigger>
              <SelectContent>
                {sourceBranches.map((branch) => (
                  <SelectItem key={branch} value={branch}>{branch}</SelectItem>
                ))}
              </SelectContent>
            </Select>
            <p className="text-xs text-muted-foreground">{t("repo_branches_page.create_dialog.from_description")}</p>
          </div>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name.trim() || !from.trim()}>
            {submitting ? t("repo_branches_page.create_dialog.creating") : t("repo_branches_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
