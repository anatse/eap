import { test, expect, type Page, type Route } from "@playwright/test";
import { openEntity } from "./modelsPage";

// agent-images-and-run-journal 1.7 (REQ-ARI-003/005/006/007): the organization's registries and images, the search of a registry by its own
// filters with registration by choice (the digest is resolved by the server), a reference typed with its digest, the "Check" button with a
// visible refusal, and the image picker of a profile with a tag and role filter and no field for a reference. The API is intercepted; the
// server side is proven by `apps/server` and `crates/metadata` against a real `distribution` and database.

const orgId = "c0764dda-2304-4af2-b798-987f1c43d428";
const entity = (kind: string, slug: string, body: Record<string, unknown>) => ({
  id: `${kind}-${slug}`, org_id: orgId, kind, slug, version: 1, body, created_by: "alice", changed_by: "alice", changed_at: "2026-10-08T08:00:00Z",
});
const registry = entity("registry", "stand", {
  display_name: "Stand registry", url: "https://registry.stand:5000", enabled: true,
  discovery: { repositories: ["agents/*"], tag_pattern: "^1\\.", use_catalog_api: true },
});
const image = (slug: string, stack: string[], roles: string[]) => entity("image", slug, {
  display_name: slug.toUpperCase(), registry: "stand", reference: `registry.stand:5000/agents/${slug}@sha256:${"a".repeat(64)}`,
  source_tag: "1.0", stack_tags: stack, tags: [], roles, verified_at: "2026-10-08T08:00:00Z", verified_digest: `sha256:${"a".repeat(64)}`,
});
// A profile written before images existed: a digest string and no image (D17: it does not run).
const oldProfile = entity("profile", "old-worker", {
  display_name: "Old worker", purpose: "Coding", ready: true, capabilities: ["coding"], isolation: "standard", image_digest: "old/worker@sha256:abc",
  service_account: "worker", cpu_limit: "1", memory_limit: "1Gi", deadline_seconds: 60,
});
const images = [image("rust-coding", ["rust"], ["coding", "explore"]), image("node-coding", ["node"], ["coding"]), image("rust-explore", ["rust"], ["explore"])];

