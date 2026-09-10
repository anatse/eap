import { useEffect, useState } from "react";
import { BookOpen, Bot, Building2, FolderGit2, GitBranch, KeyRound, LogOut, Plug, Search, Server, UserRound } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { getCurrentUser, type CurrentUser } from "@/api";
import { LanguageSwitcher } from "@/components/LanguageSwitcher";
import { Button } from "@/components/ui/button";

export function AppHeader({ onSignOut }: { onSignOut: () => void }) {
  const { t } = useTranslation();
  // Backlog item 7: nothing anywhere told the signed-in user who they
  // were logged in as. `GET /me` is the server-verified identity (not a
  // client-side JWT decode -- `auth.ts`'s own doc for why) -- fetched
  // once on mount, quietly beside the sign-out affordance rather than
  // competing with the nav. A fetch failure just leaves this blank; it
  // must never break the header itself.
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);

  useEffect(() => {
    getCurrentUser()
      .then(setCurrentUser)
      .catch(() => setCurrentUser(null));
  }, []);

  return (
    <header className="flex items-center justify-between border-b bg-background px-6 py-3">
      <div className="flex items-center gap-6">
        <Link to="/" className="flex items-center gap-2 font-heading font-medium">
          <GitBranch className="size-5" />
          {t("app_header.brand")}
        </Link>
        {/* Backlog item 6: the primary object of the product had no nav
            entry at all -- a user with zero repositories had no way to
            reach the page that holds "create repository." First item, on
            purpose. */}
        <Link to="/" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <FolderGit2 className="size-4" />
          {t("app_header.repositories")}
        </Link>
        <Link to="/orgs" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Building2 className="size-4" />
          {t("app_header.organizations")}
        </Link>
        <Link to="/search" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Search className="size-4" />
          {t("app_header.search")}
        </Link>
        <Link to="/cluster" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Server className="size-4" />
          {t("app_header.cluster")}
        </Link>
        <Link to="/ssh-keys" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <KeyRound className="size-4" />
          {t("app_header.ssh_keys")}
        </Link>
        <Link to="/agent-grants" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Bot className="size-4" />
          {t("app_header.agent_grants")}
        </Link>
        {/* Backlog item 14: "how do I point my coding agent at this
            platform" was real, but only ever documented in demo scripts
            and openspec, never surfaced to a human sitting in the app. */}
        <Link to="/mcp-setup" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Plug className="size-4" />
          {t("app_header.mcp_setup", { defaultValue: "MCP" })}
        </Link>
        <Link to="/agents" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Bot className="size-4" />
          {t("app_header.agent_guide", { defaultValue: "Агенты" })}
        </Link>
        <Link to="/docs" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <BookOpen className="size-4" />
          {t("app_header.docs", { defaultValue: "Документация" })}
        </Link>
      </div>
      <div className="flex items-center gap-1">
        {currentUser && (
          <div
            className="mr-1 hidden items-center gap-1.5 border-r pr-3 text-xs text-muted-foreground sm:flex"
            title={t("app_header.signed_in_as", { subject: currentUser.display_name })}
          >
            <UserRound className="size-3.5" />
            <span className="font-medium text-foreground">{currentUser.display_name}</span>
            {currentUser.username && currentUser.username !== currentUser.display_name && <span>({currentUser.username})</span>}
          </div>
        )}
        <LanguageSwitcher />
        <Button variant="ghost" size="sm" onClick={onSignOut}>
          <LogOut />
          {t("app_header.sign_out")}
        </Button>
      </div>
    </header>
  );
}
