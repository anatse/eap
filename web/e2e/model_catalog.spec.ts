import { test, expect } from "@playwright/test";
import { entityRow, openEntity } from "./modelsPage";

process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
const API_BASE = "https://127.0.0.1:8080";

test("deployment editor saves and rereads gateway mode alongside token budget settings", async ({ page }) => {
  const orgId = "00000000-0000-4000-8000-000000000001";
  const deploymentId = "00000000-0000-4000-8000-000000000002";
  let deployment = {
    id: deploymentId,
    org_id: orgId,
    kind: "deployment",
    slug: "budgeted-model",
    version: 1,
    body: {
      provider: "fixture-provider",
      model_id: "fixture-model",
      compatibility_profile: "openai-chat-completions-v1",
      max_concurrency: 1,
      token_limit: 10_000,
      token_window_seconds: 3600,
      max_output_tokens: 512,
      enabled: true,
    },
    created_by: "fixture",
    changed_by: "fixture",
    changed_at: new Date().toISOString(),
  };
  let budgetForbidden = false;
  let budgetIncompatible = false;
  let budgetWindowExpired = false;

  await page.clock.install({ time: new Date("2026-10-02T14:00:00Z") });
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "fixture-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
    localStorage.setItem("platform.language", "en");
  });
  await page.route(`${API_BASE}/**`, async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace(/^\/api/, "");
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Fixture admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Budget UI", slug: "budget-ui", path: "/budget-ui", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants`) body = [];
    else if (path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [deployment];
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (path === `/model-catalog/${deploymentId}/gateway-observations`) body = {
      counts: { match: 0, mismatch: 0, worker_not_reported: 0, not_comparable: 0, pending: 0 },
      recent_issues: [],
    };
    else if (path === `/model-catalog/${deploymentId}/verification` || path.endsWith("/propose-admission") || path.endsWith("/coding-admission")) body = null;
    else if (path === `/model-catalog/${deploymentId}/budget`) {
      if (budgetForbidden) {
        await route.fulfill({ status: 403, contentType: "application/json", body: JSON.stringify({ message: "forbidden" }) });
        return;
      }
      body = budgetIncompatible ? {
        status: "incompatible",
        deployment_catalog_entity_id: deploymentId,
        token_limit: 8192,
        token_window_seconds: 1800,
        max_output_tokens: 16364,
        used_tokens: 0,
        remaining_tokens: 8192,
        // Unknown usage must not hide the configuration fault: it is why nothing can be admitted.
        unknown_events: 1,
        next_expiry_at: null,
        retry_at: null,
        history_started_at: null,
        history_complete: false,
        approximate_mode: true,
      } : deployment.body.token_limit == null ? {
        status: "disabled",
        deployment_catalog_entity_id: deploymentId,
        token_limit: null,
        token_window_seconds: null,
        used_tokens: null,
        remaining_tokens: null,
        unknown_events: 0,
        next_expiry_at: null,
        retry_at: null,
        history_started_at: "2026-10-02T12:00:00Z",
        history_complete: false,
        approximate_mode: false,
      } : !budgetWindowExpired ? {
        status: "unknown",
        deployment_catalog_entity_id: deploymentId,
        token_limit: 10_000,
        token_window_seconds: 3600,
        used_tokens: null,
        remaining_tokens: null,
        reserved_tokens: 250,
        unknown_events: 1,
        next_expiry_at: "2026-10-02T14:01:00Z",
        retry_at: "2026-10-02T14:01:00Z",
        history_started_at: "2026-10-02T12:00:00Z",
        history_complete: false,
        approximate_mode: true,
        approximation_warning: "Input token estimation and output cap support are approximate.",
        usage_receipts: [{
          id: "receipt-1",
          agent_run_id: "run-1",
          request_key: "coding:attempt-1",
          origin: "coding",
          request_state: "completed",
          server_recorded_at: "2026-10-02T13:59:00Z",
          input_tokens: 7,
          output_tokens: 3,
          provider_usage: {
            original: { prompt_cache_hit_tokens: 2, prompt_cache_write_tokens: 4, credit: 0.0123 },
            normalized: { input_tokens: 7, uncached_input_tokens: 5, cache_read_input_tokens: 2, cache_write_input_tokens: 4, output_tokens: 3, total_tokens: 10 },
            cost: { amount_micros: null, currency: null, price_source: null, price_version: null, provider_reported: { amount: 0.0123, unit: "credit", source: "provider_usage" } },
          },
        }],
      } : {
        status: "available",
        deployment_catalog_entity_id: deploymentId,
        token_limit: Number(deployment.body.token_limit),
        token_window_seconds: Number(deployment.body.token_window_seconds),
        used_tokens: 250,
        remaining_tokens: 9_750,
        reserved_tokens: 0,
        unknown_events: 0,
        next_expiry_at: null,
        retry_at: "2026-10-02T14:00:01Z",
        history_started_at: "2026-10-02T12:00:00Z",
        history_complete: false,
        approximate_mode: true,
        approximation_warning: "Input token estimation and output cap support are approximate.",
      };
    }
    else if (path === `/model-catalog/${deploymentId}` && route.request().method() === "PUT") {
      const payload = route.request().postDataJSON() as { body: Record<string, unknown> };
      deployment = { ...deployment, version: deployment.version + 1, body: payload.body };
      body = deployment;
    }
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
  });

  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(entityRow(page, "budgeted-model")).toBeVisible();
  await expect(page.getByText("Mode: shadow")).toBeVisible();
  await expect(page.getByTestId("deployment-budget-status")).toContainText("unknown usage");
  await expect(page.getByTestId("deployment-budget-status")).toContainText("Used: unknown tokens");
  await expect(page.getByTestId("deployment-budget-status")).not.toContainText("Used: 0 tokens");
  await expect(page.getByTestId("deployment-budget-status")).toContainText("Approximate enforcement");
  await expect(page.getByTestId("provider-usage-receipt")).toContainText("coding · completed · coding:attempt-1");
  await expect(page.getByTestId("provider-usage-receipt")).toContainText("cache read 2 · uncached 5 · cache write 4 · output 3");
  await expect(page.getByTestId("provider-usage-receipt")).toContainText("provider cost 0.0123 credit · provider_usage");
  budgetWindowExpired = true;
  await page.clock.fastForward(61_200);
  await expect(page.getByTestId("deployment-budget-status")).toContainText("available");

  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByLabel("Gateway mode")).toHaveValue("shadow");
  await page.getByLabel("Gateway mode").selectOption("enforce");
  await page.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => deployment.version).toBe(2);
  expect(deployment.body.gateway_mode).toBe("enforce");
  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByLabel("Gateway mode")).toHaveValue("enforce");
  await page.getByRole("button", { name: "Cancel" }).click();

  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByLabel("Token limit per window")).toBeVisible();
  await expect(page.getByLabel("Token limit per window")).toHaveValue("10000");
  await page.getByLabel("Token limit per window").fill("0");
  await expect(page.locator("p[role=alert]")).toContainText("Enter positive whole numbers");
  await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
  await page.getByLabel("Token limit per window").fill("20000");
  await page.getByLabel("Window length (seconds)").fill("7200");
  await page.getByLabel("Maximum output tokens").fill("1024");
  await page.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => deployment.body.token_limit).toBe(20_000);
  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByLabel("Token limit per window")).toHaveValue("20000");
  await expect(page.getByLabel("Window length (seconds)")).toHaveValue("7200");
  await expect(page.getByLabel("Maximum output tokens")).toHaveValue("1024");
  await page.getByLabel("Enable deployment token budget").uncheck();
  await page.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => deployment.body.token_limit).toBeNull();
  // The response limit is its own setting (REQ-PLW-019): turning the budget off does not drop it.
  expect(deployment.body.max_output_tokens).toBe(1024);
  await expect(page.getByTestId("deployment-budget-status")).toContainText("disabled");
  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByLabel("Enable deployment token budget")).not.toBeChecked();
  await expect(page.getByLabel("Maximum output tokens")).toHaveValue("1024");
  await page.getByLabel("Maximum output tokens").fill("");
  await page.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => deployment.body.max_output_tokens).toBeNull();
  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByLabel("Maximum output tokens")).toHaveValue("");
  await page.getByLabel("Maximum output tokens").fill("256");
  await page.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => deployment.body.max_output_tokens).toBe(256);
  expect(deployment.body.token_limit).toBeNull();
  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByLabel("Enable deployment token budget").check();
  await page.getByLabel("Maximum output tokens").fill("");
  await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
  // REQ-PLW-020: a response larger than the whole limit (8192 / 1800 / 16364) is refused before saving, both numbers named.
  await page.getByLabel("Token limit per window").fill("8192");
  await page.getByLabel("Window length (seconds)").fill("1800");
  await page.getByLabel("Maximum output tokens").fill("16364");
  await expect(page.locator("p[role=alert]").filter({ hasText: "16364" })).toContainText("8192");
  await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
  await page.getByLabel("Maximum output tokens").fill("8192");
  await expect(page.getByRole("button", { name: "Save" })).toBeEnabled();
  await page.getByRole("button", { name: "Cancel" }).click();
  // A record written before that check is reported, not repaired.
  budgetIncompatible = true;
  await page.clock.fastForward(15_000);
  await expect(page.getByTestId("deployment-budget-status")).toContainText("incompatible settings");
  await expect(page.getByTestId("deployment-budget-status")).toContainText("16364");
  await expect(page.getByTestId("deployment-budget-status")).toContainText("8192");
  budgetIncompatible = false;
  budgetForbidden = true;
  await page.clock.fastForward(15_000);
  await expect(page.getByTestId("deployment-budget-error")).toContainText("HTTP 403");
});

