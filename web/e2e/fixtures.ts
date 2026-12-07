// UI-1c e2e fixture: creates a real repository through the real REST API
// and seeds it with real, nested content over git's own local transport
// (a real `git init`/`commit`/`push` subprocess sequence, the same shape
// this whole project's own Rust test suite uses for its own fixtures --
// e.g. `apps/server/src/main.rs`'s own `seed_bare_repo` helper) --
// never faked, so the UI under test is exercising the real backend
// end to end, the same "never a mock" discipline every other layer of
// this project already follows.

import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import zlib from "node:zlib";
import crypto from "node:crypto";
import { Document, Packer, Paragraph, TextRun } from "docx";
import ExcelJS from "exceljs";

// UI-20: real, verified-valid minimal binary fixtures for the rich blob
// preview registry -- hand-built (not copy-pasted magic bytes) so each
// one is provably correct rather than trusted on faith. Every one of
// these was cross-checked by hand against a real decoder before being
// wired into a spec: `file`/`pdfinfo`/`pdftotext` for the PNG and PDF,
// `mammoth.convertToHtml` itself for the docx. Proves the preview
// registry does real decoding, not just "didn't crash on garbage bytes."

const CRC_TABLE = (() => {
  const table: number[] = [];
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();
function crc32(buf: Buffer): number {
  let c = 0xffffffff;
  for (const byte of buf) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function pngChunk(type: string, data: Buffer): Buffer {
  const typeBuf = Buffer.from(type, "ascii");
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

/// A real, spec-valid 1x1 black RGB PNG (verified: `file` reports "PNG
/// image data, 1 x 1, 8-bit/color RGB", and the IDAT stream re-inflates
/// to the exact 4 expected bytes). Standing in for a real screenshot or
/// logo image without vendoring one.
export function buildMinimalPng(): Buffer {
  const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(1, 0);
  ihdr.writeUInt32BE(1, 4);
  ihdr.writeUInt8(8, 8);
  ihdr.writeUInt8(2, 9);
  const idat = zlib.deflateSync(Buffer.from([0, 0, 0, 0]));
  return Buffer.concat([sig, pngChunk("IHDR", ihdr), pngChunk("IDAT", idat), pngChunk("IEND", Buffer.alloc(0))]);
}

/// A real, minimal, hand-built single-page PDF (real xref table, real
/// byte offsets computed from the actual object text, not guessed) --
/// verified with `pdfinfo`/`pdftotext` against the real poppler-utils
/// parser before being wired into any spec. Renders `text` as the page's
/// only content, so a real marker string round-trips through the
/// browser's own native PDF viewer.
export function buildMinimalPdf(text: string): Buffer {
  // The PDF spec's own recommended convention (§7.5.2) for exactly the
  // problem this fixture would otherwise hit: a hand-built PDF with no
  // compressed streams is plain ASCII, and this project's own
  // binary-file heuristic (`browse.rs::get_blob`, no NUL byte + valid
  // UTF-8) would misclassify it as text -- so the object it's actually
  // meant to prove (the *binary*-preview path) would never be reached.
  // Real PDF writers emit this exact 4-byte non-UTF8 marker on the
  // second line for the identical reason (signaling "binary" to naive
  // FTP/mail transfer tools); poppler and every other real reader skips
  // comment lines, so it doesn't affect parsing.
  const binaryMarker = "%\xe2\xe3\xcf\xd3\n";
  const objects = [
    "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 4 0 R >> >> /MediaBox [0 0 200 100] /Contents 5 0 R >>\nendobj\n",
    "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
  ];
  const stream = `BT /F1 18 Tf 10 50 Td (${text}) Tj ET`;
  objects.push(`5 0 obj\n<< /Length ${stream.length} >>\nstream\n${stream}\nendstream\nendobj\n`);

  let pdf = `%PDF-1.4\n${binaryMarker}`;
  const offsets: number[] = [0];
  for (const obj of objects) {
    offsets.push(pdf.length);
    pdf += obj;
  }
  const xrefStart = pdf.length;
  let xref = `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (let i = 1; i <= objects.length; i++) xref += `${String(offsets[i]).padStart(10, "0")} 00000 n \n`;
  pdf += xref;
  pdf += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xrefStart}\n%%EOF`;
  return Buffer.from(pdf, "latin1");
}

/// A real, valid .docx (real OOXML/zip container via the `docx` package)
/// containing one paragraph of `text` -- round-tripped through
/// `mammoth.convertToHtml` by hand while writing this fixture to confirm
/// it decodes to exactly `<p>{text}</p>` before wiring it into a spec.
export async function buildMinimalDocx(text: string): Promise<Buffer> {
  const doc = new Document({ sections: [{ children: [new Paragraph({ children: [new TextRun(text)] })] }] });
  return Buffer.from(await Packer.toBuffer(doc));
}

/// A real, valid .xlsx (via `exceljs`, the same library the frontend's
/// own preview viewer uses to read it back) with one sheet, one row:
/// `[text, 42]`.
export async function buildMinimalXlsx(text: string): Promise<Buffer> {
  const workbook = new ExcelJS.Workbook();
  const sheet = workbook.addWorksheet("Sheet1");
  sheet.addRow([text, 42]);
  return Buffer.from(await workbook.xlsx.writeBuffer());
}

// UI-7: `apps/server` now runs with a self-signed dev TLS cert
// (`APP_TLS_ENABLED=true`, see `server_tls.rs`'s own doc). Playwright's
// own `ignoreHTTPSErrors` config (`playwright.config.ts`) only covers
// requests the *browser* makes -- every `fetch()` in this file and in
// the spec files that import it runs in Node itself, outside the
// browser, and Node's own TLS stack rejects a self-signed cert by
// default (`fetch failed: self-signed certificate`, found by hand the
// first time this ran after HTTPS was turned on). Disabling verification
// process-wide is the right scope here, not a narrower per-request
// workaround: this is a real self-signed *dev* cert with no CA behind
// it at all, the same "not a security boundary that matters here" case
// `curl -k`/a real user's own one-time browser warning already accept
// for the identical cert.
process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";

// Keycloak itself is deliberately not part of UI-7's HTTPS switch (its
// own doc: "a separate dev-infra container, out of this app's own TLS
// scope") -- only the app + API moved to HTTPS.
export const API_BASE = "https://127.0.0.1:8080";

/// e2e-only Keycloak login, Node-side (task 3.4): the browser no longer
/// holds tokens (REQ-AUTH-001 -- the access token lives in the iam-proxy
/// server-side session), so specs mint a real `demo` user token directly
/// from Keycloak through the `platform-web` client (Authorization Code +
/// PKCE, exactly the old browser flow minus the browser). `platform-web`
/// therefore stays in the realm as an e2e-only client; the production
/// browser path is `platform-bff` via the proxy. Node fetches with the
/// result keep going to `API_BASE` (the backend) with `Authorization:
/// Bearer` -- machine traffic, never the proxy.
const KC_ISSUER = "http://127.0.0.1:8081/realms/platform";
const KC_BASE = "http://127.0.0.1:8081";

export async function getUserAccessToken(): Promise<string> {
  const verifier = randomUrlSafe(64);
  const challenge = (await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier)));
  const codeChallenge = Buffer.from(challenge).toString("base64url");
  const authUrl =
    `${KC_ISSUER}/protocol/openid-connect/auth?` +
    new URLSearchParams({
      client_id: "platform-web",
      response_type: "code",
      // registered redirect; never actually fetched -- only `code` is read
      // from the redirect Location before anything is followed
      redirect_uri: "http://127.0.0.1:5173/",
      scope: "openid",
      code_challenge: codeChallenge,
      code_challenge_method: "S256",
      state: randomUrlSafe(16),
    });
  const authRes = await fetch(authUrl);
  const loginPage = await authRes.text();
  // the form's session_code is bound to the cookies this response set
  const kcCookies = authRes.headers
    .getSetCookie()
    .map((c) => c.split(";")[0])
    .join("; ");
  const action = loginPage.match(/action="([^"]+)"/)?.[1]?.replace(/&amp;/g, "&");
  if (!action) throw new Error("e2e login: no login form action found");
  const loginRes = await fetch(action, {
    method: "POST",
    redirect: "manual",
    headers: { "Content-Type": "application/x-www-form-urlencoded", Cookie: kcCookies },
    body: new URLSearchParams({ username: "demo", password: "Demo-Password-1!", credentialId: "" }),
  });
  const code = loginRes.headers.get("location")?.match(/[?&]code=([^&]+)/)?.[1];
  if (!code) throw new Error(`e2e login: no authorization code (HTTP ${loginRes.status})`);
  const tokenRes = await fetch(`${KC_ISSUER}/protocol/openid-connect/token`, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "authorization_code",
      code,
      redirect_uri: "http://127.0.0.1:5173/",
      client_id: "platform-web",
      code_verifier: verifier,
    }),
  });
  if (!tokenRes.ok) throw new Error(`e2e login: token exchange failed: HTTP ${tokenRes.status}`);
  return ((await tokenRes.json()) as { access_token: string }).access_token;
}

