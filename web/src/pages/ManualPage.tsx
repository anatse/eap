import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowLeft, ArrowRight, BookOpen, Clock, ListTree, Search, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, Navigate, useLocation, useParams } from "react-router";
import { Markdown } from "@/components/Markdown";
import { groupPages, indexDescriptions, INDEX_SLUG, neighbours, readingMinutes, searchManual, shortTitle, slugify, splitIndex, subsectionCount, uniqueSlugs, withoutTitle } from "@/components/manual/manualModel";
import { cn } from "@/lib/utils";
import { MANUAL_PAGES, manualPageBySlug, resolveManualHref, type ManualPage as Section } from "@/manualContent";

// The user manual (docs/ru/manual/, bundled via src/manual/) rendered
// in-app: sections grouped in a persistent list, the current section with
// its own outline, and a table-of-contents page of cards. "Сделай эту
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

function SearchResults({ query, onPick }: { query: string; onPick: () => void }) {
  const { t } = useTranslation();
  const hits = useMemo(() => searchManual(MANUAL_PAGES, query), [query]);
  if (hits.length === 0) return <p className="px-2 text-[13px] text-muted-foreground" data-testid="manual-no-results">{t("manual_page.search_none")}</p>;
  return (
    <ul className="flex flex-col gap-1" data-testid="manual-results">
      {hits.map((h) => (
        <li key={h.slug}>
          <Link
            to={`/docs/${h.slug}${h.heading ? `#${slugify(h.heading)}` : ""}`}
            onClick={onPick}
            className="flex flex-col gap-0.5 rounded-md px-2 py-1.5 hover:bg-muted/60 focus-visible:outline-2 focus-visible:outline-ring"
          >
            <span className="text-[13px] font-medium">{shortTitle(h.title)}</span>
            {h.heading && <span className="text-[11.5px] text-emerald-500">{h.heading}</span>}
            {h.snippet && (
              <span className="line-clamp-2 text-[11.5px] leading-snug text-muted-foreground">
                {h.snippet.text.slice(0, h.snippet.matchStart)}
                <mark className="rounded-sm bg-amber-500/25 px-0.5 text-foreground">{h.snippet.text.slice(h.snippet.matchStart, h.snippet.matchEnd)}</mark>
                {h.snippet.text.slice(h.snippet.matchEnd)}
              </span>
            )}
          </Link>
        </li>
      ))}
    </ul>
  );
}

function ManualSidebar({ currentSlug }: { currentSlug: string }) {
  const { t } = useTranslation();
  const groups = useMemo(() => groupPages(MANUAL_PAGES), []);
  const hasIndex = MANUAL_PAGES.some((p) => p.slug === INDEX_SLUG);
  const [query, setQuery] = useState("");
  const searching = query.trim().length > 0;
  const itemClass = (active: boolean) =>
    cn(
      "flex items-baseline gap-2.5 rounded-md border-l-2 px-2 py-1.5 text-[13px] leading-snug",
      active ? "border-emerald-500 bg-muted font-medium text-foreground" : "border-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground",
    );
  return (
    <nav className="flex w-64 shrink-0 flex-col gap-5 overflow-y-auto border-r py-6 pr-3 pl-5" aria-label={t("manual_page.sections")} data-testid="manual-nav">
      <div className="relative">
        <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" aria-hidden />
        <input
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => e.key === "Escape" && setQuery("")}
          placeholder={t("manual_page.search_placeholder")}
          aria-label={t("manual_page.search_placeholder")}
          data-testid="manual-search"
          className="h-8 w-full rounded-md border bg-card pr-7 pl-8 text-[13px] outline-none placeholder:text-muted-foreground focus-visible:ring-1 focus-visible:ring-ring [&::-webkit-search-cancel-button]:hidden"
        />
        {searching && (
          <button type="button" onClick={() => setQuery("")} aria-label={t("manual_page.search_clear")} className="absolute top-1/2 right-1.5 -translate-y-1/2 rounded p-0.5 text-muted-foreground hover:text-foreground">
            <X className="size-3.5" />
          </button>
        )}
      </div>
      {searching ? (
        <SearchResults query={query} onPick={() => setQuery("")} />
      ) : (
        <>
          {hasIndex && (
            <Link to={`/docs/${INDEX_SLUG}`} className={itemClass(currentSlug === INDEX_SLUG)}>
              <BookOpen className="size-3.5 shrink-0 self-center" aria-hidden />
              {t("manual_page.index_title")}
            </Link>
          )}
          {groups.map((g) => (
            <div key={g.id} className="flex flex-col gap-0.5">
              <div className="mb-1 px-2 text-[10.5px] font-semibold tracking-wider text-muted-foreground/80 uppercase">{t(`manual_page.group_${g.id}`)}</div>
              {g.pages.map((p) => (
                <Link key={p.slug} to={`/docs/${p.slug}`} className={itemClass(p.slug === currentSlug)} aria-current={p.slug === currentSlug ? "page" : undefined}>
                  <span className="w-4 shrink-0 text-right font-mono text-[11px] text-muted-foreground/70 tabular-nums">{p.order}</span>
                  {shortTitle(p.title)}
                </Link>
              ))}
            </div>
          ))}
        </>
      )}
    </nav>
  );
}

