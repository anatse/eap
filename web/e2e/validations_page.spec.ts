import { test, expect, type Route } from "@playwright/test";

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const finishedId = "3535f990-c640-4b89-9e14-06b0ad7e331b";
const runningId = "5a1c0d7e-2f4b-4c1e-9a55-0d7a3b6c9e11";

const base = {
  implementation_sha: "4ca7a24a0216c5da60767b03eb0e9806ac58f764",
  agent_run_id: null,
  runner: "local",
  current_task_id: null,
  deadline_at: null,
};

test("the validation page lists executions and opens a log with per-task results and no credential", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/validation-executions`) {
      await route.fulfill({ json: [
        { ...base, execution_id: runningId, status: "running", stage: "running", created_at: "2026-11-13T09:00:00Z", started_at: "2026-11-13T09:00:01Z", finished_at: null },
        { ...base, execution_id: finishedId, status: "failed", stage: "terminal", created_at: "2026-11-13T08:00:29Z", started_at: "2026-11-13T08:00:30Z", finished_at: "2026-11-13T08:19:28Z" },
      ] });
    } else if (url.pathname === `/repos/${repoId}/validation-executions/${finishedId}`) {
      await route.fulfill({ json: {
        ...base, execution_id: finishedId, status: "failed", stage: "terminal", created_at: "2026-11-13T08:00:29Z", started_at: "2026-11-13T08:00:30Z", finished_at: "2026-11-13T08:19:28Z",
        logs: "fetch https://[REDACTED]@host/repo.git\nTASK_RESULT id=acceptance-link type=test status=started ts=1\nTASK_RESULT id=acceptance-link type=test status=success ts=2\nTASK_RESULT id=rust-workspace type=test status=started ts=2\nTASK_RESULT id=rust-workspace type=test status=failure ts=9\nerror: test failed\n",
        logs_truncated: false,
      } });
    } else if (url.pathname === `/repos/${repoId}`) {
      await route.fulfill({ json: { id: repoId, path: "platform", name: "platform", default_branch: "master", visibility: "private" } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/validations`);

  const rows = page.getByTestId("validation-row");
  await expect(rows).toHaveCount(2);
  await expect(rows.first()).toContainText("Running");
  await expect(rows.nth(1)).toContainText("Failed");

  await rows.nth(1).getByRole("button").click();
  const tasks = page.getByTestId("validation-task");
  await expect(tasks).toHaveCount(2);
  await expect(tasks.nth(0)).toContainText("acceptance-link");
  await expect(tasks.nth(0)).toContainText("passed");
  await expect(tasks.nth(1)).toContainText("rust-workspace");
  await expect(tasks.nth(1)).toContainText("failed");
  const log = page.getByTestId("validation-log");
  await expect(log).toContainText("error: test failed");
  await expect(log).not.toContainText("pat_");
});

test("a repository with no validation says so", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/validation-executions`) await route.fulfill({ json: [] });
    else if (url.pathname === "/users") await route.fulfill({ json: { items: [], has_more: false } });
    else if (url.pathname === `/repos/${repoId}`) await route.fulfill({ json: { id: repoId, path: "platform", name: "platform", default_branch: "master", visibility: "private" } });
    else await route.fulfill({ json: [] });
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/validations`);

  await expect(page.getByText("No validation has run in this repository yet.")).toBeVisible();
});

test("a running execution can be cancelled and the page shows it is stopping", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  let status = "running";
  const cancelCalls: string[] = [];
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/validation-executions/${runningId}/cancel` && request.method() === "POST") {
      cancelCalls.push(url.pathname);
      status = "cancelling";
      await route.fulfill({ json: { execution_id: runningId, status } });
    } else if (url.pathname === `/repos/${repoId}/validation-executions`) {
      await route.fulfill({ json: [{ ...base, execution_id: runningId, status, stage: "running", created_at: "2026-11-13T09:00:00Z", started_at: "2026-11-13T09:00:01Z", finished_at: null }] });
    } else if (url.pathname === `/repos/${repoId}/validation-executions/${runningId}`) {
      await route.fulfill({ json: { ...base, execution_id: runningId, status, stage: "running", created_at: "2026-11-13T09:00:00Z", started_at: "2026-11-13T09:00:01Z", finished_at: null, logs: "", logs_truncated: false } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else if (url.pathname === `/repos/${repoId}`) {
      await route.fulfill({ json: { id: repoId, path: "platform", name: "platform", default_branch: "master", visibility: "private" } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/validations`);
  await page.getByTestId("validation-row").getByRole("button").first().click();
  await page.getByRole("button", { name: "Cancel" }).click();

  await expect(page.getByRole("button", { name: "Stopping…" })).toBeDisabled();
  expect(cancelCalls).toHaveLength(1);
});

