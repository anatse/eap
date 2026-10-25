import { useEffect, useState } from "react";
import { AlertCircle, FlaskConical, Plus, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createOrg, listOrgs, listRepos, type OrgSummary } from "@/api";
import { Link } from "react-router";
import { OrgTree } from "@/components/OrgTree";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";

/// An organization the automated tests created: their names end in a timestamp ("Acme Branches 1792834772784"). On the stand they were
/// 75 of 78 rows and buried the three real ones, so they are folded by default -- said on the page, one switch away.
function isTestOrg(org: OrgSummary): boolean {
  return /\s\d{10,}$/.test(org.name);
}

type KindFilter = "all" | "SYSTEM" | "ORGANIZATION";

export function OrgsPage() {
  const { t } = useTranslation();
  const [roots, setRoots] = useState<OrgSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [version, setVersion] = useState(0);
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState<KindFilter>("all");
  const [showTests, setShowTests] = useState(false);
  // What was created here is shown whatever its name: a new organization never disappears into the folded ones.
  const [created, setCreated] = useState<Set<string>>(new Set());
  // Organizations below the roots: the tree opens one root at a time, so the search reads them from the flat list.
  const [nested, setNested] = useState<OrgSummary[]>([]);
  const [repoCounts, setRepoCounts] = useState<Map<string, number> | undefined>(undefined);

  async function load() {
    try {
      setRoots(await listOrgs());
    } catch (e) {
      setError(String(e));
    }
  }

  async function reloadEverything() {
    setVersion((v) => v + 1);
    await load();
  }

  useEffect(() => {
    void load();
    listOrgs({ flat: true })
      .then((all) => setNested(all.filter((o) => o.parent_id)))
      .catch(() => setNested([]));
    listRepos()
      .then((repos) => {
        const counts = new Map<string, number>();
        for (const r of repos) if (r.org_id) counts.set(r.org_id, (counts.get(r.org_id) ?? 0) + 1);
        setRepoCounts(counts);
      })
      .catch(() => setRepoCounts(undefined));
  }, [version]);

  const tests = (roots ?? []).filter((o) => isTestOrg(o) && !created.has(o.id));
  const needle = query.trim().toLowerCase();
  const visible = (roots ?? []).filter(
    (o) =>
      (showTests || !isTestOrg(o) || created.has(o.id)) &&
      (kind === "all" || (kind === "SYSTEM" ? o.kind === "SYSTEM" : o.kind !== "SYSTEM")) &&
      (!needle || o.name.toLowerCase().includes(needle) || o.slug.toLowerCase().includes(needle)),
  );
  const hiddenRootSlugs = new Set(showTests ? [] : tests.map((o) => o.slug));
  const rootSlug = (o: OrgSummary) => o.path.split("/").filter(Boolean)[0] ?? "";
  const nestedMatches = needle
    ? nested.filter(
        (o) =>
          !hiddenRootSlugs.has(rootSlug(o)) &&
          (kind === "all" || (kind === "SYSTEM" ? o.kind === "SYSTEM" : o.kind !== "SYSTEM")) &&
          (o.name.toLowerCase().includes(needle) || o.slug.toLowerCase().includes(needle)),
      )
    : [];
  const families = Object.entries(
    tests.reduce<Record<string, number>>((acc, o) => {
      const family = o.name.replace(/\s*\d{10,}$/, "");
      acc[family] = (acc[family] ?? 0) + 1;
      return acc;
    }, {}),
  ).sort((a, b) => b[1] - a[1]);
  const testRepos = repoCounts ? tests.reduce((n, o) => n + (repoCounts.get(o.id) ?? 0), 0) : null;

  return (
    <div className="mx-auto max-w-6xl px-4 py-8">
      <div className="mb-5 flex flex-wrap items-end gap-3">
        <div>
          <h1 className="font-heading text-xl font-semibold">{t("orgs_page.title")}</h1>
          {roots && (
            <p className="text-xs text-muted-foreground">
              {t("orgs_page.summary", { count: roots.length - tests.length })}
              {tests.length > 0 && ` · ${t(showTests ? "orgs_page.tests_shown" : "orgs_page.tests_hidden", { count: tests.length })}`}
            </p>
          )}
        </div>
        <Button size="sm" className="ml-auto" onClick={() => setCreateOpen(true)}>
          <Plus className="size-3.5" />
          {t("orgs_page.new_organization")}
        </Button>
      </div>

      <div className="mb-4 flex flex-wrap items-center gap-3">
        <div className="relative w-full max-w-xs">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
          <Input value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t("orgs_page.search_placeholder")} className="pl-8" aria-label={t("orgs_page.search_placeholder")} />
        </div>
        <div className="flex gap-0.5 rounded-lg border bg-card p-0.5">
          {(["all", "SYSTEM", "ORGANIZATION"] as const).map((k) => (
            <button key={k} type="button" onClick={() => setKind(k)} aria-pressed={kind === k} className={cn("rounded-md px-3 py-1 text-sm", kind === k ? "bg-muted font-medium text-foreground" : "text-muted-foreground hover:text-foreground")}>
              {t(`orgs_page.kind_${k}`)}
            </button>
          ))}
        </div>
        {tests.length > 0 && (
          <label className="ml-auto flex cursor-pointer items-center gap-2 text-sm text-muted-foreground" title={t("orgs_page.tests_rule")}>
            <input type="checkbox" checked={showTests} onChange={(e) => setShowTests(e.target.checked)} className="size-3.5" data-testid="orgs-show-tests" />
            {t("orgs_page.show_tests", { count: tests.length })}
          </label>
        )}
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {roots === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-10 w-full rounded-lg" />
          ))}
        </div>
      )}

      {roots && (
        <Card className="gap-0 overflow-hidden p-0">
          <div className="grid grid-cols-[minmax(0,1fr)_7rem_6rem_14rem_2.5rem] gap-3 border-b bg-muted/40 py-2 pr-3 pl-[52px] text-[10.5px] font-semibold tracking-wider text-muted-foreground uppercase">
            <span>{t("orgs_page.col_name")}</span>
            <span>{t("orgs_page.col_kind")}</span>
            <span>{t("orgs_page.col_repos")}</span>
            <span>{t("orgs_page.col_agents")}</span>
            <span />
          </div>
          <ul className="divide-y">
            {visible.map((root) => (
              <OrgTree key={root.id} root={root} version={version} onRootsChanged={reloadEverything} repoCounts={repoCounts} />
            ))}
            {nestedMatches.map((o) => (
              <li key={o.id} className="grid grid-cols-[minmax(0,1fr)_7rem_6rem_14rem_2.5rem] items-center gap-3 px-3 py-2.5 pl-[52px]" data-testid={`org-row-${o.slug}`}>
                <div className="flex min-w-0 flex-col">
                  <Link to={`/orgs/${o.id}`} className="truncate text-sm font-medium hover:underline">
                    {o.name}
                  </Link>
                  <span className="truncate font-mono text-[11px] text-muted-foreground">{t("orgs_page.found_in", { path: o.path })}</span>
                </div>
                <span className="text-xs text-muted-foreground">{t(`project_panel.kind_${o.kind}`)}</span>
                <span className={cn("text-sm", repoCounts?.get(o.id) ? "" : "text-muted-foreground")}>{repoCounts ? (repoCounts.get(o.id) ?? 0) : "—"}</span>
              </li>
            ))}
            {visible.length === 0 && nestedMatches.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{roots.length === 0 ? t("orgs_page.no_organizations_yet") : t("orgs_page.nothing_found")}</li>}
          </ul>
          {!showTests && tests.length > 0 && (
            <div className="flex flex-wrap items-center gap-3 border-t bg-muted/20 px-4 py-3 text-xs text-muted-foreground" data-testid="orgs-hidden-tests">
              <FlaskConical className="size-3.5" />
              <span className="min-w-0 flex-1">
                {t("orgs_page.hidden_summary", {
                  count: tests.length,
                  families: families.slice(0, 4).map(([f, n]) => `${f} ×${n}`).join(", "),
                  more: families.length > 4 ? t("orgs_page.more_families", { count: families.length - 4 }) : "",
                })}
                {testRepos !== null && ` · ${t("orgs_page.repos_in_tests", { count: testRepos })}`}
              </span>
              <button type="button" className="text-sky-600 hover:underline dark:text-sky-400" onClick={() => setShowTests(true)}>{t("orgs_page.show")}</button>
            </div>
          )}
        </Card>
      )}

      <CreateRootOrgDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        onCreated={async (org) => {
          setCreated((prev) => new Set(prev).add(org.id));
          await reloadEverything();
        }}
      />
    </div>
  );
}

function CreateRootOrgDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (org: OrgSummary) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      const org = await createOrg(name, slug);
      setName("");
      setSlug("");
      onOpenChange(false);
      await onCreated(org);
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
          <DialogTitle>{t("orgs_page.create_dialog.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col gap-3">
          <Input placeholder={t("orgs_page.create_dialog.name_placeholder")} value={name} onChange={(e) => setName(e.target.value)} />
          <Input placeholder={t("orgs_page.create_dialog.slug_placeholder")} value={slug} onChange={(e) => setSlug(e.target.value)} />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>
        <DialogFooter>
          <Button onClick={() => void submit()} disabled={submitting || !name || !slug}>
            {submitting ? t("orgs_page.create_dialog.creating") : t("orgs_page.create_dialog.create")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
