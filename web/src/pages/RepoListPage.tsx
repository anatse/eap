import { useEffect, useMemo, useState } from "react";
import { AlertCircle, ArrowDown, ArrowUp, ArrowUpDown, CheckCircle2, Download, FolderGit2, GitFork, Plus, RefreshCw, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate } from "react-router";
import { createRepo, importRepo, listOrgs, listRepos, type ImportedRepo, type OrgSummary, type RepoSummary } from "@/api";
import { timeAgo } from "@/lib/format";
import { cn } from "@/lib/utils";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";

type SortKey = "path" | "org" | "updated_at";
type SortDir = "asc" | "desc";

// Keep this list aligned with the server's small file-extension classifier.
// The API remains the source of truth; these labels only make the filter
// discoverable instead of requiring a user to guess a supported value.
const LANGUAGES = [
  "Rust", "TypeScript", "JavaScript", "Python", "Go", "Java", "Kotlin", "C", "C++", "Ruby",
  "PHP", "Shell", "CSS", "HTML", "SQL", "YAML", "Markdown", "JSON", "TOML", "Dockerfile",
] as const;

export function RepoListPage() {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  // Real org paths, not just ids -- found live: with only `org_id` to go
  // on, the list had no way to show *which* organization a repo belongs
  // to, so every repo read as though it existed in one flat, org-less
  // space even though organizations very much aren't. Keyed by id for
  // O(1) lookup per row.
  const [orgsById, setOrgsById] = useState<Map<string, OrgSummary>>(new Map());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  // Defaults to the same alphabetical-by-path order the list always had --
  // switching sort is opt-in, not a surprise on first load.
  const [sortKey, setSortKey] = useState<SortKey>("path");
  const [sortDir, setSortDir] = useState<SortDir>("asc");
  // The backend returns repos in an arbitrary (id-ordered) sequence with
  // no pagination -- fine at API scale, but a flat unsorted list of a few
  // hundred repos (this project's own long-lived dev stand included) is
  // unusable to scan by eye. Sorted client-side and filterable -- found
  // by hand: a real repo (this project's own source, pushed for the
  // Agent Gateway dogfood) was genuinely present in the API response but
  // effectively invisible in an unsorted 268-repo list.
  const [filter, setFilter] = useState("");
  // A real user request ("all long outputs need paging, page by page or
  // a button"): sorting/filtering has to run over the *whole* fetched
  // set (a client-side sort of only the first N rows would be wrong the
  // moment there's a 51st repo), but rendering all 568+ rows into the
  // DOM at once is real, visible bloat with no matching benefit -- a
  // reader scans a page at a time, not the whole list. `visibleCount`
  // windows the *rendering* only, never the sort/filter itself.
  const PAGE_SIZE = 50;
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [languageFilter, setLanguageFilter] = useState("");

  function orgPath(repo: RepoSummary): string | undefined {
    return repo.org_id ? orgsById.get(repo.org_id)?.path : undefined;
  }

  const visibleRepos = useMemo(() => {
    const dir = sortDir === "asc" ? 1 : -1;
    const sorted = [...(repos ?? [])].sort((a, b) => {
      switch (sortKey) {
        case "updated_at":
          return dir * (new Date(a.updated_at).getTime() - new Date(b.updated_at).getTime());
        case "org": {
          // Org-less repos sort last regardless of direction -- "no
          // organization" isn't meaningfully before or after any real
          // org path, and burying it at the bottom either way keeps the
          // sort from bouncing it to the top on a descending click.
          const orgA = orgPath(a);
          const orgB = orgPath(b);
          if (!orgA && !orgB) return a.path.localeCompare(b.path);
          if (!orgA) return 1;
          if (!orgB) return -1;
          return dir * orgA.localeCompare(orgB) || a.path.localeCompare(b.path);
        }
        case "path":
        default:
          return dir * a.path.localeCompare(b.path);
      }
    });
    const needle = filter.trim().toLowerCase();
    return needle ? sorted.filter((r) => r.path.toLowerCase().includes(needle) || (orgPath(r) ?? "").toLowerCase().includes(needle)) : sorted;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repos, filter, sortKey, sortDir, orgsById]);

  // A new filter/sort re-slices from the top -- a stale, larger
  // `visibleCount` left over from a previous, longer result set would
  // otherwise silently reveal everything at once instead of a real first
  // page.
  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
  }, [filter, languageFilter, sortKey, sortDir]);

  const pagedRepos = useMemo(() => visibleRepos.slice(0, visibleCount), [visibleRepos, visibleCount]);

  // The metric strip and the "recently updated" panel read the same
  // already-fetched list -- no extra round trips, and every number stays
  // derived from what the table itself shows (never a second, diverging
  // source). "Updated in the last 7 days" is the real per-repo
  // last-push time (`updated_at`, the same signal the table's own
  // "Last updated" column sorts by); nothing invented to fill the card.
  const metrics = useMemo(() => {
    const list = repos ?? [];
    const weekAgo = Date.now() - 7 * 24 * 60 * 60 * 1000;
    return {
      total: list.length,
      orgs: new Set(list.map((r) => r.org_id).filter(Boolean)).size,
      updatedThisWeek: list.filter((r) => new Date(r.updated_at).getTime() >= weekAgo).length,
    };
  }, [repos]);

  const recentlyUpdated = useMemo(() => {
    return [...(repos ?? [])].sort((a, b) => new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime()).slice(0, 5);
  }, [repos]);

  function toggleSort(key: SortKey) {
    if (sortKey === key) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortKey(key);
      // A freshly-selected "Last updated" column defaults to newest
      // first -- the actual question this column exists to answer
      // ("what changed recently") reads backwards under an ascending
      // default.
      setSortDir(key === "updated_at" ? "desc" : "asc");
    }
  }

  function SortButton({ column, children }: { column: SortKey; children: React.ReactNode }) {
    const active = sortKey === column;
    const Icon = active ? (sortDir === "asc" ? ArrowUp : ArrowDown) : ArrowUpDown;
    return (
      <button
        type="button"
        onClick={() => toggleSort(column)}
        className="flex items-center gap-1 font-medium hover:text-foreground data-[active=true]:text-foreground"
        data-active={active}
      >
        {children}
        <Icon className={`size-3.5 ${active ? "" : "text-muted-foreground/60"}`} />
      </button>
    );
  }

  async function load(nextLanguage = languageFilter) {
    setLoading(true);
    setError(null);
    try {
      // Parallel, independent fetches -- the org list is purely a
      // display lookup for the repo table, not a dependency the repo
      // fetch itself needs to wait on.
      const [reposResult, orgsResult] = await Promise.all([listRepos(undefined, nextLanguage || undefined), listOrgs({ action: "read", flat: true })]);
      setRepos(reposResult);
      setOrgsById(new Map(orgsResult.map((o) => [o.id, o])));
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

  function changeLanguage(nextLanguage: string) {
    const next = nextLanguage === "all" ? "" : nextLanguage;
    setLanguageFilter(next);
    void load(next);
  }

  function RecentRow({ repo }: { repo: RepoSummary }) {
    const org = orgPath(repo);
    const mirrorTone = repo.mirror && repo.mirror.mirrors.length > 0 ? mirrorAggregate(repo.mirror.mirrors) : null;
    return (
      <Link
        to={`/repos/${repo.id}/tree`}
        state={{ repoPath: repo.path, orgId: repo.org_id }}
        className="flex min-w-0 items-center gap-3 rounded-md px-2 py-2 hover:bg-accent/60"
      >
        <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-secondary">
          <FolderGit2 className="size-3.5 text-muted-foreground" />
        </span>
        <span className="min-w-0 flex-1 truncate font-mono text-sm">{repo.path}</span>
        {org && <Badge variant="outline" className="shrink-0">{org}</Badge>}
        {mirrorTone && (
          <Badge
            variant="outline"
            className={cn("shrink-0 gap-1 text-[10px]", mirrorTone.badge)}
            title={repo.mirror?.mirrors.map((mirror) => `${mirror.direction}: pull ${mirror.last_pull_status ?? "never"} / push ${mirror.last_push_status ?? "never"}`).join("; ")}
          >
            <GitFork className="size-3" />
            {t("repo_list_page.mirror_badge")} · {mirrorTone.label}
          </Badge>
        )}
        <span className="shrink-0 text-xs text-muted-foreground" title={new Date(repo.updated_at).toISOString()}>
          {timeAgo(new Date(repo.updated_at), i18n.language)}
        </span>
      </Link>
    );
  }

  return (
    <div className="mx-auto max-w-6xl px-4 py-8">
      <div className="mb-4 flex items-center justify-between gap-2">
        <div className="flex items-center gap-2.5">
          <h1 className="font-heading text-xl font-semibold">{t("repo_list_page.title")}</h1>
          {repos && (
            <span className="rounded-full border bg-secondary px-2 py-0.5 font-mono text-[11px] tabular-nums text-muted-foreground">{repos.length}</span>
          )}
        </div>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" onClick={() => setImportOpen(true)}>
            <Download className="size-3.5" />
            {t("repo_list_page.import_repository")}
          </Button>
          <Button variant="outline" size="sm" onClick={() => void load()} disabled={loading}>
            <RefreshCw className={loading ? "animate-spin" : ""} />
            {t("repo_list_page.refresh")}
          </Button>
          <Button size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="size-3.5" />
            {t("repo_list_page.new_repository")}
          </Button>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("repo_list_page.something_went_wrong")}</AlertTitle>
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
          {/* The design's stat strip: one hairline-bordered band over the
           * same real fetch the table renders from, values in mono -- the
           * canvas redesign replaced the old three-card grid. */}
          <div className="mb-6 flex border-y">
            {([
              [t("repo_list_page.metric_repositories"), metrics.total],
              [t("repo_list_page.metric_organizations"), metrics.orgs],
              [t("repo_list_page.metric_updated_this_week"), metrics.updatedThisWeek],
            ] as const).map(([label, value], i) => (
              <div key={label} className={cn("flex flex-1 items-baseline gap-3 px-4 py-3.5", i > 0 && "border-l")}>
                <p className="font-heading text-2xl font-semibold tabular-nums">{value}</p>
                <p className="text-xs text-muted-foreground">{label}</p>
              </div>
            ))}
          </div>

          {/* Hidden while the person filters: they are looking for one
              repository, and the panel would only push the matches down. */}
          {recentlyUpdated.length > 0 && !filter.trim() && (
            <Card className="mb-6 gap-2 p-4">
              <h2 className="font-heading text-sm font-medium">{t("repo_list_page.recent_title")}</h2>
              <div className="flex flex-col divide-y divide-border/60">
                {recentlyUpdated.map((repo) => (
                  <RecentRow key={repo.id} repo={repo} />
                ))}
              </div>
            </Card>
          )}

          <div className="mb-3 flex flex-col gap-2 sm:flex-row">
            {repos.length > 8 && (
              <div className="relative min-w-0 flex-1">
                <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
                <Input
                  placeholder={t("repo_list_page.find_placeholder", { count: repos.length })}
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                  className="pl-8"
                />
              </div>
            )}
            <Select value={languageFilter || "all"} onValueChange={changeLanguage}>
              <SelectTrigger className="w-full sm:w-52" aria-label={t("repo_list_page.language_filter")}>
                <SelectValue placeholder={t("repo_list_page.all_languages")} />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t("repo_list_page.all_languages")}</SelectItem>
                {LANGUAGES.map((language) => (
                  <SelectItem key={language} value={language}>
                    {language}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <Card className="p-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>
                    <SortButton column="path">{t("repo_list_page.column_repository")}</SortButton>
                  </TableHead>
                  <TableHead>
                    <SortButton column="org">{t("repo_list_page.column_organization")}</SortButton>
                  </TableHead>
                  <TableHead>
                    <SortButton column="updated_at">{t("repo_list_page.column_last_updated")}</SortButton>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {pagedRepos.map((repo) => {
                  const org = orgPath(repo);
                  return (
                    <TableRow key={repo.id} className="cursor-pointer" onClick={() => navigate(`/repos/${repo.id}/tree`, { state: { repoPath: repo.path, orgId: repo.org_id } })}>
                      <TableCell>
                        {/* The badge sits beside the link, not in it: the link's
                            name stays the repository path alone. */}
                        <div className="flex min-w-0 items-center gap-2">
                          <Link
                            to={`/repos/${repo.id}/tree`}
                            state={{ repoPath: repo.path, orgId: repo.org_id }}
                            className="flex min-w-0 items-center gap-2 hover:underline"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                            <span className="truncate font-mono text-[13px]">{repo.path}</span>
                          </Link>
                          {repo.visibility === "private" && <Badge variant="outline" className="shrink-0 px-1.5 py-0 text-[10px] text-muted-foreground">private</Badge>}
                        </div>
                        <MirrorSummary repo={repo} />
                      </TableCell>
                      <TableCell>
                        {org ? <Badge variant="outline" className="font-mono text-[11px] font-normal text-muted-foreground">{org}</Badge> : <span className="text-xs text-muted-foreground">{t("repo_list_page.no_organization")}</span>}
                      </TableCell>
                      <TableCell className="text-xs text-muted-foreground tabular-nums" title={new Date(repo.updated_at).toISOString()}>
                        {timeAgo(new Date(repo.updated_at), i18n.language)}
                      </TableCell>
                    </TableRow>
                  );
                })}
                {repos.length === 0 && (
                  <TableRow>
                    <TableCell colSpan={3} className="whitespace-normal py-6 text-center text-sm text-muted-foreground">
                      {t("repo_list_page.no_repositories_yet")}
                    </TableCell>
                  </TableRow>
                )}
                {repos.length > 0 && visibleRepos.length === 0 && (
                  <TableRow>
                    <TableCell colSpan={3} className="whitespace-normal py-6 text-center text-sm text-muted-foreground">
                      {t("repo_list_page.no_match", { filter })}
                    </TableCell>
                  </TableRow>
                )}
              </TableBody>
            </Table>
          </Card>
          {visibleCount < visibleRepos.length && (
            <div className="mt-4 flex flex-col items-center gap-1">
              <Button variant="outline" onClick={() => setVisibleCount((n) => n + PAGE_SIZE)}>
                {t("repo_list_page.load_more")}
              </Button>
              <p className="text-xs text-muted-foreground">{t("repo_list_page.showing_x_of_y", { shown: pagedRepos.length, total: visibleRepos.length })}</p>
            </div>
          )}
        </>
      )}

      <CreateRepoDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        onCreated={(repo) => navigate(`/repos/${repo.id}/tree`, { state: { repoPath: repo.path, orgId: repo.org_id } })}
      />
      <ImportRepoDialog
        open={importOpen}
        onOpenChange={setImportOpen}
        onImported={(repo) =>
          // NF-33: lands on Mirrors, not the tree view -- "import via
          // mirror-then-detach" isn't done until the caller can *see*
          // and use the real mirror this left behind (§3.9's own
          // "a permanently-mirrored repo answers the procurement
          // question wrongly" concern is about detach being genuinely
          // discoverable, not just reachable through the API).
          navigate(`/repos/${repo.id}/mirrors`, { state: { repoPath: repo.path } })
        }
      />
    </div>
  );
}

