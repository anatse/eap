import { test, expect, type Route } from "@playwright/test";

process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
const API_BASE = "https://127.0.0.1:8080";

// SDEL L4 (REQ-ECU-001): the Execution Control card shows the durable execution state and the Owner Action, and only a
// re-read after the action changes what is on screen. The API is intercepted so the assertions are about the real DOM.
const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const changeId = "fcfcba49-cbb7-4d66-9cad-48abb0f382db";

const task = (n: number, status: string, execution: string, effective: string) => ({
  id: `00000000-0000-4000-8000-00000000030${n}`,
  title: `Implement OpenSpec task ${n}`,
  status,
  claimed_by: null,
  merge_request_id: null,
  description: "",
  blocked_reason: status === "blocked" ? "dependencies" : null,
  product_process_execution_id: null,
  execution_release: execution,
  effective_execution_release: effective,
});

const heldView = {
  id: changeId,
  repo_id: repoId,
  spec_change_id: "00000000-0000-4000-8000-000000000999",
  kind: "spec",
  status: "IN_PROGRESS",
  execution_release: "held",
  execution_release_at: "2026-12-08T08:48:35Z",
  execution_release_by: "owner",
  execution_release_reason: "adoption default hold",
  tasks: [task(1, "open", "released", "held"), task(2, "blocked", "released", "held")],
  task_dependencies: [],
  runs: [],
  artifacts: [],
  merge_requests: [],
  checkpoints: [],
  conversations: [],
  blockers: [{ kind: "execution", id: changeId, reason: "the change is held", run_id: null, waiting_on: "person", next_action: "Release execution" }],
  usage: { attempts: 0, input_tokens: null, output_tokens: null, reported_cost_micros: null, input_tokens_reported: false, output_tokens_reported: false, cost_reported: false },
  checks: [],
  dev_evidence: [],
};

const releasedView = { ...heldView, execution_release: "released", execution_release_reason: null, tasks: [task(1, "open", "released", "released"), task(2, "blocked", "released", "released")], blockers: [] };

async function setup(page: import("@playwright/test").Page, options: { view: typeof heldView; releaseStatus?: number }) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
    localStorage.setItem("platform.language", "en");
  });
  let view = options.view;
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/changes/${changeId}/view`) return route.fulfill({ json: view });
    if (url.pathname === `/repos/${repoId}/changes/${changeId}/release-explanation`) {
      return route.fulfill({ json: { repository_change_id: changeId, status: "IN_PROGRESS", merged: false, merge_requests: [], commits: [], executions: [] } });
    }
    if (url.pathname === `/repos/${repoId}/repository-changes/${changeId}/execution-release` && route.request().method() === "POST") {
      const status = options.releaseStatus ?? 200;
      if (status === 200) view = releasedView;
      return route.fulfill({ status, json: status === 200 ? { repository_change_id: changeId, released_tasks: 2 } : { error: "only a person may release execution" } });
    }
    if (url.pathname === `/repos/${repoId}`) return route.fulfill({ json: { id: repoId, path: "demo/product" } });
    if (url.pathname === "/users") return route.fulfill({ json: { items: [], has_more: false } });
    return route.fulfill({ json: [] });
  };
  await page.route("**/api/**", fulfillApi);
  await page.route(`${API_BASE}/**`, fulfillApi);
  page.on("dialog", (dialog) => void dialog.accept());
}

test("a held change shows its reason and the Owner release action, and the release updates the state", async ({ page }) => {
  await setup(page, { view: heldView });
  await page.goto(`/repos/${repoId}/changes/${changeId}/view`);
  const card = page.getByTestId("execution-control");
  await expect(card).toBeVisible();
  await expect(page.getByTestId("execution-control-state")).toHaveText("held");
  await expect(page.getByTestId("execution-control-reason")).toContainText("adoption default hold");
  await expect(page.getByTestId("execution-control-owner-actions")).toContainText("Release execution");
  await expect(page.getByTestId("execution-control-warning")).toContainText("automatic dispatch");
  const release = page.getByTestId("execution-control-release");
  await expect(release).toBeVisible();
  await card.screenshot({ path: "test-results/execution-control-held.png" });
  await release.click();
  await expect(page.getByTestId("execution-control-state")).toHaveText("released");
  await expect(page.getByTestId("execution-control-release")).toHaveCount(0);
  await card.screenshot({ path: "test-results/execution-control-released.png" });
});

test("a refused release keeps the state and shows the error, never a false released", async ({ page }) => {
  await setup(page, { view: heldView, releaseStatus: 403 });
  await page.goto(`/repos/${repoId}/changes/${changeId}/view`);
  await page.getByTestId("execution-control-release").click();
  await expect(page.getByTestId("execution-control-error")).toBeVisible();
  await expect(page.getByTestId("execution-control-state")).toHaveText("held");
});