function randomUrlSafe(byteLength: number): string {
  return Buffer.from(crypto.getRandomValues(new Uint8Array(byteLength))).toString("base64url");
}

// NF-12 follow-up: every fixture below used to authenticate as the
// `platform-server` Keycloak service account via a minted
// client-credentials token, which worked only because the repos it
// created were org-less (`AllowedUnscoped`, open to any authenticated
// caller). Strict mode's `create_repo` fix now refuses an org-less
// `POST /repos` outright, and an org-scoped repo needs the *caller's
// own* real standing on its org (`admin`/`write`), which a
// service-account subject unrelated to `demo`'s own signed-in session
// would never have on an org `demo` created through the UI. Every
// fixture now takes a real `accessToken` (and, where it creates a repo,
// an `orgId`) from the calling spec's own real login instead -- the
// service-account token mint this function provided has no remaining
// callers.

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
/// assertion), and (UI-20) a real PNG/PDF/docx/xlsx, one per rich-preview
/// viewer, each carrying its own distinctive marker string.
///
/// NF-12 follow-up: takes `accessToken`/`orgId` the same way
/// `seedRepoInOrg` always has -- this repo used to be created org-less
/// via a service-account token, which strict mode's own `create_repo`
/// fix now refuses outright (an org-less repo would be unreachable by
/// anyone, including its creator, the moment it exists). The calling
/// spec creates the org through the real UI first, same as
/// `orgs.spec.ts`'s own precedent, so `demo`'s real signed-in session
/// has real standing to browse what it just created.
export async function seedBrowseFixture(accessToken: string, orgId: string): Promise<BrowseFixture> {
  const repoPath = `e2e-browse-${Date.now()}`;

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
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
    // UI-1e: a real bold span and a real ```mermaid fenced block, so the
    // markdown preview/source toggle and Mermaid diagram rendering both
    // have something real to assert against. A real GFM table and a real
    // ```rust fenced block (user-reported, 2026-08-18): tables need
    // `remark-gfm` (react-markdown's own default is strict CommonMark,
    // no table syntax at all) and a fenced block needs real shiki
    // highlighting, not react-markdown's own bare `<code>` fallback.
    writeFileSync(
      join(work, "README.md"),
      [
        "# E2E browse fixture",
        "",
        "Some **bold** text.",
        "",
        "Links: [source file](src/lib.rs) and [source directory](src/).",
        "",
        "| Name | Value |",
        "| --- | --- |",
        "| foo | 1 |",
        "",
        "```rust",
        "fn main() {}",
        "```",
        "",
        "```mermaid",
        "graph TD",
        "  Start --> End",
        "```",
        "",
      ].join("\n"),
    );
    writeFileSync(join(work, "src", "lib.rs"), "pub struct Widget {\n    pub id: u64,\n}\n");
    // UI-20: a real, decodable 1x1 PNG (was a truncated 8-byte magic-only
    // stub before this task -- enough to prove "binary, no preview" but
    // not enough for a real `<img>` to ever decode). Plus one real
    // fixture per rich-preview viewer, each carrying a distinctive marker
    // string a spec can assert actually round-tripped through the real
    // decoder (mammoth/exceljs/the browser's own PDF viewer), not just
    // "didn't crash."
    writeFileSync(join(work, "logo.png"), buildMinimalPng());
    // A genuinely binary file (a NUL byte, matching `browse.rs::get_blob`'s
    // own binary heuristic) of a kind the preview registry has no viewer
    // for -- proves the "no preview, download" fallback still fires for
    // real, rather than every binary file now silently going through some
    // viewer whether it matches or not.
    writeFileSync(join(work, "archive.dat"), Buffer.from([0x00, 0x01, 0x02, 0x03]));
    writeFileSync(join(work, "notes.pdf"), buildMinimalPdf("UI20PDFMARKER"));
    writeFileSync(join(work, "notes.docx"), await buildMinimalDocx("UI20DOCXMARKER"));
    writeFileSync(join(work, "notes.xlsx"), await buildMinimalXlsx("UI20XLSXMARKER"));
    // User-reported, 2026-08-18: scrolling the tree pane (UI-1d) moved
    // the content pane with it, and vice versa -- real only when the
    // tree pane actually has enough entries to overflow its own real
    // height constraint; three entries never would.
    for (let i = 0; i < 30; i++) writeFileSync(join(work, `extra-${String(i).padStart(2, "0")}.txt`), `extra file ${i}\n`);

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
export async function seedHistoryFixture(accessToken: string, orgId: string): Promise<HistoryFixture> {
  const repoPath = `e2e-history-${Date.now()}`;
  const blameFile = "blame.txt";
  const branchName = "feature-x";
  const tagName = "v1.0.0";
  const blameAuthors = ["Alice", "Bob", "Carol"];

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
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
export async function seedRepoInOrg(accessToken: string, orgId: string, pathPrefix = "e2e-org-repo"): Promise<{ repoId: string; repoPath: string }> {
  const repoPath = `${pathPrefix}-${Date.now()}`;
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

/// UI-8b: a real org repo with a real `task_reference_pattern`
/// (`url_template` included, UI-8a) and one real commit whose message
/// matches it -- extraction only happens on the `outbox -> Kafka ->
/// indexer` path a *real HTTP push* triggers (`seedSearchableCommit`'s
/// own doc, immediately above: a push straight to `disk_path` never
/// reaches it), so this mints a real PAT and pushes through the real
/// HTTP remote, then polls the real `task-references` endpoint the same
/// way `seedSearchableCommit` polls search -- returning only once
/// extraction (and UI-8a's own url resolution) has actually landed, not
/// racing the indexer.
export async function seedTaskReferenceFixture(accessToken: string, orgId: string): Promise<{ repoId: string; repoPath: string; sha: string; referenceText: string; url: string }> {
  const patternRes = await fetch(`${API_BASE}/orgs/${orgId}/task-reference-patterns`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ tracker_name: "jira", pattern: "[A-Z]+-[0-9]+", url_template: "https://acme.atlassian.net/browse/{ref}" }),
  });
  if (!patternRes.ok) {
    throw new Error(`failed to create the e2e task-reference-pattern fixture: HTTP ${patternRes.status}`);
  }

  const { repoId, repoPath } = await seedRepoInOrg(accessToken, orgId);

  const patRes = await fetch(`${API_BASE}/pats`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ name: `ui8b-e2e-${Date.now()}` }),
  });
  if (!patRes.ok) {
    throw new Error(`failed to mint a PAT for the e2e task-reference fixture: HTTP ${patRes.status}`);
  }
  const pat = (await patRes.json()) as { token: string };

  // An org-scoped repo's real git address is org-path-qualified
  // (`resolve_org_qualified_path`, backend) -- `<org.path with dots as
  // slashes>/<repoPath>`, not the bare repoPath `seedSearchableCommit`'s
  // own org-less fixture pushes to (`web/src/lib/cloneUrl.ts`'s own
  // identical resolution, shared with the real Clone dialog).
  const orgRes = await fetch(`${API_BASE}/orgs/${orgId}`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const org = (await orgRes.json()) as { path: string };
  const address = `${org.path.replace(/\./g, "/")}/${repoPath}`;

  const referenceText = "ACME-42";
  const remoteUrl = `${API_BASE.replace("://", `://git:${pat.token}@`)}/${address}.git`;
  const work = mkdtempSync(join(tmpdir(), "ui8b-taskref-e2e-"));
  let sha: string;
  try {
    git(["init", "-q", "--initial-branch=main"], work);
    git(["config", "user.email", "e2e@example.com"], work);
    git(["config", "user.name", "E2E"], work);
    writeFileSync(join(work, "a.txt"), "hello\n");
    git(["add", "-A"], work);
    git(["commit", "-q", "-m", `Fixes ${referenceText} for real this time`], work);
    git(["-c", "http.sslVerify=false", "push", "-q", remoteUrl, "main"], work);
    sha = execFileSync("git", ["rev-parse", "HEAD"], { cwd: work }).toString().trim();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  // 45s, same generous deadline `seedSearchableCommit` uses for the
  // identical outbox/Kafka contention reasoning.
  const deadline = Date.now() + 45_000;
  while (Date.now() < deadline) {
    const res = await fetch(`${API_BASE}/repos/${repoId}/commits/${sha}/task-references`, { headers: { Authorization: `Bearer ${accessToken}` } });
    const refs = (await res.json()) as { reference_text: string; url?: string }[];
    const match = refs.find((r) => r.reference_text === referenceText);
    if (match?.url) {
      return { repoId, repoPath, sha, referenceText, url: match.url };
    }
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error(`e2e task-reference fixture: "${referenceText}" was not extracted+resolved within 45s`);
}

/// UI-12: the "real HTTP push" step `seedSearchableCommit` and
/// `seedTaskReferenceFixture` above each separately hand-rolled (a
/// `disk_path` push never reaches the outbox -> Kafka pipeline a webhook
/// delivery rides, same as both of their own docs already explain) --
/// factored out here, as their own comments suggested doing, so a third
/// fixture doesn't rediscover it by hand again. Mints a fresh PAT for
/// `accessToken`'s own subject, resolves the repo's real git address
/// (org-qualified via `orgId` when given, matching
/// `resolve_org_qualified_path` vs. `resolve_path`'s own split), and
/// pushes one real commit. Returns the pushed commit's own sha.
export async function pushOverHttp(
  accessToken: string,
  repoId: string,
  repoPath: string,
  orgId: string | undefined,
  fileName: string,
  fileContent: string,
  commitMessage: string,
): Promise<string> {
  const patRes = await fetch(`${API_BASE}/pats`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ name: `e2e-push-${repoId}-${Date.now()}` }),
  });
  if (!patRes.ok) {
    throw new Error(`failed to mint a PAT for a real HTTP push: HTTP ${patRes.status}`);
  }
  const pat = (await patRes.json()) as { token: string };

  let address = repoPath;
  if (orgId) {
    const orgRes = await fetch(`${API_BASE}/orgs/${orgId}`, { headers: { Authorization: `Bearer ${accessToken}` } });
    const org = (await orgRes.json()) as { path: string };
    address = `${org.path.replace(/\./g, "/")}/${repoPath}`;
  }
  const remoteUrl = `${API_BASE.replace("://", `://git:${pat.token}@`)}/${address}.git`;

  const work = mkdtempSync(join(tmpdir(), "e2e-http-push-"));
  try {
    git(["init", "-q", "--initial-branch=main"], work);
    git(["config", "user.email", "e2e@example.com"], work);
    git(["config", "user.name", "E2E"], work);
    writeFileSync(join(work, fileName), fileContent);
    git(["add", "-A"], work);
    git(["commit", "-q", "-m", commitMessage], work);
    git(["-c", "http.sslVerify=false", "push", "-q", remoteUrl, "main"], work);
    return execFileSync("git", ["rev-parse", "HEAD"], { cwd: work }).toString().trim();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/// UI-12: a real, empty org-scoped repo -- `webhooks.rs`'s own `admin`
/// gate on every route means this needs `seedRepoInOrg`'s own
/// real-Owner-token shape, not the service-account shortcut. The spec
/// itself registers the webhook (through the real UI, the thing under
/// test) and drives the delivery via `pushOverHttp` above.
export async function seedWebhookFixture(accessToken: string, orgId: string): Promise<{ repoId: string; repoPath: string }> {
  return seedRepoInOrg(accessToken, orgId);
}

export interface MrFixture {
  repoId: string;
  repoPath: string;
  sourceBranch: string;
  targetBranch: string;
  /// A real line changed on `sourceBranch` (for a real "modified" diff
  /// assertion) -- the file's own pre- and post-change content.
  modifiedFile: string;
  removedLine: string;
  addedLine: string;
  /// A brand-new file only `sourceBranch` has (for a real "added" diff
  /// assertion, and UI-4b's own real-hunks-for-added-files fix).
  addedFile: string;
  addedFileContent: string;
  /// The real commit `sourceBranch` points at -- the same sha the diff
  /// viewer resolves as `source_oid`, and what a real check-run report
  /// (UI-5) must be filed against for its annotations to land on this
  /// MR's own diff at all.
  sourceOid: string;
}

/// NF-12 follow-up: used to be org-less (`AllowedUnscoped` read/write
/// open to any authenticated caller, no `POST /orgs` step needed) --
/// strict mode's own `create_repo` fix now refuses that outright, so
/// this takes `accessToken`/`orgId` the same way `seedRepoInOrg` always
/// has, and the calling spec creates the org through the real UI first
/// (so `demo` is its own real Owner, with real standing to open an MR
/// against it) exactly like `orgs.spec.ts` already established.
/// `targetBranch` gets one real commit, `sourceBranch` branches from it
/// with a real one-line change plus a real new file -- exactly the shape
/// UI-4b's own diff viewer (modified + added, real hunks for both) needs.
export async function seedMrFixture(accessToken: string, orgId: string): Promise<MrFixture> {
  const repoPath = `e2e-mr-${Date.now()}`;
  const targetBranch = "main";
  const sourceBranch = "feature";
  const modifiedFile = "main.rs";
  const removedLine = 'println!("hello");';
  const addedLine = 'println!("hello, world!");';
  const addedFile = "lib.rs";
  const addedFileContent = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}";

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
  });
  if (!createRes.ok) {
    throw new Error(`failed to create the e2e MR fixture repo: HTTP ${createRes.status}`);
  }
  const repo = (await createRes.json()) as { id: string; disk_path: string };

  const work = mkdtempSync(join(tmpdir(), "ui4c-e2e-"));
  let sourceOid = "";
  try {
    git(["init", "-q", `--initial-branch=${targetBranch}`], work);
    git(["config", "user.email", "e2e@example.com"], work);
    git(["config", "user.name", "E2E"], work);

    writeFileSync(join(work, modifiedFile), `fn main() {\n    ${removedLine}\n}\n`);
    git(["add", "-A"], work);
    git(["commit", "-q", "-m", "base"], work);
    git(["push", "-q", repo.disk_path, targetBranch], work);

    git(["checkout", "-q", "-b", sourceBranch], work);
    writeFileSync(join(work, modifiedFile), `fn main() {\n    ${addedLine}\n}\n`);
    writeFileSync(join(work, addedFile), `${addedFileContent}\n`);
    git(["add", "-A"], work);
    git(["commit", "-q", "-m", "feature work"], work);
    git(["push", "-q", repo.disk_path, sourceBranch], work);
    sourceOid = execFileSync("git", ["rev-parse", "HEAD"], { cwd: work }).toString().trim();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  return { repoId: repo.id, repoPath, sourceBranch, targetBranch, modifiedFile, removedLine, addedLine, addedFile, addedFileContent, sourceOid };
}