test("a merge request lists the validations of its own commits on its builds tab", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const mrId = "765e984b-6784-405e-821a-12b693f12136";
  const sha = "84666d161ad351146527c6a0d131a170e9a38aff";
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/merge-requests/${mrId}/validation-executions`) {
      await route.fulfill({ json: [{ ...base, implementation_sha: sha, execution_id: runningId, status: "cancelled", stage: "terminal", created_at: "2026-11-13T10:46:18Z", started_at: "2026-11-13T10:46:19Z", finished_at: "2026-11-13T10:50:13Z" }] });
    } else if (url.pathname === `/repos/${repoId}/merge-requests/${mrId}`) {
      await route.fulfill({ json: {
        id: mrId, target_repo_id: repoId, target_branch: "master", source_repo_id: repoId, source_branch: "agent/claude/validation-cancel", title: "feat(validation): cancel", description: "",
        author_subject: "alice", status: "merged", is_draft: false, created_at: "2026-11-13T10:46:12Z", updated_at: "2026-11-13T10:50:13Z", merged_at: "2026-11-13T10:50:13Z",
        mergeability: { status: "UNKNOWN", conflicting_paths: [], gate_reasons: [], blocked_by_base: null }, stacked_on: null, children: [],
      } });
    } else if (url.pathname === `/repos/${repoId}/merge-requests/${mrId}/requested-reviewers`) {
      await route.fulfill({ json: { subjects: [] } });
    } else if (url.pathname === `/repos/${repoId}/merge-requests/${mrId}/diff`) {
      await route.fulfill({ json: { target_oid: sha, source_oid: sha, files: [], truncated: false } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else if (url.pathname === `/repos/${repoId}`) {
      await route.fulfill({ json: { id: repoId, path: "platform", name: "platform", default_branch: "master", visibility: "private" } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/merge-requests/${mrId}`);
  await page.getByRole("tab", { name: /Builds|Checks/ }).click();

  const rows = page.getByTestId("mr-validation-row");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText("Cancelled");
  await expect(rows.first()).toContainText("84666d161");
});

test("a running execution shows its current task and the log so far, and the log grows", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  let reads = 0;
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    const running = { ...base, execution_id: runningId, status: "running", stage: "running", current_task_id: "rust-workspace", created_at: "2026-11-13T09:00:00Z", started_at: "2026-11-13T09:00:01Z", finished_at: null };
    if (url.pathname === `/repos/${repoId}/validation-executions`) {
      await route.fulfill({ json: [running] });
    } else if (url.pathname === `/repos/${repoId}/validation-executions/${runningId}`) {
      reads += 1;
      const logs = "TASK_RESULT id=acceptance-link type=test status=started ts=1\nTASK_RESULT id=acceptance-link type=test status=success ts=2\nTASK_RESULT id=rust-workspace type=test status=started ts=3\n" + (reads > 1 ? "compiling agentgw\n" : "compiling metadata\n");
      await route.fulfill({ json: { ...running, logs, logs_truncated: false } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else if (url.pathname === `/repos/${repoId}`) {
      await route.fulfill({ json: { id: repoId, path: "platform", name: "platform", default_branch: "master", visibility: "private" } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/validations`);
  await page.getByTestId("validation-row").getByRole("button").first().click();

  await expect(page.getByText("rust-workspace").first()).toBeVisible();
  await expect(page.getByTestId("validation-log")).toContainText("compiling metadata");
  await expect(page.getByTestId("validation-log")).toContainText("compiling agentgw", { timeout: 15_000 });
});
