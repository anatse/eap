import { test, expect } from "@playwright/test";
import { API_BASE, createMrViaApi, reportFailingCheckRun, resolveCheckRun, seedMrFixture, seedTruncatedMrFixture } from "./fixtures";

// UI-4c DoD: a formal, committed Playwright spec covering the full MR
// review flow end to end -- create, real diff (modified + added files,
// real syntax-highlighted hunks), approve/request-changes, a real
// inline comment that persists, and merge. Real Keycloak login, a real
// fixture repo with a real base+feature branch pair, no mocks.

async function loginAndCreateOrg(page: import("@playwright/test").Page, orgName: string, orgSlug: string): Promise<{ accessToken: string; orgId: string }> {
  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:517[34]/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // NF-12 follow-up: strict mode refuses an org-less `POST /repos`
  // outright, so this fixture's repo needs a real org `demo` owns.
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name", { exact: true }).fill(orgName);
  await page.getByPlaceholder("Slug", { exact: true }).fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);
  return { accessToken: accessToken!, orgId: org.id };
}

test("merge request tags survive a title-only edit", async ({ page, request }) => {
  const suffix = Date.now();
  const { accessToken, orgId } = await loginAndCreateOrg(page, `MR Tags ${suffix}`, `mr_tags_${suffix}`);
  const fixture = await seedMrFixture(accessToken, orgId);
  const url = `${API_BASE}/repos/${fixture.repoId}/merge-requests`;
  const headers = { Authorization: `Bearer ${accessToken}` };
  const created = await request.post(url, { headers, data: {
    source_repo_id: fixture.repoId, source_branch: fixture.sourceBranch,
    target_branch: fixture.targetBranch, title: "Initial title", tags: ["AI Review"],
  } });
  expect(created.ok()).toBeTruthy();
  const mr = await created.json();
  expect(mr.tags).toEqual(["AI Review"]);

  const retagged = await request.patch(`${url}/${mr.id}`, { headers, data: { tags: ["AI Review: deep"] } });
  expect(retagged.ok()).toBeTruthy();
  const renamed = await request.patch(`${url}/${mr.id}`, { headers, data: { title: "Updated title" } });
  expect(renamed.ok()).toBeTruthy();
  expect((await renamed.json()).tags).toEqual(["AI Review: deep"]);

  await page.goto(`/repos/${fixture.repoId}/merge-requests/${mr.id}`);
  await expect(page.getByText("AI Review: deep", { exact: true })).toBeVisible();

  const cleared = await request.patch(`${url}/${mr.id}`, { headers, data: { tags: [] } });
  expect(cleared.ok()).toBeTruthy();
  expect((await cleared.json()).tags).toEqual([]);
});