export interface TruncatedMrFixture {
  repoId: string;
  sourceBranch: string;
  targetBranch: string;
  /// A real file past the backend's `DiffBudget::DEFAULT_MAX_CONTENT_BYTES`
  /// (4 MiB) -- must come back `truncated: true` with no hunks.
  bigFile: string;
  /// A real file small enough to fit the budget, changed in the same
  /// commit -- proves truncation is per-file, not "the whole MR gave up."
  smallFile: string;
}

/// bounded-diff-budget task 2.6 (REQ-OPS-010): a real MR whose diff
/// genuinely exceeds the backend's content budget, for the UI's own
/// truncation indicator -- same real git-push shape as `seedMrFixture`,
/// deliberately a distinct fixture rather than a variant of it, since a
/// 6 MiB tracked file has no business inside the small, fast, already-
/// widely-reused base fixture every other MR spec depends on.
export async function seedTruncatedMrFixture(accessToken: string, orgId: string): Promise<TruncatedMrFixture> {
  const repoPath = `e2e-mr-truncated-${Date.now()}`;
  const targetBranch = "main";
  const sourceBranch = "feature";
  const bigFile = "big.txt";
  const smallFile = "small.txt";

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
  });
  if (!createRes.ok) {
    throw new Error(`failed to create the e2e truncated-MR fixture repo: HTTP ${createRes.status}`);
  }
  const repo = (await createRes.json()) as { id: string; disk_path: string };

  const work = mkdtempSync(join(tmpdir(), "diff-budget-e2e-"));
  try {
    git(["init", "-q", `--initial-branch=${targetBranch}`], work);
    git(["config", "user.email", "e2e@example.com"], work);
    git(["config", "user.name", "E2E"], work);

    writeFileSync(join(work, smallFile), "one\ntwo\nthree\n");
    git(["add", "-A"], work);
    git(["commit", "-q", "-m", "base"], work);
    git(["push", "-q", repo.disk_path, targetBranch], work);

    git(["checkout", "-q", "-b", sourceBranch], work);
    const line = "0123456789abcde\n";
    writeFileSync(join(work, bigFile), line.repeat((6 * 1024 * 1024) / line.length));
    writeFileSync(join(work, smallFile), "one\nTWO CHANGED\nthree\n");
    git(["add", "-A"], work);
    git(["commit", "-q", "-m", "add a file past the diff budget"], work);
    git(["push", "-q", repo.disk_path, sourceBranch], work);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  return { repoId: repo.id, sourceBranch, targetBranch, bigFile, smallFile };
}

