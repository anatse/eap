import { useEffect, useState, type ReactNode } from "react";
import { Menu, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";

/// Two columns from 1024 px: the navigator pinned on the left, the content on
/// the right. Narrower, the navigator is a drawer opened from the menu button
/// (one `<nav>` in the DOM, only its presentation changes).
export function SpecShell({
  breadcrumbs,
  navigator,
  children,
}: {
  breadcrumbs: ReactNode;
  /// Receives the callback that closes the drawer after a link was followed.
  navigator: (closeDrawer: () => void) => ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [drawerOpen, setDrawerOpen] = useState(false);

  useEffect(() => {
    if (!drawerOpen) return;
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") setDrawerOpen(false);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawerOpen]);

  return (
    <div>
      <div className="mb-4 flex items-center gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="shrink-0 lg:hidden"
          aria-expanded={drawerOpen}
          aria-controls="spec-navigator"
          onClick={() => setDrawerOpen((v) => !v)}
        >
          <Menu className="size-4" />
          {t("repo_spec_page.nav.menu")}
        </Button>
        <div className="min-w-0">{breadcrumbs}</div>
      </div>

      {drawerOpen && <div className="fixed inset-0 z-30 bg-black/40 lg:hidden" onClick={() => setDrawerOpen(false)} aria-hidden="true" />}

      <div className="lg:grid lg:grid-cols-[18rem_minmax(0,1fr)] lg:gap-6">
        <aside
          id="spec-navigator"
          className={`${
            drawerOpen ? "fixed inset-y-0 left-0 z-40 block w-80 max-w-[85vw] overflow-y-auto border-r bg-background p-3 shadow-lg" : "hidden"
          } lg:static lg:z-auto lg:block lg:max-h-[calc(100vh-6rem)] lg:w-auto lg:max-w-none lg:self-start lg:overflow-y-auto lg:border-0 lg:bg-transparent lg:p-0 lg:shadow-none lg:sticky lg:top-4`}
        >
          {drawerOpen && (
            <div className="mb-2 flex justify-end lg:hidden">
              <Button type="button" variant="ghost" size="icon" aria-label={t("repo_spec_page.nav.close_menu")} onClick={() => setDrawerOpen(false)}>
                <X className="size-4" />
              </Button>
            </div>
          )}
          {navigator(() => setDrawerOpen(false))}
        </aside>
        <div className="min-w-0">{children}</div>
      </div>
    </div>
  );
}
