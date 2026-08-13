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
