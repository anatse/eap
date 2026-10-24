import { useEffect, useState, type ReactNode } from "react";
import {
  Activity,
  Bot,
  BookOpen,
  Building2,
  FolderGit2,
  KeyRound,
  LogOut,
  Plug,
  Search,
  Server,
  Shield,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { NavLink } from "react-router";
import { getCurrentUser, type CurrentUser } from "@/api";
import { LanguageSwitcher } from "@/components/LanguageSwitcher";
import { cn } from "@/lib/utils";

/**
 * AEP 2.0 shell (approved canvas redesign): a fixed sidebar with grouped
 * navigation replaces the old single-row top header. The old header's nav
 * had grown to ten flat links -- indistinguishable weights, no grouping,
 * and no room to grow. The sidebar groups them the way the product already
 * talks about them (platform / agents / system), leaves a persistent slot
 * for the signed-in identity at the bottom, and lets the content area own
 * a full-width command bar with the global search affordance.
 */

const NAV_GROUPS: { labelKey: string; items: { to: string; labelKey: string; icon: typeof Search; end?: boolean }[] }[] = [
  {
    labelKey: "app_header.nav_platform",
    items: [
      { to: "/", labelKey: "app_header.repositories", icon: FolderGit2, end: true },
      { to: "/orgs", labelKey: "app_header.organizations", icon: Building2 },
      { to: "/cluster", labelKey: "app_header.cluster", icon: Server },
    ],
  },
  {
    labelKey: "app_header.nav_agents",
    items: [
      { to: "/agent-grants", labelKey: "app_header.agent_grants", icon: KeyRound },
      { to: "/mcp-setup", labelKey: "app_header.mcp_setup", icon: Plug },
      { to: "/agents", labelKey: "app_header.agent_guide", icon: Bot },
    ],
  },
  {
    labelKey: "app_header.nav_system",
    items: [
      { to: "/search", labelKey: "app_header.search", icon: Search },
      { to: "/ssh-keys", labelKey: "app_header.ssh_keys", icon: Shield },
      { to: "/docs", labelKey: "app_header.docs", icon: BookOpen },
    ],
  },
];

function SidebarLink({ to, label, Icon, end }: { to: string; label: string; Icon: typeof Search; end?: boolean }) {
  return (
    <NavLink
      to={to}
      end={end}
      className={({ isActive }) =>
        cn(
          "flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-[13px] text-muted-foreground transition-colors",
          "hover:bg-accent hover:text-foreground",
          isActive && "bg-secondary font-medium text-foreground",
        )
      }
    >
      <Icon className="size-4 shrink-0" />
      {label}
    </NavLink>
  );
}

export function AppShell({ onSignOut, children }: { onSignOut: () => void; children: ReactNode }) {
  const { t } = useTranslation();
  // Same "GET /me is the server-verified identity" reasoning the old
  // AppHeader documented: fetched once on mount, a fetch failure just
  // leaves the footer profile blank, never breaks the shell.
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);

  useEffect(() => {
    getCurrentUser()
      .then(setCurrentUser)
      .catch(() => setCurrentUser(null));
  }, []);

  return (
    <div className="flex min-h-screen bg-background">
      <aside className="sticky top-0 flex h-screen w-56 shrink-0 flex-col gap-5 border-r bg-card px-3 py-3">
        <NavLink to="/" className="flex items-center gap-2.5 px-1.5 pt-1.5">
          <span className="flex size-4 items-center justify-center rounded bg-primary" />
          <span className="font-mono text-sm font-semibold">AEP</span>
          <span className="hidden text-xs text-muted-foreground xl:inline">{t("app_header.brand_long", { defaultValue: "Agentic Engineering Platform" })}</span>
        </NavLink>

        <nav className="flex flex-1 flex-col gap-5 overflow-y-auto">
          {NAV_GROUPS.map((group) => (
            <div key={group.labelKey} className="flex flex-col gap-0.5">
              <p className="px-2.5 pb-1 text-[10px] font-semibold uppercase tracking-widest text-muted-foreground/70">{t(group.labelKey)}</p>
              {group.items.map((item) => (
                <SidebarLink key={item.to} to={item.to} label={t(item.labelKey)} Icon={item.icon} end={item.end} />
              ))}
            </div>
          ))}
        </nav>

        <div className="flex flex-col gap-2 border-t px-1 pt-3">
          {currentUser && (
            <div className="flex items-center gap-2.5 px-1.5 py-1" title={t("app_header.signed_in_as", { subject: currentUser.display_name })}>
              <span className="flex size-7 shrink-0 items-center justify-center rounded-full border bg-secondary font-mono text-[10px] text-muted-foreground">
                {currentUser.display_name.slice(0, 2).toUpperCase()}
              </span>
              <span className="flex min-w-0 flex-col">
                <span className="truncate text-xs font-medium text-foreground">{currentUser.display_name}</span>
                {currentUser.username && currentUser.username !== currentUser.display_name && (
                  <span className="truncate font-mono text-[10px] text-muted-foreground/70">{currentUser.username}</span>
                )}
              </span>
            </div>
          )}
          <div className="flex items-center justify-between px-1.5">
            <LanguageSwitcher />
            <button type="button" onClick={onSignOut} className="flex items-center gap-1.5 text-xs text-muted-foreground transition-colors hover:text-foreground">
              <LogOut className="size-3.5" />
              {t("app_header.sign_out")}
            </button>
          </div>
        </div>
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-10 flex h-13 items-center justify-between border-b bg-card px-4 py-3">
          {/* A real affordance, not a dead pill: the platform does have a
              global search page, so the command-bar search routes there
              instead of decorating space. */}
          <NavLink
            to="/search"
            className="flex h-8 w-full max-w-md items-center gap-2 rounded-md border bg-secondary px-2.5 text-xs text-muted-foreground/70 transition-colors hover:text-muted-foreground"
          >
            <Search className="size-3.5 shrink-0" />
            {t("app_header.command_search", { defaultValue: "Поиск по коду, задачам и запускам агентов" })}
            <span className="ml-auto rounded border px-1.5 py-0.5 font-mono text-[10px]">⌘K</span>
          </NavLink>
          <NavLink
            to="/agents"
            className="flex items-center gap-1.5 rounded-md px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:text-foreground"
          >
            <Activity className="size-4" />
            {t("app_header.agent_guide", { defaultValue: "Агенты" })}
          </NavLink>
        </header>
        <main className="min-w-0 flex-1">{children}</main>
      </div>
    </div>
  );
}
