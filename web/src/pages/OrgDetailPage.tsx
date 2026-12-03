import { Fragment, type ReactNode, useEffect, useState } from "react";
import { AlertCircle, ArrowRight, Bot, Building2, FileText, FolderKanban, Pencil, Plus, ShieldCheck, Users } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import {
  getOrg,
  getOrgDescendants,
  getRunJournalSettings,
  listOrgBranchProtectionDefaults,
  listOrgs,
  listRepos,
  listRoleBindings,
  listTaskReferencePatterns,
  type OrgSummary,
  type RoleBindingInfo,
  type RunJournalSettings,
} from "@/api";
import { useRoleStatuses } from "@/components/models/useRoleStatuses";
import { OrgBranchProtectionDefaultsPanel } from "@/components/OrgBranchProtectionDefaultsPanel";
import { OrgAiReviewProcessesPanel } from "@/components/OrgAiReviewProcessesPanel";
import { OrgAiReviewDataPolicyPanel } from "@/components/OrgAiReviewDataPolicyPanel";
import { OrgReposPanel } from "@/components/OrgReposPanel";
import { OrgRunJournalPanel } from "@/components/OrgRunJournalPanel";
import { OrgValidationsPanel } from "@/components/OrgValidationsPanel";
import { OrgDynamicParametersPanel } from "@/components/OrgDynamicParametersPanel";
import { OrgModelsPage } from "@/pages/OrgModelsPage";
import { ProjectPanel } from "@/components/ProjectPanel";
import { RoleBindingsPanel } from "@/components/RoleBindingsPanel";
import { SystemRepositoriesPanel } from "@/components/SystemRepositoriesPanel";
import { TaskReferencePatternsPanel } from "@/components/TaskReferencePatternsPanel";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { isKnownOnlyByToken, resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";
import { cn } from "@/lib/utils";
import { CreateRepoDialog } from "@/pages/RepoListPage";

/// The organization's page in tabs. User report: it used to be one long card -- the node type and an empty monospace description
/// first, then three rows for one person, two rule forms open with no rules in them, and the repositories last. The overview now
/// answers "what is this, what is in it, who is in it, do its agents work"; the settings moved to their own tabs.
const TABS = ["overview", "members", "models", "rules", "review", "journal", "validations"] as const;
type Tab = (typeof TABS)[number];

export function OrgDetailPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { orgId = "" } = useParams<{ orgId: string }>();
  const [params, setParams] = useSearchParams();
  const tab: Tab = TABS.find((x) => x === params.get("tab")) ?? "overview";
  const [org, setOrg] = useState<OrgSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [repoCount, setRepoCount] = useState<number | null>(null);
  const [bindings, setBindings] = useState<RoleBindingInfo[] | null>(null);
  // Organizations are a tree: what is below this one, and the chain above it.
  const [subs, setSubs] = useState<OrgSummary[] | null>(null);
  const [ancestors, setAncestors] = useState<OrgSummary[]>([]);
  // Backlog item 1: repo creation already existed from the repo-list
  // header (`CreateRepoDialog`, `RepoListPage.tsx`) but not from the
  // organization's own page -- reused here (not duplicated) with this
  // org preselected and its own picker hidden (`lockedOrg`).
  const [createRepoOpen, setCreateRepoOpen] = useState(false);

  useEffect(() => {
    getOrg(orgId)
      .then(setOrg)
      .catch((e: unknown) => setError(String(e)));
    listRepos(orgId).then((r) => setRepoCount(r.length)).catch(() => setRepoCount(null));
    // Listing bindings needs `admin`; without it the counts are simply not shown.
    listRoleBindings(orgId).then((b) => setBindings(Array.isArray(b) ? b : null)).catch(() => setBindings(null));
  }, [orgId, tab]);

  useEffect(() => {
    setSubs(null);
    setAncestors([]);
    getOrgDescendants(orgId).then((d) => setSubs(Array.isArray(d) ? d : null)).catch(() => setSubs(null));
    // The chain above is read from the flat list; an organization the caller cannot see ends it.
    Promise.all([getOrg(orgId), listOrgs({ flat: true })])
      .then(([self, all]) => {
        const byId = new Map(all.map((o) => [o.id, o]));
        const chain: OrgSummary[] = [];
        for (let up = self.parent_id ? byId.get(self.parent_id) : undefined; up && chain.length < 32; up = up.parent_id ? byId.get(up.parent_id) : undefined) chain.unshift(up);
        setAncestors(chain);
      })
      .catch(() => setAncestors([]));
  }, [orgId]);

  const members = bindings ? new Set(bindings.map((b) => b.subject)).size : null;
  const KindIcon = org?.kind === "SYSTEM" ? FolderKanban : Building2;

  return (
    <div className={cn("mx-auto px-4 py-8", tab === "models" ? "max-w-7xl" : "max-w-6xl")}>
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/orgs">{t("app_header.organizations")}</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          {ancestors.map((a) => (
            <Fragment key={a.id}>
              <BreadcrumbSeparator />
              <BreadcrumbItem>
                <BreadcrumbLink asChild>
                  <Link to={`/orgs/${a.id}`}>{a.name}</Link>
                </BreadcrumbLink>
              </BreadcrumbItem>
            </Fragment>
          ))}
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage>{org?.name ?? `${orgId.slice(0, 8)}…`}</BreadcrumbPage>
          </BreadcrumbItem>
        </BreadcrumbList>
      </Breadcrumb>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {!org && !error && <Skeleton className="mb-4 h-16 w-full" />}

      {org && (
        <div className="mb-5 flex flex-wrap items-center gap-3">
          <div className={cn("flex size-11 items-center justify-center rounded-xl", org.kind === "SYSTEM" ? "bg-violet-500/15 text-violet-600 dark:text-violet-300" : "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400")}>
            <KindIcon className="size-5" />
          </div>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h1 className="font-heading text-xl font-semibold">{org.name}</h1>
              <span className="rounded-full border px-2 py-0.5 text-[11px] text-muted-foreground">{t(`project_panel.kind_${org.kind}`)}</span>
            </div>
            <p className="text-xs text-muted-foreground">
              <span className="font-mono">{org.path}</span>
              {subs !== null && subs.length > 0 && ` · ${t("org_detail.sub_orgs_count", { count: subs.length })}`}
              {repoCount !== null && ` · ${t("org_detail.repos_count", { count: repoCount })}`}
              {members !== null && ` · ${t("org_detail.members_count", { count: members })}`}
            </p>
          </div>
          <Button variant="outline" size="sm" className="ml-auto" onClick={() => setCreateRepoOpen(true)}>
            <Plus className="size-3.5" />
            {t("repo_list_page.new_repository")}
          </Button>
        </div>
      )}

      {org && (
        <nav className="mb-5 flex flex-wrap gap-6 border-b" aria-label={t("org_detail.sections")}>
          {TABS.map((x) => (
            <button
              key={x}
              type="button"
              onClick={() => setParams(x === "overview" ? {} : { tab: x })}
              aria-current={tab === x ? "page" : undefined}
              data-testid={`org-tab-${x}`}
              className={cn("-mb-px flex items-center gap-1.5 border-b-2 pb-2.5 text-sm transition-colors", tab === x ? "border-emerald-500 font-medium text-foreground" : "border-transparent text-muted-foreground hover:text-foreground")}
            >
              {t(`org_detail.tab_${x}`)}
              {x === "members" && members !== null && <span className="rounded-md bg-muted px-1.5 text-[11px] text-muted-foreground">{members}</span>}
            </button>
          ))}
        </nav>
      )}

      {org && (
        <CreateRepoDialog
          open={createRepoOpen}
          onOpenChange={setCreateRepoOpen}
          lockedOrg={{ id: org.id, path: org.path }}
          onCreated={(repo) => navigate(`/repos/${repo.id}/tree`, { state: { repoPath: repo.path, orgId: repo.org_id } })}
        />
      )}

      {org && tab === "overview" && (
        <div className="grid gap-5 lg:grid-cols-[1fr_22rem] lg:items-start">
          <div className="flex min-w-0 flex-col gap-5">
            <AboutCard org={org} onUpdated={setOrg} />
            {org.kind === "SYSTEM" && (
              <Card className="p-4">
                <SystemRepositoriesPanel orgId={org.id} />
              </Card>
            )}
            <Card className="p-4">
              <OrgReposPanel orgId={org.id} />
            </Card>
          </div>
          <div className="flex flex-col gap-4">
            {subs !== null && subs.length > 0 && <SubOrgsCard org={org} subs={subs} />}
            <AgentsCard orgId={org.id} />
            <MembersCard bindings={bindings} onOpen={() => setParams({ tab: "members" })} />
            <RulesCard orgId={org.id} onOpen={(x) => setParams({ tab: x })} />
          </div>
        </div>
      )}

      {org && tab === "members" && (
        <Card className="max-w-3xl p-4">
          <RoleBindingsPanel orgId={org.id} />
        </Card>
      )}

      {org && tab === "models" && <OrgModelsPage embeddedOrgId={org.id} />}

      {org && tab === "rules" && (
        <div className="flex max-w-3xl flex-col gap-4">
          <Card className="p-4">
            <OrgBranchProtectionDefaultsPanel orgId={org.id} />
          </Card>
          <Card className="p-4">
            <TaskReferencePatternsPanel orgId={org.id} />
          </Card>
          <Card className="p-4">
            <OrgDynamicParametersPanel orgId={org.id} />
          </Card>
        </div>
      )}

      {org && tab === "review" && (
        <Card className="max-w-4xl p-4">
          <OrgAiReviewProcessesPanel orgId={org.id} />
          <OrgAiReviewDataPolicyPanel orgId={org.id} />
        </Card>
      )}

      {org && tab === "validations" && (
        <div data-testid="org-validations-tab">
          <OrgValidationsPanel orgId={org.id} />
        </div>
      )}

      {org && tab === "journal" && (
        <Card className="max-w-3xl p-4">
          <OrgRunJournalPanel orgId={org.id} />
        </Card>
      )}
    </div>
  );
}

