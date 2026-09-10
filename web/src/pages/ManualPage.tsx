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
    <nav className="flex shrink-0 flex-col gap-0.5 sm:w-56">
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
  const { slug } = useParams<{ slug?: string }>();
  const effectiveSlug = slug ?? MANUAL_PAGES[0]?.slug ?? "";
  const page = useMemo(() => manualPageBySlug(effectiveSlug), [effectiveSlug]);
  const body = useMemo(() => (page ? rewriteManualLinks(page.content) : ""), [page]);

  if (!slug) {
    return MANUAL_PAGES.length > 0 ? <Navigate to={`/docs/${MANUAL_PAGES[0].slug}`} replace /> : null;
  }

  if (!page) {
    return (
      <div className="mx-auto max-w-5xl px-4 py-8">
        <p className="text-sm text-destructive">Раздел не найден.</p>
        <Link to="/docs" className="text-sm underline underline-offset-2">
          К оглавлению
        </Link>
      </div>
    );
  }

  return (
    <div className="mx-auto flex max-w-5xl flex-col gap-6 px-4 py-8 sm:flex-row">
      <ManualSidebar currentSlug={page.slug} />
      <article className="min-w-0 flex-1">
        <Markdown>{body}</Markdown>
      </article>
    </div>
  );
}
