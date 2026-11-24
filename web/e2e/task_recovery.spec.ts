import { test, expect, type Route } from "@playwright/test";

// managed-agent-operability 3.2 (REQ-MAR-002): a person stops and requeues a managed chain from
// the task page, with explanations and honest states. The screen shows the recovery ledger's own
// word (requested / stopping / unknown / confirmed) and never switches the status itself; the
// request carries the task's CAS revision it was made against and one idempotency key per decision,
// so a retry after a lost response is the same request. The API's refusals -- an agent token, a
// moved revision -- are proven against a real database by `apps/server`'s own tests; this spec
// pins the person-facing half and the request shape.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const taskId = "11111111-1111-4111-8111-111111111111";
const managedRun = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

const task = {
  id: taskId, revision: 7, attempt_generation: 2, repo_id: repoId, title: "A task with a chain",
  description: "", status: "in_progress", priority: "normal", claimed_by: "agent", author_subject: "agent",
  created_at: "2026-11-23T10:00:00Z", updated_at: "2026-11-23T11:00:00Z", skill_tags: [],
};

const diagnostics = (recovery: Record<string, unknown> | null) => ({
  task_id: taskId,
  task_status: "in_progress",
  chain: { state: "run_created", last_error: null, attempt: 1, profile_id: "weak", profile_version: 1, escalation_level: 0, retry_at: null },
  facts: [],
  runs: [
    { id: managedRun, status: "running", harness: "managed", manual: false, created_at: "2026-11-23T10:30:00Z", finished_at: null },
  ],
  recovery,
});

const liveRecovery = {
  id: "dddddddd-dddd-4ddd-8ddd-dddddddddddd", run_id: managedRun, status: "stopping",
  reason: "lost submit response; stop before retry", requester: "the-person", requested_at: "2026-11-23T11:10:00Z",
};

test("an active recovery shows its honest state and offers no second stop", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks`) {
      await route.fulfill({ json: [task] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/diagnostics`) {
      await route.fulfill({ json: diagnostics(liveRecovery) });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/tasks`);

  await page.getByTestId(`diagnostics-open-${taskId}`).click();
  const recovery = page.getByTestId("task-recovery");
  await expect(recovery.getByTestId("recovery-status")).toContainText("stopping");
  await expect(recovery).toContainText("lost submit response; stop before retry");
  await expect(recovery).toContainText("requested by the-person");
  await expect(recovery).toContainText("The controller is stopping the operation");
  // No second request while one is already stopping: the action returns when it is a fact.
  await expect(page.getByTestId("recovery-open")).toHaveCount(0);
});

test("the stop request carries the CAS revision, retries with one key, and shows the API's refusal", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const posts: { expected_revision: number; run_id: string; idempotency_key: string; reason: string }[] = [];
  let recoveryState: Record<string, unknown> | null = null;
  let failNext = true;
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks`) {
      await route.fulfill({ json: [task] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/diagnostics`) {
      await route.fulfill({ json: diagnostics(recoveryState) });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/recoveries` && route.request().method() === "POST") {
      posts.push(route.request().postDataJSON() as (typeof posts)[number]);
      if (failNext) {
        failNext = false;
        // A lost response: the request both did and did not land -- the person presses again.
        await route.fulfill({ status: 500, body: "gateway timed out" });
        return;
      }
      recoveryState = liveRecovery;
      await route.fulfill({ status: 202, json: liveRecovery });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/tasks`);

  await page.getByTestId(`diagnostics-open-${taskId}`).click();
  await expect(page.getByTestId("recovery-none")).toBeVisible();
  await page.getByTestId("recovery-open").click();
  const form = page.getByTestId("recovery-form");
  await expect(form).toBeVisible();
  await form.locator("textarea").fill("stop before the retry");
  await page.getByTestId("recovery-submit").click();
  // The failure is shown verbatim and the form stays open: the same decision can be retried.
  await expect(page.getByTestId("recovery-error")).toContainText("HTTP 500");
  await expect(page.getByTestId("recovery-submit")).toBeVisible();
  await page.getByTestId("recovery-submit").click();

  await expect(page.getByTestId("recovery-status")).toContainText("stopping");
  expect(posts).toHaveLength(2);
  expect(posts[0]).toEqual(posts[1]);
  expect(posts[0].expected_revision).toBe(task.revision);
  expect(posts[0].run_id).toBe(managedRun);
  expect(posts[0].reason).toBe("stop before the retry");
  expect(posts[0].idempotency_key.length).toBeGreaterThanOrEqual(30);
});

test("a moved revision is refused with the API's own message", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks`) {
      await route.fulfill({ json: [task] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/diagnostics`) {
      await route.fulfill({ json: diagnostics(null) });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/recoveries` && route.request().method() === "POST") {
      await route.fulfill({ status: 409, body: "expected revision 7 no longer matches the task" });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/tasks`);

  await page.getByTestId(`diagnostics-open-${taskId}`).click();
  await page.getByTestId("recovery-open").click();
  await page.getByTestId("recovery-form").locator("textarea").fill("stop");
  await page.getByTestId("recovery-submit").click();
  await expect(page.getByTestId("recovery-error")).toContainText("expected revision 7 no longer matches the task");
  // Nothing on screen claims a stop happened.
  await expect(page.getByTestId("recovery-status")).toHaveCount(0);
});