function SideCard({ icon: Icon, title, link, onLink, to, children, testid }: { icon: typeof Bot; title: string; link?: string; onLink?: () => void; to?: string; children: ReactNode; testid?: string }) {
  const linkClass = "ml-auto flex items-center gap-1 text-xs text-sky-600 hover:underline dark:text-sky-400";
  return (
    <section className="flex flex-col gap-3 rounded-xl border bg-card p-4" data-testid={testid}>
      <div className="flex items-center gap-2">
        <Icon className="size-4 text-muted-foreground" />
        <h2 className="text-sm font-semibold">{title}</h2>
        {link && to && <Link to={to} className={linkClass}>{link}<ArrowRight className="size-3" /></Link>}
        {link && onLink && <button type="button" onClick={onLink} className={linkClass}>{link}<ArrowRight className="size-3" /></button>}
      </div>
      {children}
    </section>
  );
}

/// The description, read as text; editing it (and the node type) is one click away instead of an open form on every visit.
function AboutCard({ org, onUpdated }: { org: OrgSummary; onUpdated: (org: OrgSummary) => void }) {
  const { t } = useTranslation();
  const [editing, setEditing] = useState(false);
  const doc = (org.architecture_doc ?? "").trim();
  return (
    <section className="rounded-xl border bg-card p-4" data-testid="org-about">
      {editing ? (
        <ProjectPanel
          org={org}
          onUpdated={(updated) => {
            onUpdated(updated);
            setEditing(false);
          }}
        />
      ) : (
        <>
          <div className="mb-2 flex items-center gap-2">
            <FileText className="size-4 text-muted-foreground" />
            <h2 className="text-sm font-semibold">{t("org_detail.about")}</h2>
            {doc && (
              <Button variant="ghost" size="sm" className="ml-auto h-7" onClick={() => setEditing(true)}>
                <Pencil className="size-3.5" />
                {t("org_detail.edit")}
              </Button>
            )}
          </div>
          {doc ? (
            <p className="text-sm leading-relaxed whitespace-pre-wrap text-muted-foreground">{doc}</p>
          ) : (
            <div className="flex flex-col items-start gap-3 rounded-lg border border-dashed p-4">
              <p className="text-sm text-muted-foreground">{t("org_detail.no_description")}</p>
              <Button variant="outline" size="sm" onClick={() => setEditing(true)}>
                <Pencil className="size-3.5" />
                {t("org_detail.write_description")}
              </Button>
            </div>
          )}
        </>
      )}
    </section>
  );
}

