import { test, expect } from "@playwright/test";
import { API_BASE, seedBrowseFixture } from "./fixtures";

test("a truncated build log shows its omitted record count and a complete log does not", async ({ page }) => {
  // Keycloak has the main Vite origin registered; authenticate there, then
  // carry the real session token to this isolated branch's Vite origin.
  await page.goto("https://127.0.0.1:5173/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);

  const suffix = Date.now();
  const orgName = `Acme Build Log ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByRole("textbox", { name: "Name", exact: true }).fill(orgName);
  await page.getByRole("textbox", { name: "Slug", exact: true }).fill(`acme_build_log_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();

  const { accessToken, accessTokenExpiresAt } = await page.evaluate(() => ({
    accessToken: sessionStorage.getItem("access_token"),
    accessTokenExpiresAt: sessionStorage.getItem("access_token_expires_at"),
  }));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((item) => item.name === orgName);
  if (!org) throw new Error(`expected to find newly created organization ${orgName}`);

  const fixture = await seedBrowseFixture(accessToken!, org.id);
  const commitsRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/commits?limit=1`, {
    headers: { Authorization: `Bearer ${accessToken}` },
  });
  if (!commitsRes.ok) throw new Error(`failed to read the fixture commit: HTTP ${commitsRes.status}`);
  const commitPage = (await commitsRes.json()) as { commits: { oid: string }[] };
  const sha = commitPage.commits[0]?.oid;
  if (!sha) throw new Error("expected the real browse fixture to contain its seed commit");

  const longLogs = Array.from({ length: 2501 }, (_, index) => index === 0
    ? "ERROR: build failed"
    : index === 1
      ? "WARNING: deprecated option"
      : `record-${String(index).padStart(4, "0")}`).join("\n");
  const report = async (context: string, logs: string, truncated: boolean, omittedRecords: number) => {
    const response = await fetch(`${API_BASE}/repos/${fixture.repoId}/commits/${sha}/check-runs`, {
      method: "POST",
      headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
      body: JSON.stringify({
        context,
        status: "completed",
        conclusion: "failure",
        details_json: { logs, truncated, omitted_records: omittedRecords },
      }),
    });
    if (!response.ok) throw new Error(`failed to report ${context}: HTTP ${response.status}`);
  };

  await report("build-task/truncated", longLogs, true, 1501);
  await report("build-task/complete", "record-0000\nrecord-0001", false, 0);

  const checksRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/commits/${sha}/check-runs`, {
    headers: { Authorization: `Bearer ${accessToken}` },
  });
  if (!checksRes.ok) throw new Error(`failed to read reported check runs: HTTP ${checksRes.status}`);
  const checks = (await checksRes.json()) as { context: string; details_json: { omitted_records?: number; truncated?: boolean } }[];
  expect(checks.find((run) => run.context === "build-task/truncated")?.details_json).toMatchObject({
    omitted_records: 1501,
    truncated: true,
  });
  expect(checks.find((run) => run.context === "build-task/complete")?.details_json).toMatchObject({
    omitted_records: 0,
    truncated: false,
  });

  await page.goto("https://127.0.0.1:5174/");
  await page.evaluate(({ token, expiresAt }) => {
    sessionStorage.setItem("access_token", token);
    if (expiresAt) sessionStorage.setItem("access_token_expires_at", expiresAt);
  }, { token: accessToken!, expiresAt: accessTokenExpiresAt });
  await page.reload();
  await page.goto(`https://127.0.0.1:5174/repos/${fixture.repoId}/commits/${sha}`);
  await expect(page.getByRole("button", { name: "View build log" })).toHaveCount(2);
  await expect(page.getByText(/1501.*omitted|отброш.*1501/i)).toBeVisible();
  const truncatedLog = page.locator("li").filter({ hasText: "build-task/truncated" });
  const visibleLogRecords = checks.find((run) => run.context === "build-task/truncated")?.details_json;
  const displayedLogRecordCount = visibleLogRecords && "logs" in visibleLogRecords
    ? String((visibleLogRecords.logs as string).split("\n").length)
    : "2501";
  await expect(truncatedLog.getByText(new RegExp(`${displayedLogRecordCount} records|${displayedLogRecordCount} запис`))).toBeVisible();
  await truncatedLog.getByRole("button", { name: "View build log" }).click();
  const expandedRecords = truncatedLog.getByRole("list", { name: "Build log records" });
  await expect(expandedRecords.locator('li[data-level="error"]')).toHaveClass(/text-red/);
  await expect(expandedRecords.locator('li[data-level="warning"]')).toHaveClass(/text-yellow/);
  const completeLog = page.locator("li").filter({ hasText: "build-task/complete" });
  await expect(completeLog.getByText(/2 records|2 запис/i)).toBeVisible();
  await expect(completeLog.getByText(/omitted|отброш/i)).toHaveCount(0);
});
