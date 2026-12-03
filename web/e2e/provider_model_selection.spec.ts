import { test, expect } from "@playwright/test";

test("deployment model can be selected from a provider list and entered manually when the provider is unavailable", async ({ page }) => {
  const orgId = "00000000-0000-4000-8000-000000000001";
  const providerId = "00000000-0000-4000-8000-000000000002";
  let providerUnavailable = false;

  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
    localStorage.setItem("platform.language", "en");
  });
  await page.route("https://127.0.0.1:8080/**", async (route) => {
    const path = new URL(route.request().url()).pathname.replace(/^\/api/, "");
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Models", slug: "models", path: "/models", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants` || path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [{
      id: providerId,
      org_id: orgId,
      kind: "provider",
      slug: "fixture-provider",
      version: 1,
      body: { display_name: "Fixture Provider", kind: "openai-compatible", base_url: "https://provider.invalid/v1", secret_ref: { store: "platform", name: "provider-key", version: 1 }, external: false, enabled: true },
      created_by: "fixture",
      changed_by: "fixture",
      changed_at: "2026-10-28T07:00:00Z",
    }];
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (path === `/orgs/${orgId}/model-catalog/providers/fixture-provider/models`) {
      if (providerUnavailable) {
        await route.fulfill({ status: 503, contentType: "application/json", body: JSON.stringify({ message: "provider service unavailable" }) });
        return;
      }
      body = { models: ["gpt-4.1", "gpt-4.1-mini"] };
    } else if (/\/(verification|propose-admission|coding-admission)$/.test(path)) body = null;
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
  });

  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(page.getByTestId("row-provider-fixture-provider").getByText("Fixture Provider")).toBeVisible();
  await page.getByTestId("add-deployment").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Load models" }).click();
  const options = dialog.getByTestId("provider-model-options");
  await expect(options.locator("option")).toHaveCount(3);
  await options.selectOption("gpt-4.1-mini");
  const modelInput = dialog.getByRole("textbox", { name: "Model", exact: true });
  await expect(modelInput).toHaveValue("gpt-4.1-mini");

  await modelInput.fill("manual-model-id");
  providerUnavailable = true;
  await dialog.getByRole("button", { name: "Load models" }).click();
  await expect(dialog.getByRole("alert")).toContainText("HTTP 503");
  await expect(dialog.getByRole("alert")).toContainText("provider service unavailable");
  await expect(modelInput).toHaveValue("manual-model-id");
  await expect(options).toHaveCount(0);
});
