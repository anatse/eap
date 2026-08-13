import { test, expect } from "@playwright/test";
import { seedBrowseFixture } from "./fixtures";

// UI-1c DoD: "a real Playwright test drives a real browser against the
// real dev server + real backend, login through repo-content-visible."
// No mocked network, no stubbed auth -- a real Keycloak Authorization
// Code + PKCE login against the real `platform` realm, then real
// `GET /repos`, `GET /repos/{id}/tree`, `GET /repos/{id}/blob` calls
// against the real `apps/server` binary and a real fixture repo seeded
// via real `git` subprocess commands (see ./fixtures.ts).

test("login, browse a real repo's tree, view a highlighted blob, and handle a binary file", async ({ page }) => {
  const fixture = await seedBrowseFixture();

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

  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  await expect(page.getByRole("link", { name: "README.md" })).toBeVisible();
  await expect(page.getByRole("link", { name: "src", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "logo.png" })).toBeVisible();

  await page.getByRole("link", { name: "src", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree/src$`));
  await expect(page.getByRole("link", { name: "lib.rs" })).toBeVisible();

  await page.getByRole("link", { name: "lib.rs" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/src/lib.rs$`));
  await expect(page.locator("pre")).toContainText("struct Widget");

  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  await page.getByRole("link", { name: "logo.png" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/logo.png$`));
  await expect(page.getByText(/Binary file \(\d+ bytes\) — no preview available\./)).toBeVisible();

  await page.getByRole("link", { name: "Repositories" }).click();
  await expect(page).toHaveURL("/");
  await expect(page.getByRole("link", { name: fixture.repoPath })).toBeVisible();
});