interface TocItem {
  id: string;
  text: string;
  level: 2 | 3;
}

/// The outline of the section on screen: read from the headings the markdown rendered (it gives them no ids), so it can never name a
/// heading that is not there. The one nearest the top of the reading area is the current one.
function Outline({ items, active, onPick }: { items: TocItem[]; active: string | null; onPick: (id: string) => void }) {
  const { t } = useTranslation();
  return (
    <aside className="sticky top-8 hidden max-h-[calc(100vh-7rem)] w-52 shrink-0 self-start overflow-y-auto xl:block" data-testid="manual-outline">
      <div className="mb-2 flex items-center gap-1.5 text-[10.5px] font-semibold tracking-wider text-muted-foreground/80 uppercase">
        <ListTree className="size-3" aria-hidden />
        {t("manual_page.outline")}
      </div>
      <ul className="flex flex-col border-l">
        {items.map((it) => (
          <li key={it.id}>
            <button
              type="button"
              onClick={() => onPick(it.id)}
              className={cn(
                "-ml-px block w-full border-l-2 py-1 pr-1 text-left text-[12.5px] leading-snug",
                it.level === 3 ? "pl-6" : "pl-3",
                it.id === active ? "border-emerald-500 font-medium text-foreground" : "border-transparent text-muted-foreground hover:text-foreground",
              )}
            >
              {it.text}
            </button>
          </li>
        ))}
      </ul>
    </aside>
  );
}

function PageLink({ page, direction }: { page: Section; direction: "prev" | "next" }) {
  const { t } = useTranslation();
  const prev = direction === "prev";
  return (
    <Link
      to={`/docs/${page.slug}`}
      className={cn("flex flex-1 items-center gap-3 rounded-xl border bg-card px-4 py-3 transition-colors hover:bg-accent", !prev && "justify-end text-right")}
      data-testid={`manual-${direction}`}
    >
      {prev && <ArrowLeft className="size-4 shrink-0 text-muted-foreground" aria-hidden />}
      <span className="flex min-w-0 flex-col gap-0.5">
        <span className="text-[11px] text-muted-foreground">{t(prev ? "manual_page.prev" : "manual_page.next")}</span>
        <span className="truncate text-sm font-medium">{shortTitle(page.title)}</span>
      </span>
      {!prev && <ArrowRight className="size-4 shrink-0 text-muted-foreground" aria-hidden />}
    </Link>
  );
}

/// The table of contents as cards by group, each with the sentence the index file gives the section; the index's own text frames them.
function IndexLanding({ page }: { page: Section }) {
  const { t } = useTranslation();
  const groups = useMemo(() => groupPages(MANUAL_PAGES), []);
  const { before, after } = useMemo(() => splitIndex(withoutTitle(page.content)), [page.content]);
  const described = useMemo(() => indexDescriptions(page.content), [page.content]);
  return (
    <>
      <header className="mb-8 flex flex-col gap-2 border-b pb-6">
        <span className="text-xs font-semibold tracking-wider text-emerald-500 uppercase">{t("manual_page.manual")}</span>
        <h1 className="text-3xl leading-tight font-bold">{shortTitle(page.title)}</h1>
      </header>
      <Markdown className="manual-prose">{rewriteManualLinks(before)}</Markdown>
      <div className="mt-10 flex flex-col gap-8" data-testid="manual-cards">
        {groups.map((g) => (
          <section key={g.id} className="flex flex-col gap-3">
            <h2 className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">{t(`manual_page.group_${g.id}`)}</h2>
            <div className="grid gap-3 sm:grid-cols-2">
              {g.pages.map((p) => (
                <Link key={p.slug} to={`/docs/${p.slug}`} className="group flex flex-col gap-1.5 rounded-xl border bg-card p-4 transition-colors hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring">
                  <span className="flex items-baseline gap-2.5">
                    <span className="font-mono text-xs text-emerald-500 tabular-nums">{String(p.order).padStart(2, "0")}</span>
                    <span className="text-[15px] font-semibold">{shortTitle(p.title)}</span>
                    <ArrowRight className="ml-auto size-3.5 shrink-0 self-center text-muted-foreground opacity-0 transition-opacity group-hover:opacity-100" aria-hidden />
                  </span>
                  {described[p.slug] && <span className="line-clamp-3 text-[13px] leading-relaxed text-muted-foreground">{described[p.slug]}</span>}
                </Link>
              ))}
            </div>
          </section>
        ))}
      </div>
      {after && <Markdown className="manual-prose mt-12">{rewriteManualLinks(after)}</Markdown>}
    </>
  );
}

