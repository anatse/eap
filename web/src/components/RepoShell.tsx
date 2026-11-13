import { Bot, GitFork, ListChecks, Lock, MoreHorizontal, RefreshCw, ScrollText, Settings, ShieldAlert, ShieldCheck, Webhook, Workflow } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { Button } from "@/components/ui/button";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { cn } from "@/lib/utils";

/**
 * AEP 2.0 repo shell (approved canvas redesign): one repo-level header
 * (name + real visibility badge + agent/fork actions) and one underlined
 * tab row, replacing the old seventeen same-weight border buttons that
 * used to wrap across two rows on anything narrower than a wide monitor.
 * The tabs carry the seven sections the canvas research frame named as
 * primary; rare instruments live in the "Ещё" overflow, exactly the
 * "5–7 main tabs, rare tools under 'Ещё'" conclusion recorded there.
 */

export type RepoTab =
  | "code"
  | "history"
  | "branches"
  | "releases"
  | "tasks"
  | "conversations"
  | "mrs"
  | "architecture"
  | "spec"
  | "agents";

const MAIN_TABS: { key: RepoTab; labelKey: string; href: (repoId: string, refQuery: string) => string }[] = [
  { key: "code", labelKey: "repo_nav.code", href: (id) => `/repos/${id}/tree` },
  { key: "history", labelKey: "repo_nav.history", href: (id, q) => `/repos/${id}/commits${q}` },
  { key: "mrs", labelKey: "repo_nav.merge_requests", href: (id) => `/repos/${id}/merge-requests` },
  { key: "tasks", labelKey: "repo_nav.tasks", href: (id) => `/repos/${id}/tasks` },
  { key: "conversations", labelKey: "repo_nav.conversations", href: (id) => `/repos/${id}/conversations` },
  { key: "architecture", labelKey: "repo_nav.architecture", href: (id) => `/repos/${id}/architecture` },
  { key: "spec", labelKey: "repo_nav.specifications", href: (id) => `/repos/${id}/spec` },
  { key: "agents", labelKey: "repo_nav.agent_activity", href: (id) => `/repos/${id}/agent-activity` },
];

const MORE_ITEMS: { labelKey: string; icon: typeof Lock; href: (repoId: string) => string }[] = [
  { labelKey: "repo_nav.branches", icon: GitFork, href: (id) => `/repos/${id}/branches` },
  { labelKey: "repo_nav.releases", icon: ScrollText, href: (id) => `/repos/${id}/releases` },
  { labelKey: "repo_nav.product_processes", icon: Workflow, href: (id) => `/repos/${id}/product-processes` },
  { labelKey: "repo_nav.mirrors", icon: RefreshCw, href: (id) => `/repos/${id}/mirrors` },
  { labelKey: "repo_nav.webhooks", icon: Webhook, href: (id) => `/repos/${id}/webhooks` },
  { labelKey: "repo_nav.approvals", icon: ShieldAlert, href: (id) => `/repos/${id}/approvals` },
  { labelKey: "repo_nav.validations", icon: ListChecks, href: (id) => `/repos/${id}/validations` },
  { labelKey: "repo_nav.access", icon: ShieldCheck, href: (id) => `/repos/${id}/access` },
  { labelKey: "repo_nav.branch_protection", icon: Lock, href: (id) => `/repos/${id}/branch-protection` },
  { labelKey: "repo_nav.settings", icon: Settings, href: (id) => `/repos/${id}/settings` },
];

export function RepoHeader({
  repoId,
  repoName,
  visibility,
  onFork,
}: {
  repoId: string;
  repoName: string;
  visibility?: string;
  onFork: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <div className="flex min-w-0 items-center gap-2.5">
        <h1 className="truncate font-mono text-lg font-semibold">{repoName}</h1>
        {visibility && (
          <span className="shrink-0 rounded-full border px-2 py-0.5 font-mono text-[11px] text-muted-foreground">{visibility}</span>
        )}
      </div>
      <div className="flex items-center gap-2">
        {/* The mockup's primary repo action: the way a human actually sets an
            agent in motion here is the proposal workbench (intents/new),
            which is the draft-an-intent entry point, so that is where the
            button leads -- not a decorative no-op. */}
        <Button size="sm" variant="outline" className="gap-1.5 border-violet-500/40 text-violet-500 dark:text-violet-400 hover:bg-violet-500/10 hover:text-violet-500 dark:hover:text-violet-300" asChild>
          <Link to={`/repos/${repoId}/intents/new`}>
            <Bot className="size-4" />
            {t("repo_nav.run_agent", { defaultValue: "Запустить агента" })}
          </Link>
        </Button>
        <Button variant="outline" size="sm" className="gap-1.5" onClick={onFork}>
          <GitFork className="size-3.5" />
          {t("repo_nav.fork")}
        </Button>
      </div>
    </div>
  );
}

export function RepoTabs({ repoId, active, refQuery = "" }: { repoId: string; active: RepoTab; refQuery?: string }) {
  const { t } = useTranslation();
  return (
    <div className="flex items-center gap-1 border-b">
      {MAIN_TABS.map((tab) => (
        <Link
          key={tab.key}
          to={tab.href(repoId, refQuery)}
          className={cn(
            "-mb-px border-b-2 border-transparent px-3 py-2 text-[13px] text-muted-foreground transition-colors hover:text-foreground",
            active === tab.key && "border-primary font-semibold text-foreground",
          )}
        >
          {t(tab.labelKey)}
        </Link>
      ))}
      <Popover>
        <PopoverTrigger asChild>
          <button
            type="button"
            className="-mb-px ml-auto flex items-center gap-1 border-b-2 border-transparent px-3 py-2 text-[13px] text-muted-foreground transition-colors hover:text-foreground"
          >
            <MoreHorizontal className="size-4" />
            {t("repo_nav.more", { defaultValue: "Ещё" })}
          </button>
        </PopoverTrigger>
        <PopoverContent align="end" className="w-56 p-1">
          {MORE_ITEMS.map((item) => (
            <Link
              key={item.labelKey}
              to={item.href(repoId)}
              className="flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-[13px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <item.icon className="size-4" />
              {t(item.labelKey)}
            </Link>
          ))}
        </PopoverContent>
      </Popover>
    </div>
  );
}
