import { test, expect, type Page } from "@playwright/test";
import { openEntity } from "./modelsPage";

// model-catalog-cleanup 2.1 (REQ-MCC-001): the selection lists of the Models page offer only available entities (enabled, ready, not
// deleted); a value an existing entity already holds stays visible, read-only, when it has stopped being available; when nothing is
// available a hint says what to do. The API is intercepted.

const orgId = "00000000-0000-4000-8000-000000000001";

function entity(kind: string, slug: string, body: Record<string, unknown>, id: string) {
  return { id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-06T08:00:00Z" };
}

const provider = (slug: string, enabled: boolean) => entity("provider", slug, { display_name: slug, kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled }, `p-${slug}`);
const deployment = (slug: string, enabled: boolean) => entity("deployment", slug, { provider: "prov-on", model_id: `model-${slug}`, compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled }, `d-${slug}`);
const profile = (slug: string, ready: boolean) => entity("profile", slug, { display_name: slug, purpose: "p", ready, capabilities: ["coding"], isolation: "standard", image: "worker-image", service_account: "w", cpu_limit: "1", memory_limit: "1Gi", deadline_seconds: 60 }, `f-${slug}`);
const runtime = (slug: string, profileId: string, deploymentSlug: string) => entity("runtime", slug, { profile_id: profileId, profile_version: 1, role: "coding", deployment: deploymentSlug, priority: 1, max_concurrency: 1, enabled: false }, `r-${slug}`);

async function mock(page: Page, catalog: unknown[]) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const handler = async (route: import("@playwright/test").Route) => {
    const path = new URL(route.request().url()).pathname.replace(/^\/api/, "");
    let body: unknown = {};
    if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants`) body = [];
    else if (path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = catalog;
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (/\/(verification|propose-admission|coding-admission)$/.test(path)) body = null;
    else if (path.endsWith("/budget")) body = { status: "disabled", unknown_events: 0, history_complete: false, approximate_mode: false };
    await route.fulfill({ contentType: "application/json", body: JSON.stringify(body) });
  };
  await page.route("**/api/**", handler);
  await page.route("https://127.0.0.1:8080/**", handler);
}

const options = (select: ReturnType<Page["locator"]>) => select.locator("option").allTextContents();

test("a new runtime and a new deployment are offered only what is enabled and ready", async ({ page }) => {
  // `dep-gone` is enabled but carries the deletion mark: a list that did include it must still not offer it.
  const gone = entity("deployment", "dep-gone", { provider: "prov-on", model_id: "gone", compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled: true, deleted: true }, "d-gone");
  await mock(page, [provider("prov-on", true), provider("prov-off", false), deployment("dep-on", true), deployment("dep-off", false), gone, profile("prof-ready", true), profile("prof-draft", false)]);
  await page.goto(`/orgs/${orgId}/models`);
  await expect(page.getByText("dep-on").first()).toBeVisible();

  await page.getByTestId("schema-add-runtime").click();
  const dialog = page.getByRole("dialog");
  const deployments = dialog.locator("select").filter({ has: page.locator("option", { hasText: "dep-on" }) });
  const profiles = dialog.locator("select").filter({ has: page.locator("option", { hasText: "prof-ready" }) });
  // The disabled deployment and the profile that is not ready are not offered; the enabled and the ready one are.
  expect((await options(deployments)).join("|")).toContain("dep-on");
  expect((await options(deployments)).join("|")).not.toContain("dep-off");
  expect((await options(deployments)).join("|")).not.toContain("dep-gone");
  expect((await options(profiles)).join("|")).toContain("prof-ready");
  expect((await options(profiles)).join("|")).not.toContain("prof-draft");
  await expect(dialog.getByTestId("entity-select-empty")).toHaveCount(0);
});

test("a new deployment is offered only the enabled providers", async ({ page }) => {
  await mock(page, [provider("prov-on", true), provider("prov-off", false)]);
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(page.getByText("prov-on").first()).toBeVisible();
  await page.getByTestId("add-deployment").click();
  const select = page.getByRole("dialog").locator("select").filter({ has: page.locator("option", { hasText: "prov-on" }) });
  const offered = (await options(select)).join("|");
  expect(offered).toContain("prov-on");
  expect(offered).not.toContain("prov-off");
});

test("with nothing enabled to choose, a hint says what to do", async ({ page }) => {
  await mock(page, [provider("prov-on", true), deployment("dep-off", false), profile("prof-draft", false)]);
  await page.goto(`/orgs/${orgId}/models`);
  await expect(page.getByText("dep-off").first()).toBeVisible();
  await page.getByTestId("schema-add-runtime").click();
  const hints = page.getByRole("dialog").getByTestId("entity-select-empty");
  await expect(hints).toHaveCount(2);
  await expect(hints.first()).toContainText(/No ready profile|No enabled deployment/);
});

test("an existing runtime keeps showing the deployment that has since been switched off", async ({ page }) => {
  await mock(page, [provider("prov-on", true), deployment("dep-on", true), deployment("dep-off", false), profile("prof-ready", true), runtime("rt", "prof-ready", "dep-off")]);
  await page.goto(`/orgs/${orgId}/models`);
  await (await openEntity(page, "rt", true)).getByRole("button", { name: "Edit" }).click();
  const select = page.getByRole("dialog").locator("select").filter({ has: page.locator("option", { hasText: "dep-on" }) });
  // The current value stays, marked, and cannot be chosen again; the enabled one can be.
  await expect(select).toHaveValue("dep-off");
  const labels = await options(select);
  expect(labels.join("|")).toContain("dep-off (currently switched off)");
  expect(labels.join("|")).toContain("dep-on");
  await expect(select.locator("option", { hasText: "dep-off" })).toHaveAttribute("disabled", "");
});

test("an existing runtime whose deployment has been deleted says so", async ({ page }) => {
  // The default list leaves the deleted deployment out altogether: the runtime still names it.
  await mock(page, [provider("prov-on", true), deployment("dep-on", true), profile("prof-ready", true), runtime("rt", "prof-ready", "dep-gone")]);
  await page.goto(`/orgs/${orgId}/models`);
  await (await openEntity(page, "rt", true)).getByRole("button", { name: "Edit" }).click();
  const select = page.getByRole("dialog").locator("select").filter({ has: page.locator("option", { hasText: "dep-on" }) });
  await expect(select).toHaveValue("dep-gone");
  expect((await options(select)).join("|")).toContain("dep-gone (deleted)");
});

test("a profile editor exposes readiness instead of an unsupported enabled switch", async ({ page }) => {
  await mock(page, [profile("prof-ready", true)]);
  await page.goto(`/orgs/${orgId}/models`);
  const panel = await openEntity(page, "prof-ready", true);
  await panel.getByRole("button", { name: "Edit" }).click();

  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("checkbox", { name: "Ready for dispatch" })).toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: "Enabled" })).toHaveCount(0);
});