/// The organizations directly below this one, each with how many are below it in turn.
function SubOrgsCard({ org, subs }: { org: OrgSummary; subs: OrgSummary[] }) {
  const { t } = useTranslation();
  const below = (id: string): number => subs.filter((o) => o.parent_id === id).reduce((n, o) => n + 1 + below(o.id), 0);
  const direct = subs.filter((o) => o.parent_id === org.id);
  return (
    <SideCard icon={Building2} title={t("org_detail.sub_orgs")} testid="org-sub-orgs">
      <ul className="flex flex-col gap-1.5">
        {direct.map((o) => (
          <li key={o.id} className="flex items-center gap-2 text-sm">
            <Link to={`/orgs/${o.id}`} className="min-w-0 truncate hover:underline">
              {o.name}
            </Link>
            {below(o.id) > 0 && <span className="ml-auto shrink-0 text-xs text-muted-foreground">{t("org_detail.sub_orgs_deeper", { count: below(o.id) })}</span>}
          </li>
        ))}
      </ul>
    </SideCard>
  );
}

function AgentsCard({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  const { roles, empty, error } = useRoleStatuses(orgId);
  return (
    <SideCard icon={Bot} title={t("org_detail.agents")} link={t("org_detail.to_models")} to={`/orgs/${orgId}?tab=models`} testid="org-agents">
      {error && <p className="text-xs text-muted-foreground">{t("org_detail.agents_unavailable")}</p>}
      {!error && !roles && <Skeleton className="h-16 w-full" />}
      {roles && empty && <p className="text-xs text-muted-foreground">{t("org_detail.agents_not_set_up")}</p>}
      {roles && !empty && (
        <ul className="flex flex-col gap-1.5 text-sm">
          {roles.map((r) => (
            <li key={r.role} className="flex items-center gap-2" data-state={r.state}>
              <span className={cn("size-1.5 rounded-full", r.state === "ok" ? "bg-emerald-500" : "bg-destructive")} />
              <span className="font-mono text-[13px]">{r.role}</span>
              <span className={cn("ml-auto truncate text-xs", r.state === "ok" ? "text-muted-foreground" : "text-destructive")}>
                {r.state === "ok" ? r.deployment?.slug : t(`org_models.graph.role_state_${r.state}`)}
              </span>
            </li>
          ))}
        </ul>
      )}
    </SideCard>
  );
}

function MembersCard({ bindings, onOpen }: { bindings: RoleBindingInfo[] | null; onOpen: () => void }) {
  const { t } = useTranslation();
  const users = useUserDirectory();
  const subjects = bindings ? [...new Set(bindings.map((b) => b.subject))] : [];
  // The strongest allowed role first: what a person can do, not every row that says so.
  const rank = ["reader", "developer", "maintainer", "owner", "admin"];
  const top = (subject: string) => (bindings ?? []).filter((b) => b.subject === subject && b.effect === "allow").map((b) => b.role).sort((a, b) => rank.indexOf(b) - rank.indexOf(a))[0];
  const repeated = subjects.filter((s) => (bindings ?? []).filter((b) => b.subject === s).length > 1);
  return (
    <SideCard icon={Users} title={t("org_detail.members")} link={t("org_detail.manage")} onLink={onOpen} testid="org-members">
      {bindings === null ? (
        <p className="text-xs text-muted-foreground">{t("org_detail.members_unavailable")}</p>
      ) : (
        <>
          <ul className="flex flex-col gap-2 text-sm">
            {subjects.slice(0, 6).map((s) => {
              const token = isKnownOnlyByToken(users, s);
              const name = resolveDisplayName(users, s);
              const role = top(s);
              return (
                <li key={s} className="flex min-w-0 items-center gap-2.5">
                  <span className={token ? "flex size-6 shrink-0 items-center justify-center rounded-md bg-violet-500/10 text-violet-600 dark:text-violet-300" : "flex size-6 shrink-0 items-center justify-center rounded-full border bg-secondary font-mono text-[9px] text-muted-foreground"}>
                    {token ? <Bot className="size-3" /> : name.slice(0, 2).toUpperCase()}
                  </span>
                  <span className="truncate">{name}</span>
                  <span className="ml-auto shrink-0 text-xs text-muted-foreground">{role ? (role === "maintainer" ? t("role_bindings_panel.role_maintainer") : t(`repo_access_page.role_${role}`, role)) : ""}</span>
                </li>
              );
            })}
          </ul>
          {subjects.length > 6 && <p className="text-xs text-muted-foreground">{t("org_detail.more_members", { count: subjects.length - 6 })}</p>}
          {repeated.length > 0 && (
            <p className="rounded-md bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-700 dark:text-amber-400">
              {t("org_detail.repeated_bindings", { name: resolveDisplayName(users, repeated[0]!), count: (bindings ?? []).filter((b) => b.subject === repeated[0]).length })}
            </p>
          )}
        </>
      )}
    </SideCard>
  );
}

function RulesCard({ orgId, onOpen }: { orgId: string; onOpen: (tab: Tab) => void }) {
  const { t } = useTranslation();
  const [protection, setProtection] = useState<number | null>(null);
  const [patterns, setPatterns] = useState<number | null>(null);
  const [journal, setJournal] = useState<RunJournalSettings | null>(null);
  useEffect(() => {
    listOrgBranchProtectionDefaults(orgId).then((x) => setProtection(x.length)).catch(() => setProtection(null));
    listTaskReferencePatterns(orgId).then((x) => setPatterns(x.length)).catch(() => setPatterns(null));
    getRunJournalSettings(orgId).then(setJournal).catch(() => setJournal(null));
  }, [orgId]);
  const line = (label: string, value: string | null, warn: boolean, tab: Tab) => (
    <li className="flex items-center gap-2">
      <button type="button" className="text-left text-muted-foreground hover:text-foreground hover:underline" onClick={() => onOpen(tab)}>{label}</button>
      <span className={cn("ml-auto text-xs", warn ? "text-amber-600 dark:text-amber-400" : "text-muted-foreground")}>{value ?? "—"}</span>
    </li>
  );
  return (
    <SideCard icon={ShieldCheck} title={t("org_detail.rules")} link={t("org_detail.configure")} onLink={() => onOpen("rules")} testid="org-rules">
      <ul className="flex flex-col gap-2 text-sm">
        {line(t("org_detail.branch_protection"), protection === null ? null : protection ? t("org_detail.rules_count", { count: protection }) : t("org_detail.not_set"), protection === 0, "rules")}
        {line(t("org_detail.task_links"), patterns === null ? null : patterns ? t("org_detail.patterns_count", { count: patterns }) : t("org_detail.not_set"), false, "rules")}
        {line(t("org_detail.journal"), journal === null ? null : journal.enabled ? t("org_detail.journal_on", { days: journal.retention_days }) : t("org_detail.journal_off"), false, "journal")}
      </ul>
    </SideCard>
  );
}
