// UI-1c: a thin fetch wrapper over the real REST routes UI-1a added
// (`GET /repos`, `GET /repos/{id}/tree`, `GET /repos/{id}/blob`) --
// every call attaches the real Bearer token from `auth.ts`, the same
// header shape `App.tsx`'s own original `GET /repos` call already
// proved round-trips against the real backend.

import { getAccessToken } from "./auth";
import { config } from "./config";

export interface RepoSummary {
  id: string;
  path: string;
  org_id?: string;
}

export interface TreeEntry {
  name: string;
  oid: string;
  is_dir: boolean;
}

export interface BlobContent {
  path: string;
  size: number;
  is_binary: boolean;
  content?: string;
}

async function apiFetch(path: string): Promise<Response> {
  return fetch(`${config.apiBaseUrl}${path}`, {
    headers: { Authorization: `Bearer ${getAccessToken() ?? ""}` },
  });
}

async function expectOk(res: Response, what: string): Promise<Response> {
  if (!res.ok) {
    throw new Error(`${what} -> HTTP ${res.status}`);
  }
  return res;
}

export async function listRepos(): Promise<RepoSummary[]> {
  const res = await expectOk(await apiFetch("/repos"), "GET /repos");
  return (await res.json()) as RepoSummary[];
}

/// `path` is a tree-relative path with no leading slash (`""` for the
/// repo root) -- matches `browse.rs::RefPathQuery`'s own convention.
/// Returns `null` on a 404 (path doesn't exist, or isn't a directory) --
/// same "absence is a normal case" contract the backend route itself
/// documents, not an error a caller should have to catch.
export async function getTree(repoId: string, path: string): Promise<TreeEntry[] | null> {
  const qs = new URLSearchParams();
  if (path) qs.set("path", path);
  const res = await apiFetch(`/repos/${repoId}/tree?${qs.toString()}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET tree");
  return (await res.json()) as TreeEntry[];
}

/// `null` on a 404, same reasoning as `getTree`.
export async function getBlob(repoId: string, path: string): Promise<BlobContent | null> {
  const qs = new URLSearchParams({ path });
  const res = await apiFetch(`/repos/${repoId}/blob?${qs.toString()}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET blob");
  return (await res.json()) as BlobContent;
}
