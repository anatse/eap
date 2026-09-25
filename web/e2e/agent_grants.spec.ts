import { test, expect } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { API_BASE, seedBrowseFixture } from "./fixtures";

// UI-16 DoD: "Give revocation the same red-first proof ssh_key::revoke got
// (UI-7): real clone succeeds, revoke through the UI, identical clone fails
// immediately." -- mirrors `ssh_keys.spec.ts`'s own structure exactly, but
// over the real git-HTTP transport (PATs have no SSH equivalent path) with
// a repo-scoped agent grant minted through `AgentGrantsPage`'s own create
// dialog, proving NF-20's dual-path attenuation fix on the git-HTTP side
// (`PlatformIdentityProvider::authenticate`), not just the MCP side NF-22's
// own tests already cover.

function gitHttp(args: string[], cwd: string): void {
  execFileSync("git", ["-c", "http.sslVerify=false", ...args], { cwd, stdio: "pipe" });
}

test("agent grant mint through the UI, real scoped HTTPS clone, and immediate revocation", async ({ page }) => {
  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // NF-12 follow-up: strict mode refuses an org-less `POST /repos`, so this
  // fixture's repo needs a real org `demo` owns -- same as every other e2e
  // spec that seeds a repo.
  const suffix = Date.now();
  const orgName = `Acme Agent ${suffix}`;
  const orgSlug = `acme_agent_${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedBrowseFixture(accessToken!, org.id);

  // --- Mint a repo-scoped agent grant through the real UI ---
  const grantName = `e2e agent grant ${suffix}`;
  await page.getByRole("link", { name: "Agent grants" }).click();
  await expect(page).toHaveURL(/\/agent-grants$/);
  await expect(page.getByRole("tab", { name: "Personal credentials" })).toHaveAttribute("data-state", "active");
  const humanSearchResponse = page.waitForResponse((response) => response.url().includes("/pats?") && response.url().includes("source=human") && response.url().includes("search=egp-ui-source-proof"));
  await page.getByRole("textbox", { name: "Search credentials" }).fill("egp-ui-source-proof");
  await humanSearchResponse;
  await expect(page.getByRole("button", { name: "Next" })).toBeDisabled();

  await page.getByRole("tab", { name: "Agent Run" }).click();
  await expect(page.locator("#agent-grant-retention")).toHaveValue(/\d+/);
  const agentSearchResponse = page.waitForResponse((response) => response.url().includes("/pats?") && response.url().includes("source=agent_run") && response.url().includes("search=egp-ui-source-proof"));
  await page.getByRole("textbox", { name: "Search credentials" }).fill("egp-ui-source-proof");
  await agentSearchResponse;
  const retentionInput = page.locator("#agent-grant-retention");
  const initialRetention = Number(await retentionInput.inputValue());
  await retentionInput.fill(String(initialRetention === 36500 ? 36499 : initialRetention + 1));
  await page.getByRole("button", { name: "Save retention" }).click();
  await expect(page.getByRole("status")).toHaveText("Retention setting saved.");
  const persistedRetention = await retentionInput.inputValue();
  await page.reload();
  await page.getByRole("link", { name: "Credentials" }).click();
  await page.getByRole("tab", { name: "Agent Run" }).click();
  await expect(page.locator("#agent-grant-retention")).toHaveValue(persistedRetention);
  await page.locator("#agent-grant-retention").fill(String(initialRetention));
  await page.getByRole("button", { name: "Save retention" }).click();
  await expect(page.getByRole("status")).toHaveText("Retention setting saved.");

  await page.getByRole("textbox", { name: "Search credentials" }).fill("");
  await page.getByRole("tab", { name: "Personal credentials" }).click();
  await page.getByRole("textbox", { name: "Search credentials" }).fill("");
  await page.getByRole("tab", { name: "Agent Run" }).click();
  await page.getByRole("textbox", { name: "Search credentials" }).fill("");
  await page.getByRole("button", { name: "New agent grant" }).click();
  await page.getByPlaceholder("Name (e.g. ci-review-bot)").fill(grantName);
  await page.getByPlaceholder("Filter repositories…").fill(fixture.repoPath);
  await page.locator("label", { hasText: fixture.repoPath }).locator('button[role="checkbox"]').click();
  await page.getByRole("button", { name: "Create grant" }).click();

  const tokenCode = page.locator("code");
  await expect(tokenCode).toBeVisible();
  const token = (await tokenCode.textContent())!.trim();
  await page.getByRole("button", { name: "Done" }).click();

  const activeRow = page.locator("li", { hasText: grantName });
  await expect(activeRow).toBeVisible();
  await expect(activeRow.getByText("1 repo", { exact: true })).toBeVisible();
  await expect(activeRow.getByText("all tools", { exact: true })).toBeVisible();
  await expect(activeRow.getByText("all paths", { exact: true })).toBeVisible();

  // --- A real `git clone` over real HTTPS, using the token just minted
  // through the UI -- the actual proof this isn't just a REST round-trip ---
  const remoteUrl = `${API_BASE.replace("://", `://git:${token}@`)}/${orgSlug}/${fixture.repoPath}.git`;
  const cloneWork = mkdtempSync(join(tmpdir(), "ui16-agent-clone-"));
  gitHttp(["clone", remoteUrl, join(cloneWork, "clone")], cloneWork);
  execFileSync("git", ["log", "--oneline", "-1"], { cwd: join(cloneWork, "clone") });
  rmSync(cloneWork, { recursive: true, force: true });

  // --- Revoke through the UI: moves to the "Revoked" section, not just
  // removed from the list ---
  await activeRow.getByRole("button").click();
  await expect(page.getByText("Revoked", { exact: true })).toBeVisible();
  const revokedRow = page.locator("li.opacity-60", { hasText: grantName });
  await expect(revokedRow).toBeVisible();
  await expect(page.locator("li:not(.opacity-60)", { hasText: grantName })).toHaveCount(0);

  // --- No cache/TTL delay: the very next clone attempt is rejected ---
  const cloneWork2 = mkdtempSync(join(tmpdir(), "ui16-agent-clone-revoked-"));
  expect(() => gitHttp(["clone", remoteUrl, join(cloneWork2, "clone")], cloneWork2)).toThrow();
  rmSync(cloneWork2, { recursive: true, force: true });
});
