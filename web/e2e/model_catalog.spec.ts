import { test, expect } from "@playwright/test";

process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
const API_BASE = "https://127.0.0.1:8080";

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

  await page.goto("/orgs/" + org.id + "/models");
  await page.getByRole("button", { name: "Add" }).first().click();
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

  const providerRow = page.locator("li", { hasText: "OpenRouter" });
  await expect(providerRow).toBeVisible();
  await expect(providerRow.getByText("openrouter", { exact: true })).toBeVisible();
});
