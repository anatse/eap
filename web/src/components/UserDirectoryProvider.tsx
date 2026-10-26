import { useEffect, useState, type ReactNode } from "react";
import { listPatIdentities, listUsers, type UserInfo } from "@/api";
import { UserDirectoryContext } from "@/lib/userDirectory";

/// `GET /users`'s own hard per-request cap (`users.rs::MAX_LIMIT`) --
/// this deployment has 200+ real users, well past one page of it, found
/// live (a resolved-name check against a real merge request kept
/// showing a raw subject that turned out to just be past page 1).
/// `listAllUsers` below pages through every one of them rather than
/// silently resolving only whoever happens to be on the first page.
const PAGE_SIZE = 100;

async function listAllUsers(): Promise<UserInfo[]> {
  const all: UserInfo[] = [];
  let offset = 0;
  for (;;) {
    const page = await listUsers({ offset, limit: PAGE_SIZE });
    all.push(...page.items);
    if (!page.has_more) return all;
    offset += PAGE_SIZE;
  }
}

/// Fetches the user directory once, at the app root (`App.tsx`), and
/// makes it available to every page via `useUserDirectory`/
/// `resolveDisplayName` (`@/lib/userDirectory`) -- see that module's own
/// doc for why this component lives in a separate file.
export function UserDirectoryProvider({ children }: { children: ReactNode }) {
  const [usersBySub, setUsersBySub] = useState<Map<string, UserInfo>>(new Map());

  useEffect(() => {
    listAllUsers()
      .then((users) => {
        const bySub = new Map(users.map((u) => [u.sub, u]));
        // Backlog item 1 (tasks/impove_05_09.md) follow-up: a subject
        // whose own Keycloak account was later deleted has no entry
        // above at all (found live -- a real dogfood PAT's subject
        // 404s against Keycloak's own Admin API directly), so it would
        // otherwise fall all the way back to a raw, unreadable UUID.
        // `listPatIdentities`'s own PAT-chosen name is a real, if
        // weaker, fallback for exactly that case -- merged in only for
        // subjects `GET /users` didn't already resolve, since a real
        // Keycloak name is always the better answer when one exists.
        listPatIdentities()
          .then((identities) => {
            for (const { subject, name } of identities) {
              if (!bySub.has(subject)) bySub.set(subject, { sub: subject, username: name, display_name: name, known_from_token: true });
            }
            setUsersBySub(new Map(bySub));
          })
          .catch(() => {
            // Best-effort, same reasoning as the outer catch below --
            // resolve what Keycloak alone already gave us either way.
            setUsersBySub(bySub);
          });
      })
      .catch(() => {
        // Best-effort: every subject-displaying place already falls back
        // to the raw subject when it can't be resolved
        // (`resolveDisplayName`'s own doc) -- a failed directory fetch
        // just means every page falls back, not a hard error anywhere.
      });
  }, []);

  return <UserDirectoryContext.Provider value={usersBySub}>{children}</UserDirectoryContext.Provider>;
}
