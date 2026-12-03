import { test, expect, type Route } from "@playwright/test";

// managed-agent-operability 2.2 (REQ-MAR-001): the task's current diagnostic picture shows in the
// browser exactly what the one shared projection answers -- the chain's honest reason, the latest
// fact's next action and retry time, every run with a manual one marked, and a `created` run that
// stays `created` however old it is. The API is intercepted -- the route, its rights and the
// REST/MCP parity are proven against a real database by `apps/server`'s own tests; what this spec
// pins is that the person-facing surface renders the same values, not its own version of them.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const taskId = "11111111-1111-4111-8111-111111111111";
const managedRun = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const manualRun = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const picture = {
  task_id: taskId,
  task_status: "in_progress",
  chain: {
    state: "blocked",
    last_error: "the model provider's limit is reached; this attempt starts in 3600 seconds",
    attempt: 2,
    profile_id: "strong",
    profile_version: 2,
    escalation_level: 1,
    retry_at: "2026-11-23T14:44:08Z",
  },
  facts: [
    {
      seq: 7,
      run_id: managedRun,
      observed_at: "2026-11-23T13:44:08Z",
      operation_key: `managed:${repoId}:${taskId}`,
      code: "job_submit_unknown",
      stage: "job_submit",
      retryable: false,
      next_action: "lookup_operation",
      last_progress_at: null,
      retry_at: "2026-11-23T14:44:08Z",
    },
  ],
  runs: [
    { id: managedRun, status: "created", harness: "managed", manual: false, created_at: "2026-11-21T13:44:08Z", finished_at: null },
    { id: manualRun, status: "failed", harness: "opencode", manual: true, created_at: "2026-11-23T12:00:00Z", finished_at: "2026-11-23T12:30:00Z" },
  ],
};

test("the diagnostics popover shows the projection's picture, and fetches it only on open", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  let diagnosticsFetches = 0;
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks`) {
      await route.fulfill({ json: [{
        id: taskId, repo_id: repoId, title: "A task with a picture", description: "", status: "in_progress", priority: "normal", claimed_by: "alice",
        created_at: "2026-11-21T13:00:00Z", updated_at: "2026-11-23T13:44:08Z", skill_tags: [],
      }] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/diagnostics`) {
      diagnosticsFetches += 1;
      await route.fulfill({ json: picture });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/tasks`);

  // The projection is not fetched until the person asks for it -- a task list has many rows.
  expect(diagnosticsFetches).toBe(0);

  await page.getByTestId(`diagnostics-open-${taskId}`).click();
  const popover = page.getByTestId("task-diagnostics");
  await expect(popover.getByTestId("diagnostics-chain")).toContainText("blocked");
  await expect(popover.getByTestId("diagnostics-chain")).toContainText("the model provider's limit is reached");
  await expect(popover.getByTestId("diagnostics-chain")).toContainText("strong@2");
  await expect(popover.getByTestId(`diagnostics-fact-${picture.facts[0].seq}`)).toContainText("job_submit_unknown");
  await expect(popover.getByTestId(`diagnostics-fact-${picture.facts[0].seq}`)).toContainText("lookup_operation");
  // The retry time renders in UTC, so what the browser shows is what the projection answers.
  await expect(popover.getByTestId(`diagnostics-fact-${picture.facts[0].seq}`)).toContainText("UTC 14:44");
  // The managed run is two days old and still `created`: age is not an outcome.
  await expect(popover.getByTestId(`diagnostics-run-${managedRun}`)).toContainText("created");
  await expect(popover.getByTestId(`diagnostics-run-${managedRun}`)).not.toContainText("manual");
  // The manual run is visible beside the chain, marked as what it is.
  await expect(popover.getByTestId(`diagnostics-run-${manualRun}`)).toContainText("failed");
  await expect(popover.getByTestId(`diagnostics-manual-${manualRun}`)).toBeVisible();
  expect(diagnosticsFetches).toBeGreaterThanOrEqual(1);
});
