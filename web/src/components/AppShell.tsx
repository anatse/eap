import { useEffect, useState, type ReactNode } from "react";
import {
  BarChart3,
  Bot,
  BookOpen,
  Building2,
  FolderGit2,
  KeyRound,
  LogOut,
  PanelLeftClose,
  PanelLeftOpen,
  Plug,
  Search,
  Server,
  Shield,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { NavLink, useLocation } from "react-router";
import { getCurrentUser, type CurrentUser } from "@/api";
import { ConversationDockProvider, useConversationDock } from "@/components/ConversationDock";
import { GlobalSearch } from "@/components/GlobalSearch";
import { LanguageSwitcher } from "@/components/LanguageSwitcher";
import { cn } from "@/lib/utils";
import { ConversationView } from "@/pages/RepoConversationPage";

/**
 * AEP 2.0 shell (approved canvas redesign): a fixed sidebar with grouped
 * navigation replaces the old single-row top header. The old header's nav
 * had grown to ten flat links -- indistinguishable weights, no grouping,
 * and no room to grow. The sidebar groups them the way the product already
 * talks about them (platform / agents / system), leaves a persistent slot
 * for the signed-in identity at the bottom, and lets the content area own
 * a full-width command bar that is the global search itself.
 */

const NAV_GROUPS: { labelKey: string; items: { to: string; labelKey: string; icon: typeof Search; end?: boolean }[] }[] = [
  {
    labelKey: "app_header.nav_platform",
    items: [
      { to: "/", labelKey: "app_header.repositories", icon: FolderGit2, end: true },
      { to: "/orgs", labelKey: "app_header.organizations", icon: Building2 },
      { to: "/stats", labelKey: "app_header.statistics", icon: BarChart3 },
      { to: "/pslc/work-items", labelKey: "app_header.pslc_work_items", icon: Shield },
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

function SidebarLink({ to, label, Icon, end, collapsed }: { to: string; label: string; Icon: typeof Search; end?: boolean; collapsed: boolean }) {
  return (
    <NavLink
      to={to}
      end={end}
      // Collapsed to an icon, the label stays the link's accessible name
      // and shows on hover, so nothing is lost but width.
      title={collapsed ? label : undefined}
      className={({ isActive }) =>
        cn(
          "flex items-center gap-2.5 rounded-md py-1.5 text-[13px] text-muted-foreground transition-colors",
          collapsed ? "justify-center px-0" : "px-2.5",
          "hover:bg-accent hover:text-foreground",
          isActive && "bg-secondary font-medium text-foreground",
        )
      }
    >
      <Icon className="size-4 shrink-0" />
      <span className={collapsed ? "sr-only" : undefined}>{label}</span>
    </NavLink>
  );
}

const COLLAPSED_KEY = "aep.sidebarCollapsed";

/** The sidebar's collapsed state, remembered across reloads. */
function useSidebarCollapsed(): [boolean, () => void] {
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return window.localStorage.getItem(COLLAPSED_KEY) === "1";
    } catch {
      return false;
    }
  });
  useEffect(() => {
    try {
      window.localStorage.setItem(COLLAPSED_KEY, collapsed ? "1" : "0");
    } catch {
      // Not remembered when storage is blocked; the toggle still works.
    }
  }, [collapsed]);
  return [collapsed, () => setCollapsed((v) => !v)];
}

/** The pinned conversation on the right edge. Hidden on the conversation's own page, where it is already shown in full. */
function DockPanel() {
  const dock = useConversationDock();
  const { pathname } = useLocation();
  const pinned = dock?.pinned;
  if (!pinned) return null;
  if (pathname.replace(/\/$/, "") === `/repos/${pinned.repoId}/conversations/${pinned.sessionId}`) return null;
  return (
    <aside className="sticky top-0 hidden h-screen w-[400px] shrink-0 flex-col border-l bg-card lg:flex" data-testid="conversation-dock">
      <ConversationView key={`${pinned.repoId}:${pinned.sessionId}`} repoId={pinned.repoId} sessionId={pinned.sessionId} variant="dock" />
    </aside>
  );
}

export function AppShell({ onSignOut, children }: { onSignOut: () => void; children: ReactNode }) {
  return (
    <ConversationDockProvider>
      <Shell onSignOut={onSignOut}>{children}</Shell>
    </ConversationDockProvider>
  );
}

function Shell({ onSignOut, children }: { onSignOut: () => void; children: ReactNode }) {
  const { t } = useTranslation();
  // Same "GET /me is the server-verified identity" reasoning the old
  // AppHeader documented: fetched once on mount, a fetch failure just
  // leaves the footer profile blank, never breaks the shell.
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);
  // An account without a display name still gets a name and initials, never a crash of the whole shell.
  const userName = currentUser ? currentUser.display_name || currentUser.username || currentUser.subject || "?" : "";
  const [collapsed, toggleCollapsed] = useSidebarCollapsed();

  useEffect(() => {
    getCurrentUser()
      .then(setCurrentUser)
      .catch(() => setCurrentUser(null));
  }, []);

  return (
    <div className="flex min-h-screen bg-background">
      <aside
        className={cn("sticky top-0 flex h-screen shrink-0 flex-col gap-5 border-r bg-card py-3 transition-[width]", collapsed ? "w-14 px-2" : "w-56 px-3")}
        data-collapsed={collapsed}
      >
        <NavLink to="/" className={cn("flex items-center gap-2.5 pt-1.5", collapsed ? "justify-center" : "px-1.5")} title={collapsed ? "AEP" : undefined}>
          <span className="flex size-4 shrink-0 items-center justify-center rounded bg-primary" />
          {!collapsed && <span className="font-mono text-sm font-semibold">AEP</span>}
          {!collapsed && <span className="hidden text-xs text-muted-foreground xl:inline">{t("app_header.brand_long", { defaultValue: "Agentic Engineering Platform" })}</span>}
        </NavLink>

        <nav className="flex flex-1 flex-col gap-5 overflow-y-auto">
          {NAV_GROUPS.map((group) => (
            <div key={group.labelKey} className="flex flex-col gap-0.5">
              {collapsed ? (
                <span className="mx-2 mb-1 border-t" aria-hidden />
              ) : (
                <p className="px-2.5 pb-1 text-[10px] font-semibold uppercase tracking-widest text-muted-foreground/70">{t(group.labelKey)}</p>
              )}
              {group.items.map((item) => (
                <SidebarLink key={item.to} to={item.to} label={t(item.labelKey)} Icon={item.icon} end={item.end} collapsed={collapsed} />
              ))}
            </div>
          ))}
        </nav>

        <div className={cn("flex flex-col gap-2 border-t pt-3", collapsed ? "items-center" : "px-1")}>
          {currentUser && collapsed && (
            <span
              className="flex size-7 shrink-0 items-center justify-center rounded-full border bg-secondary font-mono text-[10px] text-muted-foreground"
              title={t("app_header.signed_in_as", { subject: userName })}
            >
              {userName.slice(0, 2).toUpperCase()}
            </span>
          )}
          {currentUser && !collapsed && (
            <div className="flex items-center gap-2.5 px-1.5 py-1" title={t("app_header.signed_in_as", { subject: userName })}>
              <span className="flex size-7 shrink-0 items-center justify-center rounded-full border bg-secondary font-mono text-[10px] text-muted-foreground">
                {userName.slice(0, 2).toUpperCase()}
              </span>
              <span className="flex min-w-0 flex-col">
                <span className="truncate text-xs font-medium text-foreground">{userName}</span>
                {currentUser.username && currentUser.username !== userName && (
                  <span className="truncate font-mono text-[10px] text-muted-foreground/70">{currentUser.username}</span>
                )}
              </span>
            </div>
          )}
          {collapsed ? (
            // The rail is too narrow for the language select; it is one
            // click away again after expanding.
            <button type="button" onClick={onSignOut} className="flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground" title={t("app_header.sign_out")} aria-label={t("app_header.sign_out")}>
              <LogOut className="size-3.5" />
            </button>
          ) : (
            <div className="flex items-center justify-between px-1.5">
              <LanguageSwitcher />
              <button type="button" onClick={onSignOut} className="flex items-center gap-1.5 text-xs text-muted-foreground transition-colors hover:text-foreground">
                <LogOut className="size-3.5" />
                {t("app_header.sign_out")}
              </button>
            </div>
          )}
        </div>
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        {/* Search is the whole command bar: typed into in place, results
            drop down under it (`GlobalSearch`). The sidebar no longer
            repeats it, and the MCP tool link that used to sit here as a
            second copy of a sidebar item is gone. */}
        <header className="sticky top-0 z-20 flex h-13 items-center gap-3 border-b bg-card px-4 py-3">
          <button
            type="button"
            onClick={toggleCollapsed}
            className="flex size-8 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            title={t(collapsed ? "app_header.expand_sidebar" : "app_header.collapse_sidebar")}
            aria-label={t(collapsed ? "app_header.expand_sidebar" : "app_header.collapse_sidebar")}
            aria-expanded={!collapsed}
            data-testid="sidebar-toggle"
          >
            {collapsed ? <PanelLeftOpen className="size-4" /> : <PanelLeftClose className="size-4" />}
          </button>
          <GlobalSearch />
        </header>
        <main className="min-w-0 flex-1">{children}</main>
      </div>

      <DockPanel />
    </div>
  );
}
