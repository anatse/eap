import { useEffect, useMemo, useState } from "react";
import { AlertCircle, FolderGit2, Plus, RefreshCw, Search } from "lucide-react";
import { Link, useNavigate } from "react-router";
import { createRepo, listOrgs, listRepos, type OrgSummary, type RepoSummary } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";

export function RepoListPage() {
  const navigate = useNavigate();
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  // The backend returns repos in an arbitrary (id-ordered) sequence with
  // no pagination -- fine at API scale, but a flat unsorted list of a few
  // hundred repos (this project's own long-lived dev stand included) is
  // unusable to scan by eye. Sorted alphabetically and filterable
  // client-side -- found by hand: a real repo (this project's own source,
  // pushed for the Agent Gateway dogfood) was genuinely present in the
  // API response but effectively invisible in an unsorted 268-repo list.
  const [filter, setFilter] = useState("");
  const visibleRepos = useMemo(() => {
    const sorted = [...(repos ?? [])].sort((a, b) => a.path.localeCompare(b.path));
    const needle = filter.trim().toLowerCase();
    return needle ? sorted.filter((r) => r.path.toLowerCase().includes(needle)) : sorted;
  }, [repos, filter]);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      setRepos(await listRepos());
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }

  // Auto-loads once, same reasoning `App.tsx` used to have inline: a
  // signed-in user shouldn't have to ask for their own repo list by hand.
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="mx-auto max-w-2xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between gap-2">
        <h1 className="font-heading text-lg font-medium">Repositories</h1>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="size-3.5" />
            New repository
          </Button>
          <Button variant="outline" size="sm" onClick={() => void load()} disabled={loading}>
            <RefreshCw className={loading ? "animate-spin" : ""} />
            Refresh
          </Button>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loading && !repos && (
        <div className="flex flex-col gap-2">
          {[...Array(5)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {repos && (
        <>
          {repos.length > 8 && (
            <div className="relative mb-3">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                placeholder={`Find a repository… (${repos.length} total)`}
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                className="pl-8"
              />
            </div>
          )}
          <Card className="p-0">
            <ul className="divide-y">
              {visibleRepos.map((repo) => (
                <li key={repo.id}>
                  <Link
                    to={`/repos/${repo.id}/tree`}
                    state={{ repoPath: repo.path, orgId: repo.org_id }}
                    className="flex items-center gap-3 px-4 py-3 hover:bg-muted/50"
                  >
                    <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                    <span className="truncate font-mono text-sm">{repo.path}</span>
                  </Link>
                </li>
              ))}
              {repos.length === 0 && (
                <li className="px-4 py-6 text-center text-sm text-muted-foreground">No repositories yet.</li>
              )}
              {repos.length > 0 && visibleRepos.length === 0 && (
                <li className="px-4 py-6 text-center text-sm text-muted-foreground">No repository matches "{filter}".</li>
              )}
            </ul>
          </Card>
        </>
      )}

      <CreateRepoDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        onCreated={(repo) => navigate(`/repos/${repo.id}/tree`, { state: { repoPath: repo.path, orgId: repo.org_id } })}
      />
    </div>
  );
}

/// UI-11 (`tasks/new_features_plan.md`): "New repository" -- `POST
/// /repos` has existed since Phase 0 with zero frontend callers until
/// now, which is the concrete reason the platform's org-less repo
/// population exists at all. Org is mandatory *in this UI* (the
/// `Select` has no "none" option) -- the same `CreateMirrorDialog`
/// shape `RepoMirrorsPage` already established, with an org picker
/// added. Deliberately does **not** default to any particular org (a
/// personal-namespace-per-owner default is a real, named follow-up once
/// NF-11's backfill design is decided -- see that row's own doc; until
/// then, a silent default here would just be a guess).
function CreateRepoDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (repo: RepoSummary) => void;
}) {
  const [path, setPath] = useState("");
  const [orgId, setOrgId] = useState("");
  const [orgs, setOrgs] = useState<OrgSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setPath("");
    setOrgId("");
    setError(null);
    setOrgs(null);
    // NF-8: `action=admin` -- POST /repos requires admin on the chosen
    // org, not merely read, so filtering on the REST route's own real
    // requirement means this dropdown can never offer an org that 403s
    // on submit. `flat=true` so an org the caller can only administer
    // through a sub-org (never a root) still shows up.
    listOrgs({ action: "admin", flat: true })
      .then(setOrgs)
      .catch((e: unknown) => setError(String(e)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const repo = await createRepo(path, orgId);
      onOpenChange(false);
      onCreated(repo);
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
          <DialogTitle>New repository</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder="my-project" value={path} onChange={(e) => setPath(e.target.value)} />
          <Select value={orgId} onValueChange={setOrgId} disabled={orgs === null || orgs.length === 0}>
            <SelectTrigger className="w-full">
              <SelectValue
                placeholder={orgs === null ? "Loading organizations…" : orgs.length === 0 ? "No organization you can create in" : "Select an organization"}
              />
            </SelectTrigger>
            <SelectContent>
              {orgs?.map((org) => (
                <SelectItem key={org.id} value={org.id}>
                  {org.path}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {orgs?.length === 0 && (
            <p className="text-xs text-muted-foreground">
              You need to be an admin on an organization to create a repository in it. <Link to="/orgs">Create one first.</Link>
            </p>
          )}
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !path.trim() || !orgId}>
            {submitting ? "Creating…" : "Create"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
