import { test, expect } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { API_BASE, seedRepoInOrg } from "./fixtures";

async function routeViteModulesThroughNode(page: import("@playwright/test").Page) {
  await page.route("https://127.0.0.1:5173/src/**", async (route) => {
    const response = await route.fetch({ timeout: 30_000 });
    await route.fulfill({ response });
  });
}

// UI-19 DoD (`tasks/new_features_plan.md` §3.9): "import via
// mirror-then-detach," driven end to end through the real UI against
// the real backend -- do not ship a detach-less import.
//
// The upstream is a real, independent bare repository on local disk,
// not another platform-hosted one -- the same "any git server, local
// or not" shape `crates/git`'s own `fetch_from_remote_pulls_real_refs_
// and_objects_and_reports_them` unit test already established. Found
// live while first writing this spec against a platform-hosted
// upstream instead: this dev stack's own self-signed HTTPS cert makes
// the *server's own* `git fetch` reject it outright (`SSL certificate
// ... self-signed certificate`) -- correctly, the same TLS check a
// real deployment fetching from a real external remote needs kept
// intact, so the fix belongs in this test's own fixture shape, not in
// `fetch_from_remote` silently disabling verification for everyone.

test("importing a repository through the real UI pulls real content and can be detached", async ({ page }) => {
  await routeViteModulesThroughNode(page);
  await page.addInitScript(() => localStorage.setItem("platform.language", "en"));
  const suffix = Date.now();
  const orgName = `Acme Import ${suffix}`;
  const orgSlug = `acme_import_${suffix}`;
  const importedPath = `imported-${suffix}`;
  const fileContent = "real content pulled by a real import\n";

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // --- A real org, so `demo` is its own real Owner/admin (POST
  // /repos/import requires admin on the target org, same as plain repo
  // creation). ---
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name", { exact: true }).fill(orgName);
  await page.getByPlaceholder("Slug", { exact: true }).fill(orgSlug);
  const orgCreateResponse = page.waitForResponse((response) =>
    response.url().endsWith("/api/orgs") && response.request().method() === "POST",
  );
  await page.getByRole("button", { name: "Create" }).click();
  expect((await orgCreateResponse).ok()).toBeTruthy();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  // --- A real, independent upstream: a real bare repository on local
  // disk with a real commit in it, `git` itself seeing it as a genuine
  // remote (see this file's own top-of-file doc for why local, not
  // another platform-hosted repo). ---
  const upstreamRoot = mkdtempSync(join(tmpdir(), "ui19-import-e2e-"));
  const remoteUrl = join(upstreamRoot, "upstream.git");
  const work = mkdtempSync(join(tmpdir(), "ui19-import-e2e-work-"));
  try {
    execFileSync("git", ["init", "--bare", "--initial-branch=main", "upstream.git"], { cwd: upstreamRoot, stdio: "pipe" });
    execFileSync("git", ["init", "-q", "--initial-branch=main"], { cwd: work, stdio: "pipe" });
    execFileSync("git", ["config", "user.email", "e2e@example.com"], { cwd: work, stdio: "pipe" });
    execFileSync("git", ["config", "user.name", "E2E"], { cwd: work, stdio: "pipe" });
    writeFileSync(join(work, "README.md"), fileContent);
    execFileSync("git", ["add", "-A"], { cwd: work, stdio: "pipe" });
    execFileSync("git", ["commit", "-q", "-m", "real upstream commit"], { cwd: work, stdio: "pipe" });
    execFileSync("git", ["push", "-q", remoteUrl, "main"], { cwd: work, stdio: "pipe" });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  // --- The real import, driven entirely through the real UI. ---
  await page.getByRole("link", { name: "Repositories" }).click();
  await expect(page).toHaveURL(/\/$/);
  await page.getByRole("button", { name: "Import repository" }).click();
  await page.getByPlaceholder("my-imported-project").fill(importedPath);
  await page.getByRole("dialog").locator('[data-slot="select-trigger"]').first().click();
  await page.getByRole("option", { name: orgSlug }).click();
  await page.getByPlaceholder("https://example.com/upstream.git").fill(remoteUrl);
  await page.getByRole("button", { name: "Import" }).click();

  // A real, synchronous fetch of the upstream -- lands on Mirrors once
  // it's actually done, not before (`ImportRepoDialog`'s own doc: this
  // must not be a detach-less dead end, and the caller must be able to
  // *see* the real mirror it just created).
  await expect(page).toHaveURL(/\/repos\/([^/]+)\/mirrors$/, { timeout: 30_000 });
  const importedId = /\/repos\/([^/]+)\/mirrors$/.exec(page.url())?.[1];
  if (!importedId) throw new Error(`expected to extract the imported repo id from ${page.url()}`);

  await expect(page.getByText(remoteUrl)).toBeVisible();
  const detachButton = page.getByRole("button", { name: "Detach" });
  await expect(detachButton).toBeVisible();

  // --- The real content actually landed -- not just a 201 and an empty
  // shell. ---
  await page.goto(`/repos/${importedId}/tree`);
  await expect(page.getByText("README.md").first()).toBeVisible();

  // --- Detach: the mirror is gone, but the repository (and its real
  // content) is not -- UI-19's own DoD, "do not ship a detach-less
  // import," proven for real rather than just wired up. ---
  await page.goto(`/repos/${importedId}/mirrors`);
  await page.getByRole("button", { name: "Detach" }).click();
  await expect(page.getByText("No mirrors configured.")).toBeVisible();

  await page.goto(`/repos/${importedId}/tree`);
  await expect(page.getByText("README.md").first()).toBeVisible();

  rmSync(upstreamRoot, { recursive: true, force: true });
});

test("creating a mirror with an org credential exposes its direction and sync history", async ({ page }) => {
  await routeViteModulesThroughNode(page);
  await page.addInitScript(() => localStorage.setItem("platform.language", "en"));
  const suffix = Date.now();
  const orgName = `Mirror UI ${suffix}`;
  const orgSlug = `mirror_ui_${suffix}`;
  await page.goto("/");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await page.getByRole("link", { name: "Organizations" }).click();
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name", { exact: true }).fill(orgName);
  await page.getByPlaceholder("Slug", { exact: true }).fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((candidate) => candidate.name === orgName);
  if (!org) throw new Error(`expected newly created org ${orgName}`);
  const { repoId } = await seedRepoInOrg(accessToken ?? "", org.id, "mirror-ui");

  await page.goto(`/repos/${repoId}/mirrors`);
  await page.getByRole("button", { name: "New mirror" }).click();
  await page.getByPlaceholder("https://example.com/upstream.git").fill("https://example.invalid/private.git");
  await page.locator("select").nth(0).selectOption("both");
  await page.locator("select").nth(1).selectOption("new");
  await page.getByPlaceholder("Credential name").fill("private upstream");
  await page.getByPlaceholder("Token").fill("ui-test-token-never-rendered-back");
  await page.getByRole("button", { name: "Create" }).last().click();
  await expect(page.getByText("https://example.invalid/private.git")).toBeVisible();
  await expect(page.getByText("Bidirectional", { exact: true })).toBeVisible();
  // REQ-RMR-009: the row names each direction's state separately, so a
  // rejected push can stay visible next to a successful pull.
  await expect(page.getByText("Pull changes", { exact: true })).toBeVisible();
  await expect(page.getByText("Push changes", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Sync history" }).click();
  await expect(page.getByRole("button", { name: "Close history" })).toBeVisible();
  await expect(page.getByText("No synchronization attempts yet.")).toBeVisible();
  await page.screenshot({ path: "test-results/mirror-sync-history.png", fullPage: true });

  // REQ-RMR-013: the repository list shows the mirror badge from its own
  // list response and expands to the per-direction summary.
  await page.goto("/");
  await page.getByPlaceholder(/Find a repository/).fill("mirror-ui");
  await expect(page.locator("summary", { hasText: "Mirror" }).first()).toBeVisible();
  await page.locator("summary", { hasText: "Mirror" }).first().click();
  await expect(page.getByText("Sync history")).toBeVisible();
});
