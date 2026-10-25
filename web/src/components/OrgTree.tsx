import { useEffect, useMemo, useState } from "react";
import { AlertCircle, Building2, ChevronDown, ChevronRight, FolderKanban, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { getOrgDescendants, type OrgSummary } from "@/api";
import { useRoleStatuses } from "@/components/models/useRoleStatuses";
import { OrgActions } from "@/components/OrgActions";
import { cn } from "@/lib/utils";

/// One root org's full subtree, fetched with a single `GET
/// /orgs/{id}/descendants` call (it already returns every depth, not one
/// level at a time) the first time this root is expanded -- the whole
/// tree is then built and re-rendered client-side from that one flat
/// list, no per-level round trip.
///
/// `version` is `OrgsPage`'s own shared counter, bumped on every
/// create/rename/move anywhere in the page -- a real gap found via
/// browser verification, not assumed: a move changes the *destination*
/// root's own subtree too, but that root's `OrgTree` instance has no
/// other way to learn its already-cached subtree is now stale (the
/// mutation happened through a *different* root's own dialog). Reacting
/// to `version` re-fetches an already-loaded subtree without resetting
/// this tree's own expand state, unlike a blunt full-remount would.
export function OrgTree({
  root,
  version,
  onRootsChanged,
  repoCounts,
}: {
  root: OrgSummary;
  version: number;
  onRootsChanged: () => Promise<void>;
  /** Repositories per organization id, when the list knows them. */
  repoCounts?: Map<string, number>;
}) {
  const { t } = useTranslation();
  const [descendants, setDescendants] = useState<OrgSummary[] | null>(null);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (descendants === null) return; // nothing cached yet -- next expand fetches fresh anyway
    void (async () => {
      setLoading(true);
      setError(null);
      try {
        setDescendants(await getOrgDescendants(root.id));
      } catch (e) {
        setError(String(e));
      } finally {
        setLoading(false);
      }
    })();
    // Only `version` should re-trigger this -- `descendants`/`root.id`
    // are read, not depended on (re-running on every `descendants` write
    // would loop against this same effect's own `setDescendants` call).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [version]);

  async function ensureLoaded() {
    if (descendants !== null) return;
    setLoading(true);
    setError(null);
    try {
      setDescendants(await getOrgDescendants(root.id));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }

  async function toggle(id: string) {
    if (id === root.id && descendants === null) {
      await ensureLoaded();
    }
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }

  /// A mutation anywhere in this subtree invalidates the whole cached
  /// list rather than trying to patch one node in place -- simpler and
  /// correct (a move can change more than one node's own parent_id at
  /// once from this subtree's perspective), at the cost of one extra
  /// real fetch per edit, cheap for an admin console.
  ///
  /// Fetches directly rather than `setDescendants(null)` followed by
  /// `ensureLoaded()` -- a real bug found via browser verification, not
  /// theoretical: `setDescendants` doesn't update the `descendants`
  /// variable this closure already captured, so `ensureLoaded`'s own `if
  /// (descendants !== null) return` guard was reading the *stale*,
  /// still-non-null value and silently no-op'ing, leaving every create/
  /// rename/move appear to succeed (a real 201/200 came back) while the
  /// tree kept showing the old, pre-mutation subtree.
  async function refreshSubtree() {
    setLoading(true);
    setError(null);
    try {
      setDescendants(await getOrgDescendants(root.id));
      setExpandedIds((prev) => new Set(prev).add(root.id));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
    await onRootsChanged();
  }

  const childrenByParent = useMemo(() => {
    const map = new Map<string, OrgSummary[]>();
    for (const o of descendants ?? []) {
      const key = o.parent_id ?? "";
      if (!map.has(key)) map.set(key, []);
      map.get(key)?.push(o);
    }
    return map;
  }, [descendants]);

  function renderNode(org: OrgSummary, depth: number) {
    const isExpanded = expandedIds.has(org.id);
    const isLoadingThis = org.id === root.id && loading;
    const children = childrenByParent.get(org.id) ?? [];

    return (
      <li key={org.id}>
        <div className="grid grid-cols-[minmax(0,1fr)_7rem_6rem_14rem_2.5rem] items-center gap-3 px-3 py-2.5" style={{ paddingLeft: `${depth * 20 + 12}px` }} data-testid={`org-row-${org.slug}`}>
          <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            onClick={() => void toggle(org.id)}
            className="flex size-5 shrink-0 items-center justify-center text-muted-foreground"
            aria-label={isExpanded ? "Collapse" : "Expand"}
          >
            {isLoadingThis ? (
              <Loader2 className="size-3.5 animate-spin" />
            ) : isExpanded ? (
              <ChevronDown className="size-3.5" />
            ) : (
              <ChevronRight className="size-3.5" />
            )}
          </button>
          <span className={cn("flex size-7 shrink-0 items-center justify-center rounded-lg", org.kind === "SYSTEM" ? "bg-violet-500/15 text-violet-600 dark:text-violet-300" : "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400")}>
            {org.kind === "SYSTEM" ? <FolderKanban className="size-3.5" aria-label="Project" /> : <Building2 className="size-3.5" />}
          </span>
          <div className="flex min-w-0 flex-col">
            <Link to={`/orgs/${org.id}`} className="truncate text-sm font-medium hover:underline">
              {org.name}
            </Link>
            <span className="truncate font-mono text-[11px] text-muted-foreground">{org.slug}</span>
          </div>
          </div>
          <span className="text-xs text-muted-foreground">{t(`project_panel.kind_${org.kind}`)}</span>
          <span className={cn("text-sm", repoCounts?.get(org.id) ? "" : "text-muted-foreground")}>{repoCounts ? (repoCounts.get(org.id) ?? 0) : "—"}</span>
          <AgentRoles orgId={org.id} />
          <div className="flex justify-end">
            <OrgActions org={org} onChanged={refreshSubtree} />
          </div>
        </div>
        {isExpanded && (
          <ul className="border-t">
            {children.map((child) => renderNode(child, depth + 1))}
            {children.length === 0 && !isLoadingThis && (
              <li className="px-3 py-2 text-xs text-muted-foreground" style={{ paddingLeft: `${(depth + 1) * 20 + 12}px` }}>
                {t("orgs_page.no_sub_orgs")}
              </li>
            )}
          </ul>
        )}
      </li>
    );
  }

  return (
    <>
      {renderNode(root, 0)}
      {error && (
        <li className="flex items-center gap-2 px-3 py-2 text-xs text-destructive">
          <AlertCircle className="size-3.5" />
          {error}
        </li>
      )}
    </>
  );
}

/// The three agent roles of an organization as dots: served or not, the way its Models page reads them.
function AgentRoles({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const { roles, empty, error } = useRoleStatuses(orgId);
  if (error) return <span className="text-xs text-muted-foreground">—</span>;
  if (!roles) return <span className="h-3 w-24 animate-pulse rounded bg-muted" />;
  if (empty) return <span className="text-xs text-muted-foreground">{t("orgs_page.agents_not_set_up")}</span>;
  return (
    <span className="flex flex-wrap items-center gap-x-2.5 gap-y-1" data-testid="org-agent-roles">
      {roles.map((r) => (
        <span key={r.role} className={cn("flex items-center gap-1 font-mono text-[11px]", r.state === "ok" ? "text-muted-foreground" : "text-destructive")} title={t(`org_models.graph.role_state_${r.state}`)}>
          <span className={cn("size-1.5 rounded-full", r.state === "ok" ? "bg-emerald-500" : "bg-destructive")} />
          {r.role}
        </span>
      ))}
    </span>
  );
}
