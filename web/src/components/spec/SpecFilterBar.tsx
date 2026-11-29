import { useEffect, useState } from "react";
import { Search as SearchIcon, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { type SpecFilter, STATUS_FILTERS, filterParam } from "./specNav";

/// The one filter of the page, at the head of the navigator: it narrows the
/// tree and the overview together. Every value lives in the URL; typing
/// replaces the history entry, the selected element stays where it is.
export function SpecFilterBar({ filter }: { filter: SpecFilter }) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const rawQuery = searchParams.get("q") ?? "";
  // The box owns what is typed; the URL (and the tree it filters) follows after a pause. Binding the input
  // straight to the URL made every keystroke a navigation, and a fast typist saw characters disappear while
  // the previous navigation was still settling.
  const [input, setInput] = useState(rawQuery);

  useEffect(() => {
    setInput(rawQuery);
  }, [rawQuery]);

  useEffect(() => {
    if (input === rawQuery) return;
    const timer = window.setTimeout(() => {
      setSearchParams(
        (prev) => {
          const params = new URLSearchParams(prev);
          if (input.trim()) params.set("q", input);
          else params.delete("q");
          return params;
        },
        { replace: true }
      );
    }, 250);
    return () => window.clearTimeout(timer);
  }, [input, rawQuery, setSearchParams]);

  function set(name: "q" | "status" | "task_status", value: string | null) {
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (value) params.set(name, value);
        else params.delete(name);
        return params;
      },
      { replace: true }
    );
  }

  const statusLabel: Record<(typeof STATUS_FILTERS)[number], string> = {
    active: t("repo_spec_page.active"),
    all: t("repo_spec_page.filter_status_all"),
    archived: t("repo_spec_page.archived"),
  };

  return (
    <div className="flex flex-col gap-2 pb-2">
      <div className="relative">
        <SearchIcon className="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" aria-hidden="true" />
        <Input
          type="text"
          role="searchbox"
          value={input}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape" && input) {
              e.stopPropagation();
              setInput("");
              set("q", null);
            }
          }}
          placeholder={t("repo_spec_page.nav.search_placeholder")}
          aria-label={t("repo_spec_page.nav.search_placeholder")}
          className="h-8 pr-8 pl-8 text-sm"
        />
        {input && (
          <button
            type="button"
            onClick={() => {
              setInput("");
              set("q", null);
            }}
            aria-label={t("repo_spec_page.nav.clear_search")}
            className="absolute top-1/2 right-1.5 flex size-6 -translate-y-1/2 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <X className="size-3.5" />
          </button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Tabs value={filter.status} onValueChange={(v) => set("status", filterParam("status", v))}>
          <TabsList className="h-8">
            {STATUS_FILTERS.map((status) => (
              <TabsTrigger key={status} value={status} className="px-2 text-xs">
                {statusLabel[status]}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
        <Select value={filter.taskStatus} onValueChange={(v) => set("task_status", filterParam("task_status", v))}>
          <SelectTrigger size="sm" className="h-8 w-auto min-w-0 text-xs" aria-label={t("repo_spec_page.filter_task_status_all")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{t("repo_spec_page.filter_task_status_all")}</SelectItem>
            <SelectItem value="not_started">{t("repo_spec_page.tasks_not_started")}</SelectItem>
            <SelectItem value="in_progress">{t("repo_spec_page.tasks_in_progress")}</SelectItem>
            <SelectItem value="completed">{t("repo_spec_page.tasks_completed")}</SelectItem>
          </SelectContent>
        </Select>
      </div>
    </div>
  );
}
