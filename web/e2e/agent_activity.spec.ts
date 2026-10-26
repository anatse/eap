import { test, expect } from "@playwright/test";
import { API_BASE, seedAgentActivityFixture } from "./fixtures";

// Phase 7, 7E: found live, 2026-08-16 -- the whole Agent Gateway (7A-7F)
// had no web UI surface at all, only the raw MCP protocol. This proves
// the real fix end to end: a real `propose_file_change` MCP call
// (`seedAgentActivityFixture`, over the real Streamable HTTP transport)
// shows up on `AgentActivityPage`, reached through a real in-app
// navigation click, not just asserted via a direct REST call.

test("a real MCP-recorded agent action is visible on the Agent Activity page", async ({ page }) => {
  await page.goto("/");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // NF-12 follow-up: strict mode refuses an org-less `POST /repos`
  // outright, and (even org-scoped) a repo the *service account* owns
  // would be unreadable to `demo`'s own session below -- the fixture
  // now runs entirely as `demo`, the same actor viewing this page.
  const suffix = Date.now();
  const orgName = `Acme Agent ${suffix}`;
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`acme_agent_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  const fixture = await seedAgentActivityFixture(accessToken!, org.id);

  await page.goto("/");
  await page.getByPlaceholder(/Find a repository/).fill(fixture.repoPath);
  await page.getByRole("link", { name: fixture.repoPath }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));

  await page.getByRole("link", { name: "Agent activity" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/agent-activity$`));

  // The list names the action for a person ("Agent proposed a code
  // change"); the raw action name and the branch live in the selected
  // entry's "Technical details".
  await expect(page.getByRole("button", { name: /Agent proposed a code change/ })).toBeVisible();
  // "Human", not "agent" -- the fixture mints its PAT through the real
  // self-service `POST /pats` route (the only one the public REST API
  // exposes), which always mints a human-kind token
  // (`auth::pat::create_agent` has no REST surface at all today). A
  // real, honest reflection of what this fixture can actually produce,
  // not an assumption.
  await expect(page.getByText(/Human\s*via MCP/).first()).toBeVisible();
  await page.getByText("Technical details").click();
  await expect(page.locator("dd", { hasText: "propose_file_change" })).toBeVisible();
  await expect(page.locator("dd", { hasText: fixture.branch })).toBeVisible();
});
