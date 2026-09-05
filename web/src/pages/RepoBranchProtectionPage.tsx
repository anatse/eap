import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router";
import { BranchProtectionPanel } from "@/components/BranchProtectionPanel";
import { DefaultReviewersPanel } from "@/components/DefaultReviewersPanel";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";

/// Backlog item 2 (tasks/impove_05_09.md): "в настройках MR для
/// репозитория добавить возможность настройки merge gate, сейчас нет
/// возможности ни посмотреть, ни настроить" -- `BranchProtectionPanel`
/// itself (`required_approvals`/`required_human_approvals`/
/// `required_check_contexts`/`allowed_pushers`, all real Merge Gate
/// inputs) already existed and worked over the real REST API, but its
/// only mount point was buried three clicks deep inside the *org* page's
/// own repo list (`OrgReposPanel`, expand a row) -- nothing on the
/// repository's own pages at all, exactly matching the reported "no way
/// to even look" gap. This page gives it a real, direct, repo-scoped
/// home, reached the same way every other repo setting is
/// (`RepoBrowsePage`'s own toolbar link).
export function RepoBranchProtectionPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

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
              <BreadcrumbPage>{t("repo_nav.branch_protection")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      </div>

      <p className="mb-4 text-sm text-muted-foreground">{t("repo_branch_protection_page.description")}</p>

      <Card className="mb-4 p-0">
        <BranchProtectionPanel repoId={repoId} />
      </Card>

      <h2 className="mb-2 text-sm font-medium">{t("repo_nav.default_reviewers")}</h2>
      <Card className="p-0">
        <DefaultReviewersPanel repoId={repoId} />
      </Card>
    </div>
  );
}
