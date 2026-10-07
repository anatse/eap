import { test, expect } from "@playwright/test";
import { API_BASE, seedAgentActivityFixture } from "./fixtures";

// model-deployment-token-budget task 4.2: a run that reported no usage shows the
// usage as not reported, never as a number or as zero, and labels the totals as an
// external self-report that the deployment quota does not guarantee.

test("a run without reported usage shows it as not reported and labels it as external", async ({ page }) => {
  await page.goto("/");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  const suffix = Date.now();
  const orgName = `Acme Usage ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_usage_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedAgentActivityFixture(accessToken!, org.id);

  // A run created through the real REST route has no reported usage yet: its token fields are null.
  const runRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/agent-runs`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ harness: "claude" }),
  });
  expect(runRes.status, "creating a run must succeed").toBeLessThan(300);
  const run = (await runRes.json()) as { id: string };

  await page.goto(`/repos/${fixture.repoId}/agent-activity`);
  await page.getByText(run.id).first().click();

  const usage = page.locator("div", { hasText: "Usage" }).filter({ hasText: "External self-report" }).last();
  await expect(usage).toBeVisible();
  await expect(usage).toContainText("not reported");
  await expect(usage).not.toContainText("null");
  await expect(usage).not.toContainText("tokens: 0");
});