/// REQ-RMR-013: the mirror badge and its expandable summary come straight
/// from the repository list response -- no admin-only request per row. The
/// history link is shown only when the caller may open that admin page; the
/// summary itself is safe for every reader (no URL, no secret).
function mirrorAggregate(mirrors: NonNullable<RepoSummary["mirror"]>["mirrors"]): { label: string; badge: string } {
  const statuses = mirrors.flatMap((mirror) => [
    ...(mirror.direction === "pull" || mirror.direction === "both" ? [mirror.last_pull_outcome] : []),
    ...(mirror.direction === "push" || mirror.direction === "both" ? [mirror.last_push_outcome] : []),
  ]);
  if (statuses.some((status) => status?.startsWith("error"))) return { label: "error", badge: "border-red-300 text-red-700" };
  if (statuses.some((status) => status === "partial")) return { label: "partial", badge: "border-amber-300 text-amber-700" };
  if (statuses.some((status) => status === "success")) return { label: "success", badge: "border-green-300 text-green-700" };
  if (statuses.some((status) => status === "nothing")) return { label: "—", badge: "text-muted-foreground" };
  return { label: "never", badge: "text-muted-foreground" };
}

function MirrorSummary({ repo }: { repo: RepoSummary }) {
  const { t } = useTranslation();
  const mirrors = repo.mirror?.mirrors ?? [];
  if (mirrors.length === 0) return null;
  const tone = mirrorAggregate(mirrors);
  return (
    <details className="mt-1" onClick={(event) => event.stopPropagation()}>
      <summary className="inline-flex cursor-pointer list-none">
        <Badge variant="outline" className={cn("gap-1 text-[11px]", tone.badge)}>
          <GitFork className="size-3" />
          {t("repo_list_page.mirror_badge")} · {tone.label}
        </Badge>
      </summary>
      <div className="mt-1 flex flex-col gap-1 rounded border bg-muted/40 p-2 text-[11px]">
        {mirrors.map((mirror) => (
          <div key={mirror.mirror_id} className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span className="font-medium">{t(`repo_mirrors_page.directions.${mirror.direction}`, { defaultValue: mirror.direction })}</span>
            {(mirror.direction === "pull" || mirror.direction === "both") && (
              <span className="flex items-center gap-1">
                {t("repo_mirrors_page.directions.pull")}: <MirrorState status={mirror.last_pull_status} at={mirror.last_pull_synced_at} />
              </span>
            )}
            {(mirror.direction === "push" || mirror.direction === "both") && (
              <span className="flex items-center gap-1">
                {t("repo_mirrors_page.directions.push")}: <MirrorState status={mirror.last_push_status} at={mirror.last_push_synced_at} />
              </span>
            )}
          </div>
        ))}
        {repo.can_admin && (
          <Link to={`/repos/${repo.id}/mirrors`} className="text-primary hover:underline" onClick={(event) => event.stopPropagation()}>
            {t("repo_list_page.mirror_history")}
          </Link>
        )}
      </div>
    </details>
  );
}

