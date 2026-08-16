import { test, expect } from "@playwright/test";
import { seedAgentActivityFixture } from "./fixtures";

// Phase 7, 7E: found live, 2026-08-16 -- the whole Agent Gateway (7A-7F)
// had no web UI surface at all, only the raw MCP protocol. This proves
// the real fix end to end: a real `propose_file_change` MCP call
// (`seedAgentActivityFixture`, over the real Streamable HTTP transport)
// shows up on `AgentActivityPage`, reached through a real in-app
// navigation click, not just asserted via a direct REST call.

test("a real MCP-recorded agent action is visible on the Agent Activity page", async ({ page }) => {
  const fixture = await seedAgentActivityFixture();

  await page.goto("/");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  await page.getByRole("link", { name: "Agent activity" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/agent-activity$`));

  const row = page.locator("li", { hasText: "propose_file_change" });
  await expect(row).toBeVisible();
  // "human", not "agent" -- the fixture mints its PAT through the real
  // self-service `POST /pats` route (the only one the public REST API
  // exposes), which always mints a human-kind token
  // (`auth::pat::create_agent` has no REST surface at all today). A
  // real, honest reflection of what this fixture can actually produce,
  // not an assumption.
  await expect(row.getByText("human", { exact: true })).toBeVisible();
  await expect(row.getByText(fixture.branch, { exact: true })).toBeVisible();
});