test("full merge request review flow: create, diff, review, inline comment, merge", async ({ page }) => {
  const suffix = Date.now();
  const { accessToken, orgId } = await loginAndCreateOrg(page, `Acme MR ${suffix}`, `acme_mr_${suffix}`);
  const fixture = await seedMrFixture(accessToken, orgId);

  // UI-5: a real, failed check run reported against the MR's own source
  // tip, with a real file/line annotation on the added file's own first
  // line -- exercised before the MR even exists in the UI, the same way
  // a real CI webhook would race ahead of a human opening the MR.
  await reportFailingCheckRun(accessToken, fixture.repoId, fixture.sourceOid, fixture.addedFile, 1, "unused parameter `a`");

  // --- Create a real MR through the real UI ---
  await page.goto(`/repos/${fixture.repoId}/merge-requests`);
  // User-reported, 2026-08-18: the list defaulted to the "All" tab --
  // "Open" (most viewers only care about MRs still awaiting action) is
  // both the more useful default and GitHub's own convention.
  await expect(page.getByRole("tab", { name: "Open", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByText("No merge requests yet.")).toBeVisible();
  await page.getByRole("button", { name: "New merge request" }).click();

  await page.locator('button:has-text("Source branch")').click();
  await page.getByRole("option", { name: fixture.sourceBranch, exact: true }).click();
  await page.locator('button:has-text("Target branch")').click();
  await page.getByRole("option", { name: fixture.targetBranch, exact: true }).click();
  await page.getByPlaceholder("Title").fill("Improve greeting and add lib");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/merge-requests/[a-f0-9-]+$`));

  await expect(page.getByRole("heading", { name: "Improve greeting and add lib" })).toBeVisible();
  await expect(page.getByText(`${fixture.sourceBranch} into`)).toBeVisible();

  // --- Real diff (Diff tab): a real modified file (real removed/added
  // lines) and a real added file (UI-4b's own "added files get real
  // hunks" fix), a real file tree on the left (rows identified by their
  // own `title=<path>`, since the selected file's header repeats its
  // name in plain text -- `getByText` would otherwise match both), the
  // selected file's own diff on the right (UI-4e's Bitbucket-style tab
  // layout) ---
  await page.getByRole("tab", { name: /^Diff/ }).click();
  await expect(page.getByTitle(fixture.modifiedFile)).toBeVisible();
  await expect(page.getByTitle(fixture.addedFile)).toBeVisible();
  await page.getByTitle(fixture.addedFile).click();
  await expect(page.getByText("No content changes.")).not.toBeVisible();
  await expect(page.getByText(fixture.addedFileContent.split("\n")[0])).toBeVisible();

  // --- UI-5: the failed check's own annotation, rendered inline on the
  // exact diff line it targets (`addedFile`'s own first line) -- while
  // that file is the one selected in the tree ---
  await expect(page.getByText("unused parameter `a`")).toBeVisible();

  // --- Inline comment on the added line. Since `review-work-items` task
  // 2.1, a comment made from an MR's diff view is a real MR-anchored
  // comment (`POST .../merge-requests/{mr_id}/comments`, a real
  // `diff_base_sha`/`diff_head_sha`/`side`), not a plain commit comment
  // keyed only by `sha` -- see `diff comments carry a real MR anchor`
  // below for the full coverage of that (old-side lines, ranges, and the
  // MR-vs-commit-anchor scoping this closes). `addedLine`/`removedLine`
  // are both real lines inside `modifiedFile` (`main.rs`), not
  // `addedFile` -- switch the selected file in the tree before looking
  // for either row, now that only one file's hunks render at a time
  // (UI-4e). ---
  await page.getByTitle(fixture.modifiedFile).click();
  const addedRow = page.locator("tr", { hasText: fixture.addedLine });
  await addedRow.hover();
  await addedRow.getByTitle("Add comment").click();
  const composer = page.getByPlaceholder("Leave a comment");
  await expect(composer).toHaveCount(1);
  await composer.fill("Nice change.");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.getByText("Nice change.")).toBeVisible();

  // task 2.1's own named result: "old-side" -- a removed line used to
  // have no comment affordance at all (UI-4c's own anchor-collision fix
  // disabled it outright, since the pre-2.1 anchor had no side concept
  // and a removed line has no line number that means anything on the
  // new side). It's a real, distinct side now, not a dead row.
  const removedRow = page.locator("tr", { hasText: fixture.removedLine }).first();
  await removedRow.hover();
  await expect(removedRow.getByTitle("Add comment")).toHaveCount(1);

  // Reload -- the comment is a real, persisted row, not local state.
  await page.reload();
  await page.getByRole("tab", { name: /^Diff/ }).click();
  await page.getByTitle(fixture.modifiedFile).click();
  await expect(page.getByText("Nice change.")).toBeVisible();

  // --- UI-5 (Builds tab): the failed check's own status, its
  // `details_json.summary` shown inline (real UI fix, found live: this
  // used to be hidden behind a "Details" toggle for every check, success
  // included, so a passing check's own real summary was never visible
  // anywhere but the raw JSON dump), and the raw `details_json` behind a
  // separate "Raw details" toggle ---
  await page.getByRole("tab", { name: /^Builds/ }).click();
  const checkRow = page.locator("li", { hasText: "lint" });
  await expect(checkRow.getByText("lint", { exact: true })).toBeVisible();
  await expect(checkRow.getByText("failure", { exact: true })).toBeVisible();
  await expect(checkRow.getByText("1 error, 0 warnings", { exact: true })).toBeVisible();
  await expect(checkRow.getByText('"summary"')).not.toBeVisible();
  await checkRow.getByRole("button", { name: "Raw details" }).click();
  await expect(checkRow.getByText('"summary"')).toBeVisible();
  await checkRow.getByRole("button", { name: "Hide raw details" }).click();
  await expect(checkRow.getByText('"summary"')).not.toBeVisible();

  // --- UI-4i: the unified Activity feed already shows the real pushed
  // commit and the real failing check-run, interleaved by real time,
  // before any review has happened ---
  await page.getByRole("tab", { name: "Overview" }).click();
  await expect(page.getByText("feature work", { exact: false })).toBeVisible();
  await expect(page.getByText("reported failure", { exact: false })).toBeVisible();

  // --- Review: approve, then request changes (upsert, not a duplicate
  // row), on the Overview tab ---
  await page.getByRole("button", { name: "Approve" }).click();
  await expect(page.getByText("approved", { exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Request changes" }).click();
  await expect(page.getByText("requested changes")).toBeVisible();
  await expect(page.getByText("approved", { exact: true })).not.toBeVisible();

  // --- UI-5: the merge gate itself really blocks on the still-failing
  // check (`merge_gate.rs`'s own `CheckState::Failing` reason), not just
  // a UI-level nicety ---
  await page.getByRole("button", { name: "Merge", exact: true }).click();
  await expect(page.getByText(/merge gate blocked.*a required check is failing/)).toBeVisible();

  // Re-report the same check as green (a real upsert, same `(repo, sha,
  // context)`) and confirm the gate clears -- a real "fixed the lint
  // error, CI re-ran" flow, not just deleting the failure out from under
  // the test.
  await resolveCheckRun(accessToken, fixture.repoId, fixture.sourceOid);
  await page.reload();
  await page.getByRole("tab", { name: /^Builds/ }).click();
  await expect(checkRow.getByText("success", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Merge", exact: true }).click();
  await expect(page.getByText("merged", { exact: true })).toBeVisible();
});

// UI-4e DoD: the real Commits tab -- the actual target..source range
// this MR would add, not every commit reachable from the source branch.
test("commits tab shows the real range of commits this MR would add", async ({ page }) => {
  const suffix = Date.now();
  const { accessToken, orgId } = await loginAndCreateOrg(page, `Acme MR Commits ${suffix}`, `acme_mr_commits_${suffix}`);
  const fixture = await seedMrFixture(accessToken, orgId);

  await page.goto(`/repos/${fixture.repoId}/merge-requests`);
  await page.getByRole("button", { name: "New merge request" }).click();
  await page.locator('button:has-text("Source branch")').click();
  await page.getByRole("option", { name: fixture.sourceBranch, exact: true }).click();
  await page.locator('button:has-text("Target branch")').click();
  await page.getByRole("option", { name: fixture.targetBranch, exact: true }).click();
  await page.getByPlaceholder("Title").fill("Commits tab check");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/merge-requests/[a-f0-9-]+$`));

  await page.getByRole("tab", { name: /^Commits/ }).click();
  // "feature work" is `seedMrFixture`'s own real commit message for the
  // one commit `sourceBranch` has that `targetBranch` doesn't.
  await expect(page.getByText("feature work", { exact: true })).toBeVisible();
});

// bounded-diff-budget task 2.6 (REQ-OPS-010): a real MR whose diff
// genuinely exceeds the backend's content budget must tell the user so,
// for the whole diff and for the specific file(s) affected -- and must
// never render an over-budget file as "No content changes.", this
// task's own named trap (the backend leaves `hunks` empty for a
// truncated file for the same reason it does for a genuinely unchanged
// one; only `truncated` tells them apart).
test("a diff over the content budget shows real truncation, not a false 'no changes'", async ({ page }) => {
  const suffix = Date.now();
  const { accessToken, orgId } = await loginAndCreateOrg(page, `Acme Diff Budget ${suffix}`, `acme_diff_budget_${suffix}`);
  const fixture = await seedTruncatedMrFixture(accessToken, orgId);
  const mr = await createMrViaApi(accessToken, fixture.repoId, fixture.sourceBranch, fixture.targetBranch, "A diff past the content budget");

  await page.goto(`/repos/${fixture.repoId}/merge-requests/${mr.id}`);
  await page.getByRole("tab", { name: /^Diff/ }).click();

  // The top-level banner: the diff as a whole was not shown in full.
  await expect(page.getByText(/too large to show in full/)).toBeVisible();

  // Both real changed paths are still listed -- the file *list* is
  // never truncated, only content is (REQ-OPS-010's own contract).
  await expect(page.getByTitle(fixture.bigFile)).toBeVisible();
  await expect(page.getByTitle(fixture.smallFile)).toBeVisible();

  // The over-budget file: selecting it must show the real per-file
  // truncation message, never the generic "No content changes." a
  // naive `hunks.length === 0` check would render for it.
  await page.getByTitle(fixture.bigFile).click();
  await expect(page.getByText("No content changes.")).not.toBeVisible();
  await expect(page.getByText(/exceeds the diff size limit/)).toBeVisible();

  // The file that fit the budget: real content, no per-file truncation
  // message (the top-level banner stays visible regardless of which
  // file is selected -- it describes the whole diff, not this one file
  // -- so only the file-specific message is asserted absent here).
  await page.getByTitle(fixture.smallFile).click();
  await expect(page.getByText("TWO CHANGED")).toBeVisible();
  await expect(page.getByText(/exceeds the diff size limit/)).not.toBeVisible();
});

// `review-work-items` task 2.1's own named DoD results: "fork/old-side/
// range" and compatibility with commit-comments. Creates the MR via the
// API (`createMrViaApi`, the same bypass `seedTruncatedMrFixture`'s own
// sibling test above already uses) to isolate this from the
// branch-picker dialog -- the flow above already covers that dialog.
test("diff comments carry a real MR anchor: old-side lines, ranges, and MR (not sha) scoping", async ({ page }) => {
  const suffix = Date.now();
  const { accessToken, orgId } = await loginAndCreateOrg(page, `Acme Diff Anchor ${suffix}`, `acme_diff_anchor_${suffix}`);
  const fixture = await seedMrFixture(accessToken, orgId);
  const mr = await createMrViaApi(accessToken, fixture.repoId, fixture.sourceBranch, fixture.targetBranch, "Diff anchor coverage");

  await page.goto(`/repos/${fixture.repoId}/merge-requests/${mr.id}`);
  await page.getByRole("tab", { name: /^Diff/ }).click();
  await page.getByTitle(fixture.modifiedFile).click();

  const addedRow = page.locator("tr", { hasText: fixture.addedLine });
  await addedRow.hover();
  await addedRow.getByTitle("Add comment").click();
  const composer = page.getByPlaceholder("Leave a comment");
  await composer.fill("Nice change.");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.getByText("Nice change.")).toBeVisible();

  // "old-side": a removed line used to have no comment affordance at
  // all (UI-4c's own anchor-collision fix disabled it outright, since
  // the pre-2.1 anchor had no side concept and a removed line has no
  // line number that means anything on the new side). It's a real,
  // distinct side now.
  const removedRow = page.locator("tr", { hasText: fixture.removedLine }).first();
  await removedRow.hover();
  await expect(removedRow.getByTitle("Add comment")).toHaveCount(1);
  await removedRow.getByTitle("Add comment").click();
  await composer.fill("This line is going away -- was it load-bearing anywhere else?");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.getByText("was it load-bearing", { exact: false })).toBeVisible();

  // "range": lines 1-2 of the added file (a pure addition, no old side
  // at all) selected via a click then a shift-click, and the comment
  // lands once, not once per line in the range.
  await page.getByTitle(fixture.addedFile).click();
  const rangeStartRow = page.locator("tr", { hasText: "pub fn add(a: i32, b: i32) -> i32 {" });
  const rangeEndRow = page.locator("tr", { hasText: "a + b" });
  await rangeStartRow.hover();
  await rangeStartRow.getByTitle("Add comment").click();
  await rangeEndRow.hover();
  await rangeEndRow.getByTitle("Add comment").click({ modifiers: ["Shift"] });
  await expect(page.getByText("Lines 1-2")).toBeVisible();
  await composer.fill("Please add a doc comment for this whole function.");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.getByText("Please add a doc comment for this whole function.")).toHaveCount(1);

  // The trap this task exists to close, verified at the API level:
  // every comment above is a real MR-anchored row (`mr_id` set, `sha`
  // unset) carrying a real diff anchor -- not a bare commit comment
  // that would also show up on any other MR sharing this same commit
  // (`getMrComments` walks every commit in the MR's own range).
  const commentsRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/merge-requests/${mr.id}/comments`, {
    headers: { Authorization: `Bearer ${accessToken}` },
  });
  const mrComments = (await commentsRes.json()) as {
    body: string;
    mr_id?: string;
    sha?: string;
    side?: string;
    line?: number;
    line_end?: number;
  }[];
  const nice = mrComments.find((c) => c.body === "Nice change.");
  const removed = mrComments.find((c) => c.body.startsWith("This line is going away"));
  const range = mrComments.find((c) => c.body.startsWith("Please add a doc comment"));
  expect(nice?.mr_id, "the new-side comment must be MR-anchored, not sha-anchored").toBe(mr.id);
  expect(nice?.sha ?? null).toBeNull();
  expect(nice?.side).toBe("new");
  expect(removed?.mr_id, "the old-side comment must be MR-anchored too").toBe(mr.id);
  expect(removed?.side).toBe("old");
  expect(range?.mr_id).toBe(mr.id);
  expect(range?.side).toBe("new");
  expect(range?.line).toBe(1);
  expect(range?.line_end).toBe(2);

  // Reload -- every comment above is a real, persisted row, not local
  // state.
  await page.reload();
  await page.getByRole("tab", { name: /^Diff/ }).click();
  await page.getByTitle(fixture.modifiedFile).click();
  await expect(page.getByText("Nice change.")).toBeVisible();
  await expect(page.getByText("was it load-bearing", { exact: false })).toBeVisible();
  await page.getByTitle(fixture.addedFile).click();
  await expect(page.getByText("Please add a doc comment for this whole function.")).toBeVisible();
});
