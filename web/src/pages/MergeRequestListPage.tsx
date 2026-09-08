import { useEffect, useState } from "react";
import { AlertCircle, GitPullRequest, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import { createMergeRequest, getRefs, listMergeRequests, type MergeRequestInfo, type RefInfo } from "@/api";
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

const STATUS_VARIANT: Record<string, "default" | "outline" | "secondary" | "destructive"> = {
  open: "default",
  merged: "secondary",
  closed: "destructive",
};

const STATUS_FILTERS = ["all", "open", "merged", "closed"] as const;
type StatusFilter = (typeof STATUS_FILTERS)[number];

// `<Select>` can't carry an empty-string item value, so "no stack" gets
// its own sentinel rather than "".
const NO_STACK = "__none__";

export function MergeRequestListPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const repoName = useRepoDisplayName(repoId);
  const statusParam = searchParams.get("status");
  // Defaults to "open" (GitHub's own convention, and simply the most
  // useful default -- most MRs a viewer cares about are still open) --
  // "all" is a real, explicit choice a viewer opts into, not the
  // fallback when no `?status=` is present.
  const statusFilter: StatusFilter = (STATUS_FILTERS as readonly string[]).includes(statusParam ?? "") ? (statusParam as StatusFilter) : "open";

  const [mrs, setMrs] = useState<MergeRequestInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);

  async function load(status: StatusFilter) {
    try {
      setMrs(await listMergeRequests(repoId, status === "all" ? undefined : status));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    setMrs(null);
    void load(statusFilter);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, statusFilter]);

  function selectStatus(status: StatusFilter) {
    setSearchParams(status === "open" ? {} : { status }, { state: location.state });
  }

  function statusLabel(status: string): string {
    switch (status) {
      case "open":
        return t("mr_list_page.status_open");
      case "merged":
        return t("mr_list_page.status_merged");
      case "closed":
        return t("mr_list_page.status_closed");
      default:
        return status;
    }
  }

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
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
              <BreadcrumbPage>{t("repo_nav.merge_requests")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("mr_list_page.new_merge_request")}
        </Button>
      </div>

      <Tabs value={statusFilter} onValueChange={(v) => selectStatus(v as StatusFilter)} className="mb-4">
        <TabsList variant="line" className="border-b">
          <TabsTrigger value="all">{t("mr_list_page.tab_all")}</TabsTrigger>
          <TabsTrigger value="open">{t("mr_list_page.tab_open")}</TabsTrigger>
          <TabsTrigger value="merged">{t("mr_list_page.tab_merged")}</TabsTrigger>
          <TabsTrigger value="closed">{t("mr_list_page.tab_closed")}</TabsTrigger>
        </TabsList>
      </Tabs>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {mrs === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(4)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {mrs && (
        <Card className="p-0">
          <ul className="divide-y">
            {mrs.map((mr) => (
              <li key={mr.id}>
                <Link
                  to={`/repos/${repoId}/merge-requests/${mr.id}`}
                  state={{ repoPath: repoName }}
                  className="flex items-center gap-3 px-4 py-3 hover:bg-muted/50"
                >
                  <GitPullRequest className="size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium">
                      {mr.title}
                      {mr.is_draft && <span className="ml-1.5 text-xs text-muted-foreground">{t("mr_list_page.draft")}</span>}
                    </p>
                    <p className="truncate font-mono text-xs text-muted-foreground">
                      {mr.source_branch} → {mr.target_branch}
                    </p>
                  </div>
                  <Badge variant={STATUS_VARIANT[mr.status] ?? "outline"}>{statusLabel(mr.status)}</Badge>
                </Link>
              </li>
            ))}
            {mrs.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("mr_list_page.no_merge_requests_yet")}</li>}
          </ul>
        </Card>
      )}

      <CreateMergeRequestDialog
        repoId={repoId}
        open={createOpen}
        onOpenChange={setCreateOpen}
        onCreated={async (mr) => {
          await load(statusFilter);
          navigate(`/repos/${repoId}/merge-requests/${mr.id}`, { state: { repoPath: repoName } });
        }}
      />
    </div>
  );
}

