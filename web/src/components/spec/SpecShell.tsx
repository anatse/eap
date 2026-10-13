import { useEffect, useRef, useState, type ReactNode } from "react";
import { Menu, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { NAV_WIDTH_DEFAULT, NAV_WIDTH_MAX, NAV_WIDTH_MIN, clampNavWidth, parseStoredNavWidth } from "./specNav";

const NAV_WIDTH_KEY = "repo-spec-nav-width";

function storedNavWidth(): number {
  try {
    return parseStoredNavWidth(window.localStorage.getItem(NAV_WIDTH_KEY));
  } catch {
    return NAV_WIDTH_DEFAULT;
  }
}

/// Two columns from 1024 px: the navigator pinned on the left (its width is
/// dragged or moved with the arrow keys and remembered), the content on the right. Narrower, the navigator is a drawer opened from the menu button
/// (one `<nav>` in the DOM, only its presentation changes).
export function SpecShell({
  breadcrumbs,
  navigator,
  inspector = null,
  children,
}: {
  breadcrumbs: ReactNode;
  /// The relations inspector (REQ-SVW-003): a column on the right from 1024 px, the whole screen below it.
  inspector?: ReactNode;
  /// Receives the callback that closes the drawer after a link was followed.
  navigator: (closeDrawer: () => void) => ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [navWidth, setNavWidth] = useState(storedNavWidth);
  const [resizing, setResizing] = useState(false);
  const gridRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    try {
      window.localStorage.setItem(NAV_WIDTH_KEY, String(navWidth));
    } catch {
      // The width is a convenience; the page works without storage.
    }
  }, [navWidth]);

  useEffect(() => {
    if (!resizing) return;
    function onMove(event: PointerEvent) {
      const bounds = gridRef.current?.getBoundingClientRect();
      if (bounds) setNavWidth(clampNavWidth(event.clientX - bounds.left));
    }
    function onUp() {
      setResizing(false);
    }
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
  }, [resizing]);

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

      <div ref={gridRef} className={`lg:grid ${inspector ? "lg:grid-cols-[var(--spec-nav-w)_1rem_minmax(0,1fr)_minmax(20rem,26rem)]" : "lg:grid-cols-[var(--spec-nav-w)_1rem_minmax(0,1fr)]"}`} style={{ "--spec-nav-w": `${navWidth}px` } as React.CSSProperties}>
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
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label={t("repo_spec_page.nav.resize")}
          aria-valuemin={NAV_WIDTH_MIN}
          aria-valuemax={NAV_WIDTH_MAX}
          aria-valuenow={navWidth}
          tabIndex={0}
          className="hidden cursor-col-resize touch-none items-stretch justify-center lg:flex"
          onPointerDown={(event) => {
            event.preventDefault();
            setResizing(true);
          }}
          onKeyDown={(event) => {
            const step = event.shiftKey ? 64 : 16;
            if (event.key === "ArrowLeft") setNavWidth((w) => clampNavWidth(w - step));
            else if (event.key === "ArrowRight") setNavWidth((w) => clampNavWidth(w + step));
            else if (event.key === "Home") setNavWidth(NAV_WIDTH_MIN);
            else if (event.key === "End") setNavWidth(NAV_WIDTH_MAX);
            else return;
            event.preventDefault();
          }}
        >
          <span className={`my-1 w-px rounded-full ${resizing ? "bg-foreground" : "bg-border"}`} />
        </div>
        <div className="min-w-0">{children}</div>
        {inspector && (
          <aside className="fixed inset-0 z-50 overflow-y-auto bg-background p-4 lg:static lg:z-auto lg:ml-4 lg:max-h-[calc(100vh-6rem)] lg:self-start lg:rounded-lg lg:border lg:sticky lg:top-4">{inspector}</aside>
        )}
      </div>
    </div>
  );
}
