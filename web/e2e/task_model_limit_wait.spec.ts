import { test, expect, type Route } from "@playwright/test";

// model-limit-continuation 4.3 (REQ-ACI-029): a task whose chain waits for its model provider's limit says so on the tasks
// page and offers "continue now"; a task that does not wait shows no such line (not "0 seconds"); the attempts list marks the
// attempt that continues one stopped by a limit. The API is intercepted -- the server side is proven against a real database
// by `apps/server`'s own tests -- so this checks what the page does with those answers, in a real browser.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const waitingId = "11111111-1111-4111-8111-111111111111";
const plainId = "22222222-2222-4222-8222-222222222222";

function task(id: string, title: string, extra: Record<string, unknown> = {}) {
  return {
    id, repo_id: repoId, title, description: "", status: "in_progress", priority: "normal", claimed_by: "alice",
    author_subject: "alice", created_at: "2026-10-06T08:00:00Z", updated_at: "2026-10-06T08:00:00Z", skill_tags: [], ...extra,
  };
}

test("a waiting task shows the wait and continues now; a task that does not wait shows nothing", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  let resumed = false;
  const resumeRequests: string[] = [];
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks` && request.method() === "GET") {
      await route.fulfill({ json: [
        task(waitingId, "Waits for the model", resumed ? {} : {
          model_limit_wait: { deployment: "mock-model", deployment_id: "c0764dda-2304-4af2-b798-987f1c43d428", limit_source: "provider_header", resumes_at: "2026-10-06T08:23:20Z", waited_seconds: 5400, limit_seconds: 172800 },
        }),
        task(plainId, "Does not wait"),
      ] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${waitingId}/resume-wait` && request.method() === "POST") {
      resumeRequests.push(url.pathname);
      resumed = true;
      await route.fulfill({ json: { retries_resumed: 1, pauses_lifted: 1 } });
    } else if (url.pathname === `/repos/${repoId}/agent-runs`) {
      await route.fulfill({ json: [{ id: "run-child", repo_id: repoId, agent_task_id: waitingId, subject: "alice", token_kind: "human", harness: "managed", status: "running", created_at: "2026-10-06T08:00:00Z", updated_at: "2026-10-06T08:00:00Z" }] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${waitingId}/attempts`) {
      const attempt = (id: string, parent: string | null, extra: Record<string, unknown>) => ({
        id, parent_run_id: parent, status: "failed", outcome: null, summary: null, profile_id: "p", profile_version: 1, model_id: "m",
        created_at: "2026-10-06T08:00:00Z", finished_at: null, failure: null, lesson: null, events: [], after_model_limit_wait: false, ...extra,
      });
      await route.fulfill({ json: { task_id: waitingId, chains: [[
        attempt("run-limit", null, { failure: { class: "provider_unavailable", data: {} } }),
        attempt("run-child", "run-limit", { status: "running", after_model_limit_wait: true }),
        attempt("run-retry", "run-child", { failure: { class: "test_failed", data: {} } }),
      ]] } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/tasks`);

  const waitingRow = page.getByRole("listitem").filter({ hasText: "Waits for the model" });
  const plainRow = page.getByRole("listitem").filter({ hasText: "Does not wait" });
  await expect(waitingRow.getByRole("status")).toContainText("mock-model");
  await expect(waitingRow.getByRole("status")).toContainText("08:23 UTC");
  await expect(waitingRow.getByRole("status")).toContainText("1.5 h of 48 h");
  await expect(plainRow.getByRole("status")).toHaveCount(0);
  await expect(plainRow).not.toContainText("0 min");

  await waitingRow.getByText("Attempts", { exact: true }).click();
  const attempts = page.getByRole("listitem").filter({ hasText: "continuation after the wait" });
  await expect(attempts).toHaveCount(1);
  await expect(attempts).toContainText("running");
  await page.keyboard.press("Escape");

  await waitingRow.getByRole("button", { name: "Continue now" }).click();
  await expect(waitingRow.getByRole("status")).toHaveCount(0);
  expect(resumeRequests).toHaveLength(1);
});

// Live check of 4.3 (2026-10-06): the wait had ended by itself when "Continue now" was pressed, the server answered 409 "the task
// does not wait", and the page showed it as an error and kept the stale line. A wait that ended is not an error.
function mockTasks(page: import("@playwright/test").Page, state: { waiting: boolean; resumeStatus?: number; reads: number }) {
  const waiting = {
    model_limit_wait: { deployment: "mock-model", deployment_id: "c0764dda-2304-4af2-b798-987f1c43d428", limit_source: "provider_header", resumes_at: "2026-10-06T09:44:32Z", waited_seconds: 90, limit_seconds: 172800 },
  };
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks` && request.method() === "GET") {
      state.reads += 1;
      await route.fulfill({ json: [task(waitingId, "Waits for the model", state.waiting ? waiting : {})] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${waitingId}/resume-wait` && request.method() === "POST") {
      state.waiting = false;
      await route.fulfill({ status: state.resumeStatus ?? 200, json: state.resumeStatus === 409 ? { error: "the task does not wait for a model limit" } : { retries_resumed: 1, pauses_lifted: 1 } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  return Promise.all([page.route("**/api/**", fulfillApi), page.route("https://127.0.0.1:8080/**", fulfillApi)]);
}

async function signedIn(page: import("@playwright/test").Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
}

test("\"Continue now\" after the wait has already ended is not an error and removes the stale line", async ({ page }) => {
  await signedIn(page);
  const state = { waiting: true, resumeStatus: 409, reads: 0 };
  await mockTasks(page, state);
  await page.goto(`/repos/${repoId}/tasks`);
  const row = page.getByRole("listitem").filter({ hasText: "Waits for the model" });
  await expect(row.getByRole("status")).toBeVisible();

  await row.getByRole("button", { name: "Continue now" }).click();

  await expect(row.getByRole("status")).toHaveCount(0);
  await expect(page.getByText("HTTP 409")).toHaveCount(0);
  await expect(page.getByText("does not wait")).toHaveCount(0);
});

test("a wait that ends by itself disappears from the page without any click", async ({ page }) => {
  await signedIn(page);
  await page.clock.install();
  const state = { waiting: true, reads: 0 };
  await mockTasks(page, state);
  await page.goto(`/repos/${repoId}/tasks`);
  const row = page.getByRole("listitem").filter({ hasText: "Waits for the model" });
  await expect(row.getByRole("status")).toBeVisible();

  state.waiting = false;
  await page.clock.runFor(16_000);

  await expect(row.getByRole("status")).toHaveCount(0);
  expect(state.reads).toBeGreaterThan(1);
});
