import { test, expect } from "@playwright/test";
import { API_BASE, seedTaskReferenceFixture } from "./fixtures";

// UI-8b DoD: a matched task reference (UI-8a's own `url_template`
// resolution) renders as a real, clickable link wherever a commit
// message is shown -- not just returned by the API. Real org (created
// through the UI, so `demo` is its own real Owner -- same reasoning
// `orgs.spec.ts` already established), a real `task_reference_pattern`
// with a real `url_template`, and a real commit pushed through the real
// HTTP remote so the real `outbox -> Kafka -> indexer` extraction path
// actually runs (`seedTaskReferenceFixture`'s own doc).

test("a matched task reference renders as a real link on the commit history page", async ({ page }) => {
  const suffix = Date.now();
  const orgName = `Acme TaskRef ${suffix}`;
  const orgSlug = `acme_taskref_${suffix}`;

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

  const fixture = await seedTaskReferenceFixture(accessToken!, org.id);

  await page.goto(`/repos/${fixture.repoId}/commits`);
  await expect(page.getByText(`Fixes ${fixture.referenceText} for real this time`)).toBeVisible();

  const refLink = page.getByRole("link", { name: fixture.referenceText, exact: true });
  await expect(refLink).toBeVisible();
  await expect(refLink).toHaveAttribute("href", fixture.url);
  await expect(refLink).toHaveAttribute("target", "_blank");

  // The row's own real "open this commit's diff" link (the sha badge,
  // UI-8b's own restructure so it doesn't nest inside the reference
  // link above) still works, unaffected by the reference link beside it.
  await page.getByRole("link", { name: `View commit ${fixture.sha}` }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/commits/${fixture.sha}$`));
});
