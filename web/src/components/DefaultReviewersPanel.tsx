import { useEffect, useState } from "react";
import { AlertCircle, ChevronsUpDown, UserPlus, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { addDefaultReviewer, listDefaultReviewers, listUsers, removeDefaultReviewer, type UserInfo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Skeleton } from "@/components/ui/skeleton";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

/// Backlog item 3 (tasks/impove_05_09.md): "В настройках MR для
/// репозитория дать возможность настроить дефолтных ревьюверов" --
/// GitLab's own "default merge request reviewers" concept, a flat
/// repo-scoped list auto-suggested on every new MR. `admin` to change
/// it, `read` to see it (`default_reviewers.rs`'s own module doc) -- a
/// contributor benefits from seeing who's expected to review even
/// without standing to change the list.
///
/// The search picker mirrors `RoleBindingsPanel`'s own real, server-
/// paged Keycloak search verbatim (same debounce, same "use this as a
/// raw subject" escape hatch for a subject Keycloak doesn't know about
/// -- an agent identity, say) rather than a second, divergent copy of
/// that same mechanism.
const SEARCH_DEBOUNCE_MS = 250;

export function DefaultReviewersPanel({ repoId }: { repoId: string }) {
  const { t } = useTranslation();
  const usersBySub = useUserDirectory();
  const [reviewers, setReviewers] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [pickerUsers, setPickerUsers] = useState<UserInfo[]>([]);
  const [pickerLoading, setPickerLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      setReviewers(await listDefaultReviewers(repoId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId]);

  useEffect(() => {
    if (!pickerOpen) return;
    let cancelled = false;
    setPickerLoading(true);
    const timer = setTimeout(() => {
      void listUsers({ search: query.trim() || undefined, limit: 20 })
        .then((page) => {
          if (!cancelled) setPickerUsers(page.items);
        })
        .catch(() => {
          if (!cancelled) setPickerUsers([]);
        })
        .finally(() => {
          if (!cancelled) setPickerLoading(false);
        });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [pickerOpen, query]);

  async function add(subject: string) {
    setSubmitting(true);
    setError(null);
    try {
      setReviewers(await addDefaultReviewer(repoId, subject));
      setQuery("");
      setPickerOpen(false);
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function remove(subject: string) {
    setError(null);
    setPending(subject);
    try {
      await removeDefaultReviewer(repoId, subject);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  return (
    <div className="border-t bg-muted/20 px-4 py-3">
      <p className="mb-2 text-xs text-muted-foreground">{t("default_reviewers_panel.description")}</p>

      {error && (
        <Alert variant="destructive" className="mb-2">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {reviewers === null && !error && <Skeleton className="h-8 w-full" />}

      {reviewers && (
        <div className="mb-2 flex flex-wrap items-center gap-1.5">
          {reviewers.map((subject) => (
            <Badge key={subject} variant="secondary" className="gap-1 pr-1">
              {resolveDisplayName(usersBySub, subject)}
              <button
                type="button"
                title={t("default_reviewers_panel.remove")}
                disabled={pending === subject}
                onClick={() => void remove(subject)}
                className="rounded-full p-0.5 hover:bg-muted-foreground/20"
              >
                <X className="size-3" />
              </button>
            </Badge>
          ))}
          {reviewers.length === 0 && <span className="text-xs text-muted-foreground">{t("default_reviewers_panel.no_reviewers")}</span>}
        </div>
      )}

      <Popover open={pickerOpen} onOpenChange={setPickerOpen}>
        <PopoverTrigger asChild>
          <Button variant="outline" size="sm" disabled={submitting}>
            <UserPlus className="size-3.5" />
            {t("default_reviewers_panel.add_reviewer")}
            <ChevronsUpDown className="size-3.5 shrink-0 opacity-50" />
          </Button>
        </PopoverTrigger>
        <PopoverContent className="w-80 p-0">
          {/* shouldFilter={false}: results are already server-filtered by
              `search` -- see RoleBindingsPanel's own identical note. */}
          <Command shouldFilter={false}>
            <CommandInput placeholder={t("default_reviewers_panel.search_users_placeholder")} value={query} onValueChange={setQuery} />
            <CommandList>
              {pickerLoading && <div className="px-3 py-6 text-center text-sm text-muted-foreground">{t("default_reviewers_panel.loading")}</div>}
              {!pickerLoading && <CommandEmpty>{t("default_reviewers_panel.no_matching_users")}</CommandEmpty>}
              <CommandGroup>
                {pickerUsers.map((u) => (
                  <CommandItem key={u.sub} value={u.sub} onSelect={() => void add(u.sub)}>
                    <div className="flex min-w-0 flex-col">
                      <span className="truncate">{u.display_name ?? u.username}</span>
                      <span className="truncate text-xs text-muted-foreground">
                        {u.username}
                        {u.email ? ` · ${u.email}` : ""}
                      </span>
                    </div>
                  </CommandItem>
                ))}
              </CommandGroup>
              {query.trim() && (
                <CommandGroup>
                  <CommandItem value={`raw-subject-${query}`} onSelect={() => void add(query.trim())}>
                    {t("default_reviewers_panel.use_as_raw_subject_prefix")} <span className="mx-1 font-mono">{query.trim()}</span> {t("default_reviewers_panel.use_as_raw_subject_suffix")}
                  </CommandItem>
                </CommandGroup>
              )}
            </CommandList>
          </Command>
        </PopoverContent>
      </Popover>
    </div>
  );
}
