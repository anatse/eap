import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Link, Navigate, useParams } from "react-router";
import { Markdown } from "@/components/Markdown";
import { MANUAL_PAGES, manualPageBySlug, resolveManualHref } from "@/manualContent";

// The user manual (docs/ru/manual/, bundled via src/manual/) rendered
// in-app: a persistent section list plus the current section. "Сделай эту
// документацию доступной ... отдельной верхнеуровневой страницей"
// (пользователь, 2026-09).

/// Rewrite links to a sibling manual file (`04-repositories.md#anchor`)
/// into this app's `/docs/...` routes before rendering. Anything else is
/// left untouched.
function rewriteManualLinks(md: string): string {
  return md.replace(/\]\(([^)]+)\)/g, (whole, href: string) => {
    const resolved = resolveManualHref(href);
    return resolved ? `](${resolved})` : whole;
  });
}

function ManualSidebar({ currentSlug }: { currentSlug: string }) {
  const { t } = useTranslation();
  return (
    <nav className="flex shrink-0 flex-col gap-0.5 overflow-y-auto py-8 pr-2 sm:w-60">
      <div className="mb-1 px-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">
        {t("manual_page.sections", { defaultValue: "Разделы" })}
      </div>
      {MANUAL_PAGES.map((p) => (
        <Link
          key={p.slug}
          to={`/docs/${p.slug}`}
          className={`rounded-md px-2 py-1 text-sm ${
            p.slug === currentSlug ? "bg-muted font-medium text-foreground" : "text-muted-foreground hover:bg-muted/60 hover:text-foreground"
          }`}
        >
          {p.title}
        </Link>
      ))}
    </nav>
  );
}

export function ManualPage() {
  const { t } = useTranslation();
  const { slug } = useParams<{ slug?: string }>();
  const effectiveSlug = slug ?? MANUAL_PAGES[0]?.slug ?? "";
  const page = useMemo(() => manualPageBySlug(effectiveSlug), [effectiveSlug]);
  const body = useMemo(() => (page ? rewriteManualLinks(page.content) : ""), [page]);

  if (!slug) {
    return MANUAL_PAGES.length > 0 ? <Navigate to={`/docs/${MANUAL_PAGES[0].slug}`} replace /> : null;
  }

  if (!page) {
    return (
      <div className="px-6 py-8">
        <p className="text-sm text-destructive">{t("manual_page.not_found", { defaultValue: "Раздел не найден." })}</p>
        <Link to="/docs" className="text-sm underline underline-offset-2">
          {t("manual_page.to_index", { defaultValue: "К оглавлению" })}
        </Link>
      </div>
    );
  }

  return (
    // Full-window width; the section list and the section body scroll
    // independently -- the outer box is pinned to the viewport below the
    // header and each column owns its own overflow.
    <div className="flex h-[calc(100vh-3.25rem)] gap-8 px-6">
      <ManualSidebar currentSlug={page.slug} />
      <article key={page.slug} className="min-w-0 flex-1 overflow-y-auto py-8">
        <div className="max-w-4xl">
          <Markdown>{body}</Markdown>
        </div>
      </article>
    </div>
  );
}
