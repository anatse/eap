import { useEffect, useState } from "react";
import { BookOpen, Bot, Building2, FolderGit2, GitBranch, KeyRound, LogOut, PanelLeftClose, PanelLeftOpen, Plug, Search, Server, UserRound } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation } from "react-router";
import { getCurrentUser, type CurrentUser } from "@/api";
import { LanguageSwitcher } from "@/components/LanguageSwitcher";
import { Button } from "@/components/ui/button";

/// The approved "AEP" design's left sidebar replaces the old top navbar
/// as the app's primary navigation on desktop: brand block, a workspace
/// section, a tools section, and the signed-in operator pinned to the
/// bottom. Collapsible to an icon rail (persisted in localStorage) --
/// the full-width view shows the design's labels, the rail keeps the
/// same links reachable one click (and one tooltip) away. Every link
/// keeps the accessible name its top-bar predecessor had, so the e2e
/// specs navigating by name still find them.
const WORKSPACE_ITEMS = [
  { to: "/", icon: FolderGit2, key: "repositories" },
  { to: "/orgs", icon: Building2, key: "organizations" },
  { to: "/search", icon: Search, key: "search" },
  { to: "/cluster", icon: Server, key: "cluster" },
] as const;

const TOOL_ITEMS = [
  { to: "/ssh-keys", icon: KeyRound, key: "ssh_keys" },
  { to: "/agent-grants", icon: Bot, key: "agent_grants" },
  { to: "/mcp-setup", icon: Plug, key: "mcp_setup" },
  { to: "/agents", icon: Bot, key: "agent_guide" },
  { to: "/docs", icon: BookOpen, key: "docs" },
] as const;

const COLLAPSED_KEY = "aep.sidebar.collapsed";

function NavItem({ to, icon: Icon, label, collapsed }: { to: string; icon: typeof FolderGit2; label: string; collapsed: boolean }) {
  const { pathname } = useLocation();
  // Exact match for "/", prefix match everywhere else ("/orgs" must
  // also light up on "/orgs/:id").
  const active = to === "/" ? pathname === "/" : pathname.startsWith(to);
  return (
    <Link
      to={to}
      data-active={active}
      title={collapsed ? label : undefined}
      className={`flex items-center gap-2.5 rounded-md py-1.5 text-sm ${
        collapsed ? "mx-auto w-9 justify-center" : "mx-3 px-2.5"
      } ${active ? "bg-primary/15 font-medium text-foreground" : "text-muted-foreground hover:bg-accent/40 hover:text-foreground"}`}
    >
      <Icon className={`size-4 shrink-0 ${active ? "text-primary" : ""}`} />
      {!collapsed && label}
    </Link>
  );
}