export function ManualPage() {
  const { t } = useTranslation();
  const { slug } = useParams<{ slug?: string }>();
  const { hash } = useLocation();
  const effectiveSlug = slug ?? MANUAL_PAGES[0]?.slug ?? "";
  const page = useMemo(() => manualPageBySlug(effectiveSlug), [effectiveSlug]);
  const isIndex = page?.slug === INDEX_SLUG;
  const body = useMemo(() => (page && !isIndex ? rewriteManualLinks(withoutTitle(page.content)) : ""), [page, isIndex]);
  const around = useMemo(() => (page ? neighbours(MANUAL_PAGES, page.slug) : { prev: null, next: null }), [page]);
  const scrollRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const [outline, setOutline] = useState<TocItem[]>([]);
  const [active, setActive] = useState<string | null>(null);

  // Give the rendered headings their fragments, list them for the outline and land on the one the address names.
  useEffect(() => {
    const headings = [...(bodyRef.current?.querySelectorAll<HTMLElement>("h2, h3") ?? [])];
    const ids = uniqueSlugs(headings.map((h) => h.textContent ?? ""));
    headings.forEach((h, i) => {
      h.id = ids[i]!;
    });
    setOutline(headings.map((h, i) => ({ id: ids[i]!, text: h.textContent ?? "", level: h.tagName === "H3" ? 3 : 2 })));
    setActive(null);
    const wanted = hash ? document.getElementById(decodeURIComponent(hash.slice(1))) : null;
    wanted?.scrollIntoView();
  }, [page?.slug, hash]);

  useEffect(() => {
    const scroller = scrollRef.current;
    if (!scroller || outline.length === 0) return;
    const update = () => {
      const line = scroller.getBoundingClientRect().top + 96;
      let current = outline[0]!.id;
      for (const item of outline) {
        const el = document.getElementById(item.id);
        if (el && el.getBoundingClientRect().top <= line) current = item.id;
      }
      setActive(current);
    };
    update();
    scroller.addEventListener("scroll", update, { passive: true });
    return () => scroller.removeEventListener("scroll", update);
  }, [outline]);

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

  const group = groupPages(MANUAL_PAGES).find((g) => g.pages.some((p) => p.slug === page.slug));
  const pick = (id: string) => {
    document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" });
    setActive(id);
  };

  return (
    // Full-window width; the section list and the section body scroll
    // independently -- the outer box is pinned to the viewport below the
    // header and each column owns its own overflow.
    <div className="flex h-[calc(100vh-3.25rem)]">
      <ManualSidebar currentSlug={page.slug} />
      <div key={page.slug} ref={scrollRef} className="min-w-0 flex-1 overflow-y-auto" data-testid="manual-scroll">
        <div className="mx-auto flex max-w-[70rem] gap-12 px-12 py-8">
          <article className={cn("min-w-0 flex-1", isIndex ? "max-w-4xl" : "max-w-3xl")}>
            {isIndex ? (
              <div ref={bodyRef}>
                <IndexLanding page={page} />
              </div>
            ) : (
              <>
                <nav className="mb-3 flex items-center gap-2 text-[12.5px] text-muted-foreground" aria-label="breadcrumb">
                  <Link to={`/docs/${INDEX_SLUG}`} className="hover:text-foreground">{t("manual_page.documentation")}</Link>
                  {group && (
                    <>
                      <span aria-hidden>›</span>
                      <span>{t(`manual_page.group_${group.id}`)}</span>
                    </>
                  )}
                </nav>
                <h1 className="text-3xl leading-tight font-bold" data-testid="manual-title">{page.title}</h1>
                <p className="mt-3 mb-6 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
                  <span className="flex items-center gap-1.5">
                    <Clock className="size-3" aria-hidden />
                    {t("manual_page.read_minutes", { count: readingMinutes(page.content) })}
                  </span>
                  {subsectionCount(page.content) > 0 && <span>{t("manual_page.subsections", { count: subsectionCount(page.content) })}</span>}
                </p>
                <div ref={bodyRef}>
                  <Markdown className="manual-prose">{body}</Markdown>
                </div>
              </>
            )}
            {(around.prev || around.next) && (
              <div className="mt-12 flex gap-3 border-t pt-6">
                {around.prev ? <PageLink page={around.prev} direction="prev" /> : <span className="flex-1" />}
                {around.next ? <PageLink page={around.next} direction="next" /> : <span className="flex-1" />}
              </div>
            )}
          </article>
          {!isIndex && outline.length > 1 && <Outline items={outline} active={active} onPick={pick} />}
        </div>
      </div>
    </div>
  );
}
