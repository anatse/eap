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

export interface Signature {
  name: string;
  email: string;
}

export interface CommitInfo {
  oid: string;
  parents: string[];
  author: Signature;
  author_time: string;
  committer: Signature;
  committer_time: string;
  message: string;
}

export interface CommitLogPage {
  commits: CommitInfo[];
  next_cursor?: string;
}

export interface RefInfo {
  name: string;
  target: string;
}

export interface BlameLine {
  oid: string;
  author: Signature;
  author_time: string;
  summary: string;
  line_number: number;
  content: string;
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
/// `ref` empty/omitted means the repository's own default branch, same
/// contract as the backend route itself. Returns `null` on a 404 (path
/// doesn't exist, or isn't a directory) -- same "absence is a normal
/// case" contract the backend route itself documents, not an error a
/// caller should have to catch.
export async function getTree(repoId: string, path: string, ref?: string): Promise<TreeEntry[] | null> {
  const qs = new URLSearchParams();
  if (path) qs.set("path", path);
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/tree?${qs.toString()}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET tree");
  return (await res.json()) as TreeEntry[];
}

/// `null` on a 404, same reasoning as `getTree`.
export async function getBlob(repoId: string, path: string, ref?: string): Promise<BlobContent | null> {
  const qs = new URLSearchParams({ path });
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/blob?${qs.toString()}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET blob");
  return (await res.json()) as BlobContent;
}

/// UI-2a's `GET /repos/{id}/commits` -- a page of history, newest-first.
/// `cursor`, when supplied, resumes from the previous page's own
/// `next_cursor`. `ref` empty/omitted means the default branch.
export async function getCommits(repoId: string, opts: { ref?: string; cursor?: string; limit?: number }): Promise<CommitLogPage> {
  const qs = new URLSearchParams();
  if (opts.ref) qs.set("ref", opts.ref);
  if (opts.cursor) qs.set("cursor", opts.cursor);
  if (opts.limit) qs.set("limit", String(opts.limit));
  const res = await apiFetch(`/repos/${repoId}/commits?${qs.toString()}`);
  await expectOk(res, "GET commits");
  return (await res.json()) as CommitLogPage;
}

/// UI-2a's `GET /repos/{id}/refs` -- every branch and tag, for a ref
/// switcher.
export async function getRefs(repoId: string): Promise<RefInfo[]> {
  const res = await apiFetch(`/repos/${repoId}/refs`);
  await expectOk(res, "GET refs");
  return (await res.json()) as RefInfo[];
}

/// UI-2a's `GET /repos/{id}/blame` -- one entry per line of `path` as it
/// exists at `ref`. `null` on a 404, same "absence is a normal case"
/// contract as `getTree`/`getBlob`.
export async function getBlame(repoId: string, path: string, ref?: string): Promise<BlameLine[] | null> {
  const qs = new URLSearchParams({ path });
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/blame?${qs.toString()}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET blame");
  return (await res.json()) as BlameLine[];
}
