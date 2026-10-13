import { CheckCircle2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import type { AgentActivityEntry, SpecChangeInfo } from "@/api";
import { Markdown } from "@/components/Markdown";
import { ChangeWorkspaces, AgentActions } from "./ChangeSections";
import { proposalSummary } from "./proposalSummary";
import { changeChildren, searchWithItem, type NavNode } from "./specNav";

/// The card a change opens on: where it stands (progress), what it is for (the
/// opening of its proposal), where to read on (its artifacts), and only then the
/// plumbing -- source commit, agent actions when there are any, workspaces.
export function ChangeCard({ detail, agentActivity }: { detail: SpecChangeInfo; agentActivity: AgentActivityEntry[] }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const done = detail.tasks.filter((task) => task.done).length;
  const total = detail.tasks.length;
  const summary = detail.proposal ? proposalSummary(detail.proposal) : "";
  const sections = changeChildren(detail, detail);

  function sectionLabel(node: NavNode): string {
    return node.kind === "delta" ? t("repo_spec_page.nav.delta", { capability: node.label }) : t(`repo_spec_page.nav.artifact_${node.label}`);
  }
  function sectionMeta(node: NavNode): string | null {
    if (node.label === "tasks") return `${done} / ${total}`;
    if (node.kind === "delta") return String(detail.deltas.filter((d) => d.capability_key === node.label).length);
    return null;
  }

  return (
    <div className="flex flex-col gap-5 text-sm">
      {total > 0 && (
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center gap-1.5 text-muted-foreground">
            {done === total && <CheckCircle2 className="size-4 text-emerald-600" aria-hidden="true" />}
            {t("repo_spec_page.tasks_progress", { done, total })}
          </div>
          <div
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={total}
            aria-valuenow={done}
            aria-label={t("repo_spec_page.tasks_progress", { done, total })}
            className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
          >
            <div className="h-full rounded-full bg-emerald-600" style={{ width: `${(done / total) * 100}%` }} />
          </div>
        </div>
      )}

      {summary && (
        <div>
          <Markdown className="text-sm" repoId={detail.source_repo_id}>
            {summary}
          </Markdown>
          <Link
            to={{ search: searchWithItem(searchParams, { kind: "change_artifact", slug: detail.slug, artifact: "proposal" }) }}
            className="mt-2 inline-block text-primary hover:underline"
          >
            {t("repo_spec_page.nav.read_proposal")}
          </Link>
        </div>
      )}

      <div className="flex flex-col gap-2">
        <div className="font-medium">{t("repo_spec_page.nav.sections")}</div>
        <ul className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
          {sections.map((node) =>
            node.item ? (
              <li key={node.id}>
                <Link
                  to={{ search: searchWithItem(searchParams, node.item) }}
                  className="flex min-h-10 items-center justify-between gap-2 rounded-lg border px-3 py-2 outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span className="truncate">{sectionLabel(node)}</span>
                  {sectionMeta(node) && <span className="shrink-0 text-xs tabular-nums text-muted-foreground">{sectionMeta(node)}</span>}
                </Link>
              </li>
            ) : null
          )}
        </ul>
      </div>

      <div className="flex flex-wrap gap-x-5 gap-y-1 text-xs text-muted-foreground">
        <span>
          {t("repo_spec_page.created_from")}:{" "}
          <Link to={`/repos/${detail.source_repo_id}/commits/${detail.created_from_sha}`} className="font-mono text-primary hover:underline">
            {detail.created_from_sha.slice(0, 10)}
          </Link>
        </span>
        <span>
          {t("repo_spec_page.affected_repositories")}: {detail.scope.length}
        </span>
      </div>

      <AgentActions detail={detail} agentActivity={agentActivity} />
      <ChangeWorkspaces detail={detail} />
    </div>
  );
}
