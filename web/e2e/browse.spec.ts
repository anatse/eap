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

  // Scoped to the directory-listing card, not the persistent tree pane
  // (UI-1d) alongside it -- both real, both link to the same files, so
  // an unscoped role query is ambiguous between the two (and racy: it
  // would only pass before the tree pane's own async fetch resolves).
  const listing = page.locator('[data-slot="card"]');
  await expect(listing.getByRole("link", { name: "README.md" })).toBeVisible();
  await expect(listing.getByRole("link", { name: "src", exact: true })).toBeVisible();
  await expect(listing.getByRole("link", { name: "logo.png" })).toBeVisible();

  // User-reported, 2026-08-18: browsing a directory with nothing else
  // selected showed only the flat listing -- GitHub's own convention
  // (and the explicit ask) is to also render that directory's own
  // README right below it, without navigating into it first.
  await expect(page.getByRole("heading", { name: "E2E browse fixture" })).toBeVisible();

  // User-reported, 2026-08-18: scrolling the tree pane (UI-1d) moved the
  // content pane's own scroll position with it, and vice versa -- the
  // real fix gives each pane its own independent scroll container.
  // `seedBrowseFixture`'s own 30 extra files are what make the tree pane
  // genuinely overflow its real height constraint here.
  const treePane = page.getByRole("navigation", { name: "Repository files" }).locator("xpath=..");
  const pageScrollBefore = await page.evaluate(() => window.scrollY);
  await treePane.evaluate((el) => {
    el.scrollTop = 200;
  });
  await expect.poll(() => treePane.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
  expect(await page.evaluate(() => window.scrollY)).toBe(pageScrollBefore);

  await listing.getByRole("link", { name: "src", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree/src$`));
  await expect(listing.getByRole("link", { name: "lib.rs" })).toBeVisible();

  await listing.getByRole("link", { name: "lib.rs" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/src/lib.rs$`));
  await expect(page.locator("pre")).toContainText("struct Widget");

  // UI-1d: the tree pane stays on screen while viewing a file's own
  // content (no full-page swap into a bare content-only view), and is
  // itself a real, working nav surface -- auto-expanded to reveal
  // `src/lib.rs`, the file currently open. Click back to the repo root
  // through the tree pane itself, not the listing (which doesn't exist
  // in blob mode), to prove it's functional, not decorative.
  const tree = page.getByRole("navigation", { name: "Repository files" });
  await expect(tree.getByRole("link", { name: "lib.rs" })).toBeVisible();
  await expect(tree.getByRole("link", { name: "README.md" })).toBeVisible();
  await tree.getByRole("link", { name: "README.md" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/README.md$`));

  // UI-1e: a markdown file defaults to a real rendered preview (GitHub's
  // own blob-view convention) -- **bold** renders as a real <strong>,
  // and the ```mermaid fence renders as a real diagram (an <svg> mermaid
  // itself produced), not a code block. Toggling to "Source" shows the
  // raw markdown, fence markers included; toggling back returns to the
  // same rendered preview.
  await expect(page.locator("strong", { hasText: "bold" })).toBeVisible();
  await expect(page.locator("svg[aria-roledescription='flowchart-v2']")).toBeVisible();
  await expect(page.getByText("```mermaid")).not.toBeVisible();

  // User-reported, 2026-08-18: a real GFM `| a | b |` table rendered as
  // literal, unparsed pipe-delimited text (react-markdown's own default
  // is strict CommonMark, no table syntax) -- must be a real <table>
  // with real cells, not text containing "|" characters. A fenced
  // ```rust block had no syntax highlighting at all -- shiki's own
  // output carries a real `shiki` class, not a bare `<code>`.
  await expect(page.locator("table")).toBeVisible();
  await expect(page.locator("td", { hasText: "foo" })).toBeVisible();
  await expect(page.locator("td", { hasText: "1" })).toBeVisible();
  await expect(page.locator("pre.shiki")).toContainText("fn main()");

  await page.getByRole("button", { name: "Source" }).click();
  await expect(page.getByText("```mermaid")).toBeVisible();
  await expect(page.locator("strong", { hasText: "bold" })).not.toBeVisible();

  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.locator("strong", { hasText: "bold" })).toBeVisible();

  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  await listing.getByRole("link", { name: "logo.png" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/logo.png$`));
  await expect(page.getByText(/Binary file \(\d+ bytes\) — no preview available\./)).toBeVisible();

  await page.getByRole("link", { name: "Repositories" }).click();
  await expect(page).toHaveURL("/");
  await expect(page.getByRole("link", { name: fixture.repoPath })).toBeVisible();
});
