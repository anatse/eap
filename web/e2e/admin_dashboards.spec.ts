import { test, expect } from "@playwright/test";
import { API_BASE, seedRepoInOrg, seedSearchableCommit } from "./fixtures";

// UI-6 DoD: code search results, mirror sync status, node/health
// dashboards -- all driven from the real UI against the real backend.
// Three independent surfaces, one spec (each is small and shares the
// same real login), same shape `orgs.spec.ts` already established for
// UI-3's own multi-surface DoD.

test("code search, cluster nodes, and mirror sync status all reflect real backend state", async ({ page }) => {
  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));

  // NF-12 follow-up: strict mode refuses an org-less `POST /repos`
  // outright, so every repo this spec touches now needs a real org
  // `demo` owns -- created once here, up front, and reused for both the
  // search fixture below and the mirror repo further down (no reason
  // for two separate orgs in one spec).
  const suffix = Date.now();
  const orgName = `AdminDash ${suffix}`;
  await page.goto("/orgs");
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(`admin_dash_${suffix}`);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

  // --- Code search: a real commit pushed through the real HTTP git
  // transport (the only path that reaches the outbox/Kafka/search-indexer
  // pipeline at all -- see seedSearchableCommit's own doc), found by a
  // real tantivy query issued from the real UI ---
  // `seedSearchableCommit` itself polls the real search API until the
  // pushed commit is indexed (see its own doc for why the UI side can't
  // just wait longer instead -- `SearchPage` fires one query per
  // search, doesn't retry, so the query below is guaranteed to land after
  // indexing is already done, not race it).
  const { repoPath, uniqueTerm } = await seedSearchableCommit(accessToken!, org.id);
  await page.goto("/");
  await page.getByRole("textbox", { name: "Search repositories and code" }).fill(uniqueTerm);
  await page.getByRole("button", { name: /^Search commits for/ }).click();
  await expect(page).toHaveURL(/\/search\?.*type=commits/);
  await expect(page.getByText(uniqueTerm, { exact: false }).first()).toBeVisible();
  await expect(page.getByText(repoPath, { exact: true })).toBeVisible();

  // --- Cluster nodes: the real demo server's own live heartbeat row ---
  await page.getByRole("link", { name: "Cluster", exact: true }).click();
  await expect(page).toHaveURL(/\/cluster$/);
  const nodesRes = await fetch(`${API_BASE}/cluster/nodes`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const nodes = (await nodesRes.json()) as { node_id: string }[];
  expect(nodes.length).toBeGreaterThan(0);
  await expect(page.getByText(nodes[0].node_id, { exact: true })).toBeVisible();
  await expect(page.getByText(/live/)).toBeVisible();

  // --- Mirror sync status: a real org-scoped repo (mirrors require
  // `admin`, which an org-less repo has no distinct concept of --
  // `mirrors.rs`'s own doc), created through the real UI so demo is a
  // real Owner, then a real mirror created and listed through the UI ---
  const { repoId } = await seedRepoInOrg(accessToken!, org.id);

  await page.goto(`/repos/${repoId}/tree`);
  // Rare repo sections live under the tab row's "More" menu.
  await page.getByRole("button", { name: "More" }).click();
  await page.getByRole("link", { name: "Mirrors" }).click();
  await expect(page).toHaveURL(new RegExp(`/repos/${repoId}/mirrors$`));
  await expect(page.getByText("No mirrors configured.")).toBeVisible();

  await page.getByRole("button", { name: "New mirror" }).click();
  await page.getByPlaceholder("https://example.com/upstream.git").fill("https://example.invalid/upstream.git");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect(page.getByText("https://example.invalid/upstream.git")).toBeVisible();
  await expect(page.getByText("pending", { exact: true })).toBeVisible();

  // Reload -- a real persisted row, not local state.
  await page.reload();
  await expect(page.getByText("https://example.invalid/upstream.git")).toBeVisible();
});