function CreateMergeRequestDialog({
  repoId,
  open,
  onOpenChange,
  onCreated,
}: {
  repoId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (mr: MergeRequestInfo) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [refs, setRefs] = useState<RefInfo[] | null>(null);
  const [stackOptions, setStackOptions] = useState<MergeRequestInfo[] | null>(null);
  const [sourceBranch, setSourceBranch] = useState("");
  const [targetBranch, setTargetBranch] = useState("");
  const [stackedOnMrId, setStackedOnMrId] = useState(NO_STACK);
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setStackedOnMrId(NO_STACK);
    getRefs(repoId)
      .then(setRefs)
      .catch((e: unknown) => setError(String(e)));
    // Same-repo open MRs only, for v1 -- a cross-fork stack base remains
    // reachable via the REST/MCP routes directly, just not this picker.
    listMergeRequests(repoId, "open")
      .then((mrs) => setStackOptions(mrs.filter((mr) => mr.source_repo_id === repoId)))
      .catch((e: unknown) => setError(String(e)));
  }, [open, repoId]);

  const branches = (refs ?? []).filter((r) => r.name.startsWith("refs/heads/")).map((r) => r.name.replace("refs/heads/", ""));
  const stackParent = stackedOnMrId === NO_STACK ? null : (stackOptions ?? []).find((mr) => mr.id === stackedOnMrId);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const mr = await createMergeRequest(repoId, { sourceBranch, targetBranch, title, description, stackedOnMrId: stackParent ? stackParent.id : undefined });
      setTitle("");
      setDescription("");
      setStackedOnMrId(NO_STACK);
      onOpenChange(false);
      await onCreated(mr);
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
          <DialogTitle>{t("mr_list_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <div className="flex items-center gap-2">
            <Select value={sourceBranch} onValueChange={setSourceBranch}>
              <SelectTrigger size="sm" className="flex-1">
                <SelectValue placeholder={t("mr_list_page.create_dialog.source_branch_placeholder")} />
              </SelectTrigger>
              <SelectContent>
                {branches.map((b) => (
                  <SelectItem key={b} value={b}>
                    {b}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <span className="text-sm text-muted-foreground">→</span>
            <Select value={stackParent ? stackParent.source_branch : targetBranch} onValueChange={setTargetBranch} disabled={stackParent != null}>
              <SelectTrigger size="sm" className="flex-1">
                <SelectValue placeholder={t("mr_list_page.create_dialog.target_branch_placeholder")} />
              </SelectTrigger>
              <SelectContent>
                {branches.map((b) => (
                  <SelectItem key={b} value={b}>
                    {b}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          {stackOptions !== null && stackOptions.length > 0 && (
            <div className="flex flex-col gap-1">
              <span className="text-xs text-muted-foreground">{t("mr_list_page.create_dialog.stack_on_top_of")}</span>
              <Select value={stackedOnMrId} onValueChange={setStackedOnMrId}>
                <SelectTrigger size="sm">
                  <SelectValue placeholder={t("mr_list_page.create_dialog.no_stacking_placeholder")} />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NO_STACK}>{t("mr_list_page.create_dialog.no_stacking")}</SelectItem>
                  {stackOptions.map((mr) => (
                    <SelectItem key={mr.id} value={mr.id}>
                      {mr.title} ({mr.source_branch})
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}
          <Input placeholder={t("mr_list_page.create_dialog.title_placeholder")} value={title} onChange={(e) => setTitle(e.target.value)} />
          <textarea
            placeholder={t("mr_list_page.create_dialog.description_placeholder")}
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            className="min-h-20 rounded-md border bg-transparent px-3 py-2 text-sm outline-none"
          />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button
            onClick={() => void submit()}
            disabled={submitting || !sourceBranch || !title || (stackParent ? sourceBranch === stackParent.source_branch : !targetBranch || sourceBranch === targetBranch)}
          >
            {submitting ? t("mr_list_page.create_dialog.creating") : t("mr_list_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
