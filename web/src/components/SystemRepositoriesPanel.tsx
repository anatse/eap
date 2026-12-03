import { useEffect, useMemo, useState } from "react";
import { AlertCircle, ChevronsUpDown, FolderGit2, Plus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { addSystemRepository, listRepos, listSystemRepositories, removeSystemRepository, type RepoSummary, type SystemRepositoryInfo, type SystemRepositoryRole } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "@/components/ui/command";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";

/// Exactly `metadata::SystemRepositoryRole`'s variants, in the same
/// order `system_repositories.rs`'s own 400 message lists them.
const ROLES: SystemRepositoryRole[] = ["SPEC", "IMPLEMENTATION", "INFRASTRUCTURE", "DOCUMENTATION", "TEST", "SDK", "OTHER"];

function roleLabel(t: (key: string) => string, role: string): string {
  switch (role) {
    case "SPEC":
      return t("system_repositories_panel.role_spec");
    case "IMPLEMENTATION":
      return t("system_repositories_panel.role_implementation");
    case "INFRASTRUCTURE":
      return t("system_repositories_panel.role_infrastructure");
    case "DOCUMENTATION":
      return t("system_repositories_panel.role_documentation");
    case "TEST":
      return t("system_repositories_panel.role_test");
    case "SDK":
      return t("system_repositories_panel.role_sdk");
    case "OTHER":
      return t("system_repositories_panel.role_other");
    default:
      return role;
  }
}

/// Task 9a-1 built the REST surface (`system_repositories.rs`) and
/// deliberately deferred the UI -- this is that UI: a System's explicit
/// engineering composition (which repositories make it up, in what
/// capacity), **not** the ownership listing `OrgReposPanel` already
/// shows. Rendered from `OrgDetailPage` only when `org.kind ===
/// "SYSTEM"` -- a non-System org has no composition to show and the
/// server itself 400s every route here for one.
///
/// The API returns only `{system_id, repo_id, role, created_at}` (no
/// path) -- composition is deliberately not denormalized with ownership
/// data (`system_repositories.rs`'s own module doc), so the
/// human-readable path is resolved client-side against `listRepos()`. A
/// member whose repository doesn't resolve (not readable by this
/// caller, or gone) still renders, showing the raw id, rather than
/// vanishing or crashing -- silently dropping a real composition row
/// would misrepresent what the System is actually made of.
///
/// **The 403 on add is by design, not a bug (D18):** membership is a
/// claim, not a grant, so pulling a repository into a System's
/// composition requires `admin` on *that repository* too, not just on
/// the System. The picker pre-filters out repos already members (a
/// convenience only), but never pre-filters by the caller's standing on
/// each repo -- doing so would silently hide the real, expected 403
/// instead of surfacing the server's own message via `submit`'s `catch`.
export function SystemRepositoriesPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const [members, setMembers] = useState<SystemRepositoryInfo[] | null>(null);
  const [repos, setRepos] = useState<RepoSummary[]>([]);
  const [error, setError] = useState<string | null>(null);

  const [pickerOpen, setPickerOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [selectedRepo, setSelectedRepo] = useState<RepoSummary | null>(null);
  const [role, setRole] = useState<SystemRepositoryRole>(ROLES[0]);
  const [submitting, setSubmitting] = useState(false);

  const [confirming, setConfirming] = useState<SystemRepositoryInfo | null>(null);

  async function load() {
    try {
      setMembers(await listSystemRepositories(orgId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // Best-effort: only used to turn a member's `repo_id` into a
    // readable path (here and in the picker) -- a failure here degrades
    // to showing raw ids, this panel's own documented fallback, never a
    // fatal error. Unscoped (no `orgId` filter): a System's composition
    // can be built from repositories anywhere in the org tree (D12), not
    // just this org's own.
    void listRepos()
      .then(setRepos)
      .catch(() => setRepos([]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);

  const reposById = useMemo(() => new Map(repos.map((r) => [r.id, r])), [repos]);
  const memberRepoIds = useMemo(() => new Set((members ?? []).map((m) => m.repo_id)), [members]);

  const pickerCandidates = useMemo(() => {
    const q = query.trim().toLowerCase();
    return repos.filter((r) => !memberRepoIds.has(r.id) && (q === "" || r.path.toLowerCase().includes(q)));
  }, [repos, memberRepoIds, query]);

  async function submit() {
    if (!selectedRepo) return;
    setSubmitting(true);
    setError(null);
    try {
      await addSystemRepository(orgId, selectedRepo.id, role);
      setSelectedRepo(null);
      setQuery("");
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">{t("system_repositories_panel.title")}</h2>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {members === null && !error && (
        <div className="flex flex-col gap-1.5">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-8 w-full" />
          ))}
        </div>
      )}

      {members && (
        <ul className="mb-3 divide-y rounded-lg border">
          {members.map((m) => {
            const repo = reposById.get(m.repo_id);
            return (
              <li key={m.repo_id} className="flex items-center gap-3 px-3 py-2 text-sm">
                <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                <span className="min-w-0 flex-1 truncate font-mono">{repo ? repo.path : m.repo_id}</span>
                <Badge variant="secondary">{roleLabel(t, m.role)}</Badge>
                <Button variant="ghost" size="sm" title={t("system_repositories_panel.remove_member")} onClick={() => setConfirming(m)}>
                  <Trash2 className="size-3.5" />
                </Button>
              </li>
            );
          })}
          {members.length === 0 && <li className="px-3 py-4 text-center text-sm text-muted-foreground">{t("system_repositories_panel.no_members")}</li>}
        </ul>
      )}

      <div className="flex items-center gap-2">
        <Popover open={pickerOpen} onOpenChange={setPickerOpen}>
          <PopoverTrigger asChild>
            <Button variant="outline" size="sm" className="flex-1 justify-between font-normal">
              <span className="truncate font-mono">{selectedRepo ? selectedRepo.path : t("system_repositories_panel.select_a_repo")}</span>
              <ChevronsUpDown className="size-3.5 shrink-0 opacity-50" />
            </Button>
          </PopoverTrigger>
          <PopoverContent className="w-80 p-0">
            {/* shouldFilter={false}: `pickerCandidates` is already
                filtered against `query` above -- cmdk's own fuzzy
                matcher scoring the same list again would just be a
                second, redundant filter. */}
            <Command shouldFilter={false}>
              <CommandInput placeholder={t("system_repositories_panel.search_repos_placeholder")} value={query} onValueChange={setQuery} />
              <CommandList>
                <CommandEmpty>{t("system_repositories_panel.no_matching_repos")}</CommandEmpty>
                <CommandGroup>
                  {pickerCandidates.map((r) => (
                    <CommandItem
                      key={r.id}
                      value={r.id}
                      onSelect={() => {
                        setSelectedRepo(r);
                        setPickerOpen(false);
                      }}
                    >
                      <span className="truncate font-mono">{r.path}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              </CommandList>
            </Command>
          </PopoverContent>
        </Popover>
        <Select value={role} onValueChange={(v) => setRole(v as SystemRepositoryRole)}>
          <SelectTrigger size="sm" className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ROLES.map((r) => (
              <SelectItem key={r} value={r}>
                {roleLabel(t, r)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !selectedRepo}>
          <Plus className="size-3.5" />
          {t("system_repositories_panel.add")}
        </Button>
      </div>

      {confirming && (
        <RemoveMemberDialog
          orgId={orgId}
          member={confirming}
          repoLabel={reposById.get(confirming.repo_id)?.path ?? confirming.repo_id}
          onOpenChange={(open) => !open && setConfirming(null)}
          onRemoved={load}
        />
      )}
    </div>
  );
}

/// The confirmation step: removing a repository from a System's
/// composition is not destructive to the repository itself (the
/// server's own doc: "takes nothing away from whoever actually
/// owns/administers it"), but it does change what the System claims to
/// be made of, so it's still a real, deliberate action -- not a
/// bare-click `Trash2`, unlike e.g. `RepoMirrorsPage`'s detach.
function RemoveMemberDialog({
  orgId,
  member,
  repoLabel,
  onOpenChange,
  onRemoved,
}: {
  orgId: string;
  member: SystemRepositoryInfo;
  repoLabel: string;
  onOpenChange: (open: boolean) => void;
  onRemoved: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await removeSystemRepository(orgId, member.repo_id);
      onOpenChange(false);
      await onRemoved();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("system_repositories_panel.remove_dialog.title")}</DialogTitle>
          <DialogDescription>{t("system_repositories_panel.remove_dialog.description", { repo: repoLabel })}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)} disabled={submitting}>
            {t("system_repositories_panel.remove_dialog.cancel")}
          </Button>
          <Button variant="destructive" onClick={() => void submit()} disabled={submitting}>
            {t("system_repositories_panel.remove_dialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
