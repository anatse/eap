import { test, expect } from "@playwright/test";

// `stats-dashboard` 3.1 (REQ-SDB-001/008): the statistics page is reached from the navigation, takes a node of the organization tree and
// a period, and answers with the version of the metric definitions. A freshly created organization has done nothing, so the page says
// that in words instead of drawing zeros.

test("the statistics page answers for a new organization and says nothing was counted", async ({ page }) => {
  await page.goto("/");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  const suffix = Date.now();
  const orgName = `Acme Stats ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_stats_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  await page.getByRole("link", { name: "Statistics" }).click();
  await expect(page).toHaveURL(/\/stats/);
  await expect(page.getByRole("heading", { name: "Statistics" })).toBeVisible();

  await page.getByTestId("stats-pick-org").click();
  await page.getByRole("option", { name: new RegExp(`acme_stats_${suffix}`) }).click();

  await expect(page.getByTestId("stats-version")).toContainText("Metric definitions version");
  await expect(page.getByTestId("stats-empty")).toBeVisible();
  await expect(page.getByTestId("stats-tiles")).toHaveCount(0);
});
