import { test, expect, type Page, type Route } from "@playwright/test";
import { openEntity } from "./modelsPage";

// The name under which the Model Gateway sends the response limit is a setting of the model deployment (model-gateway REQ-MGW-006): the form
// offers three names, shows `max_tokens` for a deployment saved before the setting existed, sends the chosen name with the deployment, and
// keeps an existing value when the deployment is edited. The API is intercepted; validation, the feed and the gateway's rewrite of the request
// are proven against a real database and a real HTTP server by `crates/metadata`, `apps/server` and `apps/model-gateway`.

const orgId = "00000000-0000-4000-8000-000000000001";
const entity = (kind: string, slug: string, body: Record<string, unknown>, id: string) => ({ id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-16T00:00:00Z" });
const provider = entity("provider", "prov", { display_name: "prov", kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled: true }, "00000000-0000-4000-8000-0000000000a1");
const deployment = (slug: string, model: string, extra: Record<string, unknown>, id: string) =>
  entity("deployment", slug, { provider: "prov", model_id: model, compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled: true, ...extra }, id);
const renamed = deployment("renamed", "renamed-model", { output_cap_parameter: "max_completion_tokens" }, "00000000-0000-4000-8000-0000000000b1");
const legacy = deployment("legacy", "legacy-model", {}, "00000000-0000-4000-8000-0000000000b2");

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
      await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(renamed) });
      return;
    }
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants` || path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [provider, renamed, legacy];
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
  await expect(page.getByText("renamed-model").first()).toBeVisible();
  await page.getByTestId("add-deployment").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("qwen-explorer").fill("fresh");
  await dialog.getByPlaceholder("qwen2.5-coder:7b-instruct").fill("fresh-model");
  return dialog;
};

test("a new deployment sends max_tokens by default and the chosen name otherwise", async ({ page }) => {
  const writes = await mock(page);
  const dialog = await openNewDeployment(page);
  const field = dialog.getByLabel("Response limit name");
  await expect(field).toHaveValue("max_tokens");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body.output_cap_parameter).toBe("max_tokens");

  const second = await openNewDeployment(page);
  await second.getByLabel("Response limit name").selectOption("none");
  await second.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(2);
  expect(writes[1].body.body.output_cap_parameter).toBe("none");
});

test("the list shows the name and editing keeps the saved one, or shows max_tokens for a deployment saved before the setting", async ({ page }) => {
  const writes = await mock(page);
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect((await openEntity(page, "renamed-model")).getByTestId("deployment-settings")).toContainText("Response limit: max_completion_tokens");
  await expect((await openEntity(page, "legacy-model")).getByTestId("deployment-settings")).toContainText("Response limit: max_tokens");

  await (await openEntity(page, "renamed-model")).getByRole("button", { name: "Edit" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel("Response limit name")).toHaveValue("max_completion_tokens");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].method).toBe("PUT");
  expect(writes[0].body.body.output_cap_parameter).toBe("max_completion_tokens");

  await page.reload();
  await (await openEntity(page, "legacy-model")).getByRole("button", { name: "Edit" }).click();
  await expect(page.getByRole("dialog").getByLabel("Response limit name")).toHaveValue("max_tokens");
});
