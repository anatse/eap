import { expect, test } from "@playwright/test";

test("AI review policy requires the user to select a provider", async ({ page }) => {
  const orgId = "00000000-0000-4000-8000-000000000001";
  const providerId = "00000000-0000-4000-8000-000000000002";
  const policyPath = `/orgs/${orgId}/ai-review-data-policy`;
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
    localStorage.setItem("i18nextLng", "en");
  });
  await page.route("**/config.json", (route) => route.fulfill({ json: { apiBaseUrl: "" } }));
  let saved: unknown;
  await page.route("**/api/**", async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace(/^\/api/, "");
    let body: unknown = [];
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "org", kind: "ORGANIZATION" };
    else if (path.endsWith("/model-catalog")) body = [{ id: providerId, slug: "fixture-provider", body: { display_name: "Fixture provider", data_residency: "us-east" } }];
    else if (path.endsWith("/ai-review-language")) body = { language: "en" };
    else if (path === policyPath) {
      if (request.method() === "PUT") saved = request.postDataJSON();
      body = saved ? { ...(saved as object), configured: true } : { configured: false, provider_ids: [], allowed_regions: [] };
    }
    await route.fulfill({ json: body });
  });

  await page.goto(`/orgs/${orgId}?tab=review`);
  const panel = page.getByTestId("org-ai-review-data-policy");
  const save = panel.getByRole("button", { name: "Save policy" });
  await panel.getByRole("textbox", { name: /Allowed data residency regions/ }).fill("nl");
  await expect(save).toBeDisabled();
  await expect(panel.getByText("Select at least one provider to save the policy.")).toBeVisible();

  const providers = panel.getByRole("group", { name: "Allowed providers for AI review" });
  await providers.getByText("Fixture provider").click();
  await expect(providers.getByRole("checkbox", { name: /Fixture provider/ })).toBeChecked();
  await save.click();
  await expect(panel.getByRole("status")).toHaveText("Provider policy saved.");
  expect(saved).toEqual({ provider_ids: [providerId], allowed_regions: ["nl"] });
});
