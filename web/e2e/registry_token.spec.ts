import { test, expect, type Page, type Route } from "@playwright/test";

// registry-bearer-auth 1.3 (REQ-ARI-009): the registry form has a switch "The registry gives a token" and three fields behind it (how to get the
// token, the address of the token service, the field of the answer). The API is intercepted; the checks of the fields and the token path are
// proven by `crates/metadata` and `apps/server` against a real `distribution` with `REGISTRY_AUTH=token`.

const orgId = "c0764dda-2304-4af2-b798-987f1c43d428";
const entity = (kind: string, slug: string, body: Record<string, unknown>) => ({
  id: `${kind}-${slug}`, org_id: orgId, kind, slug, version: 3, body, created_by: "alice", changed_by: "alice", changed_at: "2026-10-09T08:00:00Z",
});
const plain = entity("registry", "stand", { display_name: "Stand registry", url: "http://registry.stand:5000", enabled: true, discovery: { repositories: [], use_catalog_api: true } });
const harbor = entity("registry", "harbor", {
  display_name: "Harbor", url: "https://harbor.corp", enabled: true, secret_ref: { store: "platform", name: "harbor-pull", version: 1 },
  login_type: "basic", login_url: "https://harbor.corp/service/token?service=harbor-registry", token_field: "access_token",
  discovery: { repositories: [], use_catalog_api: true },
});

