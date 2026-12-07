import { test, expect, type Page } from "@playwright/test";

const REPO = "11111111-1111-1111-1111-111111111111";
const API = "http://127.0.0.1:8080";

async function mock(page: Page, mode: "strict_control" | "standard_engineering_autonomy", source: string) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 3_600_000));
  });
  await page.route(`${API}/**`, (route) => route.fulfill({ status: 404, body: "" }));
  await page.route(`${API}/me`, (route) => route.fulfill({ json: { subject: "demo", display_name: "Demo", realm_roles: [] } }));
  await page.route(`${API}/users`, (route) => route.fulfill({ json: [] }));
  await page.route(`${API}/repos/${REPO}`, (route) => route.fulfill({ json: { id: REPO, path: "demo/repo", name: "demo/repo" } }));
  await page.route(`${API}/repos/${REPO}/agent-autonomy-policy`, (route) => {
    if (route.request().method() === "PUT") {
      return route.fulfill({ json: { repo_id: REPO, mode: "standard_engineering_autonomy", source: "repository", mandatory: false } });
    }
    if (route.request().method() === "DELETE") {
      return route.fulfill({ json: { repo_id: REPO, mode: "strict_control", source: "deployment", mandatory: false } });
    }
    return route.fulfill({ json: { repo_id: REPO, mode, source, mandatory: false } });
  });
}

test.describe("S4 autonomy settings", () => {
  test.use({ baseURL: "http://127.0.0.1:5176" });

  test("shows the effective mode/source and saves a repository override", async ({ page }) => {
    await mock(page, "strict_control", "deployment");
    await page.goto(`/repos/${REPO}/settings`);
    const section = page.getByTestId("autonomy-policy");
    await expect(section).toBeVisible();
    await expect(section.getByRole("combobox", { name: "Autonomy mode" })).toHaveValue("strict_control");
    await expect(section.getByText("Inherited from deployment")).toBeVisible();
    await expect(section.getByText("Still requires a person or stays blocked")).toBeVisible();

    await section.getByRole("combobox", { name: "Autonomy mode" }).selectOption("standard_engineering_autonomy");
    await section.getByRole("button", { name: "Save" }).click();
    await expect(section.getByText("Inherited from repository")).toBeVisible();
    await expect(section.getByRole("button", { name: "Reset override" })).toBeVisible();
  });
});
