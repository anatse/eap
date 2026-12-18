import { test, expect, type Route } from "@playwright/test";

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const changeId = "fc9f34c0-2dfa-4386-944c-2173d8269a44";
const sourceSha = "6371cb19c4c030de2963cd2098f14262b5e67923";
const contentSha = "8f".repeat(32);

test("starts a product process from a change and shows its pinned execution", async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem("platform.language", "en");
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  let execution: Record<string, unknown> | null = null;
  let postedKey: string | undefined;
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/changes/${changeId}/view`) {
      await route.fulfill({ json: {
        id: changeId,
        repo_id: repoId,
        spec_change_id: null,
        kind: "operations",
        status: "IN_PROGRESS",
        tasks: [],
        task_dependencies: [],
        runs: [],
        artifacts: [],
        merge_requests: [],
        checkpoints: [],
        conversations: [],
        blockers: [],
        usage: { attempts: 0, input_tokens: null, output_tokens: null, reported_cost_micros: null, input_tokens_reported: false, output_tokens_reported: false, cost_reported: false },
        checks: [],
        required_scenario_checks: [],
        dev_evidence: [],
        // The change view's acceptance block (CAG) reads these required
        // fields; an older mock omitting them crashed the whole page.
        required_scenario_checks: [],
        required_scenarios: [],
      } });
    } else if (url.pathname.endsWith(`/repos/${repoId}/product-processes`)) {
      await route.fulfill({ json: [{
        slug: "ai-product-lifecycle",
        schema_version: 1,
        source_sha: sourceSha,
        content_sha: contentSha,
        document: { schema_version: 1, slug: "ai-product-lifecycle", name: "AI product lifecycle", entry_stage: "problem", stages: [], transitions: [] },
      }] });
    } else if (url.pathname === `/repos/${repoId}/changes/${changeId}/product-process-executions` && request.method() === "POST") {
      const body = request.postDataJSON() as { process_slug: string; idempotency_key: string };
      postedKey = body.idempotency_key;
      execution = {
        id: "c3b2df18-9811-4e90-9e4d-65c5361973db",
        repo_id: repoId,
        repository_change_id: changeId,
        process_slug: body.process_slug,
        definition_sha: sourceSha,
        content_sha: contentSha,
        schema_version: 1,
        execution_mode: "observation",
        definition: { schema_version: 1, slug: "ai-product-lifecycle", name: "AI product lifecycle", entry_stage: "problem", stages: [], transitions: [] },
        current_stage_id: "problem",
        status: "active",
        revision: 0,
        started_by: "alice",
        created_at: "2026-10-04T16:00:00Z",
        git_source_sha: null,
        git_change_slug: null,
        conversation_session_id: null,
        source_conversation_session_id: null,
        explore_task_id: null,
        resolved_profile_id: null,
        resolved_profile_version: null,
        resolved_skillsets: [],
        phase_invocations: [{
          id: "phase-main",
          stage_id: "problem",
          visit_number: 1,
          phase: "main",
          phase_order: 1,
          attempt_number: 1,
          status: "succeeded",
          resolved_profile_id: "explore-worker",
          resolved_profile_version: 4,
          resolved_skillsets: [],
          input: { task: "Investigate the process" },
          result: { outcome: "verified", summary: "phase-result-sentinel", checkpoint: "checkpoint-sha-sentinel" },
          agent_task_id: "phase-task-1",
          agent_run_id: "phase-run-1",
          reason: "phase completed",
          started_at: "2026-10-04T16:00:01Z",
          finished_at: "2026-10-04T16:01:00Z",
          created_at: "2026-10-04T16:00:00Z",
          updated_at: "2026-10-04T16:01:00Z",
        }],
        discovery_results: [],
        delivery_stages: [{
          stage_id: "coding",
          adapter: "managed_coding_chain",
          state: "unknown",
          reason: "terminal attempts have no linked merge-request evidence",
          tasks: [{ id: "task-1", title: "Implement lifecycle", status: "done" }],
          attempts: [{ id: "run-child", task_id: "task-1", parent_run_id: "run-parent", status: "completed", outcome: "implemented", summary: "done", failure_class: null, created_at: "2026-10-04T16:00:00Z" }],
          checkpoints: [{ id: "checkpoint-1", run_id: "run-child", task_id: "task-1", state: "PUBLISHED", manifest_hash: "manifest-sha", created_at: "2026-10-04T16:00:00Z" }],
          artifacts: [{ id: "artifact-1", task_id: "task-1", commit_sha: sourceSha, merge_request_id: null, action: "propose_file_change" }],
          checks: [],
          dev_verifications: [],
          visits: [{ visit_number: 1, event_number: 1, event_type: "entered", from_state: null, state: "unknown", reason: "terminal attempts have no linked merge-request evidence", source_kind: "attempt", source_ref: "run-child", occurred_at: "2026-10-04T16:00:00Z" }],
        }],
        history: [],
      };
      await route.fulfill({ status: 201, json: execution });
    } else if (url.pathname === `/repos/${repoId}/changes/${changeId}/product-process-executions`) {
      await route.fulfill({ json: execution ? [execution] : [] });
    } else if (url.pathname === `/repos/${repoId}/changes/${changeId}/release-explanation`) {
      // The "why this change is merged" block reads `executions`; an unmocked `[]` made the whole page throw.
      await route.fulfill({ json: { repository_change_id: changeId, status: "IN_PROGRESS", merged: false, merge_requests: [], commits: [], executions: [] } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  // The shared Vite dev server can be configured either with its same-origin
  // `/api` proxy or a direct backend URL. Intercept both without restarting it.
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/changes/${changeId}/view`);
  await expect(page.getByText("Product process execution", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Start" })).toBeVisible();
  await page.getByRole("button", { name: "Start" }).click();
  await expect(page.getByText("Execution ID:")).toBeVisible();
  await expect(page.getByText("c3b2df18-9811-4e90-9e4d-65c5361973db")).toBeVisible();
  await expect(page.getByText(`Pinned definition: ${sourceSha} · ${contentSha}`)).toBeVisible();
  await expect(page.getByRole("region", { name: "main invocation problem visit 1" })).toContainText("phase-result-sentinel");
  await expect(page.getByRole("region", { name: "main invocation problem visit 1" })).toContainText("checkpoint-sha-sentinel");
  await expect(page.getByRole("region", { name: "Delivery coding" })).toContainText("unknown");
  await expect(page.getByRole("link", { name: /run-child/ })).toHaveAttribute("href", `/repos/${repoId}/agent-activity?run=run-child`);
  await expect(page.getByText("manifest-sha")).toBeVisible();
  await expect(page.getByText(/История посещений/)).toBeVisible();
  expect(postedKey).toBeTruthy();
});