/// Opens a real MR through `POST /repos/{id}/merge-requests` directly,
/// bypassing the "New merge request" dialog's own source/target branch
/// pickers -- found live (2026-09-17, unrelated to this task) to be
/// broken independent of this fixture: both dropdowns list every branch
/// in the repo, and the source picker's own option list never
/// disappears once the target one opens, so Playwright sees two "main"
/// options and refuses to pick one (filed separately, not fixed here --
/// out of bounded-diff-budget's scope). Task 2.6 is about the Diff tab's
/// own truncation rendering, not MR creation, so this reaches the same
/// real MR the UI flow would without depending on the broken dialog.
export async function createMrViaApi(
  accessToken: string,
  repoId: string,
  sourceBranch: string,
  targetBranch: string,
  title: string,
): Promise<{ id: string }> {
  const res = await fetch(`${API_BASE}/repos/${repoId}/merge-requests`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ source_repo_id: repoId, source_branch: sourceBranch, target_branch: targetBranch, title }),
  });
  if (!res.ok) {
    throw new Error(`failed to create the e2e MR via API: HTTP ${res.status}`);
  }
  return (await res.json()) as { id: string };
}

/// UI-5: reports a real, failed check run (with a real file/line
/// annotation) against `sha` through the real `POST
/// .../check-runs` route -- `check_runs.rs`'s own doc: authorization is
/// just `write` on the repo, the same standing a real CI credential
/// would hold. NF-12 follow-up: takes a real `accessToken` now instead
/// of minting its own service-account one -- the repo this targets is
/// org-scoped (strict mode), and the service account has no binding on
/// whatever org the calling spec's own fixture created, so its token
/// would 403 here where the org-less version never needed to care.
export async function reportFailingCheckRun(accessToken: string, repoId: string, sha: string, file: string, line: number, message: string): Promise<void> {
  const res = await fetch(`${API_BASE}/repos/${repoId}/commits/${sha}/check-runs`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({
      context: "lint",
      status: "completed",
      conclusion: "failure",
      details_json: { summary: "1 error, 0 warnings" },
      annotations: [{ file, line, message }],
    }),
  });
  if (!res.ok) {
    throw new Error(`failed to report the e2e failing check run: HTTP ${res.status}`);
  }
}

