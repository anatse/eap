import { test, expect } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { API_BASE, generateSshKeypair, seedBrowseFixture } from "./fixtures";

// UI-7 DoD: SSH clone URLs surfaced in the UI, and SSH public-key
// self-service management -- both driven from the real UI against the
// real `russh` server (P3-6), proven with a real `git clone` over real
// SSH using a key registered *through the UI*, not just asserting the
// REST calls succeeded.

function gitSsh(args: string[], cwd: string, privateKeyPath: string): void {
  execFileSync("git", args, {
    cwd,
    stdio: "pipe",
    env: {
      ...process.env,
      GIT_SSH_COMMAND: `ssh -i ${privateKeyPath} -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -p 2233`,
    },
  });
}

test("SSH clone URL, key registration, real SSH clone, and immediate revocation", async ({ page }) => {
  const { dir: keyDir, privateKeyPath, publicKeyOpenssh } = generateSshKeypair();

  try {
    await page.goto("/");
    await Promise.all([
      page.waitForURL(/127\.0\.0\.1:8081/),
      page.getByRole("button", { name: "Sign in" }).click(),
    ]);
    await page.fill("#username", "demo");
    await page.fill("#password", "Demo-Password-1!");
    await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
    await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

    // NF-12 follow-up: strict mode refuses an org-less `POST /repos`
    // outright, so this fixture's repo needs a real org `demo` owns.
    const suffix = Date.now();
    const orgName = `Acme SSH ${suffix}`;
    const orgSlug = `acme_ssh_${suffix}`;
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
    await page.goto("/");

    // --- The "Code" button shows a real SSH clone URL alongside HTTPS ---
    // Navigated via a real in-app `<Link>` click, not `page.goto` directly
    // -- `CloneUrls`' `orgId`/`repoPath` come from router `location.state`,
    // which only a client-side navigation carries (found by hand: a raw
    // `page.goto` to the same URL leaves both undefined, and the dialog
    // shows the "<clone URL>" placeholder forever).
    await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
    await page.getByRole("link", { name: fixture.repoPath }).click();
    await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
    await page.getByRole("button", { name: "Clone", exact: true }).click();
    // NF-12 follow-up: the fixture repo is now org-scoped, so its real
    // clone address is org-qualified (`resolveRepoAddress`'s own split,
    // matching `orgs.spec.ts`'s identical assertion), not the bare path
    // this used to be when the fixture was org-less.
    // The HTTPS base is whatever API address the web app is configured
    // with (`API_BASE` directly, or the dev server's `/api` proxy), so the
    // check pins the org-qualified path, not one particular host.
    const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    await expect(page.getByText(new RegExp(`^https://\\S+/${escaped(orgSlug)}/${escaped(fixture.repoPath)}\\.git$`))).toBeVisible();
    await page.getByRole("button", { name: "SSH", exact: true }).click();
    const sshUrl = `ssh://git@127.0.0.1:2233/${orgSlug}/${fixture.repoPath}.git`;
    await expect(page.getByText(sshUrl, { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");

    // --- Register the real key through the real UI ---
    const keyName = `e2e ssh key ${Date.now()}`;
    await page.getByRole("link", { name: "SSH keys" }).click();
    await expect(page).toHaveURL(/\/ssh-keys$/);
    await page.getByRole("button", { name: "New SSH key" }).click();
    await page.getByPlaceholder("Title (e.g. work laptop)").fill(keyName);
    await page.getByPlaceholder("ssh-ed25519 AAAA... you@example.com").fill(publicKeyOpenssh);
    await page.getByRole("button", { name: "Add SSH key" }).click();
    const activeRow = page.locator("li", { hasText: keyName });
    await expect(activeRow).toBeVisible();
    await expect(activeRow.getByText(/^ssh-ed25519 · SHA256:/)).toBeVisible();

    // --- A real `git clone` over real SSH, using the key just
    // registered through the UI -- the actual proof this isn't just a
    // REST round-trip ---
    const cloneWork = mkdtempSync(join(tmpdir(), "ui7-ssh-clone-"));
    gitSsh(["clone", sshUrl, join(cloneWork, "clone")], cloneWork, privateKeyPath);
    execFileSync("git", ["log", "--oneline", "-1"], { cwd: join(cloneWork, "clone") });
    rmSync(cloneWork, { recursive: true, force: true });

    // --- Revoke through the UI: moves to the "Revoked" section (still
    // visible, per `list_for_subject`'s own audit-trail doc), not just
    // removed from the list ---
    await activeRow.getByRole("button").click();
    await expect(page.getByText("Revoked", { exact: true })).toBeVisible();
    const revokedRow = page.locator("li.opacity-60", { hasText: keyName });
    await expect(revokedRow).toBeVisible();
    // Not `activeRow` itself: it's the same underlying `<li>` text-wise,
    // now re-styled and moved into the "Revoked" section, so it would
    // still match -- the real assertion is "no *active-looking* row with
    // this name remains."
    await expect(page.locator("li:not(.opacity-60)", { hasText: keyName })).toHaveCount(0);

    // --- No cache/TTL delay: the very next SSH attempt is rejected ---
    const cloneWork2 = mkdtempSync(join(tmpdir(), "ui7-ssh-clone-revoked-"));
    expect(() => gitSsh(["clone", sshUrl, join(cloneWork2, "clone")], cloneWork2, privateKeyPath)).toThrow();
    rmSync(cloneWork2, { recursive: true, force: true });
  } finally {
    rmSync(keyDir, { recursive: true, force: true });
  }
});
