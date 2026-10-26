import { useEffect, useState } from "react";
import { AlertCircle, Bot, ChevronsUpDown, UserPlus, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { createRoleBinding, deleteRoleBinding, listRoleBindings, listUsers, type RoleBindingInfo, type UserInfo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { isKnownOnlyByToken, resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

const ROLES = ["reader", "developer", "maintainer", "owner"];

/// Backlog item 8: the picker's own page size, and the debounce before a
/// keystroke turns into a real `GET /users` request -- short enough to
/// feel live, long enough that a fast typist doesn't fire one request
/// per character.
const PICKER_PAGE_SIZE = 20;
const SEARCH_DEBOUNCE_MS = 250;

function userLabel(u: UserInfo): string {
  return u.display_name ?? u.username;
}

function roleLabel(t: (key: string) => string, role: string): string {
  switch (role) {
    case "owner":
      return t("repo_access_page.role_owner");
    case "developer":
      return t("repo_access_page.role_developer");
    case "reader":
      return t("repo_access_page.role_reader");
    case "maintainer":
      return t("role_bindings_panel.role_maintainer");
    default:
      return role;
  }
}

function effectLabel(t: (key: string) => string, effect: string): string {
  switch (effect) {
    case "allow":
      return t("repo_access_page.effect_allow");
    case "deny":
      return t("repo_access_page.effect_deny");
    default:
      return effect;
  }
}

/// UI-17: who can do what in this org -- `GET/POST/DELETE
/// /orgs/{id}/role-bindings` (P1-5). Listing needs `admin`; changing the
/// list needs `grant` (only `Owner` carries it) -- a 403 from either is a
/// real, expected outcome for a caller without that standing, surfaced
/// as a real error, not silently hidden.
///
/// The subject picker (NF-26's `GET /users`, real Keycloak search)
/// replaces the old free-text "paste a Keycloak sub" `Input` -- a real
/// user is picked by name/email, never typed as an opaque UUID. Still
/// has an escape hatch: typing a query no real user matches offers "use
/// this as a raw subject" directly, so administering a binding never
/// hard-depends on Keycloak's Admin API being reachable, and a subject
/// with no matching Keycloak user (a stale PAT identity, say) is still
/// enterable.
///
/// **Backlog item 8: the picker now queries the server as you type**,
/// debounced, instead of filtering one client-side array fetched once on
/// mount -- that old shape meant a user outside whatever page Keycloak's
/// own default happened to return could never be found at all. A
/// separate, small `resolveUsers` fetch (unpaged up to the server's own
/// cap) still exists purely to turn already-listed bindings' raw
/// subjects into display names -- unrelated to the picker's own live
/// search.
export function RoleBindingsPanel({ orgId }: { orgId: string }) {
  const { t } = useTranslation();
  // Backlog item 1 (tasks/impove_05_09.md): the shared, app-root
  // directory (`App.tsx`'s own `UserDirectoryProvider`) replaces this
  // panel's own former bulk `resolveUsers` fetch -- one fetch for the
  // whole app instead of one per page/panel. The live search picker
  // below still needs its own real server-side `listUsers` calls (a
  // fixed snapshot can't answer "search Keycloak as you type").
  const usersBySub = useUserDirectory();
  const [bindings, setBindings] = useState<RoleBindingInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [subject, setSubject] = useState("");
  const [selectedUser, setSelectedUser] = useState<UserInfo | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [role, setRole] = useState("reader");
  const [effect, setEffect] = useState<"allow" | "deny">("allow");
  const [submitting, setSubmitting] = useState(false);

  // The picker's own live, server-paged search results -- independent of
  // `resolveUsers` above.
  const [pickerUsers, setPickerUsers] = useState<UserInfo[]>([]);
  const [pickerHasMore, setPickerHasMore] = useState(false);
  const [pickerLoading, setPickerLoading] = useState(false);
  const [pickerLimit, setPickerLimit] = useState(PICKER_PAGE_SIZE);

  async function load() {
    try {
      setBindings(await listRoleBindings(orgId));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [orgId]);

  // A fresh query starts back at the first page -- a stale, larger
  // `pickerLimit` left over from an earlier "load more" click must not
  // silently reveal a giant result set the instant the next keystroke
  // lands.
  useEffect(() => {
    setPickerLimit(PICKER_PAGE_SIZE);
  }, [query]);

  // Debounced, real server-side search as the user types -- `search`
  // reaching Keycloak (not just existing on the route) is the whole
  // point of backlog item 8.
  useEffect(() => {
    if (!pickerOpen) return;
    let cancelled = false;
    setPickerLoading(true);
    const timer = setTimeout(() => {
      void listUsers({ search: query.trim() || undefined, limit: pickerLimit })
        .then((page) => {
          if (cancelled) return;
          setPickerUsers(page.items);
          setPickerHasMore(page.has_more);
        })
        .catch(() => {
          if (cancelled) return;
          // A Keycloak failure degrades the picker to its empty state
          // (the raw-subject escape hatch below still works) -- never
          // breaks the panel.
          setPickerUsers([]);
          setPickerHasMore(false);
        })
        .finally(() => {
          if (!cancelled) setPickerLoading(false);
        });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [pickerOpen, query, pickerLimit]);

  async function submit() {
    setSubmitting(true);
    setError(null);
    try {
      await createRoleBinding(orgId, subject.trim(), role, effect);
      setSubject("");
      setSelectedUser(null);
      setQuery("");
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function remove(bindingId: string) {
    setError(null);
    try {
      await deleteRoleBinding(orgId, bindingId);
      await load();
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div>
      <h2 className="mb-2 font-heading text-sm font-medium">{t("role_bindings_panel.title")}</h2>

      {error && (
        <Alert variant="destructive" className="mb-3">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {bindings === null && !error && (
        <div className="flex flex-col gap-1.5">
          {[...Array(2)].map((_, i) => (
            <Skeleton key={i} className="h-8 w-full" />
          ))}
        </div>
      )}

      {bindings && bindings.length === 0 && <p className="mb-3 rounded-lg border px-3 py-4 text-center text-sm text-muted-foreground">{t("role_bindings_panel.no_bindings")}</p>}
      {bindings && bindings.length > 0 && (
        // One row per subject, its bindings as chips: a person with three bindings is one person, not three rows; and the
        // subjects only an access token names (agents, automation, removed accounts) are listed apart from the people.
        <div className="mb-3 flex flex-col gap-3">
          {[false, true].map((tokenOnly) => {
            const subjects = [...new Set(bindings.map((b) => b.subject))].filter((s) => isKnownOnlyByToken(usersBySub, s) === tokenOnly);
            if (subjects.length === 0) return null;
            return (
              <section key={String(tokenOnly)}>
                <h3 className="mb-1.5 text-xs text-muted-foreground">
                  {tokenOnly ? t("role_bindings_panel.token_accounts", { count: subjects.length }) : t("role_bindings_panel.people", { count: subjects.length })}
                </h3>
                <ul className="divide-y rounded-lg border" data-testid={tokenOnly ? "bindings-token-accounts" : "bindings-people"}>
                  {subjects.map((subject) => {
                    const mine = bindings.filter((b) => b.subject === subject);
                    const name = resolveDisplayName(usersBySub, subject);
                    return (
                      <li key={subject} className="flex flex-wrap items-center gap-3 px-3 py-2 text-sm" data-testid="binding-subject">
                        <span className={tokenOnly ? "flex size-7 shrink-0 items-center justify-center rounded-md bg-violet-500/10 text-violet-600 dark:text-violet-300" : "flex size-7 shrink-0 items-center justify-center rounded-full border bg-secondary font-mono text-[10px] text-muted-foreground"}>
                          {tokenOnly ? <Bot className="size-3.5" /> : name.slice(0, 2).toUpperCase()}
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="truncate">{name}</div>
                          <div className="truncate font-mono text-[11px] text-muted-foreground" title={subject}>{subject}</div>
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5">
                          {mine.map((b) => (
                            <span key={b.id} className={b.effect === "deny" ? "flex items-center gap-1 rounded-md border border-destructive/40 py-0.5 pr-0.5 pl-2 text-xs text-destructive" : "flex items-center gap-1 rounded-md bg-muted py-0.5 pr-0.5 pl-2 text-xs"}>
                              {roleLabel(t, b.role)}
                              {b.effect !== "allow" && <span className="text-muted-foreground">· {effectLabel(t, b.effect)}</span>}
                              <button type="button" className="rounded p-0.5 text-muted-foreground hover:bg-background hover:text-foreground" title={t("role_bindings_panel.remove_binding")} aria-label={`${t("role_bindings_panel.remove_binding")}: ${roleLabel(t, b.role)}`} onClick={() => void remove(b.id)}>
                                <X className="size-3" />
                              </button>
                            </span>
                          ))}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              </section>
            );
          })}
        </div>
      )}

      <div className="flex items-center gap-2">
        <Popover open={pickerOpen} onOpenChange={setPickerOpen}>
          <PopoverTrigger asChild>
            <Button variant="outline" size="sm" className="flex-1 justify-between font-normal">
              <span className="truncate">
                {selectedUser ? userLabel(selectedUser) : subject || t("role_bindings_panel.select_a_user")}
              </span>
              <ChevronsUpDown className="size-3.5 shrink-0 opacity-50" />
            </Button>
          </PopoverTrigger>
          <PopoverContent className="w-80 p-0">
            {/* shouldFilter={false}: results are already server-filtered
                by `search` -- filtering them again client-side against
                cmdk's own fuzzy matcher would silently drop real matches
                whose accessible `value` string doesn't happen to score
                against the raw query. */}
            <Command shouldFilter={false}>
              <CommandInput placeholder={t("role_bindings_panel.search_users_placeholder")} value={query} onValueChange={setQuery} />
              <CommandList>
                {pickerLoading && <div className="px-3 py-6 text-center text-sm text-muted-foreground">{t("role_bindings_panel.loading")}</div>}
                {!pickerLoading && <CommandEmpty>{t("role_bindings_panel.no_matching_users")}</CommandEmpty>}
                <CommandGroup>
                  {pickerUsers.map((u) => (
                    <CommandItem
                      key={u.sub}
                      value={u.sub}
                      onSelect={() => {
                        setSelectedUser(u);
                        setSubject(u.sub);
                        setPickerOpen(false);
                      }}
                    >
                      <div className="flex min-w-0 flex-col">
                        <span className="truncate">{userLabel(u)}</span>
                        <span className="truncate text-xs text-muted-foreground">
                          {u.username}
                          {u.email ? ` · ${u.email}` : ""}
                        </span>
                      </div>
                    </CommandItem>
                  ))}
                </CommandGroup>
                {!pickerLoading && pickerHasMore && (
                  <div className="border-t p-1">
                    <Button
                      variant="ghost"
                      size="sm"
                      className="w-full"
                      onClick={(e) => {
                        e.preventDefault();
                        setPickerLimit((n) => n + PICKER_PAGE_SIZE);
                      }}
                    >
                      {t("role_bindings_panel.load_more_users")}
                    </Button>
                  </div>
                )}
                {query.trim() && (
                  <CommandGroup>
                    <CommandItem
                      value={`raw-subject-${query}`}
                      onSelect={() => {
                        setSelectedUser(null);
                        setSubject(query.trim());
                        setPickerOpen(false);
                      }}
                    >
                      {t("role_bindings_panel.use_as_raw_subject_prefix")} <span className="mx-1 font-mono">{query.trim()}</span> {t("role_bindings_panel.use_as_raw_subject_suffix")}
                    </CommandItem>
                  </CommandGroup>
                )}
              </CommandList>
            </Command>
          </PopoverContent>
        </Popover>
        <Select value={role} onValueChange={setRole}>
          <SelectTrigger size="sm" className="w-32">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ROLES.map((r) => (
              <SelectItem key={r} value={r}>
                {roleLabel(t, r)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={effect} onValueChange={(v) => setEffect(v as "allow" | "deny")}>
          <SelectTrigger size="sm" className="w-24">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="allow">{t("repo_access_page.effect_allow")}</SelectItem>
            <SelectItem value="deny">{t("repo_access_page.effect_deny")}</SelectItem>
          </SelectContent>
        </Select>
        <Button size="sm" onClick={() => void submit()} disabled={submitting || !subject.trim()}>
          <UserPlus className="size-3.5" />
          {t("role_bindings_panel.add")}
        </Button>
      </div>
    </div>
  );
}
