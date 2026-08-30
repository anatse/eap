import { test, expect } from "@playwright/test";
import { API_BASE, reportFailingCheckRun, resolveCheckRun, seedHistoryFixture } from "./fixtures";

// UI-2c DoD: a formal, committed Playwright spec covering commit-history
// pagination, ref switching, and blame -- extending UI-1c's own
// browse.spec.ts login-through-browse coverage rather than duplicating
// it. Real Keycloak login, a real fixture repo (three real distinct
// authors on one file, a real branch and tag, and enough real commits
// on main to force a genuine second page of history) seeded via real
// `git`/REST calls, no mocks.

test("ref switcher, paginated commit history, and per-line blame all reflect real repository state", async ({ page }) => {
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
  const orgName = `Acme History ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_history_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedHistoryFixture(accessToken!, org.id);

  await page.goto("/");
  // The real stand renders a bounded first page once it has hundreds of
  // repositories; locate this fresh fixture through the same user-facing
  // filter instead of assuming alphabetical position.
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  // --- Ref switcher: real branches and tags, real navigation ---
  // The app header has its own language combobox; target the repository's
  // second combobox explicitly so the test opens the ref switcher.
  const refSwitcher = page.getByRole("combobox").nth(1);
  await refSwitcher.click();
  const options = page.locator('[data-slot="select-item"]');
  await expect(options).toHaveCount(3);
  const optionTexts = await options.allTextContents();
  for (const expected of ["main", fixture.branchName, fixture.tagName]) {
    expect(optionTexts.some((t) => t.includes(expected)), `expected one option to contain ${expected}, got ${JSON.stringify(optionTexts)}`).toBe(true);
  }
  await options.filter({ hasText: fixture.branchName }).click();
  await expect(page).toHaveURL(new RegExp(`ref=${fixture.branchName}`));

  // Switch back to main via the switcher (not a direct URL edit) before
  // moving on to history/blame, which both assume main's own commits.
  await refSwitcher.click();
  await page.getByRole("option", { name: "main", exact: true }).click();
  await expect(page).toHaveURL(/ref=main/);

  // --- Commit history: newest-first, real cursor pagination ---
  await page.getByRole("link", { name: "History", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/commits`));
  await expect(page.getByText("extra commit 31").first()).toBeVisible();

  const rowsPageOne = page.locator('[data-slot="card"] li');
  await expect(rowsPageOne).toHaveCount(30);

  await page.getByRole("button", { name: "Load more" }).click();
  await expect(rowsPageOne).toHaveCount(fixture.totalCommits);
  await expect(page.getByText("Alice adds a line")).toBeVisible();
  await expect(page.getByRole("button", { name: "Load more" })).not.toBeVisible();

  // --- UI-2d: clicking a commit row opens that commit's real diff --
  // the row's own message text is itself a real link now (a follow-up
  // fix restoring "click the message" after an intermediate version
  // only left the sha badge clickable), so the row has two real links;
  // click the message specifically, by its own accessible name.
  // Root commits are first-class diffs too: Alice's first commit is diffed
  // against Git's canonical empty tree and shows her file as added.
  await page.getByRole("link", { name: "Alice adds a line" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/commits/[0-9a-f]{40}$`));
  await expect(page.getByText("blame.txt", { exact: true }).first()).toBeVisible();
  await expect(page.getByText("added", { exact: true })).toBeVisible();
  await expect(page.getByText("line by Alice", { exact: false }).first()).toBeVisible();
  await expect(page.getByTitle("Add comment")).toHaveCount(0);
  await expect(page.getByText("Inline comments are available in Merge Requests.")).toBeVisible();
  await page.goBack();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/commits(\\?|$)`));
  // Returning from the root diff mounts a fresh history page, so restore
  // the second page before selecting Carol's older commit.
  await page.getByRole("button", { name: "Load more" }).click();
  await expect(page.getByText("Alice adds a line")).toBeVisible();

  // Carol's commit has a real parent (Bob's) to diff against, and is used
  // below for the check-run annotation assertions.
  await page.getByRole("link", { name: "Carol adds a line" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/commits/[0-9a-f]{40}$`));
  await expect(page.getByText(fixture.blameFile, { exact: false }).first()).toBeVisible();
  await expect(page.getByText("line by Carol", { exact: false }).first()).toBeVisible();

  // --- UI-10: check runs + inline annotations on a bare commit's own
  // diff page -- NF-6 makes this reachable from a real sandbox
  // validation, not only an MR's current source tip, so this must work
  // here too, not only inside an MR. Carol's commit added line 3 of
  // blame.txt (Alice=1, Bob=2, Carol=3, `seedHistoryFixture`'s own real
  // git history), the real target for a real per-line annotation.
  const commitSha = page.url().match(/\/commits\/([0-9a-f]{40})$/)?.[1];
  if (!commitSha) throw new Error(`expected a real commit sha in the URL, got ${page.url()}`);
  await reportFailingCheckRun(accessToken!, fixture.repoId, commitSha, fixture.blameFile, 3, "a real lint failure");
  await page.reload();
  // Real content in two real places: the check-runs panel itself
  // (context + conclusion), and DiffView's own inline annotation banner
  // anchored on blame.txt's real line 3 -- "lint" and "failure" each
  // appear in both, so `.first()` is enough to prove either is present.
  await expect(page.getByText("lint", { exact: true }).first()).toBeVisible();
  await expect(page.getByText("failure", { exact: true }).first()).toBeVisible();
  await expect(page.getByText("a real lint failure")).toBeVisible();

  await resolveCheckRun(accessToken!, fixture.repoId, commitSha);
  await page.reload();
  await expect(page.getByText("success", { exact: true }).first()).toBeVisible();
  await expect(page.getByText("a real lint failure")).not.toBeVisible();

  await page.goBack();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/commits(\\?|$)`));

  // --- Blame: real per-line attribution across three real commits ---
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree`));
  // The persistent tree pane (UI-1d) is the only navigation surface now --
  // the content area's own flat listing was removed (user-reported,
  // 2026-08-18: it duplicated the tree pane).
  await page.getByRole("navigation", { name: "Repository files" }).getByRole("link", { name: fixture.blameFile }).click();
  await expect(page).toHaveURL(new RegExp(`/blob/${fixture.blameFile}`));

  // GitVerse-style Code/Blame tabs (UI-9 follow-up), not a toggle button.
  await page.getByRole("tab", { name: "Blame", exact: true }).click();
  const blameRows = page.locator("table tbody tr");
  await expect(blameRows).toHaveCount(fixture.blameAuthors.length);
  for (const [i, author] of fixture.blameAuthors.entries()) {
    await expect(blameRows.nth(i)).toContainText(author);
    await expect(blameRows.nth(i)).toContainText(`line by ${author}`);
  }

  await page.getByRole("tab", { name: "Code", exact: true }).click();
  await expect(page.locator("table")).toHaveCount(0);
});