/// Re-reports the exact same `(repo, sha, context)` check as green --
/// `check_runs.rs`'s own upsert semantics mean this replaces the failing
/// report in place (annotations included), the same "fixed the lint
/// error, CI re-ran" shape a real repo would see, and what
/// `merge_gate.rs`'s own `CheckState::Failing` needs cleared before a
/// merge blocked on it can go through. NF-12 follow-up: takes a real
/// `accessToken` now, same reasoning as `reportFailingCheckRun` above.
export async function resolveCheckRun(accessToken: string, repoId: string, sha: string): Promise<void> {
  const res = await fetch(`${API_BASE}/repos/${repoId}/commits/${sha}/check-runs`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ context: "lint", status: "completed", conclusion: "success" }),
  });
  if (!res.ok) {
    throw new Error(`failed to resolve the e2e check run: HTTP ${res.status}`);
  }
}

/// UI-6: pushes a real commit through the real HTTP git transport,
/// authenticated as `accessToken`'s own subject via a freshly minted
/// PAT -- **not** a local disk-path push like every other fixture in
/// this file. A real, load-bearing distinction found by hand while
/// verifying the search UI: `hooks/post-receive` (installed on every
/// repo at creation, `P0-5`) only calls back to publish
/// `RepositoryUpdated` when `$APP_INTERNAL_CALLBACK_URL` is set in its
/// environment -- which only the server's own smart-HTTP bridge does
/// for a push that actually goes through it. A `git push` straight to
/// the bare repo's own disk path (every other fixture here) never sets
/// that variable, so the hook's own `if [ -n "$APP_INTERNAL_CALLBACK_URL" ]`
/// guard silently no-ops -- by design (the hook must never gate a push
/// on that callback succeeding), but it also means such a push can
/// never reach the outbox -> Kafka -> search-indexer pipeline at all,
/// confirmed against a real `search_index_freshness_lag_is_measured_for_real`
/// Rust test, which pushes the identical way (`http://git:<pat>@...`)
/// for the exact same reason. NF-12 follow-up: now takes `orgId` too
/// (strict mode refuses an org-less `POST /repos` outright) and pushes
/// via the shared `pushOverHttp` helper below instead of its own
/// hand-rolled PAT-mint-and-push, which also picks up that helper's own
/// org-qualified address resolution for free.
export async function seedSearchableCommit(accessToken: string, orgId: string): Promise<{ repoPath: string; uniqueTerm: string }> {
  const repoPath = `e2e-search-${Date.now()}`;
  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
  });
  if (!createRes.ok) {
    throw new Error(`failed to create the e2e search fixture repo: HTTP ${createRes.status}`);
  }
  const repo = (await createRes.json()) as { id: string };

  // Short and alphabetic-only on purpose: tantivy's default tokenizer
  // drops tokens over 40 chars (confirmed against its own source, see
  // the Rust search-lag test's identical note), and a `-`/digit-heavy
  // term risks being split across multiple tokens by the tokenizer in a
  // way a single-word query wouldn't match as a whole.
  const uniqueTerm = `uisixsearch${Date.now()}`;
  await pushOverHttp(accessToken, repo.id, repoPath, orgId, "a.txt", "hello\n", `commit about ${uniqueTerm}`);

  // Polls the real search API directly, rather than returning
  // immediately and letting the caller's own UI interaction race the
  // indexing pipeline. `SearchPage` fires exactly one query per Enter
  // press -- it doesn't retry on its own -- so if the UI's own query
  // landed before indexing finished, it would render "No matches." once
  // and never ask again, and no amount of extra `toBeVisible` timeout on
  // that same stale render would help (found by hand: a spec asserting
  // a long `toBeVisible` timeout on the search result still failed,
  // because the underlying request had already come back empty).
  // 45s, generous on purpose -- same reasoning the Rust
  // `search_index_freshness_lag_is_measured_for_real` test's own 60s
  // documents: under a full e2e run every browser/worker adds real CPU
  // contention on top of the outbox-relay/Kafka/commit_log-walk latency
  // itself, and it's shared with whatever else is pushing concurrently.
  const deadline = Date.now() + 45_000;
  while (Date.now() < deadline) {
    const res = await fetch(`${API_BASE}/search/commits?q=${uniqueTerm}`, { headers: { Authorization: `Bearer ${accessToken}` } });
    const hits = (await res.json()) as unknown[];
    if (Array.isArray(hits) && hits.length > 0) {
      return { repoPath, uniqueTerm };
    }
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error(`e2e search fixture: "${uniqueTerm}" was not indexed within 45s`);
}

