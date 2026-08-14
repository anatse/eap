// UI-1c e2e fixture: creates a real repository through the real REST API
// and seeds it with real, nested content over git's own local transport
// (a real `git init`/`commit`/`push` subprocess sequence, the same shape
// this whole project's own Rust test suite uses for its own fixtures --
// e.g. `apps/server/src/main.rs`'s own `seed_bare_repo` helper) --
// never faked, so the UI under test is exercising the real backend
// end to end, the same "never a mock" discipline every other layer of
// this project already follows.

import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const KEYCLOAK_TOKEN_URL = "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token";
const API_BASE = "http://127.0.0.1:8080";

async function mintServiceAccountToken(): Promise<string> {
  const res = await fetch(KEYCLOAK_TOKEN_URL, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "client_credentials",
      client_id: "platform-server",
      client_secret: "platform-server-secret",
    }),
  });
  if (!res.ok) {
    throw new Error(`failed to mint a Keycloak service-account token: HTTP ${res.status}`);
  }
  const body = (await res.json()) as { access_token: string };
  return body.access_token;
}

function git(args: string[], cwd: string): void {
  execFileSync("git", args, { cwd, stdio: "pipe" });
}

export interface BrowseFixture {
  repoId: string;
  repoPath: string;
}

/// Creates a fresh, uniquely-named repository through `POST /repos` and
/// pushes a small, real, nested directory tree into it -- exactly the
/// shape `RepoBrowsePage`'s own tree/blob navigation needs to exercise:
/// a subdirectory, a Rust source file (for a real syntax-highlighting
/// assertion), and a binary file (for the "no preview" path).
export async function seedBrowseFixture(): Promise<BrowseFixture> {
  const token = await mintServiceAccountToken();
  const repoPath = `e2e-browse-${Date.now()}`;

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath }),
  });
  if (!createRes.ok) {
    throw new Error(`failed to create the e2e fixture repo: HTTP ${createRes.status}`);
  }
  const repo = (await createRes.json()) as { id: string; disk_path: string };

  const work = mkdtempSync(join(tmpdir(), "ui1c-e2e-"));
  try {
    git(["init", "-q", "--initial-branch=main"], work);
    git(["config", "user.email", "e2e@example.com"], work);
    git(["config", "user.name", "E2E"], work);

    mkdirSync(join(work, "src"), { recursive: true });
    writeFileSync(join(work, "README.md"), "# E2E browse fixture\n");
    writeFileSync(join(work, "src", "lib.rs"), "pub struct Widget {\n    pub id: u64,\n}\n");
    writeFileSync(join(work, "logo.png"), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));

    git(["add", "-A"], work);
    git(["commit", "-q", "-m", "seed e2e browse fixture"], work);
    git(["push", "-q", repo.disk_path, "main"], work);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  return { repoId: repo.id, repoPath };
}

export interface HistoryFixture {
  repoId: string;
  repoPath: string;
  blameFile: string;
  branchName: string;
  tagName: string;
  /// Real, distinct authors of the first three commits, one per line of
  /// `blameFile` -- a real, non-trivial blame (three different commits)
  /// rather than a single-author file that couldn't tell a broken
  /// per-line attribution from a "just returns the last commit" bug.
  blameAuthors: string[];
  /// Total commits on `main` -- deliberately over the backend's own
  /// default page size (30) so the history page's own "Load more" has
  /// something real to load, not just an empty no-op button.
  totalCommits: number;
}

/// Seeds a repository shaped for UI-2c's own DoD: a real multi-author
/// blame on one file, a real branch and tag for the ref switcher, and
/// enough real commits on `main` to force a second real page of history.
export async function seedHistoryFixture(): Promise<HistoryFixture> {
  const token = await mintServiceAccountToken();
  const repoPath = `e2e-history-${Date.now()}`;
  const blameFile = "blame.txt";
  const branchName = "feature-x";
  const tagName = "v1.0.0";
  const blameAuthors = ["Alice", "Bob", "Carol"];

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath }),
  });
  if (!createRes.ok) {
    throw new Error(`failed to create the e2e fixture repo: HTTP ${createRes.status}`);
  }
  const repo = (await createRes.json()) as { id: string; disk_path: string };

  const work = mkdtempSync(join(tmpdir(), "ui2c-e2e-"));
  try {
    git(["init", "-q", "--initial-branch=main"], work);

    // Three real commits, three real authors, each adding one line --
    // exactly what a real per-line blame needs to prove it isn't just
    // reporting the file's single latest commit for every line.
    let lines = "";
    for (const author of blameAuthors) {
      git(["config", "user.email", `${author.toLowerCase()}@example.com`], work);
      git(["config", "user.name", author], work);
      lines += `line by ${author}\n`;
      writeFileSync(join(work, blameFile), lines);
      git(["add", blameFile], work);
      git(["commit", "-q", "-m", `${author} adds a line`], work);
    }
    git(["push", "-q", repo.disk_path, "main"], work);

    git(["config", "user.email", "e2e@example.com"], work);
    git(["config", "user.name", "E2E"], work);
    git(["branch", branchName], work);
    git(["push", "-q", repo.disk_path, branchName], work);
    git(["tag", tagName], work);
    git(["push", "-q", repo.disk_path, tagName], work);

    // Enough further commits on main to exceed the backend's own default
    // history page size (30) by a real margin.
    const extraCommits = 32;
    for (let i = 0; i < extraCommits; i++) {
      writeFileSync(join(work, `extra-${i}.txt`), `commit ${i}\n`);
      git(["add", `extra-${i}.txt`], work);
      git(["commit", "-q", "-m", `extra commit ${i}`], work);
    }
    git(["push", "-q", repo.disk_path, "main"], work);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  return { repoId: repo.id, repoPath, blameFile, branchName, tagName, blameAuthors, totalCommits: blameAuthors.length + 32 };
}

/// UI-3c: creates a real repo inside `orgId`, authenticated as
/// `accessToken`'s own subject rather than the service-account token
/// every other fixture in this file uses -- `POST /repos` with an
/// `org_id` requires `admin` on that org, which only the org's own real
/// creator holds fresh out of `POST /orgs` (see `orgs.rs`'s own
/// auto-Owner-grant doc). The spec that calls this creates the org
/// through the real UI first (so the browser's own signed-in user is a
/// real Owner of it), then hands that user's own token from
/// `sessionStorage` in here -- never a service-account shortcut into an
/// org a real UI session wouldn't itself have standing on.
export async function seedRepoInOrg(accessToken: string, orgId: string): Promise<{ repoId: string; repoPath: string }> {
  const repoPath = `e2e-org-repo-${Date.now()}`;
  const res = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
  });
  if (!res.ok) {
    throw new Error(`failed to create the e2e org-repo fixture: HTTP ${res.status}`);
  }
  const repo = (await res.json()) as { id: string };
  return { repoId: repo.id, repoPath };
}
