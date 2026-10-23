import { useEffect, useState } from "react";
import { Search, UserRound } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { getCurrentUser, type CurrentUser } from "@/api";

/// The design's slim content-area top strip: a platform-wide search
/// box (Enter routes to the real search page with the query) and the
/// signed-in operator's avatar on the right. Desktop only -- the shell
/// shows it beside the sidebar; narrow screens keep the full old
/// header instead. A failed `GET /me` leaves the avatar as a generic
/// icon; it must never break the strip.
export function AppTopbar() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [currentUser, setCurrentUser] = useState<CurrentUser | null>(null);
  const [query, setQuery] = useState("");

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
    <div className="flex h-14 items-center gap-4 border-b bg-background/80 px-6">
      <form
        className="relative w-full max-w-md"
        onSubmit={(e) => {
          e.preventDefault();
          const q = query.trim();
          if (q) navigate(`/search?q=${encodeURIComponent(q)}`);
        }}
      >
        <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
        <input
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("app_header.platform_search", { defaultValue: "Поиск по платформе…" })}
          aria-label={t("app_header.platform_search", { defaultValue: "Поиск по платформе…" })}
          className="h-8 w-full rounded-md border bg-muted/40 pl-8 pr-3 text-sm text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring"
        />
      </form>
      <span
        className="ml-auto flex size-8 shrink-0 items-center justify-center rounded-full bg-secondary font-mono text-xs font-semibold text-secondary-foreground"
        title={currentUser ? t("app_header.signed_in_as", { subject: currentUser.display_name }) : undefined}
      >
        {initials || <UserRound className="size-4 text-muted-foreground" />}
      </span>
    </div>
  );
}
