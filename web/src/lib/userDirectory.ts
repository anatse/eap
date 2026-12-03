import { createContext, useContext } from "react";
import type { UserInfo } from "@/api";

/// Backlog item 1 (tasks/impove_05_09.md): raw Keycloak `sub` UUIDs show
/// up all over the app -- MR author, review reviewer, comment author,
/// task claimed_by, release author -- instead of a readable name. Same
/// "fetch once, resolve client-side" idiom `RoleBindingsPanel`'s own
/// former `resolveUsers` already established for exactly this reason
/// (`GET /users` has no per-sub lookup, and this project's real scale
/// doesn't need one -- `list_users`'s own doc), just lifted to the app
/// root (`UserDirectoryProvider`, `@/components/UserDirectoryProvider`)
/// so every page benefits from one fetch instead of each page repeating
/// it. Split into its own plain (non-`.tsx`) module, apart from the
/// provider component itself, purely so this file's hook/function
/// exports don't sit alongside a component export in the same file --
/// oxlint's `react/only-export-components` flags exactly that mix as
/// breaking Fast Refresh.
export const UserDirectoryContext = createContext<Map<string, UserInfo>>(new Map());

/// The raw `sub -> UserInfo` map, for a caller that needs to resolve
/// several subjects at once or isn't itself a component (see
/// `resolveDisplayName` below for that second case).
export function useUserDirectory(): Map<string, UserInfo> {
  return useContext(UserDirectoryContext);
}

/// One subject's best available human-readable label: `display_name`,
/// then `username` (the same precedence `RoleBindingsPanel`'s own
/// `userLabel` already uses), falling back to the raw subject itself so
/// a not-yet-loaded or unresolvable subject (a stale PAT identity, an
/// agent service-account sub) still renders as *something* rather than
/// blank.
export function resolveDisplayName(usersBySub: Map<string, UserInfo>, subject: string | null | undefined): string {
  if (!subject) return "";
  const user = usersBySub.get(subject);
  return user?.display_name ?? user?.username ?? subject;
}

/// A subject Keycloak does not know, named only by the access token it minted: an agent, an automation or a removed account --
/// in any case not a person who can sign in, so member lists show it apart from the people.
export function isKnownOnlyByToken(usersBySub: Map<string, UserInfo>, subject: string): boolean {
  return usersBySub.get(subject)?.known_from_token === true;
}
