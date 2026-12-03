import { CheckCircle2, Circle, CircleSlash, LoaderCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/components/ui/badge";
import type { TaskStatus } from "./taskView";

/// A task's status as a coloured badge with text, never colour alone (REQ-SVW-007).
export function TaskStatusBadge({ status }: { status: TaskStatus }) {
  const { t } = useTranslation();
  if (status === "done") {
    return (
      <Badge variant="secondary" className="gap-1 text-[10px] text-emerald-700 dark:text-emerald-300">
        <CheckCircle2 className="size-3" aria-hidden="true" />
        {t("repo_spec_page.task.status_done")}
      </Badge>
    );
  }
  if (status === "in_progress") {
    return (
      <Badge variant="outline" className="gap-1 text-[10px] text-amber-700 dark:text-amber-300">
        <LoaderCircle className="size-3" aria-hidden="true" />
        {t("repo_spec_page.tasks_in_progress")}
      </Badge>
    );
  }
  if (status === "cancelled") {
    return (
      <Badge variant="secondary" className="gap-1 text-[10px] text-muted-foreground">
        <CircleSlash className="size-3" aria-hidden="true" />
        {t("repo_spec_page.task.status_cancelled")}
      </Badge>
    );
  }
  return (
    <Badge variant="secondary" className="gap-1 text-[10px] text-muted-foreground">
      <Circle className="size-3" aria-hidden="true" />
      {t("repo_spec_page.tasks_not_started")}
    </Badge>
  );
}

/// accepted: in the projection with a real id; in_change: proposed by a change that is
/// not merged into the specification yet; provisional: the id is synthesised, not allocated.
export function RequirementStatusBadge({ status }: { status: "accepted" | "in_change" | "provisional" }) {
  const { t } = useTranslation();
  if (status === "provisional") {
    return (
      <Badge variant="secondary" className="border-amber-500/40 bg-amber-500/15 text-[10px] text-amber-700 dark:text-amber-300">
        {t("repo_spec_page.requirement.status_provisional")}
      </Badge>
    );
  }
  if (status === "in_change") {
    return (
      <Badge variant="outline" className="text-[10px] text-sky-700 dark:text-sky-300">
        {t("repo_spec_page.requirement.status_in_change")}
      </Badge>
    );
  }
  return (
    <Badge variant="secondary" className="text-[10px] text-emerald-700 dark:text-emerald-300">
      {t("repo_spec_page.requirement.status_accepted")}
    </Badge>
  );
}

/// Progress of a change's tasks: a bar and "6 / 39" (REQ-SVW-007).
export function TaskProgressBar({ done, total, className = "" }: { done: number; total: number; className?: string }) {
  const { t } = useTranslation();
  if (total === 0) return null;
  const label = t("repo_spec_page.tasks_progress", { done, total });
  return (
    <div className={`flex items-center gap-3 ${className}`}>
      <div role="progressbar" aria-valuemin={0} aria-valuemax={total} aria-valuenow={done} aria-label={label} className="h-1.5 min-w-24 flex-1 overflow-hidden rounded-full bg-muted">
        <div className="h-full rounded-full bg-emerald-600" style={{ width: `${(done / total) * 100}%` }} />
      </div>
      <span className="shrink-0 text-xs tabular-nums text-muted-foreground" title={label}>
        {done} / {total}
      </span>
    </div>
  );
}
