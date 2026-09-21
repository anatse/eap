import { test, expect } from "@playwright/test";
import { API_BASE, seedRepoInOrg } from "./fixtures";

test("intent workbench persists a draft in the real task queue and reopens it", async ({ page }) => {
  const suffix = Date.now();
  const orgName = `MVP Workbench ${suffix}`;
  const orgSlug = `mvp_workbench_${suffix}`;
  const title = `Managed execution ${suffix}`;
  const intent = "Позволить человеку описать результат и передать его агенту через очередь задач.";

  // Authenticate against the registered dev origin first. The isolated
  // worktree runs on another local port during this test, so carry the real
  // browser token into that origin before opening the workbench.
  await page.goto("https://127.0.0.1:5173/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();
  const browserToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  if (!browserToken) throw new Error("expected the real login flow to store an access token");
  await page.context().addInitScript((token) => {
    sessionStorage.setItem("access_token", token);
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 3_600_000));
  }, browserToken);

  await page.getByRole("link", { name: "Organizations" }).click();
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((candidate) => candidate.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName}`);
  const fixture = await seedRepoInOrg(accessToken!, org.id, "mvp-workbench");

  await page.goto(`/repos/${fixture.repoId}/intents/new`);
  await expect(page.getByText("Shape an intent")).toBeVisible();
  await expect(page.getByRole("button", { name: "Send to queue" })).toBeDisabled();
  await page.getByLabel("Intent title").fill(title);
  await page.getByLabel("Intent description").fill(intent);
  await expect(page.locator("pre")).toContainText(intent);
  await page.getByRole("button", { name: "Send to queue" }).click();
  await expect(page.getByText("Queued")).toBeVisible();

  // Reload through the real route: the page must rehydrate from the persisted
  // agent_task row, not from React state or a URL payload.
  await page.reload();
  await expect(page.getByLabel("Intent title")).toHaveValue(title);
  await expect(page.getByLabel("Intent description")).toHaveValue(intent);

  await page.getByRole("link", { name: "Back to tasks" }).click();
  await expect(page.getByText(title)).toBeVisible();
  await expect(page.locator("li").filter({ hasText: title })).toContainText(intent);

  // Join the same persisted task to a real Agent Run through the REST
  // boundary, then reload the queue. The badge must come from the backend's
  // `agent_task_id` relation, not from local UI state or a fabricated task
  // status.
  const tasksRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/tasks`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const tasks = (await tasksRes.json()) as { id: string; title: string }[];
  const queuedTask = tasks.find((task) => task.title === title);
  if (!queuedTask) throw new Error(`expected to find the queued task ${title}`);
  const runRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/agent-runs`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ harness: "e2e", agent_task_id: queuedTask.id }),
  });
  expect(runRes.ok).toBeTruthy();
  await page.reload();
  await expect(page.locator("li").filter({ hasText: title })).toContainText("Agent run: created");
});
