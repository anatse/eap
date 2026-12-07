import { test, expect, type Page } from "@playwright/test";

// REQ-MAR-021 / S2 AC-12: the continuation state is a durable projection.
// These tests mock the existing REST surface (no real Keycloak/backend) and
// assert that the page derives every state from run events + the run list,
// not from an approval POST response, and that a refresh keeps it.

const REPO = "11111111-1111-1111-1111-111111111111";
const RUN = "22222222-2222-2222-2222-222222222222";
const CHILD = "33333333-3333-3333-3333-333333333333";

type Scenario = {
  name: string;
  approved: boolean;
  event?: { status: string; reason?: string } | null;
  childStatus?: string;
};

const run = (overrides: Record<string, unknown> = {}) => ({
  id: RUN,
  repo_id: REPO,
  subject: "s2-agent",
  token_kind: "agent",
  harness: "managed",
  status: "waiting_human",
  created_at: "2026-12-07T00:00:00Z",
  ...overrides,
});

const evaluation = (approved: boolean) => ({
  id: "44444444-4444-4444-4444-444444444444",
  agent_run_id: RUN,
  action: "propose_file_change",
  verdict: "human_gate",
  policy_version: "v1",
  risk_class: "HIGH",
  facts: {},
  decision: {},
  reason: "the run risk policy requires human approval",
  requested_paths: ["src/lib.rs"],
  facts_hash: "hash",
  created_at: "2026-12-07T00:00:00Z",
  approval_id: approved ? "55555555-5555-5555-5555-555555555555" : null,
  approved_by: approved ? "demo" : null,
  approved_at: approved ? "2026-12-07T00:01:00Z" : null,
});

async function mock(page: Page, scenario: Scenario) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 3_600_000));
  });
  await page.route("http://127.0.0.1:8080/repos/**", (route) => route.fulfill({ json: [] }));
  await page.route("http://127.0.0.1:8080/me", (route) => route.fulfill({ json: { subject: "demo", display_name: "Demo", realm_roles: [] } }));
  await page.route("http://127.0.0.1:8080/users", (route) => route.fulfill({ json: [] }));
  await page.route(`http://127.0.0.1:8080/repos/${REPO}`, (route) => route.fulfill({ json: { id: REPO, path: "demo/repo", name: "demo/repo" } }));
  await page.route(`http://127.0.0.1:8080/repos/${REPO}/agent-activity**`, (route) => route.fulfill({ json: [] }));
  const runs = [run(), ...(scenario.childStatus ? [run({ id: CHILD, parent_run_id: RUN, status: scenario.childStatus, created_at: "2026-12-07T00:02:00Z" })] : [])];
  await page.route(`http://127.0.0.1:8080/repos/${REPO}/agent-runs**`, (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith("/agent-runs")) return route.fulfill({ json: runs });
    if (url.pathname.endsWith(`/agent-runs/${RUN}`)) return route.fulfill({ json: run() });
    if (url.pathname.endsWith(`/agent-runs/${RUN}/feedback`)) return route.fulfill({ json: [] });
    if (url.pathname.endsWith(`/agent-runs/${RUN}/policy-evaluations`)) return route.fulfill({ json: [evaluation(scenario.approved)] });
    if (url.pathname.endsWith(`/agent-runs/${RUN}/events`)) {
      return route.fulfill({
        json: scenario.event
          ? [{ seq: 1, event: "approval_continuation", data: scenario.event, recorded_at: "2026-12-07T00:03:00Z" }]
          : [],
      });
    }
    return route.fulfill({ json: [] });
  });
}

const open = async (page: Page) => {
  await page.goto(`/repos/${REPO}/agent-activity?run=${RUN}`);
  await expect(page.getByTestId("pending-human-action")).toBeVisible();
};

test.describe("S2 continuation projection", () => {
  test.use({ baseURL: "http://127.0.0.1:5176" });

  test("pending approval shows the human action and the approval button", async ({ page }) => {
    await mock(page, { name: "pending", approved: false });
    await open(page);
    await expect(page.getByTestId("pending-human-action").getByText("the run risk policy requires human approval")).toBeVisible();
    await expect(page.getByRole("button", { name: "Approve" })).toBeVisible();
    await expect(page.getByTestId("approval-continuation")).toHaveCount(0);
  });

  test("approval recorded has no repeat approval button", async ({ page }) => {
    await mock(page, { name: "approved", approved: true });
    await open(page);
    await expect(page.getByTestId("policy-approval-recorded")).toBeVisible();
    await expect(page.getByText("Approval recorded; the continuation is being prepared.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);
  });

  test("requested, started, blocked and failed come from durable events", async ({ page }) => {
    await mock(page, { name: "requested", approved: true, event: { status: "requested" } });
    await open(page);
    await expect(page.getByText("Continuation requested from the last compatible checkpoint.")).toBeVisible();
    await page.reload();
    await expect(page.getByText("Continuation requested from the last compatible checkpoint.")).toBeVisible();

    await mock(page, { name: "started", approved: true, event: { status: "started" }, childStatus: "running" });
    await page.reload();
    await expect(page.getByText("Continuation run started.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Open continuation run" })).toBeVisible();

    await mock(page, { name: "blocked", approved: true, event: { status: "blocked", reason: "deployment token budget does not allow continuation" } });
    await page.reload();
    await expect(page.getByText("Continuation is blocked.")).toBeVisible();
    await expect(page.getByText("deployment token budget does not allow continuation")).toBeVisible();
    await expect(page.getByText("Fix the reason above, or start a new run when appropriate.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);

    await mock(page, { name: "failed", approved: true, event: { status: "started" }, childStatus: "failed" });
    await page.reload();
    await expect(page.getByText("The continuation run did not finish successfully.")).toBeVisible();
  });
});
