import { test, expect } from "@playwright/test";

// UI-11 DoD: "New repository" driven entirely from the real UI against
// the real backend -- the org is created through the UI (not a fixture
// helper) so the signed-in `demo` user is its real Owner and therefore
// has real admin standing, which POST /repos requires. State here is
// real and persistent (not reset per test), so `demo` may already own
// orgs from prior runs -- this spec doesn't assert the picker's empty
// state, only that a freshly-created org shows up and a repo can be
// created in it end to end.

test("creating a repository through the real UI lands on the new repo's tree", async ({ page }) => {
  const suffix = Date.now();
  const orgName = `Acme ${suffix}`;
  const orgSlug = `acme_${suffix}`;
  const repoName = `repo-${suffix}`;

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // --- Create a real org through the real UI, making `demo` its real Owner ---
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  // --- Populated path: the org now shows up in the picker (action=admin) ---
  await page.getByRole("link", { name: "Enterprise Git Platform" }).click();
  await expect(page).toHaveURL(/\/$/);
  await page.getByRole("button", { name: "New repository" }).click();
  await page.getByPlaceholder("my-project").fill(repoName);
  await page.locator('[data-slot="select-trigger"]').first().click();
  await page.getByRole("option", { name: orgSlug }).click();
  await page.getByRole("button", { name: "Create" }).click();

  await expect(page).toHaveURL(/\/repos\/.+\/tree$/);
  await expect(page.getByText(repoName).first()).toBeVisible();
  await expect(page.getByRole("heading", { name: "Quick setup" })).toBeVisible();

  // --- The new repo is now real and shows up back on the repo list ---
  await page.getByRole("link", { name: "Enterprise Git Platform" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByText(repoName).first()).toBeVisible();
});
