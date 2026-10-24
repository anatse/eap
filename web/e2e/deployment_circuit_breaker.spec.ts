import { test, expect, type Page, type Route } from "@playwright/test";
import { openEntity } from "./modelsPage";

// plw 4.48 (REQ-PLW-017): the circuit breaker of a model deployment is two numbers, failures in a row (1..100) and a cooldown (1..3600 s),
// both or neither. The form sends them as `provider_circuit_breaker`, leaves the object out when both are empty, refuses one without the
// other, and keeps an existing breaker when the deployment is edited. The API is intercepted; the rules themselves are proven against
// a real database by `crates/metadata`.

const orgId = "00000000-0000-4000-8000-000000000001";
const entity = (kind: string, slug: string, body: Record<string, unknown>, id: string) => ({ id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-08T08:00:00Z" });
const provider = entity("provider", "prov", { display_name: "prov", kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled: true }, "p-1");
const slow = entity("deployment", "slow", { provider: "prov", model_id: "slow-model", compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled: true, provider_circuit_breaker: { failure_threshold: 3, cooldown_seconds: 300 } }, "d-slow");

async function mock(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const writes: { method: string; path: string; body: any }[] = [];
  const handler = async (route: Route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace(/^\/api/, "");
    if (request.method() === "POST" || request.method() === "PUT") {
      writes.push({ method: request.method(), path, body: request.postDataJSON() });
      await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(slow) });
      return;
    }
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants` || path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [provider, slow];
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (/\/(verification|propose-admission|coding-admission)$/.test(path)) body = null;
    else if (path.endsWith("/budget")) body = { status: "disabled", unknown_events: 0, history_complete: false, approximate_mode: false };
    await route.fulfill({ contentType: "application/json", body: JSON.stringify(body) });
  };
  await page.route("**/api/**", handler);
  await page.route("https://127.0.0.1:8080/**", handler);
  return writes;
}

const openNewDeployment = async (page: Page) => {
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(page.getByText("slow-model").first()).toBeVisible();
  await page.getByTestId("add-deployment").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("qwen-explorer").fill("fast");
  await dialog.getByPlaceholder("qwen2.5-coder:7b-instruct").fill("fast-model");
  return dialog;
};

test("the breaker is sent with the deployment, left out when empty, and needs both numbers within bounds", async ({ page }) => {
  const writes = await mock(page);
  const dialog = await openNewDeployment(page);
  const threshold = dialog.getByLabel("Circuit breaker: transient failures in a row to open it");
  const cooldown = dialog.getByLabel("Circuit breaker: cooldown, seconds");
  const save = dialog.getByRole("button", { name: "Save" });

  await threshold.fill("3");
  await expect(dialog.getByRole("alert")).toContainText("needs both numbers or neither");
  await cooldown.fill("3601");
  await expect(save).toBeDisabled();
  await cooldown.fill("300");
  await threshold.fill("101");
  await expect(save).toBeDisabled();
  await threshold.fill("3");
  await expect(save).toBeEnabled();
  await save.click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body.provider_circuit_breaker).toEqual({ failure_threshold: 3, cooldown_seconds: 300 });

  const second = await openNewDeployment(page);
  await second.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(2);
  expect("provider_circuit_breaker" in writes[1].body.body).toBe(false);
});

test("editing a deployment shows its breaker and keeps it", async ({ page }) => {
  const writes = await mock(page);
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(page.getByText("slow-model").first()).toBeVisible();
  await (await openEntity(page, "slow-model")).getByRole("button", { name: "Edit" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel("Circuit breaker: transient failures in a row to open it")).toHaveValue("3");
  await expect(dialog.getByLabel("Circuit breaker: cooldown, seconds")).toHaveValue("300");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].method).toBe("PUT");
  expect(writes[0].body.body.provider_circuit_breaker).toEqual({ failure_threshold: 3, cooldown_seconds: 300 });
});
