import { AlertTriangle, CheckCircle2, Circle, ListChecks, LoaderCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ChangeTaskProgress } from "./taskProgress";
import { Badge } from "@/components/ui/badge";

export function ChangeTaskProgressIcon({ progress }: { progress: ChangeTaskProgress }) {
  const { t } = useTranslation();
  if (progress.kind === "completed") {
    return <CheckCircle2 className="size-4 shrink-0 text-emerald-600" aria-label={t("repo_spec_page.tasks_completed")} />;
  }
  if (progress.kind === "in_progress") {
    return <ListChecks className="size-4 shrink-0 text-amber-600" aria-label={t("repo_spec_page.tasks_in_progress")} />;
  }
  if (progress.kind === "not_started") {
    return <Circle className="size-4 shrink-0 text-muted-foreground" aria-label={t("repo_spec_page.tasks_not_started")} />;
  }
  if (progress.kind === "unknown") {
    return <LoaderCircle className="size-4 shrink-0 animate-spin text-muted-foreground" aria-label={t("repo_spec_page.tasks_status_unavailable")} />;
  }
  return <Circle className="size-4 shrink-0 text-muted-foreground" aria-label={t("repo_spec_page.no_tasks")} />;
}

export function ChangeTaskProgressBadge({ progress }: { progress: ChangeTaskProgress }) {
  const { t } = useTranslation();
  if (progress.kind === "completed") {
    return (
      <Badge variant="secondary" className="gap-1 text-[10px] text-emerald-700 dark:text-emerald-400">
        <CheckCircle2 className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_completed")}
      </Badge>
    );
  }
  if (progress.kind === "in_progress") {
    return (
      <Badge variant="outline" className="gap-1 text-[10px] text-amber-700 dark:text-amber-400">
        <ListChecks className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_in_progress_short", { done: progress.done, total: progress.total })}
      </Badge>
    );
  }
  if (progress.kind === "not_started") {
    return (
      <Badge variant="secondary" className="gap-1 text-[10px] text-muted-foreground">
        <Circle className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_not_started_short", { total: progress.total })}
      </Badge>
    );
  }
  if (progress.kind === "unknown") {
    return (
      <Badge variant="secondary" className="text-[10px]">
        {t("repo_spec_page.tasks_status_unavailable")}
      </Badge>
    );
  }
  return (
    <Badge variant="secondary" className="text-[10px]">
      {t("repo_spec_page.no_tasks")}
    </Badge>
  );
}

export function AdoptedTaskStatusIcon({ status }: { status: string }) {
  if (status === "done") return <CheckCircle2 className="size-3.5 shrink-0 text-emerald-600" />;
  if (status === "in_progress") return <LoaderCircle className="size-3.5 shrink-0 text-amber-600" />;
  if (status === "cancelled") return <AlertTriangle className="size-3.5 shrink-0 text-muted-foreground" />;
  return <Circle className="size-3.5 shrink-0 text-muted-foreground" />;
}
