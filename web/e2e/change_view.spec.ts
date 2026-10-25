import { test, expect, type Route } from "@playwright/test";

process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
const API_BASE = "https://127.0.0.1:8080";

// The change page keeps what decides things (blockers, figures, acceptance) on the first screen and the long lists in tabs. The API is intercepted.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const changeId = "f4dbeb66-bae4-446f-9123-85d9e56a5356";
const task = (n: number, status: string, extra: Record<string, unknown> = {}) => ({
  id: `00000000-0000-4000-8000-00000000010${n}`,
  title: `Implement OpenSpec task ${n}`,
  status,
  claimed_by: null,
  merge_request_id: null,
  description: "",
  blocked_reason: null,
  product_process_execution_id: null,
  ...extra,
});
const view = {
  id: changeId,
  repo_id: repoId,
  spec_change_id: null,
  kind: "spec",
  status: "IN_PROGRESS",
  tasks: [task(1, "done"), task(2, "done"), task(3, "done"), task(4, "blocked", { blocked_reason: "waits for dependencies" }), task(5, "in_progress")],
  task_dependencies: [],
  runs: [1, 2, 3].map((n) => ({ id: `00000000-0000-4000-8000-00000000020${n}`, agent_task_id: null, parent_run_id: null, status: "completed", harness: "claude", model_id: "claude-sonnet-5-5", input_tokens: null, output_tokens: null, reported_cost_micros: null, usage_source: null })),
  artifacts: [{ id: "a1", agent_task_id: null, commit_sha: "2c04213d5dab7a52902ce04c44cfff92072357cc", merge_request_id: "mr1", action: "merge" }],
  merge_requests: [{ id: "mr1", title: "context-fabric 2.1: deterministic layer", status: "merged", target_branch: "master", source_branch: "agent/claude/cf-2-1", merge_commit_oid: "812c2563aaaa" }],
  checkpoints: [{ id: "cp1", run_id: "00000000-0000-4000-8000-000000000201", task_id: "t", state: "published", manifest_hash: "ff7a2a89b28cab6aa7c280520e8ff30652696e8d", created_at: "2026-10-25T10:56:40Z" }],
  conversations: [],
  blockers: [{ kind: "task", id: "00000000-0000-4000-8000-000000000104", reason: "task is blocked: dependencies", run_id: null, waiting_on: "person", next_action: "Look at why the task is blocked" }],
  usage: { attempts: 3, input_tokens: null, output_tokens: null, reported_cost_micros: null, input_tokens_reported: false, output_tokens_reported: false, cost_reported: false },
  checks: [1, 2, 3].map((n) => ({ id: `c${n}`, sha: "2c04213d5dab7a52902ce04c44cfff92072357cc", context: "architecture/conformance", status: "completed", conclusion: "success", target_url: null })),
  dev_evidence: [{ id: "dev1", execution_plan_id: "p", environment: "dev", status: "verified", desired_versions: {}, actual_versions: {}, desired_parameters: {}, evidence: {} }],
};

async function setup(page: import("@playwright/test").Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
    localStorage.setItem("platform.language", "en");
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/changes/${changeId}/view`) await route.fulfill({ json: view });
    else if (url.pathname === `/repos/${repoId}`) await route.fulfill({ json: { id: repoId, path: "demo/product" } });
    else if (url.pathname === "/users") await route.fulfill({ json: { items: [], has_more: false } });
    else await route.fulfill({ json: [] });
  };
  await page.route("**/api/**", fulfillApi);
  await page.route(`${API_BASE}/**`, fulfillApi);
}

test("blockers, figures and acceptance are on the first screen; lists are in tabs", async ({ page }) => {
  await setup(page);
  await page.goto(`/repos/${repoId}/changes/${changeId}/view`);

  await expect(page.getByRole("heading", { name: "Change f4dbeb66" })).toBeVisible();
  await expect(page.getByTestId("blockers")).toContainText("waiting for: человека");
  const tiles = page.getByTestId("change-tiles");
  await expect(tiles).toContainText("5");
  await expect(tiles).toContainText("3 done · 1 blocked · 1 in progress");
  // Tokens nobody reported are said to be unknown, not shown as zero.
  await expect(tiles).toContainText("not reported");
  await expect(page.getByTestId("acceptance")).toContainText("2c04213");
  await expect(page.getByRole("button", { name: "Confirm acceptance of this version" })).toBeEnabled();

  // The first screen shows what needs someone; the finished tasks are on the tasks tab, folded.
  const preview = page.getByTestId("tasks-preview");
  await expect(preview.getByTestId("task-row")).toHaveCount(2);
  await page.getByTestId("change-tab-tasks").click();
  await expect(page).toHaveURL(/tab=tasks/);
  await expect(page.getByTestId("open-tasks").getByTestId("task-row").first()).toContainText("blocked");
  await expect(page.getByTestId("done-tasks")).toContainText("Done · 3");
  await page.getByTestId("done-tasks").getByText("Done · 3").click();
  await expect(page.getByTestId("done-tasks").getByTestId("task-row")).toHaveCount(3);

  await page.getByTestId("change-tab-runs").click();
  await expect(page.getByRole("row")).toHaveCount(4);
  await page.getByTestId("change-tab-mr").click();
  await expect(page.getByText("context-fabric 2.1: deterministic layer")).toBeVisible();
  await expect(page.getByText("success × 3")).toBeVisible();
  await page.getByTestId("change-tab-checkpoints").click();
  await expect(page.getByText("ff7a2a89b28cab6a")).toBeVisible();
  await page.getByTestId("change-tab-conversation").click();
  await expect(page.getByText("No conversation is linked to this change.")).toBeVisible();
});

test("a link to a Dev session lands on the tab that lists it", async ({ page }) => {
  await setup(page);
  await page.goto(`/repos/${repoId}/changes/${changeId}/view#dev-evidence-dev1`);
  await expect(page.getByTestId("change-tab-mr")).toHaveAttribute("aria-current", "page");
  await expect(page.locator("#dev-evidence-dev1")).toBeVisible();
});
