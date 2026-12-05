import { useEffect, useState } from "react";
import { AlertCircle, LoaderCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useParams, useSearchParams } from "react-router";
import { type SpecInfo, getSpec, getSpecStatus, isNotFound } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { NoSpecsGuide } from "@/components/spec/SpecHealth";
import { SpecBreadcrumbs } from "@/components/spec/SpecBreadcrumbs";
import { SpecProjection } from "@/components/spec/SpecProjection";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { LineSelector } from "@/components/LineSelector";

/// Task 9a-8: the view of the OpenSpec projection built by 9a's own
/// import/store slices -- `GET /repos/{id}/spec` and
/// `GET /repos/{id}/spec/capabilities/{key}` (`apps/server/src/spec_api.rs`,
/// read-only). This file only loads the projection and handles its absent
/// states (`not-found` as an ordinary empty state, a pending import); the page
/// proper -- navigator, breadcrumbs, content -- is `components/spec/`.
export function RepoSpecPage() {
  const { t } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const [searchParams] = useSearchParams();
  const lineRef = searchParams.get("ref");

  const [spec, setSpec] = useState<SpecInfo | null | "not-found" | "pending">(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setSpec(null);
    setError(null);
    void (async () => {
      try {
        const result = await getSpec(repoId, lineRef);
        if (cancelled) return;
        if (!isNotFound(result)) {
          setSpec(result);
          return;
        }
        if (lineRef) {
          setSpec("not-found");
          return;
        }

        // A push and the OpenSpec importer are intentionally decoupled. A
        // missing projection is therefore followed by a status probe, then
        // briefly polled so the page does not make a successful push look
        // like an empty repository.
        let status = await getSpecStatus(repoId);
        if (cancelled) return;
        if (status.status !== "pending") {
          setSpec("not-found");
          return;
        }
        setSpec("pending");
        for (let attempt = 0; attempt < 30 && status.status === "pending"; attempt += 1) {
          await new Promise((resolve) => window.setTimeout(resolve, 1000));
          if (cancelled) return;
          status = await getSpecStatus(repoId);
          if (cancelled) return;
          if (status.status === "ready" || status.status === "error") {
            const refreshed = await getSpec(repoId, lineRef);
            if (!cancelled && !isNotFound(refreshed)) setSpec(refreshed);
            return;
          }
        }
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repoId, lineRef]);

  const projection = spec && spec !== "not-found" && spec !== "pending" ? spec : null;

  return (
    <div className="w-full px-4 py-8 lg:px-6">
      <div className="mb-4 flex justify-end"><LineSelector repoId={projection?.source_repo_id ?? repoId} /></div>
      {projection ? (
        <SpecProjection key={`${projection.system_id ?? repoId}:${lineRef ?? "default"}`} repoId={repoId} repoName={repoName} spec={projection} />
      ) : (
        <>
          <div className="mb-4">
            <SpecBreadcrumbs repoId={repoId} repoName={repoName} crumbs={[]} execution={null} />
          </div>

          {error && (
            <Alert variant="destructive" className="mb-4">
              <AlertCircle />
              <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          {spec === null && !error && (
            <div className="flex flex-col gap-3">
              <Skeleton className="h-24 w-full rounded-lg" />
              <Skeleton className="h-40 w-full rounded-lg" />
            </div>
          )}

          {spec === "not-found" && <NoSpecsGuide />}

          {spec === "pending" && (
            <Card className="flex flex-col items-center gap-2 px-4 py-12 text-center">
              <LoaderCircle className="size-8 animate-spin text-muted-foreground" />
              <p className="text-sm font-medium">{t("repo_spec_page.projection_pending_title")}</p>
              <p className="max-w-sm text-sm text-muted-foreground">{t("repo_spec_page.projection_pending_desc")}</p>
            </Card>
          )}
        </>
      )}
    </div>
  );
}
