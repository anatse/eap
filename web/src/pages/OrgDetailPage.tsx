import { useEffect, useState } from "react";
import { AlertCircle, Building2, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
import { getOrg, type OrgSummary } from "@/api";
import { OrgBranchProtectionDefaultsPanel } from "@/components/OrgBranchProtectionDefaultsPanel";
import { OrgReposPanel } from "@/components/OrgReposPanel";
import { OrgRunJournalPanel } from "@/components/OrgRunJournalPanel";
import { ProjectPanel } from "@/components/ProjectPanel";
import { RoleBindingsPanel } from "@/components/RoleBindingsPanel";
import { SystemRepositoriesPanel } from "@/components/SystemRepositoriesPanel";
import { TaskReferencePatternsPanel } from "@/components/TaskReferencePatternsPanel";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";
import { Skeleton } from "@/components/ui/skeleton";
import { CreateRepoDialog } from "@/pages/RepoListPage";

export function OrgDetailPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { orgId = "" } = useParams<{ orgId: string }>();
  const [org, setOrg] = useState<OrgSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Backlog item 1: repo creation already existed from the repo-list
  // header (`CreateRepoDialog`, `RepoListPage.tsx`) but not from the
  // organization's own page -- reused here (not duplicated) with this
  // org preselected and its own picker hidden (`lockedOrg`).
  const [createRepoOpen, setCreateRepoOpen] = useState(false);

  useEffect(() => {
    getOrg(orgId)
      .then(setOrg)
      .catch((e: unknown) => setError(String(e)));
  }, [orgId]);

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <Breadcrumb className="mb-4">
        <BreadcrumbList>
          <BreadcrumbItem>
            <BreadcrumbLink asChild>
              <Link to="/orgs">{t("app_header.organizations")}</Link>
            </BreadcrumbLink>
          </BreadcrumbItem>
          <BreadcrumbSeparator />
          <BreadcrumbItem>
            <BreadcrumbPage className="font-mono">{org?.name ?? `${orgId.slice(0, 8)}…`}</BreadcrumbPage>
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
        <div className="mb-6 flex items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="flex size-10 items-center justify-center rounded-lg bg-primary text-primary-foreground">
              <Building2 className="size-5" />
            </div>
            <div>
              <h1 className="font-heading text-lg font-medium">{org.name}</h1>
              <p className="font-mono text-xs text-muted-foreground">{org.path}</p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <Button variant="outline" size="sm" asChild>
              <Link to={`/orgs/${org.id}/models`}>{t("org_models.title")}</Link>
            </Button>
            <Button variant="outline" size="sm" onClick={() => setCreateRepoOpen(true)}>
              <Plus className="size-3.5" />
              {t("repo_list_page.new_repository")}
            </Button>
          </div>
        </div>
      )}

      {org && (
        <CreateRepoDialog
          open={createRepoOpen}
          onOpenChange={setCreateRepoOpen}
          lockedOrg={{ id: org.id, path: org.path }}
          onCreated={(repo) => navigate(`/repos/${repo.id}/tree`, { state: { repoPath: repo.path, orgId: repo.org_id } })}
        />
      )}

      {org && (
        <Card className="flex flex-col gap-6 p-4">
          <ProjectPanel org={org} onUpdated={setOrg} />
          {org.kind === "SYSTEM" && (
            <>
              <Separator />
              <SystemRepositoriesPanel orgId={org.id} />
            </>
          )}
          <Separator />
          <RoleBindingsPanel orgId={org.id} />
          <Separator />
          <OrgBranchProtectionDefaultsPanel orgId={org.id} />
          <Separator />
          <TaskReferencePatternsPanel orgId={org.id} />
          <Separator />
          <OrgRunJournalPanel orgId={org.id} />
          <Separator />
          <OrgReposPanel orgId={org.id} />
        </Card>
      )}
    </div>
  );
}