/// UI-7: a real ed25519 keypair via the real `ssh-keygen` CLI (matching
/// the Rust suite's own `crates/auth::ssh_key` tests, which drive the
/// same binary for the identical reason: a hand-rolled key generator
/// could produce a key `PublicKey::from_openssh` -- real OpenSSH parsing
/// -- accepts but no real `ssh` client ever would). Returns the private
/// key's own path (for `GIT_SSH_COMMAND`) and the public key's real
/// `ssh-ed25519 AAAA... comment` line (for the registration form).
export function generateSshKeypair(): { dir: string; privateKeyPath: string; publicKeyOpenssh: string } {
  const dir = mkdtempSync(join(tmpdir(), "ui7-ssh-key-"));
  const privateKeyPath = join(dir, "id_ed25519");
  execFileSync("ssh-keygen", ["-t", "ed25519", "-N", "", "-f", privateKeyPath, "-C", "e2e-ssh-key"], { stdio: "pipe" });
  const publicKeyOpenssh = readFileSync(`${privateKeyPath}.pub`, "utf8").trim();
  return { dir, privateKeyPath, publicKeyOpenssh };
}

export interface AgentActivityFixture {
  repoId: string;
  repoPath: string;
  /// The real branch `propose_file_change` created.
  branch: string;
}