function MirrorState({ status, at }: { status?: string; at?: string }) {
  const { t, i18n } = useTranslation();
  if (!status) return <span className="text-muted-foreground">{t("repo_mirrors_page.never_synced")}</span>;
  const label = status === "nothing" ? t("repo_mirrors_page.nothing_to_transfer") : status.startsWith("error") ? t("repo_list_page.mirror_error") : status;
  const tone = status.startsWith("error") ? "text-red-700" : status.startsWith("partial") ? "text-amber-700" : status === "nothing" ? "text-muted-foreground" : "text-green-700";
  return (
    <span className={tone} title={status}>
      {label}
      {at ? ` · ${timeAgo(new Date(at), i18n.language)}` : ""}
    </span>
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
/// Backlog item 1: exported (not module-private) so `OrgDetailPage` can
/// reuse this exact dialog -- the same "org picker filtered to
/// `action=admin` so it can never offer an org that 403s on submit"
/// behavior this page's own header button already relies on -- rather
/// than duplicating a second create-repo form. `lockedOrg`, when given,
/// preselects that org and hides the picker entirely (still fetches the
/// admin-org list first, so submitting still 403s honestly if the
/// caller's standing on it changed since the page loaded, instead of
/// skipping that check).
export function CreateRepoDialog({
  open,
  onOpenChange,
  onCreated,
  lockedOrg,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (repo: RepoSummary) => void;
  lockedOrg?: { id: string; path: string };
}) {
  const { t } = useTranslation();
  const [path, setPath] = useState("");
  const [orgId, setOrgId] = useState("");
  const [orgs, setOrgs] = useState<OrgSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setPath("");
    setOrgId(lockedOrg?.id ?? "");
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
  }, [open, lockedOrg?.id]);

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
          <DialogTitle>{t("repo_list_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_list_page.create_dialog.path_placeholder")} value={path} onChange={(e) => setPath(e.target.value)} />
          {lockedOrg ? (
            <p className="text-sm text-muted-foreground">
              {t("repo_list_page.create_dialog.creating_in", { org: lockedOrg.path })}
            </p>
          ) : (
            <Select value={orgId} onValueChange={setOrgId} disabled={orgs === null || orgs.length === 0}>
              <SelectTrigger className="w-full">
                <SelectValue
                  placeholder={
                    orgs === null
                      ? t("repo_list_page.create_dialog.loading_organizations")
                      : orgs.length === 0
                        ? t("repo_list_page.create_dialog.no_organization_available")
                        : t("repo_list_page.create_dialog.select_organization")
                  }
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
          )}
          {!lockedOrg && orgs?.length === 0 && (
            <p className="text-xs text-muted-foreground">
              {t("repo_list_page.create_dialog.need_admin_hint")} <Link to="/orgs">{t("repo_list_page.create_dialog.create_one_first")}</Link>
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
            {submitting ? t("repo_list_page.create_dialog.creating") : t("repo_list_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/// UI-19 (`tasks/new_features_plan.md` §3.9): "import via mirror-then-
/// detach." `org_id` has no "none" option, matching `CreateRepoDialog`'s
/// own reasoning plus a real, stricter backend rule this dialog must
/// respect: `POST /repos/import` requires `org_id` outright (a mirror
/// can't be configured on an org-less repository at all, not just as a
/// UI-side nicety like plain repo creation's own optional org).
///
/// **Depends on `NF-33` including its detach route — do not ship a
/// detach-less import** (this row's own DoD): the real submit call runs
/// synchronously against the live remote and, on success, hands the
/// caller straight to `RepoMirrorsPage`'s own real "Detach" action
/// (`RepoListPage`'s `onImported` above) rather than leaving a
/// permanently-mirrored repository with no visible way to stop it.
function ImportRepoDialog({
  open,
  onOpenChange,
  onImported,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onImported: (repo: ImportedRepo) => void;
}) {
  const { t } = useTranslation();
  const [path, setPath] = useState("");
  const [orgId, setOrgId] = useState("");
  const [remoteUrl, setRemoteUrl] = useState("");
  const [orgs, setOrgs] = useState<OrgSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setPath("");
    setOrgId("");
    setRemoteUrl("");
    setError(null);
    setOrgs(null);
    listOrgs({ action: "admin", flat: true })
      .then(setOrgs)
      .catch((e: unknown) => setError(String(e)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const repo = await importRepo(path, orgId, remoteUrl);
      onOpenChange(false);
      onImported(repo);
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
          <DialogTitle>{t("repo_list_page.import_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("repo_list_page.import_dialog.path_placeholder")} value={path} onChange={(e) => setPath(e.target.value)} />
          <Select value={orgId} onValueChange={setOrgId} disabled={orgs === null || orgs.length === 0}>
            <SelectTrigger className="w-full">
              <SelectValue
                placeholder={
                  orgs === null
                    ? t("repo_list_page.import_dialog.loading_organizations")
                    : orgs.length === 0
                      ? t("repo_list_page.import_dialog.no_organization_available")
                      : t("repo_list_page.import_dialog.select_organization")
                }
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
              {t("repo_list_page.import_dialog.need_admin_hint")} <Link to="/orgs">{t("repo_list_page.import_dialog.create_one_first")}</Link>
            </p>
          )}
          <Input placeholder={t("repo_list_page.import_dialog.remote_url_placeholder")} value={remoteUrl} onChange={(e) => setRemoteUrl(e.target.value)} />
          <p className="flex items-start gap-1.5 text-xs text-muted-foreground">
            <Download className="mt-0.5 size-3.5 shrink-0" />
            {t("repo_list_page.import_dialog.pull_notice")}
          </p>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !path.trim() || !orgId || !remoteUrl.trim()}>
            {submitting ? (
              t("repo_list_page.import_dialog.importing")
            ) : (
              <>
                <CheckCircle2 className="size-3.5" />
                {t("repo_list_page.import_dialog.import")}
              </>
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
