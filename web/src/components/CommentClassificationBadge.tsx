import { Ban } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/components/ui/badge";

/// `agent-task-orchestration` task 4.2: a comment's `category`/`severity`
/// (task 4.1) made visible wherever a comment itself is shown -- the
/// Activity feed (`MergeRequestDetailPage.tsx`) and inline diff threads
/// (`DiffView.tsx`), the two places `CommitComment` rows are rendered
/// today.
///
/// `severity` alone already implies `category === "issue"` -- it is the
/// only category severity is ever set for (`parse_classification`'s own
/// rule) -- so a severity badge stands in for the issue category too,
/// rather than showing a redundant second "Issue" badge beside it.
///
/// Named trap this task exists for: `blocking` is not "more red than
/// minor," it is "do not merge until fixed" -- showing it with the same
/// weight as `major`/`minor` would erase that meaning. It gets this
/// app's own loudest existing badge treatment instead (`variant=
/// "destructive"` plus an icon, the same combination the mergeability
/// "Blocked"/"Conflicts" badges already use above the tabs), not just a
/// different color.
export function CommentClassificationBadge({ category, severity }: { category?: string | null; severity?: string | null }) {
  const { t } = useTranslation();

  if (severity === "blocking") {
    return (
      <Badge variant="destructive" className="font-semibold">
        <Ban className="size-3" />
        {t("comment_classification.blocking")}
      </Badge>
    );
  }
  if (severity === "major") {
    return (
      <Badge variant="outline" className="text-amber-700 dark:text-amber-400">
        {t("comment_classification.major")}
      </Badge>
    );
  }
  if (severity === "minor") {
    return (
      <Badge variant="outline" className="text-muted-foreground">
        {t("comment_classification.minor")}
      </Badge>
    );
  }
  if (category === "improvement") {
    return <Badge variant="outline">{t("comment_classification.improvement")}</Badge>;
  }
  if (category === "comment") {
    return (
      <Badge variant="outline" className="text-muted-foreground">
        {t("comment_classification.comment")}
      </Badge>
    );
  }
  return null;
}
