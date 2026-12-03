import { test, expect } from "@playwright/test";

const orgId = "00000000-0000-4000-8000-000000000101";
const deploymentId = "00000000-0000-4000-8000-000000000102";
const runId = "00000000-0000-4000-8000-000000000103";
const repoId = "00000000-0000-4000-8000-000000000104";

for (const language of ["ru", "en"] as const) {
  test(`Models renders separate shadow statuses, both counts and run scope (${language})`, async ({ page }) => {
    await page.addInitScript((lang) => {
      sessionStorage.setItem("access_token", "fixture-token");
      sessionStorage.setItem("access_token_expires_at", String(Date.now() + 3600_000));
      localStorage.setItem("platform.language", lang);
    }, language);
    const counts = { match: 1, mismatch: 2, worker_not_reported: 3, not_comparable: 4, pending: 5 };
    const issue = {
      id: "mismatch-row", deployment_catalog_entity_id: deploymentId, repo_id: repoId, agent_run_id: runId, request_key: "worker-key",
      comparison: "mismatch", gateway_outcome: "success", observed_input_tokens: 31, observed_output_tokens: 5,
      worker_input_tokens: 30, worker_output_tokens: 7, observed_at: "2026-10-16T12:00:00Z", compared_at: "2026-10-16T12:00:01Z",
    };
    let fail = false;
    const requests: string[] = [];
    await page.route(/(?:\/api\/|https?:\/\/127\.0\.0\.1:8080\/)/, async (route) => {
      const path = new URL(route.request().url()).pathname.replace(/^\/api/, "");
      let body: unknown = {};
      if (path === "/me") body = { sub: "fixture", display_name: "Fixture admin", realm_roles: [] };
      else if (path === "/users") body = { items: [], has_more: false };
      else if (path === "/users/pat-identities" || path === "/repos" || path.endsWith("/descendants") || path.endsWith("/model-catalog-secrets")) body = [];
      else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Shadow UI", slug: "shadow-ui", path: "/shadow-ui", kind: "ORGANIZATION" };
      else if (path === `/orgs/${orgId}/model-catalog`) body = [{
        id: deploymentId, org_id: orgId, kind: "deployment", slug: "shadow-deployment", version: 1,
        body: { model_id: "fixture-model", provider: "fixture-provider", gateway_mode: "shadow", enabled: true },
        created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-16T12:00:00Z",
      }];
      else if (path.endsWith("/gateway-observations")) {
        requests.push(path);
        if (fail) { await route.fulfill({ status: 403, json: { message: "forbidden" } }); return; }
        body = path.startsWith("/repos/") ? { counts: { ...counts, mismatch: 1 }, recent_issues: [issue] } : {
          counts,
          recent_issues: [issue, { ...issue, id: "missing-row", comparison: "worker_not_reported", request_key: "missing-report-key", worker_input_tokens: null, worker_output_tokens: null }],
        };
      } else if (path.endsWith("/gateway-key")) body = { status: "ready", key: "none", blocks_calls: false };
      else if (path.endsWith("/verification") || path.endsWith("/propose-admission") || path.endsWith("/coding-admission")) body = null;
      else if (path.endsWith("/budget")) body = { status: "disabled", unknown_events: 0 };
      await route.fulfill({ json: body });
    });
    // The browser loads the real Models page and production component; only HTTP responses are fixtures.
    await page.goto(`/orgs/${orgId}/models?view=models`);
    const block = page.getByTestId("gateway-observations");
    await expect(block.getByRole("heading", { name: language === "ru" ? "Сверка shadow" : "Shadow reconciliation" })).toBeVisible();
    for (const [status, count] of Object.entries(counts)) {
      await expect(block.getByTestId(`shadow-count-${status}`).locator("dd")).toHaveText(String(count));
    }
    const mismatch = block.locator('[data-comparison="mismatch"]');
    await expect(mismatch.locator("td")).toHaveText([/./, language === "ru" ? "Расхождение" : "Mismatch", /worker-key/, "31", "5", "30", "7"]);
    const missing = block.locator('[data-comparison="worker_not_reported"]');
    await expect(missing.locator("td").nth(5)).toHaveText("—");
    await expect(missing.locator("td").nth(6)).toHaveText("—");
    await expect(block.getByRole("columnheader", { name: language === "ru" ? "Gateway: вход" : "Gateway input", exact: true })).toBeVisible();
    await mismatch.getByRole("button").click();
    await expect.poll(() => requests.includes(`/repos/${repoId}/agent-runs/${runId}/gateway-observations`)).toBe(true);
    await expect(block.getByTestId("shadow-count-mismatch").locator("dd")).toHaveText("1");
    await block.getByRole("button", { name: language === "ru" ? "Все запуски deployment" : "All deployment runs" }).click();
    await expect(block.getByTestId("shadow-count-mismatch").locator("dd")).toHaveText("2");
    fail = true;
    await block.getByRole("button", { name: language === "ru" ? "Обновить сверку" : "Refresh reconciliation" }).click();
    await expect(block.getByRole("alert")).toBeVisible();
    await expect(block.getByTestId("shadow-count-match")).toHaveCount(0);
    fail = false;
    await block.getByRole("button", { name: language === "ru" ? "Обновить сверку" : "Refresh reconciliation" }).click();
    await expect(block.getByTestId("shadow-count-match").locator("dd")).toHaveText("1");
  });
}
