import { Bot, Building2, GitBranch, KeyRound, LogOut, Search, Server } from "lucide-react";
import { Link } from "react-router";
import { Button } from "@/components/ui/button";

export function AppHeader({ onSignOut }: { onSignOut: () => void }) {
  return (
    <header className="flex items-center justify-between border-b bg-background px-6 py-3">
      <div className="flex items-center gap-6">
        <Link to="/" className="flex items-center gap-2 font-heading font-medium">
          <GitBranch className="size-5" />
          Enterprise Git Platform
        </Link>
        <Link to="/orgs" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Building2 className="size-4" />
          Organizations
        </Link>
        <Link to="/search" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Search className="size-4" />
          Search
        </Link>
        <Link to="/cluster" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Server className="size-4" />
          Cluster
        </Link>
        <Link to="/ssh-keys" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <KeyRound className="size-4" />
          SSH keys
        </Link>
        <Link to="/agent-grants" className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
          <Bot className="size-4" />
          Agent grants
        </Link>
      </div>
      <Button variant="ghost" size="sm" onClick={onSignOut}>
        <LogOut />
        Sign out
      </Button>
    </header>
  );
}
