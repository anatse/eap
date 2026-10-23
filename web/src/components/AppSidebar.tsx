import { useEffect, useState } from "react";
import { BookOpen, Bot, Building2, FolderGit2, GitBranch, KeyRound, LogOut, Plug, Search, Server, UserRound } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation } from "react-router";
import { getCurrentUser, type CurrentUser } from "@/api";
import { LanguageSwitcher } from "@/components/LanguageSwitcher";
import { Button } from "@/components/ui/button";

/// The approved "AEP" design's left sidebar (248px, deep-navy surface)
/// replaces the old top navbar as the app's primary navigation on
/// desktop: brand block, a workspace section, a tools section, and the
/// signed-in operator pinned to the bottom. Active item gets the
/// design's amber-tinted pill. Every link keeps the accessible name its
/// top-bar predecessor had, so the e2e specs navigating by name still
/// find them.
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

function NavItem({ to, icon: Icon, label }: { to: string; icon: typeof FolderGit2; label: string }) {
  const { pathname } = useLocation();
  // Exact match for "/", prefix match everywhere else ("/orgs" must
  // also light up on "/orgs/:id").
  const active = to === "/" ? pathname === "/" : pathname.startsWith(to);
  return (
    <Link
      to={to}
      data-active={active}
      className={`mx-3 flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-sm ${active ? "bg-primary/15 font-medium text-foreground" : "text-muted-foreground hover:bg-accent/40 hover:text-foreground"}`}
    >
      <Icon className={`size-4 ${active ? "text-primary" : ""}`} />
      {label}
    </Link>
  );
}

export function AppSidebar({ onSignOut }: { onSignOut: () => void }) {
  const { t } = useTranslation();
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
    <aside className="flex h-screen w-60 shrink-0 flex-col border-r bg-sidebar py-4">
      <Link to="/" className="mb-6 flex items-center gap-2.5 px-6">
        <span className="flex size-8 items-center justify-center rounded-lg bg-primary/15">
          <GitBranch className="size-4 text-primary" />
        </span>
        <span className="flex flex-col">
          <span className="font-heading font-semibold leading-tight">{t("app_header.brand_short", { defaultValue: "AEP" })}</span>
          <span className="font-mono text-[8px] tracking-widest text-muted-foreground">
            {t("app_header.brand_caption", { defaultValue: "ENGINEERING PLATFORM" })}
          </span>
        </span>
      </Link>

      <p className="px-6 pb-1 font-mono text-[9px] tracking-widest text-muted-foreground">{t("app_header.workspace", { defaultValue: "Рабочее пространство" })}</p>
      {WORKSPACE_ITEMS.map((item) => (
        <NavItem key={item.to} to={item.to} icon={item.icon} label={t(`app_header.${item.key}`)} />
      ))}

      <p className="px-6 pb-1 pt-6 font-mono text-[9px] tracking-widest text-muted-foreground">{t("app_header.tools", { defaultValue: "Инструменты" })}</p>
      {TOOL_ITEMS.map((item) => (
        <NavItem key={item.to} to={item.to} icon={item.icon} label={t(`app_header.${item.key}`, { defaultValue: item.key })} />
      ))}

      <div className="mt-auto">
        <div className="mx-4 mb-2 flex items-center justify-end gap-1">
          <LanguageSwitcher />
          <Button variant="ghost" size="sm" onClick={onSignOut} aria-label={t("app_header.sign_out")}>
            <LogOut />
          </Button>
        </div>
        <div className="mx-4 flex items-center gap-2.5 border-t pt-3" title={currentUser ? t("app_header.signed_in_as", { subject: currentUser.display_name }) : undefined}>
          <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-secondary font-mono text-xs font-semibold text-secondary-foreground">
            {initials || <UserRound className="size-4 text-muted-foreground" />}
          </span>
          <span className="flex min-w-0 flex-col">
            <span className="truncate text-xs font-medium">{currentUser?.display_name}</span>
            <span className="truncate text-[10px] text-muted-foreground">
              {currentUser?.realm_roles?.[0] ?? currentUser?.username}
            </span>
          </span>
        </div>
      </div>
    </aside>
  );
}