async function setup(page: Page, options: { verifyFails?: boolean } = {}) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const posts: { path: string; body: any }[] = [];
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    const path = url.pathname;
    if (path === `/orgs/${orgId}`) {
      await route.fulfill({ json: { id: orgId, name: "Acme", slug: "acme", path: "acme", parent_id: null, kind: "ORGANIZATION", created_at: "2026-10-08T08:00:00Z" } });
    } else if (path === `/orgs/${orgId}/model-catalog` && request.method() === "GET") {
      await route.fulfill({ json: [registry, ...images, oldProfile] });
    } else if (path === `/orgs/${orgId}/agent-images`) {
      await route.fulfill({ json: images });
    } else if (path === `/orgs/${orgId}/stack-tags`) {
      await route.fulfill({ json: { tags: ["rust", "node"] } });
    } else if (path === `/orgs/${orgId}/model-catalog-secrets`) {
      await route.fulfill({ json: [] });
    } else if (path === `/model-catalog/${registry.id}/discover`) {
      await route.fulfill({ json: {
        registry: "stand", source: "catalog", truncated: true, limits: { max_repositories: 50, max_tags: 20 },
        repositories: [{ name: "agents/rust", tags: ["1.0", "1.1"], tags_truncated: false }, { name: "agents/node", tags: ["1.4"], tags_truncated: false }],
      } });
    } else if (path === `/model-catalog/${images[0].id}/verify-image`) {
      if (options.verifyFails) await route.fulfill({ status: 422, body: "the registry no longer has the manifest sha256:aaaa" });
      else await route.fulfill({ json: images[0] });
    } else if (request.method() === "POST" || request.method() === "PUT") {
      posts.push({ path, body: request.postDataJSON() });
      await route.fulfill({ status: 201, json: entity("image", "created", {}) });
    } else if (path === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/orgs/${orgId}/models?view=workers`);
  return posts;
}

test("a registry is searched by its filters and the chosen image is registered by tag, the digest being the server's business", async ({ page }) => {
  const posts = await setup(page);
  await expect(page.getByTestId("registry-stand")).toContainText("agents/*");
  await expect(page.getByTestId("registry-stand")).toContainText("^1\\.");

  await page.getByTestId("registry-search-stand").click();
  const search = page.getByTestId("registry-search");
  await expect(search.getByTestId("found-agents/rust")).toContainText("1.1");
  await expect(search.getByTestId("found-agents/node")).toContainText("1.4");
  await expect(search.getByTestId("registry-search-truncated")).toContainText("at most 50 repositories");

  await search.getByTestId("found-agents/rust:1.1").click();
  await page.getByTestId("image-slug").fill("rust-1-1");
  await page.getByTestId("image-roles").getByLabel("explore").check();
  await page.getByTestId("image-stack-tags").getByLabel("rust").check();
  await page.getByTestId("image-save").click();

  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0].path).toBe(`/orgs/${orgId}/agent-images/register`);
  expect(posts[0].body).toMatchObject({ registry: "stand", repository: "agents/rust", tag: "1.1", slug: "rust-1-1", roles: ["coding", "explore"], stack_tags: ["rust"] });
  expect(JSON.stringify(posts[0].body)).not.toContain("sha256");
});

test("an image is added by a reference with its digest, and a refused check shows the registry's reason", async ({ page }) => {
  const posts = await setup(page, { verifyFails: true });
  await page.getByTestId("image-add-by-reference").click();
  await page.getByTestId("image-reference").fill(`registry.stand:5000/agents/go@sha256:${"b".repeat(64)}`);
  await page.getByTestId("image-slug").fill("go-coding");
  await page.getByTestId("image-name").fill("Go");
  await page.getByTestId("image-save").click();
  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0].body).toMatchObject({ kind: "image", slug: "go-coding", body: { registry: "stand", reference: `registry.stand:5000/agents/go@sha256:${"b".repeat(64)}`, roles: ["coding"] } });

  await page.getByTestId("image-check-rust-coding").click();
  await expect(page.getByTestId("image-check-error")).toContainText("the registry no longer has the manifest");
});

test("a profile takes its image from the list, filtered by tag and role, and has no field for a reference", async ({ page }) => {
  const posts = await setup(page);
  await page.getByTestId("add-profile").click();
  const picker = page.getByTestId("image-picker");
  await expect(picker.getByTestId("image-option-rust-coding")).toBeVisible();
  await expect(picker.getByTestId("image-option-node-coding")).toBeVisible();

  await page.getByTestId("image-filter-tag").fill("rust");
  await expect(picker.getByTestId("image-option-rust-coding")).toBeVisible();
  await expect(picker.getByTestId("image-option-rust-explore")).toBeVisible();
  await expect(picker.getByTestId("image-option-node-coding")).toHaveCount(0);
  await page.getByTestId("image-filter-role").selectOption("explore");
  await expect(picker.getByTestId("image-option-rust-coding")).toBeVisible();
  await page.getByTestId("image-filter-role").selectOption("coding");
  await expect(picker.getByTestId("image-option-rust-explore")).toHaveCount(0);

  // The trap: a text field for the reference. Nothing in the profile form takes a digest or a reference.
  await expect(page.getByLabel(/digest/i)).toHaveCount(0);
  await expect(page.getByPlaceholder(/sha256|registry/i)).toHaveCount(0);

  await picker.getByTestId("image-option-rust-coding").locator("input").check();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("qwen-explorer").fill("rust-worker");
  await dialog.getByLabel("Name", { exact: true }).fill("Rust worker");
  await dialog.getByLabel("Profile purpose").fill("Coding in Rust");
  await dialog.getByLabel("Service account", { exact: false }).first().fill("worker");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0].body.kind).toBe("profile");
  expect(posts[0].body.body.image).toBe("rust-coding");
  expect(posts[0].body.body.image_digest).toBeUndefined();
});

test("an old profile with only a reference says it does not run and is saved only with an image chosen", async ({ page }) => {
  const writes = await setup(page);
  await (await openEntity(page, "old-worker")).getByRole("button", { name: "Edit" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByTestId("profile-legacy-image")).toContainText("does not run");
  await expect(dialog.getByTestId("profile-legacy-image")).toContainText("old/worker@sha256:abc");
  await expect(dialog.getByRole("button", { name: "Save" })).toBeDisabled();

  await dialog.getByTestId("image-option-rust-coding").locator("input").check();
  await expect(dialog.getByRole("button", { name: "Save" })).toBeEnabled();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0].path).toBe(`/model-catalog/${oldProfile.id}`);
  expect(writes[0].body.body.image).toBe("rust-coding");
  expect("image_digest" in writes[0].body.body).toBe(false);
});
