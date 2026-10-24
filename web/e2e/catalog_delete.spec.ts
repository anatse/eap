import { test, expect, type Page, type Route } from "@playwright/test";

// model-catalog-cleanup 2.2 (REQ-MCC-004): the Models page deletes a catalog entity after a confirmation, drops it from the list at
// once, and when the platform refuses (409) it says what still refers to the entity and leaves the entity where it is. The API is
// intercepted.

const orgId = "00000000-0000-4000-8000-000000000001";

function entity(kind: string, slug: string, body: Record<string, unknown>, id: string) {
  return { id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-06T08:00:00Z" };
}
const provider = (slug: string) => entity("provider", slug, { display_name: slug, kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled: true }, `p-${slug}`);
const assignment = (id: string) => entity("assignment", "assign", { profile_id: "prof", profile_version: 1, scope: { kind: "organization", id: orgId }, effect: "allow", enabled: true }, id);

async function mock(page: Page, state: { catalog: ReturnType<typeof entity>[]; deleted: string[]; refuse: Record<string, string> }) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const handler = async (route: Route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace(/^\/api/, "");
    const remove = /^\/model-catalog\/([^/]+)$/.exec(path);
    if (remove && request.method() === "DELETE") {
      const id = remove[1] ?? "";
      state.deleted.push(id);
      const reason = state.refuse[id];
      if (reason) {
        await route.fulfill({ status: 409, contentType: "application/json", body: JSON.stringify(reason) });
      } else {
        const gone = state.catalog.find((e) => e.id === id);
        state.catalog = state.catalog.filter((e) => e.id !== id);
        await route.fulfill({ contentType: "application/json", body: JSON.stringify({ ...gone, version: 2, body: { ...gone?.body, deleted: true } }) });
      }
      return;
    }
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants`) body = [];
    else if (path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = state.catalog;
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (/\/(verification|propose-admission|coding-admission)$/.test(path)) body = null;
    await route.fulfill({ contentType: "application/json", body: JSON.stringify(body) });
  };
  await page.route("**/api/**", handler);
  await page.route("https://127.0.0.1:8080/**", handler);
}

// A row is selected and the selected entity's panel holds its actions.
const row = (page: Page, slug: string) => page.locator('li[data-testid^="row-"]').filter({ has: page.getByText(slug, { exact: true }) });
async function remove(page: Page, slug: string) {
  await row(page, slug).click();
  await page.getByTestId("catalog-panel").getByRole("button", { name: "Delete" }).click();
}

test("a confirmed deletion is sent and the entity leaves the list", async ({ page }) => {
  const state = { catalog: [provider("free"), provider("kept")], deleted: [] as string[], refuse: {} as Record<string, string> };
  await mock(page, state);
  const asked: string[] = [];
  page.on("dialog", (dialog) => { asked.push(dialog.message()); void dialog.accept(); });
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(row(page, "free")).toBeVisible();

  await remove(page, "free");
  await expect.poll(() => state.deleted).toEqual(["p-free"]);
  await expect(row(page, "free")).toHaveCount(0);
  await expect(row(page, "kept")).toBeVisible();
  expect(asked.join("|")).toContain("free");
});

test("a declined confirmation sends nothing", async ({ page }) => {
  const state = { catalog: [provider("free")], deleted: [] as string[], refuse: {} as Record<string, string> };
  await mock(page, state);
  page.on("dialog", (dialog) => { void dialog.dismiss(); });
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await remove(page, "free");
  await page.waitForTimeout(300);
  expect(state.deleted).toEqual([]);
  await expect(row(page, "free")).toBeVisible();
});

test("a refusal names what still refers to the entity and the entity stays", async ({ page }) => {
  const state = { catalog: [provider("busy")], deleted: [] as string[], refuse: { "p-busy": "provider busy is referred to by: deployment dep-a, deployment dep-b" } as Record<string, string> };
  await mock(page, state);
  page.on("dialog", (dialog) => { void dialog.accept(); });
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await remove(page, "busy");
  await expect(page.getByRole("alert")).toContainText("cannot be deleted");
  await expect(page.getByRole("alert")).toContainText("deployment dep-a, deployment dep-b");
  await expect(row(page, "busy")).toBeVisible();
});

test("an assignment is deleted the same way", async ({ page }) => {
  const state = { catalog: [assignment("a-1")], deleted: [] as string[], refuse: {} as Record<string, string> };
  await mock(page, state);
  page.on("dialog", (dialog) => { void dialog.accept(); });
  await page.goto(`/orgs/${orgId}/models?view=access`);
  const assignmentRow = page.locator("li").filter({ hasText: "prof" }).filter({ hasText: "Organization" });
  await assignmentRow.getByRole("button", { name: "Delete" }).click();
  await expect.poll(() => state.deleted).toEqual(["a-1"]);
});
