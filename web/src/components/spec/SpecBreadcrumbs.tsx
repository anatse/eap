import { Fragment } from "react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { type Crumb, searchWithItem } from "./specNav";

export interface ExecutionCrumb {
  label: string;
  to: string;
}

/// `Репозитории / <repo> / Спецификация / [<процесс · execution> /] <change | capability> / <artifact>`.
/// The execution crumb is shown only when the change itself is bound to one.
export function SpecBreadcrumbs({
  repoId,
  repoName,
  crumbs,
  execution,
}: {
  repoId: string;
  repoName: string;
  crumbs: Crumb[];
  execution: ExecutionCrumb | null;
}) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  // The execution crumb sits right before the change, i.e. before the first
  // crumb; capability trails have none.
  const showExecution = execution !== null && crumbs.length > 0 && crumbs[0]?.item?.kind !== "capability";
  return (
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
            <Link to={{ pathname: `/repos/${repoId}/tree`, search: searchParams.toString() }} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
              {repoName}
            </Link>
          </BreadcrumbLink>
        </BreadcrumbItem>
        <BreadcrumbSeparator />
        <BreadcrumbItem>
          {crumbs.length === 0 ? (
            <BreadcrumbPage>{t("repo_nav.specifications")}</BreadcrumbPage>
          ) : (
            <BreadcrumbLink asChild>
              <Link to={{ search: searchWithItem(searchParams, { kind: "overview" }) }}>{t("repo_nav.specifications")}</Link>
            </BreadcrumbLink>
          )}
        </BreadcrumbItem>
        {showExecution && execution && (
          <>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={execution.to} className="truncate max-w-[10rem] sm:max-w-[18rem] inline-block align-bottom" title={t("repo_spec_page.nav.execution_hint")}>
                  {execution.label}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
          </>
        )}
        {crumbs.map((crumb, index) => {
          const last = index === crumbs.length - 1;
          const text = crumb.labelKey ? t(`repo_spec_page.nav.artifact_${crumb.labelKey}`) : (crumb.label ?? "");
          return (
            <Fragment key={`${index}-${text}`}>
              <BreadcrumbSeparator />
              <BreadcrumbItem>
                {last || !crumb.item ? (
                  <BreadcrumbPage className="truncate max-w-[10rem] sm:max-w-[20rem] inline-block align-bottom">{text}</BreadcrumbPage>
                ) : (
                  <BreadcrumbLink asChild>
                    <Link to={{ search: searchWithItem(searchParams, crumb.item) }} className="truncate max-w-[10rem] sm:max-w-[20rem] inline-block align-bottom">
                      {text}
                    </Link>
                  </BreadcrumbLink>
                )}
              </BreadcrumbItem>
            </Fragment>
          );
        })}
      </BreadcrumbList>
    </Breadcrumb>
  );
}
