import { test, expect, type Page, type Route } from "@playwright/test";
import { openEntity } from "./modelsPage";

// REQ-MAR-006: the input marks of a coding request are saved only as a pair, the lower under the upper. Both empty means the default marks
// (`input_budget: null`); one filled in, or a lower mark that is not under the upper one, is a form error, never a half pair completed with a
// default. The API is intercepted; the feed, the Job and the request the worker sends are proven against a real database and a real worker by
// `crates/metadata` and `apps/agent-controller`.

const orgId = "00000000-0000-4000-8000-000000000001";
const entity = (kind: string, slug: string, body: Record<string, unknown>, id: string) => ({ id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-21T00:00:00Z" });
const provider = entity("provider", "prov", { display_name: "prov", kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled: true }, "00000000-0000-4000-8000-0000000000a1");
const deployment = (slug: string, model: string, extra: Record<string, unknown>, id: string) =>
  entity("deployment", slug, { provider: "prov", model_id: model, compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled: true, ...extra }, id);
const masked = deployment("masked", "masked-model", { input_budget: { high_chars: 200000, low_chars: 150000 } }, "00000000-0000-4000-8000-0000000000b1");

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
      await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(masked) });
      return;
    }
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants` || path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [provider, masked];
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
  await expect(page.getByText("masked-model").first()).toBeVisible();
  await page.getByTestId("add-deployment").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("qwen-explorer").fill("fresh");
  await dialog.getByPlaceholder("qwen2.5-coder:7b-instruct").fill("fresh-model");
  return dialog;
};

test("a deployment with both input marks empty is saved with the default marks", async ({ page }) => {
  const writes = await mock(page);
  const dialog = await openNewDeployment(page);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body.input_budget).toBeNull();
});

test("one input mark, or a lower mark not under the upper one, cannot be saved and no default fills the other", async ({ page }) => {
  const writes = await mock(page);
  const dialog = await openNewDeployment(page);
  const save = dialog.getByRole("button", { name: "Save" });
  const alert = dialog.getByRole("alert").filter({ hasText: "need both numbers or neither" });

  await dialog.getByLabel(/^Input upper mark/).fill("100000");
  await expect(alert).toBeVisible();
  await expect(save).toBeDisabled();

  await dialog.getByLabel(/^Input lower mark/).fill("100000");
  await expect(alert).toBeVisible();
  await expect(save).toBeDisabled();
  expect(writes).toHaveLength(0);

  await dialog.getByLabel(/^Input lower mark/).fill("80000");
  await expect(save).toBeEnabled();
  await save.click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body.input_budget).toEqual({ high_chars: 100000, low_chars: 80000 });
});

test("clearing one input mark of a saved pair does not save it with the other filled by a default", async ({ page }) => {
  const writes = await mock(page);
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await (await openEntity(page, "masked-model")).getByRole("button", { name: "Edit" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel(/^Input upper mark/)).toHaveValue("200000");
  await expect(dialog.getByLabel(/^Input lower mark/)).toHaveValue("150000");

  await dialog.getByLabel(/^Input lower mark/).fill("");
  await expect(dialog.getByRole("button", { name: "Save" })).toBeDisabled();
  expect(writes).toHaveLength(0);

  await dialog.getByLabel(/^Input upper mark/).fill("");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].method).toBe("PUT");
  expect(writes[0].body.body.input_budget).toBeNull();
});
