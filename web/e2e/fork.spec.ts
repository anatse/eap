import { test, expect } from "@playwright/test";
import { API_BASE, seedBrowseFixture } from "./fixtures";

// P1-8's fork action (`POST /repos/{id}/fork`), driven through the UI's
// own Fork button for the first time -- same "real browser, real login,
// real backend, no mocks" shape UI-1c's own `browse.spec.ts` established,
// reusing its exact fixture. NF-12 follow-up: the fixture repo is now
// org-scoped (strict mode refuses org-less `POST /repos` outright), so
// forking it now needs a real destination `org_id` too
// (`repos::fork_repo`'s own "org-scoped source requires org_id" rule) --
// the same source org, which `demo` already has `admin` on as its Owner.

test("fork a real repo from its browse page and land on the real fork", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Sign in" })).toBeVisible();
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);

  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  const suffix = Date.now();
  const orgName = `Acme Fork ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_fork_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedBrowseFixture(accessToken!, org.id);
  const forkPath = `${fixture.repoPath}-fork-${Date.now()}`;

  await page.goto("/");
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  await page.getByRole("button", { name: "Fork" }).click();
  await expect(page.getByRole("heading", { name: `Fork ${fixture.repoPath}` })).toBeVisible();

  await page.getByPlaceholder("New repository path").fill(forkPath);
  await page.getByPlaceholder("Destination organization ID (optional)").fill(org.id);
  await page.getByRole("button", { name: "Fork", exact: true }).last().click();

  // Lands on the fresh fork's own tree, not the source's -- and the
  // fork is a real, complete ref/object share (P1-8's own "not an empty
  // shell"), so the exact same files the source fixture seeded are
  // immediately visible with no extra push. The persistent tree pane
  // (UI-1d) is the only navigation surface now -- the content area's own
  // flat listing was removed (user-reported, 2026-08-18: it duplicated
  // the tree pane).
  await expect(page).not.toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  const tree = page.getByRole("navigation", { name: "Repository files" });
  await expect(tree.getByRole("link", { name: "README.md" })).toBeVisible();
  await expect(tree.getByRole("link", { name: "src", exact: true })).toBeVisible();
});
