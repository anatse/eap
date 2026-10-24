import { test, expect, type Page, type Route } from "@playwright/test";
import { openEntity } from "./modelsPage";

// The Models page says, per deployment, whether the Model Gateway admits its calls (model-gateway REQ-MGW-007). The gateway reads keys from the
// platform's store only, so a deployment whose key is held elsewhere must not read "ready": it names where the key is and what to do. The API is
// intercepted; the rule itself (one function the gateway and the server share) is proven against a real gateway and database by `crates/model-core`,
// `apps/model-gateway` and `apps/server`.

const orgId = "00000000-0000-4000-8000-000000000001";
const entity = (kind: string, slug: string, body: Record<string, unknown>, id: string) => ({ id, org_id: orgId, kind, slug, version: 1, body, created_by: "fixture", changed_by: "fixture", changed_at: "2026-10-16T00:00:00Z" });
const provider = entity("provider", "prov", { display_name: "prov", kind: "openai-compatible", base_url: "http://p/v1", secret_ref: { store: "kubernetes", name: "k", version: 1 }, external: false, enabled: true }, "00000000-0000-4000-8000-0000000000a1");
const deployment = (slug: string, model: string, id: string) =>
  entity("deployment", slug, { provider: "prov", model_id: model, compatibility_profile: "openai-chat-completions-v1", capabilities: [], max_concurrency: 1, enabled: true }, id);
const held = deployment("held", "held-model", "00000000-0000-4000-8000-0000000000b1");
const outside = deployment("outside", "outside-model", "00000000-0000-4000-8000-0000000000b2");
const absent = deployment("absent", "absent-model", "00000000-0000-4000-8000-0000000000b3");
const keyless = deployment("keyless", "keyless-model", "00000000-0000-4000-8000-0000000000b4");
const unreadable = deployment("unreadable", "unreadable-model", "00000000-0000-4000-8000-0000000000b5");
const statuses: Record<string, unknown> = {
  [held.id]: { status: "ready", blocks_calls: false, key: "platform", store: "platform", name: "model-key", version: 1 },
  [outside.id]: { status: "outside_platform", blocks_calls: true, key: "outside", store: "kubernetes", name: "agent-worker-model-credentials", version: null },
  [absent.id]: { status: "missing", blocks_calls: true, key: "platform", store: "platform", name: "gone-key", version: 1 },
  [keyless.id]: { status: "ready", blocks_calls: false, key: "none", store: null, name: null, version: null },
};

async function mock(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const handler = async (route: Route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace(/^\/api/, "");
    let status = 200;
    let body: unknown = {};
    const gatewayKey = path.match(/^\/model-catalog\/([^/]+)\/gateway-key$/);
    if (gatewayKey) {
      if (gatewayKey[1] === unreadable.id) { status = 500; body = { error: "boom" }; } else body = statuses[gatewayKey[1]];
    }
    else if (path === "/me") body = { sub: "fixture", display_name: "Admin", realm_roles: [] };
    else if (path === "/users") body = { items: [], has_more: false };
    else if (path === "/users/pat-identities") body = [];
    else if (path === `/orgs/${orgId}`) body = { id: orgId, name: "Org", slug: "org", path: "/org", kind: "ORGANIZATION" };
    else if (path === `/orgs/${orgId}/descendants` || path === "/repos") body = [];
    else if (path === `/orgs/${orgId}/model-catalog`) body = [provider, held, outside, absent, keyless, unreadable];
    else if (path === `/orgs/${orgId}/model-catalog-secrets`) body = [];
    else if (/\/(verification|propose-admission|coding-admission)$/.test(path)) body = null;
    else if (path.endsWith("/budget")) body = { status: "disabled", unknown_events: 0, history_complete: false, approximate_mode: false };
    await route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
  };
  await page.route("**/api/**", handler);
  await page.route("https://127.0.0.1:8080/**", handler);
}

test("a deployment the gateway turns away is not shown as ready, and the page says where its key is", async ({ page }) => {
  await mock(page);
  await page.goto(`/orgs/${orgId}/models?view=models`);
  await expect(page.getByText("held-model").first()).toBeVisible();

  // The gateway's verdict is in the panel of the selected deployment.
  const row = async (model: string) => openEntity(page, model);
  await expect((await row("held-model")).getByTestId("gateway-key-ready")).toContainText("model-key");
  await expect((await row("held-model")).getByTestId("gateway-key-blocked")).toHaveCount(0);

  const blocked = (await row("outside-model")).getByTestId("gateway-key-blocked");
  await expect(blocked).toHaveAttribute("data-status", "outside_platform");
  await expect(blocked).toContainText("kubernetes");
  await expect(blocked).toContainText("agent-worker-model-credentials");
  await expect((await row("outside-model")).getByTestId("gateway-key-ready")).toHaveCount(0);

  await expect((await row("absent-model")).getByTestId("gateway-key-blocked")).toHaveAttribute("data-status", "missing");
  await expect((await row("absent-model")).getByTestId("gateway-key-blocked")).toContainText("gone-key");

  await expect((await row("keyless-model")).getByTestId("gateway-key-ready")).toBeVisible();
  await expect((await row("unreadable-model")).getByTestId("gateway-key-unavailable")).toBeVisible();
  await expect((await row("unreadable-model")).getByTestId("gateway-key-ready")).toHaveCount(0);
});