test("a check the budget refused is shown as not sent and is not a verdict on the model", async ({ page }) => {
  const orgId = "00000000-0000-4000-8000-000000000001";
  const deploymentId = "00000000-0000-4000-8000-000000000003";
  const deployment = {
    id: deploymentId, org_id: orgId, kind: "deployment", slug: "busy-model", version: 1,
    body: { provider: "fixture-provider", model_id: "fixture-model", compatibility_profile: "openai-chat-completions-v1", max_concurrency: 1, token_limit: 1000, token_window_seconds: 3600, max_output_tokens: 100, enabled: true },
    created_by: "fixture", changed_by: "fixture", changed_at: new Date().toISOString(),
  };
  const reason = "the request needs 900 tokens; the deployment token window has 10 of 1000 left";
  const posts: string[] = [];
  await page.clock.install({ time: new Date("2026-10-02T14:00:00Z") });
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "fixture-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  await page.route("**/api/**", async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace(/^\/api/, "");
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Fixture admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Budget UI", slug: "budget-ui", path: "/budget-ui", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants`) body = [];
    else if (path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [deployment];
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (path === `/model-catalog/${deploymentId}/verification` || path === `/model-catalog/${deploymentId}/coding-admission`) body = null;
    else if (path === `/model-catalog/${deploymentId}/propose-admission`) body = null;
    else if (path === `/model-catalog/${deploymentId}/budget`) body = { status: "disabled", deployment_catalog_entity_id: deploymentId, token_limit: null, token_window_seconds: null, used_tokens: 0, remaining_tokens: null, unknown_events: 0, next_expiry_at: null, retry_at: null, history_started_at: null, history_complete: false, approximate_mode: false };
    else if (path === `/model-catalog/${deploymentId}/verify`) {
      posts.push(path);
      body = { ok: false, request_sent: false, not_sent: { code: "token_budget", reason }, checks: [{ name: "token_budget", ok: false, detail: reason }], checked_at: new Date().toISOString(), checked_by: "fixture", accepted_by: null, accepted_reason: null, usage_confirmed: false, input_tokens: null, output_tokens: null, usage_warning: null, note: null };
    } else if (path === `/model-catalog/${deploymentId}/verify-propose`) {
      posts.push(path);
      body = { role: "propose", status: "not_sent", request_sent: false, admitted: true, problems: [{ code: "token_budget", subject: "", detail: reason }], required: 3, passed: 3, checked_at: new Date().toISOString(), checked_by: "fixture", note: null };
    }
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
  });

  await page.goto(`/orgs/${orgId}/models?view=models`);
  // Checks and admissions are in the panel of the selected deployment.
  const row = await openEntity(page, "busy-model");
  await row.getByRole("button", { name: /Допустить к propose|Admit to propose/ }).click();
  const admission = page.getByRole("dialog");
  await expect(admission.getByText(/Запрос модели не отправлен|Model request not sent/).first()).toBeVisible();
  await expect(admission.getByTestId("admission-problems")).toContainText("10 of 1000 left");
  await expect(admission.getByText(/Проверка провалена|не пройдена|not passed/i)).toHaveCount(0);
  await admission.getByRole("button", { name: /Закрыть|Close/ }).first().click();
  await expect(row.getByText(/propose: запрос модели не отправлен|propose: model request not sent/)).toBeVisible();

  await row.getByRole("button", { name: /^(Проверить|Verify)$/ }).click();
  const verification = page.getByTestId("verification-not-sent");
  await expect(verification).toContainText(/Запрос модели не отправлен|Model request not sent/);
  await expect(verification).toContainText("10 of 1000 left");
  await page.getByRole("button", { name: /Закрыть|Close/ }).first().click();
  // The standing verification badge is as it was: a refused request is no verdict.
  await expect(row.getByText(/^(не проверен|not verified)$/i).first()).toBeVisible();
  await expect(row.getByText(/проверка провалена|check failed/i)).toHaveCount(0);
  expect(posts).toEqual([`/model-catalog/${deploymentId}/verify-propose`, `/model-catalog/${deploymentId}/verify`]);
});

test("provider slug is validated before a key is stored and the provider list uses its display name", async ({ page }) => {
  const suffix = Date.now();
  const orgName = "Model catalog " + suffix;
  const orgSlug = "model-catalog-" + suffix;

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await page.getByRole("link", { name: "Organizations" }).click();
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const response = await fetch(API_BASE + "/orgs", { headers: { Authorization: "Bearer " + accessToken } });
  const orgs = (await response.json()) as { id: string; name: string }[];
  const org = orgs.find((entry) => entry.name === orgName);
  if (!org) throw new Error("the organization created through the UI was not returned by the API");

  await page.goto("/orgs/" + org.id + "/models?view=models");
  await page.getByTestId("add-provider").click();
  await expect(page.getByRole("heading", { name: "New provider" })).toBeVisible();

  await page.getByLabel("Identifier").fill("openrouter.ai");
  await page.getByLabel("Name").fill("OpenRouter");
  await page.getByLabel("Base URL (OpenAI-compatible)").fill("https://openrouter.ai/api/v1");
  await page.getByLabel("API key").fill("sk-or-v1-test-key");

  await expect(page.getByText(/Use 1–63 lowercase letters, digits or dashes/)).toBeVisible();
  await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();

  await page.getByLabel("Identifier").fill("openrouter");
  await expect(page.getByRole("button", { name: "Save" })).toBeEnabled();
  await page.getByRole("button", { name: "Save" }).click();

  const providerRow = entityRow(page, "OpenRouter");
  await expect(providerRow).toBeVisible();
  await expect(providerRow.getByText("openrouter", { exact: true })).toBeVisible();
});
