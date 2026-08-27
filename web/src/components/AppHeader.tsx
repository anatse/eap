import { Bot, Building2, GitBranch, KeyRound, LogOut, Search, Server } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { LanguageSwitcher } from "@/components/LanguageSwitcher";
import { Button } from "@/components/ui/button";

export function AppHeader({ onSignOut }: { onSignOut: () => void }) {
  const { t } = useTranslation();
  return (
    <header className="flex items-center justify-between border-b bg-background px-6 py-3">
      <div className="flex items-center gap-6">
        <Link to="/" className="flex items-center gap-2 font-heading font-medium">
          <GitBranch className="size-5" />
          {t("app_header.brand")}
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
      </div>
      <div className="flex items-center gap-1">
        <LanguageSwitcher />
        <Button variant="ghost" size="sm" onClick={onSignOut}>
          <LogOut />
          {t("app_header.sign_out")}
        </Button>
      </div>
    </header>
  );
}
