import { test, expect, type Page, type Route } from "@playwright/test";
import { openEntity } from "./modelsPage";

// REQ-HTE-005: the command output limit of a deployment is saved as `{max_bytes}`, or as `command_output: null` when the field is empty (the
// default limit applies); zero or a fraction is a form error, never a value corrected on the way. The API is intercepted; the feed, the Job and the
// cut the worker makes are proven against a real database and a real worker by `crates/metadata` and `apps/agent-controller`.

const orgId = "00000000-0000-4000-8000-000000000001";
const entity = (kind: string, slug: string, body: Record<string, unknown>, id: string) => ({ id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-21T00:00:00Z" });
const provider = entity("provider", "prov", { display_name: "prov", kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled: true }, "00000000-0000-4000-8000-0000000000a1");
const deployment = (slug: string, model: string, extra: Record<string, unknown>, id: string) =>
  entity("deployment", slug, { provider: "prov", model_id: model, compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled: true, ...extra }, id);
const limited = deployment("limited", "limited-model", { command_output: { max_bytes: 20000 } }, "00000000-0000-4000-8000-0000000000b1");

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
      await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(limited) });
      return;
    }
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants` || path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [provider, limited];
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (/\/(verification|propose-admission|coding-admission)$/.test(path)) body = null;
    else if (path.endsWith("/gateway-observations")) body = { counts: { match: 0, mismatch: 0, worker_not_reported: 0, not_comparable: 0, pending: 0 }, recent_issues: [] };
    else if (path.endsWith("/budget")) body = { status: "disabled", unknown_events: 0, history_complete: false, approximate_mode: false };
    await route.fulfill({ contentType: "application/json", body: JSON.stringify(body) });
  };
  await page.route("**/api/**", handler);
  await page.route("https://127.0.0.1:8080/**", handler);
  return writes;
}

const openNewDeployment = async (page: Page) => {
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(page.getByText("limited-model").first()).toBeVisible();
  await page.getByTestId("add-deployment").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("qwen-explorer").fill("fresh");
  await dialog.getByPlaceholder("qwen2.5-coder:7b-instruct").fill("fresh-model");
  return dialog;
};

test("a deployment with the command output limit empty is saved with the default limit", async ({ page }) => {
  const writes = await mock(page);
  const dialog = await openNewDeployment(page);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body.command_output).toBeNull();
});

test("a command output limit of zero or a fraction cannot be saved, a whole number is saved as max_bytes", async ({ page }) => {
  const writes = await mock(page);
  const dialog = await openNewDeployment(page);
  const save = dialog.getByRole("button", { name: "Save" });
  const alert = dialog.getByRole("alert").filter({ hasText: "output limit must be a whole number" });
  const field = dialog.getByLabel(/^Command output limit/);

  await field.fill("0");
  await expect(alert).toBeVisible();
  await expect(save).toBeDisabled();
  await field.fill("1.5");
  await expect(alert).toBeVisible();
  await expect(save).toBeDisabled();
  expect(writes).toHaveLength(0);

  await field.fill("20000");
  await expect(alert).toHaveCount(0);
  await save.click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body.command_output).toEqual({ max_bytes: 20000 });
});

test("a saved command output limit is shown for editing and clearing it saves null", async ({ page }) => {
  const writes = await mock(page);
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await (await openEntity(page, "limited-model")).getByRole("button", { name: "Edit" }).click();
  const dialog = page.getByRole("dialog");
  const field = dialog.getByLabel(/^Command output limit/);
  await expect(field).toHaveValue("20000");

  await field.fill("");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].method).toBe("PUT");
  expect(writes[0].body.body.command_output).toBeNull();
});