/// Phase 7, 7E e2e fixture: one real MCP `propose_file_change` call over
/// the real Streamable HTTP transport (`initialize` + `tools/call`, the
/// same JSON-RPC/SSE shape `demo/scenario_agent_gateway.sh` drives over
/// curl) -- so `AgentActivityPage`'s own spec exercises a real
/// `agent_provenance` row written through the real MCP path, not a row
/// inserted directly via SQL that could drift from what a real agent
/// action actually produces.
///
/// NF-12 follow-up: takes `accessToken`/`orgId` the same way every other
/// fixture in this file now does -- used to authenticate the whole flow
/// (repo creation, the seed push, and the `propose_file_change` call
/// itself) as the service account instead, which strict mode's
/// `create_repo` fix would now refuse the org-less repo creation for,
/// and which — even org-scoped — `demo`'s own browser session would
/// have no standing to view afterward on `AgentActivityPage` anyway
/// (the service account's own org has no binding for `demo` on it). The
/// calling spec logs in and creates the org first, so `demo` really is
/// this fixture's own actor throughout, matching what its own real UI
/// session can actually observe next. `agent_activity.spec.ts` never
/// asserted a specific actor subject, only "human"/the branch name, so
/// this changes nothing that test already checks.
export async function seedAgentActivityFixture(accessToken: string, orgId: string): Promise<AgentActivityFixture> {
  const repoPath = `e2e-agent-activity-${Date.now()}`;

  const createRes = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path: repoPath, org_id: orgId }),
  });
  if (!createRes.ok) {
    throw new Error(`failed to create the e2e agent-activity fixture repo: HTTP ${createRes.status}`);
  }
  const repo = (await createRes.json()) as { id: string };

  // A seed commit on main -- propose_file_change's own base_ref needs a
  // real tip to branch from.
  await pushOverHttp(accessToken, repo.id, repoPath, orgId, "README.md", "seed\n", "seed");

  const patRes = await fetch(`${API_BASE}/pats`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ name: `e2e-agent-activity-${Date.now()}` }),
  });
  if (!patRes.ok) {
    throw new Error(`failed to mint the e2e agent PAT: HTTP ${patRes.status}`);
  }
  const pat = ((await patRes.json()) as { token: string }).token;

  const initRes = await fetch(`${API_BASE}/mcp`, {
    method: "POST",
    headers: { Host: "127.0.0.1", "Content-Type": "application/json", Accept: "application/json, text/event-stream" },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "e2e", version: "0" } },
    }),
  });
  const sessionId = initRes.headers.get("mcp-session-id");
  if (!sessionId) {
    throw new Error("e2e agent-activity fixture: no mcp-session-id in the initialize response");
  }

  const branch = `agent/e2e-${Date.now()}`;
  const callRes = await fetch(`${API_BASE}/mcp`, {
    method: "POST",
    headers: {
      Host: "127.0.0.1",
      "Content-Type": "application/json",
      Accept: "application/json, text/event-stream",
      "mcp-session-id": sessionId,
      Authorization: `Bearer ${pat}`,
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 2,
      method: "tools/call",
      params: {
        name: "propose_file_change",
        arguments: {
          repo_id: repo.id,
          new_branch: branch,
          base_ref: "main",
          files: [{ path: "NOTES.md", content: "proposed by the e2e agent-activity fixture\n" }],
          message: "agent: e2e fixture proposal",
          author_name: "E2E Agent",
          author_email: "e2e-agent@example.com",
        },
      },
    }),
  });
  const callText = await callRes.text();
  const dataLine = callText
    .split("\n")
    .filter((l) => l.startsWith("data: "))
    .pop();
  if (!dataLine) {
    throw new Error(`e2e agent-activity fixture: no data: line in the tools/call response: ${callText}`);
  }
  const parsed = JSON.parse(dataLine.slice("data: ".length)) as { result?: { structuredContent?: { branch?: string }; isError?: boolean }; error?: unknown };
  if (parsed.error || parsed.result?.isError) {
    throw new Error(`e2e agent-activity fixture: propose_file_change failed: ${dataLine}`);
  }

  return { repoId: repo.id, repoPath, branch };
}
