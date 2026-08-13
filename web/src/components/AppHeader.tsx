import { GitBranch, LogOut } from "lucide-react";
import { Link } from "react-router";
import { Button } from "@/components/ui/button";

export function AppHeader({ onSignOut }: { onSignOut: () => void }) {
  return (
    <header className="flex items-center justify-between border-b bg-background px-6 py-3">
      <Link to="/" className="flex items-center gap-2 font-heading font-medium">
        <GitBranch className="size-5" />
        Enterprise Git Platform
      </Link>
      <Button variant="ghost" size="sm" onClick={onSignOut}>
        <LogOut />
        Sign out
      </Button>
    </header>
  );
}
