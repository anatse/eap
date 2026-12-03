import { test, expect } from "@playwright/test";
import { API_BASE, seedBrowseFixture } from "./fixtures";

// UI-1c DoD: "a real Playwright test drives a real browser against the
// real dev server + real backend, login through repo-content-visible."
// No mocked network, no stubbed auth -- a real Keycloak Authorization
// Code + PKCE login against the real `platform` realm, then real
// `GET /repos`, `GET /repos/{id}/tree`, `GET /repos/{id}/blob` calls
// against the real `apps/server` binary and a real fixture repo seeded
// via real `git` subprocess commands (see ./fixtures.ts).

test("login, browse a real repo's tree, view a highlighted blob, and handle a binary file", async ({ page }) => {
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

  // NF-12 follow-up: strict mode refuses an org-less `POST /repos`
  // outright, so this fixture's repo needs a real org `demo` actually
  // owns -- created through the real UI first, same as `orgs.spec.ts`'s
  // own precedent.
  const suffix = Date.now();
  const orgName = `Acme Browse ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_browse_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedBrowseFixture(accessToken!, org.id);

  await page.goto("/");
  // The real stand now has hundreds of repositories and the list renders a
  // bounded first page. Use the user's actual repository filter instead of
  // assuming a freshly-created fixture falls into that first 50-row window.
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  // The persistent tree pane (UI-1d) is the only real navigation surface
  // now -- the content area's own flat listing was removed (user-reported,
  // 2026-08-18: it duplicated the tree pane, a real redundant second
  // navigation surface for the exact same entries).
  const tree = page.getByRole("navigation", { name: "Repository files" });
  await expect(tree.getByRole("link", { name: "README.md" })).toBeVisible();
  await expect(tree.getByRole("link", { name: "src", exact: true })).toBeVisible();
  await expect(tree.getByRole("link", { name: "logo.png" })).toBeVisible();

  // GPT-03: resize the real desktop splitter with a pointer, verify its
  // accessible value changes, then reload and verify localStorage restores it.
  const treeSplitter = page.getByRole("separator", { name: "Resize repository files pane" });
  const widthBefore = Number(await treeSplitter.getAttribute("aria-valuenow"));
  const splitterBox = await treeSplitter.boundingBox();
  if (!splitterBox) throw new Error("repository tree splitter has no desktop bounding box");
  await page.mouse.move(splitterBox.x + splitterBox.width / 2, splitterBox.y + 120);
  await page.mouse.down();
  await page.mouse.move(splitterBox.x + splitterBox.width / 2 + 64, splitterBox.y + 120);
  await page.mouse.up();
  const widthAfter = Number(await treeSplitter.getAttribute("aria-valuenow"));
  expect(widthAfter).toBeGreaterThan(widthBefore);
  await page.reload();
  await expect(page.getByRole("separator", { name: "Resize repository files pane" })).toHaveAttribute("aria-valuenow", String(widthAfter));

  // User-reported, 2026-08-18: browsing a directory with nothing else
  // selected showed only the flat listing -- GitHub's own convention
  // (and the explicit ask) is to also render that directory's own
  // README right below it, without navigating into it first. Now the
  // *only* thing the content pane shows in tree mode.
  await expect(page.getByRole("heading", { name: "E2E browse fixture" })).toBeVisible();

  // User-reported, 2026-08-18: scrolling the tree pane (UI-1d) moved the
  // content pane's own scroll position with it, and vice versa -- the
  // real fix gives each pane its own independent scroll container.
  // `seedBrowseFixture`'s own 30 extra files are what make the tree pane
  // genuinely overflow its real height constraint here.
  const treePane = tree.locator("xpath=..");
  const pageScrollBefore = await page.evaluate(() => window.scrollY);
  await treePane.evaluate((el) => {
    el.scrollTop = 200;
  });
  await expect.poll(() => treePane.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
  expect(await page.evaluate(() => window.scrollY)).toBe(pageScrollBefore);

  await tree.getByRole("link", { name: "src", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree/src$`));
  await expect(tree.getByRole("link", { name: "lib.rs" })).toBeVisible();

  await tree.getByRole("link", { name: "lib.rs" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/src/lib.rs$`));
  await expect(page.locator("pre")).toContainText("struct Widget");

  // UI-1d: the tree pane stays on screen while viewing a file's own
  // content (no full-page swap into a bare content-only view), and is
  // itself a real, working nav surface -- auto-expanded to reveal
  // `src/lib.rs`, the file currently open.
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

  // GPT-01: relative Markdown links are real repository navigation, not
  // browser-relative URLs that leave the app. Both file and directory links
  // preserve the current branch and land on the matching blob/tree route.
  // The default branch is represented by an absent `ref` query, just like
  // the surrounding browse page, while an explicitly selected branch is
  // carried through by the Markdown resolver.
  await expect(page.getByRole("link", { name: "source file" })).toHaveAttribute("href", new RegExp(`/repos/${fixture.repoId}/blob/src/lib\\.rs$`));
  await expect(page.getByRole("link", { name: "source directory" })).toHaveAttribute("href", new RegExp(`/repos/${fixture.repoId}/tree/src$`));
  await page.getByRole("link", { name: "source file" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/src/lib\\.rs$`));
  await tree.getByRole("link", { name: "README.md" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/README\\.md$`));
  await page.getByRole("link", { name: "source directory" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree/src$`));
  await tree.getByRole("link", { name: "README.md" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/README\\.md$`));

  await page.getByRole("button", { name: "Source" }).click();
  await expect(page.getByText("```mermaid")).toBeVisible();
  await expect(page.locator("strong", { hasText: "bold" })).not.toBeVisible();

  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.locator("strong", { hasText: "bold" })).toBeVisible();

  // UI-20: the old static "no preview available" wall is now a real,
  // extensible preview registry -- a genuine `<img>`, not just a message,
  // and the raw bytes it decoded are byte-identical to what was pushed
  // (a truncated/wrong-content-type response would fail to decode at all
  // in a real browser, not just render blank).
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
  await tree.getByRole("link", { name: "logo.png" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/logo.png$`));
  const img = page.locator('img[src^="blob:"]');
  await expect(img).toBeVisible();
  expect(await img.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBeGreaterThan(0);

  // A genuinely binary file the registry has no viewer for -- must still
  // fall back to the honest message, now paired with a real download
  // button (the raw-bytes route makes one possible for the first time).
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await tree.getByRole("link", { name: "archive.dat" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/archive.dat$`));
  await expect(page.getByText(/Binary file \([\d.]+ (B|KB)\) — no preview available\./)).toBeVisible();
  await expect(page.getByRole("button", { name: "Download" })).toBeVisible();

  // The real PDF -- rendered via the browser's own native viewer inside
  // a real `blob:` iframe, not a bundled PDF.js.
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await tree.getByRole("link", { name: "notes.pdf" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/notes.pdf$`));
  const pdfFrame = page.locator('iframe[title="PDF preview"]');
  await expect(pdfFrame).toBeVisible();
  await expect(pdfFrame).toHaveAttribute("src", /^blob:/);

  // The real .docx -- decoded by `mammoth` into real HTML and rendered
  // inside a sandboxed iframe; the marker text this fixture wrote proves
  // genuine decoding, not just "didn't throw."
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await tree.getByRole("link", { name: "notes.docx" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/notes.docx$`));
  await expect(page.frameLocator('iframe[title="Document preview"]').getByText("UI20DOCXMARKER")).toBeVisible();

  // The real .xlsx -- decoded by `exceljs` into a real `<table>` inside
  // the same sandboxed-iframe shell, marker text and its neighboring
  // cell both present.
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await tree.getByRole("link", { name: "notes.xlsx" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/blob/notes.xlsx$`));
  const sheetFrame = page.frameLocator('iframe[title="Document preview"]');
  await expect(sheetFrame.getByText("UI20XLSXMARKER")).toBeVisible();
  await expect(sheetFrame.getByText("42", { exact: true })).toBeVisible();

  await page.getByLabel("breadcrumb").getByRole("link", { name: "Repositories" }).click();
  await expect(page).toHaveURL("/");
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await expect(page.getByRole("link", { name: fixture.repoPath })).toBeVisible();
});
