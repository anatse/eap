import { useEffect, useMemo, useState } from "react";
import { AlertCircle, ShieldCheck } from "lucide-react";
import { Link, useLocation, useParams } from "react-router";
import { listRepoPermissions, listUsers, type RepoPermissionInfo, type UserInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

function userLabel(u: UserInfo): string {
  return u.display_name ?? u.username;
}

function scopeBadge(perm: RepoPermissionInfo) {
  switch (perm.scope) {
    case "repo":
      return <Badge variant="secondary">Direct on this repository</Badge>;
    case "org":
      return <Badge variant="secondary">Direct on {perm.org_path}</Badge>;
    case "inherited":
      return <Badge variant="outline">Inherited from {perm.org_path}</Badge>;
  }
}

/// UI-18: "who can reach this repo and why" -- the *resolved* picture
/// (`GET /repos/{id}/permissions`), not a raw binding table. Every
/// permission that actually applies here, most-specific-first, each
/// labeled with exactly where it was granted (this repo's own NF-25
/// synthetic node, its containing org directly, or some ancestor
/// further up the tree) -- that labeling is the whole point: a raw
/// `subject/role/effect` table by itself answers nothing a human
/// looking at "can Bob push here, and why" can use.
///
/// **Read-only, by deliberate scope cut.** Managing a *repo-scoped*
/// grant directly from this tab (NF-25's own `POST/DELETE
/// /repos/{id}/role-bindings` already exists and is tested end-to-end)
/// is real, natural follow-on work this task's own DoD -- "who can
/// reach this repo and why," a view, not a management surface --
/// doesn't ask for; org-level grants are already manageable from each
/// org's own page (`RoleBindingsPanel`, UI-17).
export function RepoAccessPage() {
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [permissions, setPermissions] = useState<RepoPermissionInfo[] | null>(null);
  const [users, setUsers] = useState<UserInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void listRepoPermissions(repoId)
      .then(setPermissions)
      .catch((e: unknown) => setError(String(e)));
    // Best-effort, same "degrade to raw subjects, never fatal" reasoning
    // `RoleBindingsPanel` already established -- a resolved-name hint is
    // a nicety, not something this view's own correctness depends on.
    void listUsers()
      .then(setUsers)
      .catch(() => setUsers([]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  const usersBySub = useMemo(() => new Map((users ?? []).map((u) => [u.sub, u])), [users]);

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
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
                <Link
                  to={`/repos/${repoId}/tree`}
                  state={{ repoPath: repoName }}
                  className="inline-block max-w-[8rem] truncate align-bottom font-mono sm:max-w-[16rem]"
                >
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>Access</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      <p className="mb-4 text-sm text-muted-foreground">Every real, currently-applicable grant on this repository, most specific first.</p>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>Something went wrong</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {permissions === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-14 w-full rounded-lg" />
          ))}
        </div>
      )}

      {permissions && (
        <Card className="p-0">
          <ul className="divide-y">
            {permissions.map((perm, i) => {
              const resolved = usersBySub.get(perm.subject);
              return (
                <li key={`${perm.subject}-${perm.role}-${perm.org_path}-${i}`} className="flex items-center gap-3 px-4 py-3 text-sm">
                  <ShieldCheck className="size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-mono">{perm.subject}</div>
                    {resolved && <div className="truncate text-xs text-muted-foreground">{userLabel(resolved)}</div>}
                  </div>
                  <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{perm.role}</span>
                  <span className={`text-xs ${perm.effect === "deny" ? "text-destructive" : "text-muted-foreground"}`}>{perm.effect}</span>
                  {scopeBadge(perm)}
                </li>
              );
            })}
            {permissions.length === 0 && (
              <li className="px-4 py-6 text-center text-sm text-muted-foreground">No one has any standing on this repository.</li>
            )}
          </ul>
        </Card>
      )}
    </div>
  );
}
