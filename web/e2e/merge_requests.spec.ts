import { test, expect } from "@playwright/test";
import { reportFailingCheckRun, resolveCheckRun, seedMrFixture } from "./fixtures";

// UI-4c DoD: a formal, committed Playwright spec covering the full MR
// review flow end to end -- create, real diff (modified + added files,
// real syntax-highlighted hunks), approve/request-changes, a real
// inline comment that persists, and merge. Real Keycloak login, a real
// fixture repo with a real base+feature branch pair, no mocks.

test("full merge request review flow: create, diff, review, inline comment, merge", async ({ page }) => {
  const fixture = await seedMrFixture();

  // UI-5: a real, failed check run reported against the MR's own source
  // tip, with a real file/line annotation on the added file's own first
  // line -- exercised before the MR even exists in the UI, the same way
  // a real CI webhook would race ahead of a human opening the MR.
  await reportFailingCheckRun(fixture.repoId, fixture.sourceOid, fixture.addedFile, 1, "unused parameter `a`");

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // --- Create a real MR through the real UI ---
  await page.goto(`/repos/${fixture.repoId}/merge-requests`);
  await expect(page.getByText("No merge requests yet.")).toBeVisible();
  await page.getByRole("button", { name: "New merge request" }).click();

  await page.locator('button:has-text("Source branch")').click();
  await page.getByRole("option", { name: fixture.sourceBranch, exact: true }).click();
  await page.locator('button:has-text("Target branch")').click();
  await page.getByRole("option", { name: fixture.targetBranch, exact: true }).click();
  await page.getByPlaceholder("Title").fill("Improve greeting and add lib");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/merge-requests/[a-f0-9-]+$`));

  // --- Real diff: a real modified file (real removed/added lines) and
  // a real added file (UI-4b's own "added files get real hunks" fix) ---
  await expect(page.getByRole("heading", { name: "Improve greeting and add lib" })).toBeVisible();
  await expect(page.getByText(`${fixture.sourceBranch} into`)).toBeVisible();
  await expect(page.getByText(fixture.modifiedFile, { exact: true })).toBeVisible();
  await expect(page.getByText(fixture.addedFile, { exact: true })).toBeVisible();
  await expect(page.getByText("No content changes.")).not.toBeVisible();
  await expect(page.getByText(fixture.addedFileContent.split("\n")[0])).toBeVisible();

  // --- UI-5: the failed check's own status, its `details_json.summary`
  // shown inline (real UI fix, found live: this used to be hidden behind
  // a "Details" toggle for every check, success included, so a passing
  // check's own real summary was never visible anywhere but the raw
  // JSON dump), the raw `details_json` behind a separate "Raw details"
  // toggle, and its annotation rendered inline on the exact diff line
  // it targets ---
  const checkRow = page.locator("li", { hasText: "lint" });
  await expect(checkRow.getByText("lint", { exact: true })).toBeVisible();
  await expect(checkRow.getByText("failure", { exact: true })).toBeVisible();
  await expect(page.getByText("unused parameter `a`")).toBeVisible();
  await expect(checkRow.getByText("1 error, 0 warnings", { exact: true })).toBeVisible();
  await expect(checkRow.getByText('"summary"')).not.toBeVisible();
  await checkRow.getByRole("button", { name: "Raw details" }).click();
  await expect(checkRow.getByText('"summary"')).toBeVisible();
  await checkRow.getByRole("button", { name: "Hide raw details" }).click();
  await expect(checkRow.getByText('"summary"')).not.toBeVisible();

  // --- Review: approve, then request changes (upsert, not a duplicate row) ---
  await expect(page.getByText("No reviews yet.")).toBeVisible();
  await page.getByRole("button", { name: "Approve" }).click();
  await expect(page.getByText("approved", { exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Request changes" }).click();
  await expect(page.getByText("requested changes")).toBeVisible();
  await expect(page.getByText("approved", { exact: true })).not.toBeVisible();

  // --- Inline comment on the added line, anchored correctly (not the
  // removed line, which has no comment affordance -- UI-4c's own
  // anchor-collision fix) ---
  const addedRow = page.locator("tr", { hasText: fixture.addedLine });
  await addedRow.hover();
  await addedRow.getByTitle("Add comment").click();
  const composer = page.getByPlaceholder("Leave a comment");
  await expect(composer).toHaveCount(1);
  await composer.fill("Nice change.");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.getByText("Nice change.")).toBeVisible();

  const removedRow = page.locator("tr", { hasText: fixture.removedLine }).first();
  await expect(removedRow.getByTitle("Add comment")).toHaveCount(0);

  // Reload -- the comment is a real, persisted row, not local state.
  await page.reload();
  await expect(page.getByText("Nice change.")).toBeVisible();

  // --- UI-5: the merge gate itself really blocks on the still-failing
  // check (`merge_gate.rs`'s own `CheckState::Failing` reason), not just
  // a UI-level nicety ---
  await page.getByRole("button", { name: "Merge", exact: true }).click();
  await expect(page.getByText(/merge gate blocked.*a required check is failing/)).toBeVisible();

  // Re-report the same check as green (a real upsert, same `(repo, sha,
  // context)`) and confirm the gate clears -- a real "fixed the lint
  // error, CI re-ran" flow, not just deleting the failure out from under
  // the test.
  await resolveCheckRun(fixture.repoId, fixture.sourceOid);
  await page.reload();
  await expect(checkRow.getByText("success", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Merge", exact: true }).click();
  await expect(page.getByText("merged", { exact: true })).toBeVisible();
});