async function setup(page: Page, options: { refuse?: string } = {}) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const writes: { method: string; path: string; body: any }[] = [];
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    const path = url.pathname;
    if (path === `/orgs/${orgId}`) {
      await route.fulfill({ json: { id: orgId, name: "Acme", slug: "acme", path: "acme", parent_id: null, kind: "ORGANIZATION", created_at: "2026-10-09T08:00:00Z" } });
    } else if (path === `/orgs/${orgId}/model-catalog` && request.method() === "GET") {
      await route.fulfill({ json: [plain, harbor] });
    } else if (path === `/orgs/${orgId}/model-catalog-secrets`) {
      await route.fulfill({ json: [{ name: "harbor-pull", version: 1 }] });
    } else if (path === `/orgs/${orgId}/agent-images`) {
      await route.fulfill({ json: [] });
    } else if (path === `/orgs/${orgId}/stack-tags`) {
      await route.fulfill({ json: { tags: [] } });
    } else if (request.method() === "POST" || request.method() === "PUT") {
      writes.push({ method: request.method(), path, body: request.postDataJSON() });
      if (options.refuse) await route.fulfill({ status: 422, body: options.refuse });
      else await route.fulfill({ status: 201, json: plain });
    } else if (path === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/orgs/${orgId}/models?view=workers`);
  return writes;
}

const edit = (page: Page, slug: string) => page.getByTestId(`registry-${slug}`).getByRole("button", { name: "Edit" }).click();

test("the token fields are hidden until the switch is on, and a new token registry sends exactly them", async ({ page }) => {
  const writes = await setup(page);
  await page.getByTestId("registry-add").click();
  await expect(page.getByTestId("registry-token")).not.toBeChecked();
  await expect(page.getByTestId("registry-token-fields")).toHaveCount(0);

  await page.getByTestId("registry-slug").fill("ghcr");
  await page.getByTestId("registry-name").fill("GHCR");
  await page.getByTestId("registry-url").fill("https://ghcr.io");
  await page.getByTestId("registry-token").check();
  await expect(page.getByTestId("registry-token-fields")).toBeVisible();
  await page.getByTestId("registry-login-type").selectOption("anonymous");
  await page.getByTestId("registry-login-url").fill("https://ghcr.io/token?service=ghcr.io");
  await page.getByTestId("registry-save").click();

  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].method).toBe("POST");
  expect(writes[0].body).toMatchObject({ kind: "registry", slug: "ghcr", body: { url: "https://ghcr.io", login_type: "anonymous", login_url: "https://ghcr.io/token?service=ghcr.io" } });
  expect("token_field" in writes[0].body.body).toBe(false); // empty means the default, the server's business
});

test("a registry without a token keeps none of the fields, and switching off after typing drops them", async ({ page }) => {
  const writes = await setup(page);
  await edit(page, "stand");
  await expect(page.getByTestId("registry-token")).not.toBeChecked();
  await page.getByTestId("registry-token").check();
  await page.getByTestId("registry-login-url").fill("https://x.example/token");
  await page.getByTestId("registry-token-field").fill("jwt");
  await page.getByTestId("registry-token").uncheck();
  await expect(page.getByTestId("registry-token-fields")).toHaveCount(0);
  await page.getByTestId("registry-save").click();

  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].method).toBe("PUT");
  for (const field of ["login_type", "login_url", "token_field"]) expect(field in writes[0].body.body).toBe(false);
});

test("an existing token registry shows its values and saves them as they were", async ({ page }) => {
  const writes = await setup(page);
  await edit(page, "harbor");
  await expect(page.getByTestId("registry-token")).toBeChecked();
  await expect(page.getByTestId("registry-login-type")).toHaveValue("basic");
  await expect(page.getByTestId("registry-login-url")).toHaveValue("https://harbor.corp/service/token?service=harbor-registry");
  await expect(page.getByTestId("registry-token-field")).toHaveValue("access_token");
  await page.getByTestId("registry-save").click();

  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].path).toBe(`/model-catalog/${harbor.id}`);
  expect(writes[0].body.body).toMatchObject({
    login_type: "basic", login_url: "https://harbor.corp/service/token?service=harbor-registry", token_field: "access_token", secret_ref: { name: "harbor-pull" },
  });
});

test("the trap: a password typed into the address is stopped before saving", async ({ page }) => {
  const writes = await setup(page);
  await edit(page, "harbor");
  await page.getByTestId("registry-login-url").fill("https://puller:s3cret@harbor.corp/service/token");
  await expect(page.getByTestId("registry-login-url-credentials")).toBeVisible();
  await expect(page.getByTestId("registry-save")).toBeDisabled();
  await page.getByTestId("registry-login-url").fill("https://harbor.corp/service/token?x=a@b");
  await expect(page.getByTestId("registry-login-url-credentials")).toHaveCount(0);
  await expect(page.getByTestId("registry-save")).toBeEnabled();
  expect(writes).toHaveLength(0);

  await page.getByTestId("registry-login-url").fill("");
  await expect(page.getByTestId("registry-save")).toBeDisabled(); // a switch that is on needs the address
});

test("a refusal of the server about the fields is shown and the dialog stays open", async ({ page }) => {
  await setup(page, { refuse: "login_type basic sends the credentials of the registry to login_url: set a secret on the registry" });
  await edit(page, "harbor");
  await page.getByTestId("registry-save").click();
  await expect(page.getByTestId("registry-error")).toContainText("set a secret on the registry");
  await expect(page.getByTestId("registry-login-url")).toBeVisible();
});

test("an OAuth2 login is a choice of the form and its field name hint is access_token", async ({ page }) => {
  const writes = await setup(page);
  await page.getByTestId("registry-add").click();
  await page.getByTestId("registry-slug").fill("corp");
  await page.getByTestId("registry-name").fill("Corp");
  await page.getByTestId("registry-url").fill("https://registry.corp");
  await page.getByTestId("registry-token").check();
  await expect(page.getByTestId("registry-token-field")).toHaveAttribute("placeholder", "token");
  await page.getByTestId("registry-login-type").selectOption("oauth2");
  await expect(page.getByTestId("registry-token-field")).toHaveAttribute("placeholder", "access_token");
  await page.getByTestId("registry-login-url").fill("https://auth.corp/oauth/token");
  await page.getByTestId("registry-save").click();

  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].body.body).toMatchObject({ login_type: "oauth2", login_url: "https://auth.corp/oauth/token" });
  expect("token_field" in writes[0].body.body).toBe(false);
});
