import { useEffect, useState } from "react";
import { CheckCircle2, ChevronsUpDown, CircleDashed, UserPlus, X, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { addRequestedReviewer, listRequestedReviewers, listUsers, removeRequestedReviewer, type MrReviewInfo, type UserInfo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Command, CommandEmpty, CommandGroup, CommandItem, CommandInput, CommandList } from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Skeleton } from "@/components/ui/skeleton";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

const SEARCH_DEBOUNCE_MS = 250;

/// Backlog item 4 (tasks/impove_05_09.md): "MR дать возможность
/// добавлять и видеть список пользователей от которых ожидается ревью
/// и кто уже отревьювил" -- one unified list, every subject who is
/// either *requested* (backlog item 4's own `mr_requested_reviewer`,
/// seeded from backlog item 3's repo-level defaults on open) or has
/// *actually* reviewed (`reviews`, the existing `mr_review` rows this
/// page already fetches for its own Approve/Request-changes buttons),
/// each shown with their current status. The add picker mirrors
/// `DefaultReviewersPanel`'s own real Keycloak search verbatim.
export function MrReviewersPanel({ repoId, mrId, reviews }: { repoId: string; mrId: string; reviews: MrReviewInfo[] }) {
  const { t } = useTranslation();
  const usersBySub = useUserDirectory();
  const [requested, setRequested] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [pickerUsers, setPickerUsers] = useState<UserInfo[]>([]);
  const [pickerLoading, setPickerLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  async function load() {
    try {
      setRequested(await listRequestedReviewers(repoId, mrId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, mrId]);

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
      setRequested(await addRequestedReviewer(repoId, mrId, subject));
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
      await removeRequestedReviewer(repoId, mrId, subject);
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setPending(null);
    }
  }

  if (requested === null) {
    return (
      <Card className="p-4">
        <Skeleton className="h-8 w-full" />
      </Card>
    );
  }

  const reviewBySubject = new Map(reviews.map((r) => [r.reviewer_subject, r]));
  // Union, requested first (in their own requested order), then anyone
  // who reviewed without ever being formally requested -- a drive-by
  // review must still be visible, not silently dropped.
  const subjects = [...requested, ...reviews.map((r) => r.reviewer_subject).filter((s) => !requested.includes(s))];

  return (
    <Card className="p-4">
      <h2 className="mb-2 text-sm font-medium">{t("mr_reviewers_panel.title")}</h2>

      {error && (
        <Alert variant="destructive" className="mb-2">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <ul className="mb-3 flex flex-col gap-2">
        {subjects.map((subject) => {
          const review = reviewBySubject.get(subject);
          const isRequested = requested.includes(subject);
          return (
            <li key={subject} className="flex items-center gap-2 text-sm">
              {review?.state === "approved" ? (
                <CheckCircle2 className="size-3.5 shrink-0 text-green-600" />
              ) : review?.state === "changes_requested" ? (
                <XCircle className="size-3.5 shrink-0 text-amber-600" />
              ) : (
                <CircleDashed className="size-3.5 shrink-0 text-muted-foreground" />
              )}
              <span className="min-w-0 flex-1 truncate">{resolveDisplayName(usersBySub, subject)}</span>
              <Badge variant={review?.state === "approved" ? "secondary" : review?.state === "changes_requested" ? "destructive" : "outline"} className="shrink-0 text-[10px]">
                {review?.state === "approved"
                  ? t("mr_reviewers_panel.approved")
                  : review?.state === "changes_requested"
                    ? t("mr_reviewers_panel.changes_requested")
                    : t("mr_reviewers_panel.pending")}
              </Badge>
              {isRequested && (
                <button
                  type="button"
                  title={t("mr_reviewers_panel.remove")}
                  disabled={pending === subject}
                  onClick={() => void remove(subject)}
                  className="shrink-0 rounded-full p-0.5 text-muted-foreground hover:bg-muted-foreground/20"
                >
                  <X className="size-3" />
                </button>
              )}
            </li>
          );
        })}
        {subjects.length === 0 && <li className="text-sm text-muted-foreground">{t("mr_reviewers_panel.no_reviewers")}</li>}
      </ul>

      <Popover open={pickerOpen} onOpenChange={setPickerOpen}>
        <PopoverTrigger asChild>
          <Button variant="outline" size="sm" disabled={submitting}>
            <UserPlus className="size-3.5" />
            {t("mr_reviewers_panel.request_review")}
            <ChevronsUpDown className="size-3.5 shrink-0 opacity-50" />
          </Button>
        </PopoverTrigger>
        <PopoverContent className="w-80 p-0">
          {/* shouldFilter={false}: results are already server-filtered by
              `search` -- see RoleBindingsPanel's own identical note. */}
          <Command shouldFilter={false}>
            <CommandInput placeholder={t("mr_reviewers_panel.search_users_placeholder")} value={query} onValueChange={setQuery} />
            <CommandList>
              {pickerLoading && <div className="px-3 py-6 text-center text-sm text-muted-foreground">{t("mr_reviewers_panel.loading")}</div>}
              {!pickerLoading && <CommandEmpty>{t("mr_reviewers_panel.no_matching_users")}</CommandEmpty>}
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
                    {t("mr_reviewers_panel.use_as_raw_subject_prefix")} <span className="mx-1 font-mono">{query.trim()}</span> {t("mr_reviewers_panel.use_as_raw_subject_suffix")}
                  </CommandItem>
                </CommandGroup>
              )}
            </CommandList>
          </Command>
        </PopoverContent>
      </Popover>
    </Card>
  );
}