export function AppSidebar({ onSignOut }: { onSignOut: () => void }) {
  const { t } = useTranslation();
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return window.localStorage.getItem(COLLAPSED_KEY) === "1";
    } catch {
      return false;
    }
  });
  // Persistence is a convenience; the rail must work in
  // privacy-restricted browsers too, exactly like the tree-pane width
  // before it.
  useEffect(() => {
    try {
      window.localStorage.setItem(COLLAPSED_KEY, collapsed ? "1" : "0");
    } catch {
      // ignore
    }
  }, [collapsed]);

  // Same real `GET /me` identity the old header showed (server-verified,
  // not a client-side JWT decode): the operator block at the bottom of
  // the sidebar. A fetch failure leaves the block blank; it must never
  // break the sidebar itself.
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);

  useEffect(() => {
    getCurrentUser()
      .then(setCurrentUser)
      .catch(() => setCurrentUser(null));
  }, []);

  const initials = (currentUser?.display_name ?? "")
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((part) => part[0]!.toUpperCase())
    .join("");

  return (
    <aside className={`flex h-screen shrink-0 flex-col border-r bg-sidebar py-4 ${collapsed ? "w-14" : "w-60"}`}>
      <div className={`mb-5 flex items-center gap-2.5 ${collapsed ? "flex-col gap-1 px-0" : "px-6"}`}>
        <Link to="/" className="flex items-center gap-2.5" title={t("app_header.brand")}>
          <span className={`flex size-8 shrink-0 items-center justify-center rounded-lg bg-primary/15 ${collapsed ? "" : ""}`}>
            <GitBranch className="size-4 text-primary" />
          </span>
          {!collapsed && (
            <span className="flex flex-col">
              <span className="font-heading font-semibold leading-tight">{t("app_header.brand_short", { defaultValue: "AEP" })}</span>
              <span className="font-mono text-[8px] tracking-widest text-muted-foreground">
                {t("app_header.brand_caption", { defaultValue: "ENGINEERING PLATFORM" })}
              </span>
            </span>
          )}
        </Link>
        {!collapsed && (
          <Button
            variant="ghost"
            size="sm"
            className="ml-auto size-7 p-0 text-muted-foreground"
            onClick={() => setCollapsed(true)}
            aria-label={t("app_header.collapse", { defaultValue: "Свернуть меню" })}
          >
            <PanelLeftClose />
          </Button>
        )}
      </div>
      {collapsed && (
        <Button
          variant="ghost"
          size="sm"
          className="mx-auto mb-3 size-8 p-0 text-muted-foreground"
          onClick={() => setCollapsed(false)}
          aria-label={t("app_header.expand", { defaultValue: "Развернуть меню" })}
        >
          <PanelLeftOpen />
        </Button>
      )}

      {!collapsed && <p className="px-6 pb-1 text-[11px] font-medium tracking-wide text-muted-foreground">{t("app_header.workspace", { defaultValue: "Рабочее пространство" })}</p>}
      {WORKSPACE_ITEMS.map((item) => (
        <NavItem key={item.to} to={item.to} icon={item.icon} label={t(`app_header.${item.key}`)} collapsed={collapsed} />
      ))}

      {!collapsed && <p className="px-6 pb-1 pt-6 text-[11px] font-medium tracking-wide text-muted-foreground">{t("app_header.tools", { defaultValue: "Инструменты" })}</p>}
      {TOOL_ITEMS.map((item) => (
        <NavItem key={item.to} to={item.to} icon={item.icon} label={t(`app_header.${item.key}`, { defaultValue: item.key })} collapsed={collapsed} />
      ))}

      <div className={`mt-auto ${collapsed ? "flex flex-col items-center gap-2" : ""}`}>
        <div className={`items-center ${collapsed ? "flex flex-col gap-2" : "mx-4 mb-2 flex justify-end gap-1"}`}>
          {/* Hidden on the icon rail: the Select's label has nowhere to
            * fit and pokes past the 56px column -- expand the rail to
            * reach the language switcher. */}
          {!collapsed && <LanguageSwitcher />}
          <Button variant="ghost" size="sm" onClick={onSignOut} aria-label={t("app_header.sign_out")}>
            <LogOut />
          </Button>
        </div>
        <div
          className={`items-center ${collapsed ? "flex flex-col" : "mx-4 flex gap-2.5 border-t pt-3"}`}
          title={currentUser ? t("app_header.signed_in_as", { subject: currentUser.display_name }) : undefined}
        >
          <span className={`flex size-8 shrink-0 items-center justify-center rounded-full bg-secondary font-mono text-xs font-semibold text-secondary-foreground ${collapsed ? "" : ""}`}>
            {initials || <UserRound className="size-4 text-muted-foreground" />}
          </span>
          {!collapsed && (
            <span className="flex min-w-0 flex-col">
              <span className="truncate text-xs font-medium">{currentUser?.display_name}</span>
              <span className="truncate text-[10px] text-muted-foreground">{currentUser?.realm_roles?.[0] ?? currentUser?.username}</span>
            </span>
          )}
        </div>
      </div>
    </aside>
  );
}
