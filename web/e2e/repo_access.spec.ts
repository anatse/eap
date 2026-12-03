import { test, expect } from "@playwright/test";
import { API_BASE, seedBrowseFixture } from "./fixtures";

// UI-18 DoD: "Per-repo Access tab: who can reach this repo and why" —
// the *resolved* view (`GET /repos/{id}/permissions`), not a raw binding
// table, driven from the real UI against the real backend: a real
// repo-scoped grant (NF-25) and the real auto-granted org-level Owner
// binding both show up, each labeled with exactly where it applies from.

test("the Access tab shows both a repo-scoped grant and an inherited org-level one, correctly labeled", async ({ page }) => {
  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  const suffix = Date.now();
  const orgName = `Acme Access ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_access_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedBrowseFixture(accessToken!, org.id);

  // A real repo-scoped grant (NF-25) — no UI to create one yet (this
  // task's own named scope cut), so through the real REST route
  // directly, exactly as an admin using curl would today.
  const bindRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/role-bindings`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ subject: "bob", role: "reader" }),
  });
  if (!bindRes.ok) throw new Error(`failed to create the repo-scoped binding fixture: HTTP ${bindRes.status}`);

  // Real in-app navigation via the tab link itself, not `page.goto` —
  // proves the nav link RepoBrowsePage wires in actually works.
  await page.goto("/");
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  // Rare repo sections live under the tab row's "More" menu.
  await page.getByRole("button", { name: "More" }).click();
  await page.getByRole("link", { name: "Access", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/access$`));

  const bobRow = page.locator("li", { hasText: "bob" });
  await expect(bobRow).toBeVisible();
  await expect(bobRow.getByText("reader", { exact: true })).toBeVisible();
  await expect(bobRow.getByText("Direct on this repository", { exact: true })).toBeVisible();

  // The real auto-granted Owner binding, inherited from the org demo
  // created — resolved to "Demo User" via the real `GET /users` lookup,
  // and labeled "Direct on <org>" since it's granted at the repo's own
  // containing org, not at an ancestor above it or on the repo itself.
  const ownerRow = page.locator("li", { hasText: "owner" });
  await expect(ownerRow).toBeVisible();
  await expect(ownerRow.getByText("Demo User", { exact: true })).toBeVisible();
  await expect(ownerRow.getByText(new RegExp(`^Direct on `))).toBeVisible();
});
