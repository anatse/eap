import { test, expect } from "@playwright/test";
import { seedBrowseFixture } from "./fixtures";

// P1-8's fork action (`POST /repos/{id}/fork`), driven through the UI's
// own Fork button for the first time -- same "real browser, real login,
// real backend, no mocks" shape UI-1c's own `browse.spec.ts` established,
// reusing its exact fixture (an org-less repo, so forking it needs no
// destination org_id -- the "org-scoped source requires org_id" 400 path
// is a separate, backend-level concern already covered by
// `apps/server`'s own Rust test suite, not re-proven here).

test("fork a real repo from its browse page and land on the real fork", async ({ page }) => {
  const fixture = await seedBrowseFixture();
  const forkPath = `${fixture.repoPath}-fork-${Date.now()}`;

  await page.goto("/");
  await expect(page.getByRole("button", { name: "Sign in" })).toBeVisible();
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);

  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);

  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  await page.getByRole("button", { name: "Fork" }).click();
  await expect(page.getByRole("heading", { name: `Fork ${fixture.repoPath}` })).toBeVisible();

  await page.getByPlaceholder("New repository path").fill(forkPath);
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
