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

export interface OrgSummary {
  id: string;
  parent_id?: string;
  name: string;
  slug: string;
  path: string;
}

async function apiFetch(path: string): Promise<Response> {
  return fetch(`${config.apiBaseUrl}${path}`, {
    headers: { Authorization: `Bearer ${getAccessToken() ?? ""}` },
  });
}

/// UI-3b's own first mutating calls (`POST`/`PATCH`/`DELETE`) -- every
/// prior slice only ever needed `apiFetch`'s plain `GET`.
async function apiMutate(path: string, method: "POST" | "PATCH" | "DELETE", body?: unknown): Promise<Response> {
  return fetch(`${config.apiBaseUrl}${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${getAccessToken() ?? ""}`,
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
}

async function expectOk(res: Response, what: string): Promise<Response> {
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    throw new Error(`${what} -> HTTP ${res.status}${text ? `: ${text}` : ""}`);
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

/// UI-3a's `GET /orgs` -- every root org the caller may read. The org
/// tree's own entry point; a UI expands a root via `getOrgDescendants`.
export async function listOrgs(): Promise<OrgSummary[]> {
  const res = await expectOk(await apiFetch("/orgs"), "GET /orgs");
  return (await res.json()) as OrgSummary[];
}

/// `GET /orgs/{id}/descendants` -- every node strictly below `orgId`, at
/// any depth, root-first -- a full subtree in one call, not one call per
/// tree level.
export async function getOrgDescendants(orgId: string): Promise<OrgSummary[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/descendants`), "GET org descendants");
  return (await res.json()) as OrgSummary[];
}

/// `POST /orgs` -- `parentId` omitted creates a root org (open to any
/// authenticated caller, auto-granted Owner); otherwise requires `admin`
/// on `parentId`, enforced server-side.
export async function createOrg(name: string, slug: string, parentId?: string): Promise<OrgSummary> {
  const res = await apiMutate("/orgs", "POST", { name, slug, parent_id: parentId });
  await expectOk(res, "POST /orgs");
  return (await res.json()) as OrgSummary;
}

/// `PATCH /orgs/{id}` -- renames (changes the slug of) an org in place.
export async function renameOrg(orgId: string, slug: string): Promise<OrgSummary> {
  const res = await apiMutate(`/orgs/${orgId}`, "PATCH", { slug });
  await expectOk(res, "PATCH org");
  return (await res.json()) as OrgSummary;
}

/// `POST /orgs/{id}/move` -- re-parents an org. Moving to the root is not
/// supported by the backend (see `orgs.rs`'s own doc) -- `newParentId` is
/// required here, not optional.
export async function moveOrg(orgId: string, newParentId: string): Promise<OrgSummary> {
  const res = await apiMutate(`/orgs/${orgId}/move`, "POST", { parent_id: newParentId });
  await expectOk(res, "POST org move");
  return (await res.json()) as OrgSummary;
}
