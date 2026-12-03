import { test, expect, type Page, type Route } from "@playwright/test";

// agent-images-and-run-journal 2.1/2.5 (REQ-ARJ-001, REQ-ARJ-004): the organization page lets an administrator switch the detailed run journal,
// set its term (1..365 days) and delete all journals -- the last one only after a second click. The API is intercepted; the server side is proven
// against a real database and object store by `apps/server`'s own tests.

const orgId = "c0764dda-2304-4af2-b798-987f1c43d428";

async function setup(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const calls: string[] = [];
  let settings = { enabled: false, retention_days: 30 };
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/orgs/${orgId}`) {
      await route.fulfill({ json: { id: orgId, name: "Acme", slug: "acme", path: "acme", parent_id: null, kind: "ORGANIZATION", created_at: "2026-10-08T08:00:00Z" } });
    } else if (url.pathname === `/orgs/${orgId}/agent-run-journal` && request.method() === "GET") {
      await route.fulfill({ json: settings });
    } else if (url.pathname === `/orgs/${orgId}/agent-run-journal` && request.method() === "PUT") {
      settings = request.postDataJSON();
      calls.push(`PUT ${JSON.stringify(settings)}`);
      await route.fulfill({ json: settings });
    } else if (url.pathname === `/orgs/${orgId}/agent-run-journal/entries` && request.method() === "DELETE") {
      calls.push("DELETE entries");
      await route.fulfill({ json: { deleted: 12 } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  return calls;
}

test("the journal is switched on with a term, and deleting journals needs a second click", async ({ page }) => {
  const calls = await setup(page);
  await page.goto(`/orgs/${orgId}?tab=journal`);
  const panel = page.getByTestId("org-run-journal");

  await expect(panel.getByRole("checkbox")).not.toBeChecked();
  await expect(panel.getByRole("button", { name: "Save" })).toBeDisabled();
  await panel.getByRole("checkbox").check();
  await panel.getByLabel("Keep for").fill("400");
  await expect(panel).toContainText("The term is 1 to 365 days.");
  await expect(panel.getByRole("button", { name: "Save" })).toBeDisabled();
  await panel.getByLabel("Keep for").fill("14");
  await panel.getByRole("button", { name: "Save" }).click();
  await expect(panel).toContainText("Saved.");
  expect(calls).toEqual(['PUT {"enabled":true,"retention_days":14}']);

  // One click only asks; nothing is deleted until the second.
  await panel.getByRole("button", { name: "Delete journals" }).click();
  await expect(panel).toContainText("The runs themselves stay.");
  expect(calls).toHaveLength(1);
  await panel.getByRole("button", { name: "Cancel" }).click();
  expect(calls).toHaveLength(1);
  await panel.getByRole("button", { name: "Delete journals" }).click();
  await panel.getByRole("button", { name: "Yes, delete" }).click();
  await expect(panel).toContainText("12 entries deleted.");
  expect(calls).toEqual(['PUT {"enabled":true,"retention_days":14}', "DELETE entries"]);
});
