import { test, expect } from "@playwright/test";
import { API_BASE, pushOverHttp, seedRepoInOrg } from "./fixtures";

// UI-14/UI-15 DoD: a real default-branch indicator in RefSwitcher, and a
// full branch-management page (list with real ahead/behind, create,
// set-default, delete) -- all driven through the real NF-16 REST routes,
// which themselves route through the real NF-14 branch-protection
// rejection matrix. Real org, real repo, real pushed commits (never
// disk_path -- pushOverHttp's own doc), no mocks.

test("branch management: create, see it in RefSwitcher's default badge, set default, delete the old one", async ({ page }) => {
  const suffix = Date.now();
  const orgName = `Acme Branches ${suffix}`;
  const orgSlug = `acme_branches_${suffix}`;

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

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

  const fixture = await seedRepoInOrg(accessToken!, org.id);
  await pushOverHttp(accessToken!, fixture.repoId, fixture.repoPath, org.id, "a.txt", "hello\n", "seed commit");

  // --- Branches page: only `main` exists yet, real default badge ---
  await page.goto("/");
  // The live stand has more than one rendered page of repositories; use the
  // same repository filter a user would use instead of relying on sort order.
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  // Rare repo sections live under the tab row's "More" menu.
  await page.getByRole("button", { name: "More" }).click();
  await page.getByRole("link", { name: "Branches" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/branches$`));
  const mainRow = page.locator("li", { hasText: "main" });
  await expect(mainRow).toBeVisible();
  await expect(mainRow.getByText("default", { exact: true })).toBeVisible();

  // --- Create a new branch from main through the real UI ---
  await page.getByRole("button", { name: "New branch", exact: true }).click();
  await page.getByPlaceholder("Branch name").fill("release");
  const sourceBranch = page.getByRole("dialog").getByRole("combobox", { name: "Source branch" });
  await expect(sourceBranch).toHaveText("main");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  const releaseRow = page.locator("li", { hasText: "release" });
  await expect(releaseRow).toBeVisible();
  // A brand-new branch from main's own current tip is neither ahead nor
  // behind -- the real ahead/behind computation, not a placeholder.
  await expect(releaseRow.getByText("↑0")).toBeVisible();
  await expect(releaseRow.getByText("↓0")).toBeVisible();

  // --- RefSwitcher (UI-14): the real default badge shows on `main`,
  // not `release`, in the real dropdown list ---
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  // The app header has a language Select as well; open the repository ref
  // switcher explicitly.
  await page.getByRole("combobox").nth(1).click();
  const mainOption = page.locator('[data-slot="select-item"]', { hasText: "main" });
  await expect(mainOption.getByText("default", { exact: true })).toBeVisible();
  const releaseOption = page.locator('[data-slot="select-item"]', { hasText: "release" });
  await expect(releaseOption.getByText("default", { exact: true })).toHaveCount(0);
  await page.keyboard.press("Escape");

  // --- Set `release` as the new default through the real UI ---
  // Rare repo sections live under the tab row's "More" menu.
  await page.getByRole("button", { name: "More" }).click();
  await page.getByRole("link", { name: "Branches" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/branches$`));
  await page.locator("li", { hasText: "release" }).getByTitle("Set as default").click();
  await expect(page.locator("li", { hasText: "release" }).getByText("default", { exact: true })).toBeVisible();
  await expect(page.locator("li", { hasText: "main" }).getByText("default", { exact: true })).toHaveCount(0);

  // No delete button on the now-current default (`release`); `main` (no
  // longer default) can be deleted through the real UI.
  await expect(page.locator("li", { hasText: "release" }).getByTitle("Delete branch")).toHaveCount(0);
  await page.locator("li", { hasText: "main" }).getByTitle("Delete branch").click();
  await expect(page.getByText("main", { exact: true })).not.toBeVisible();
  await expect(page.locator("li", { hasText: "release" })).toBeVisible();
});
