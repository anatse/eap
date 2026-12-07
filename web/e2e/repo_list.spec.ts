import { test, expect } from "@playwright/test";
import { API_BASE, pushOverHttp, seedRepoInOrg, getUserAccessToken } from "./fixtures";

// A real, direct user request (not a plan row): the repo list showed no
// way to tell which repos had recent activity, and no way to tell which
// organization owned which repo -- "репы идут сплошным списком,
// организации как будто существуют отдельно." Both fixed together since
// they're the same table: a real "Organization" column (`org.path`, not
// just the raw `org_id` the API already carried) and a real,
// independently-computed "Last updated" column (`RepoResponse.updated_at`,
// the real last ref-update time -- see that field's own backend doc),
// both sortable by clicking their header.

test("the repo list shows each repo's real organization and sorts by real last-updated time", async ({ page }) => {
  const suffix = Date.now();
  const orgAName = `Acme List A ${suffix}`;
  const orgASlug = `acme_list_a_${suffix}`;
  const orgBName = `Acme List B ${suffix}`;
  const orgBSlug = `acme_list_b_${suffix}`;

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // --- Two real orgs, through the real UI, so `demo` is their own real
  // Owner (same reasoning `orgs.spec.ts`/`repo_lifecycle.spec.ts` already
  // establish). ---
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  for (const [name, slug] of [[orgAName, orgASlug], [orgBName, orgBSlug]]) {
    await page.getByRole("button", { name: "New organization" }).click();
    await page.getByRole("dialog").getByRole("textbox", { name: "Name", exact: true }).fill(name);
    await page.getByRole("dialog").getByRole("textbox", { name: "Slug" }).fill(slug);
    await page.getByRole("dialog").getByRole("button", { name: "Create" }).click();
    await expect(page.getByText(name)).toBeVisible();
  }

  const accessToken = await getUserAccessToken();
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string; path: string }[];
  const orgA = orgs.find((o) => o.name === orgAName);
  const orgB = orgs.find((o) => o.name === orgBName);
  if (!orgA || !orgB) throw new Error(`expected to find both just-created orgs in GET /orgs`);

  // --- Two real repos, one per org -- the "which org owns this repo"
  // question the Organization column exists to answer. ---
  const fixturePrefix = `e2e-language-${suffix}`;
  const { repoId: repoAId, repoPath: repoAPath } = await seedRepoInOrg(accessToken!, orgA.id, fixturePrefix);
  const { repoPath: repoBPath } = await seedRepoInOrg(accessToken!, orgB.id, fixturePrefix);

  // --- A real push into repo A only, over the real HTTP transport (not
  // `disk_path` -- never reaches the REF read-model this column's own
  // real signal, `ref.updated_at`, is computed from). Repo B stays
  // untouched, so it must sort as *older* activity than A even though
  // both repos were created moments apart. ---
  await pushOverHttp(accessToken!, repoAId, repoAPath, orgA.id, "main.rs", "fn main() {}\n", "a real Rust push to mark this repo as recently active");

  // Prove the API contract independently of the table: Rust is selected by
  // a real file in A's default-branch tree, while an unknown classifier
  // value is compatibility-neutral and does not hide either repository.
  const rustRes = await fetch(`${API_BASE}/repos?language=Rust`, { headers: { Authorization: `Bearer ${accessToken}` } });
  expect(rustRes.ok).toBe(true);
  const rustRepos = (await rustRes.json()) as { path: string }[];
  expect(rustRepos.some((repo) => repo.path === repoAPath)).toBe(true);
  expect(rustRepos.some((repo) => repo.path === repoBPath)).toBe(false);
  const unknownRes = await fetch(`${API_BASE}/repos?language=UnknownLanguage`, { headers: { Authorization: `Bearer ${accessToken}` } });
  expect(unknownRes.ok).toBe(true);
  const unknownRepos = (await unknownRes.json()) as { path: string }[];
  expect(unknownRepos.some((repo) => repo.path === repoAPath)).toBe(true);
  expect(unknownRepos.some((repo) => repo.path === repoBPath)).toBe(true);

  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();
  // The list is paged after the stand grows beyond one page. Use the same
  // real user-facing search to reveal this test's two uniquely-prefixed
  // repositories before asserting their rows and sort order.
  await page.getByPlaceholder(/Find a repository/).fill(fixturePrefix);

  // Real org paths are visible, not just the two repos existing in one
  // undifferentiated list.
  const repoARow = page.locator('[data-slot="table-row"]', { hasText: repoAPath });
  const repoBRow = page.locator('[data-slot="table-row"]', { hasText: repoBPath });
  await expect(repoARow).toBeVisible();
  await expect(repoBRow).toBeVisible();
  await expect(repoARow.getByText(orgA.path, { exact: true })).toBeVisible();
  await expect(repoBRow.getByText(orgB.path, { exact: true })).toBeVisible();

  // --- Sorting by "Last updated": a fresh click defaults to newest
  // first, so the just-pushed repo A must appear above the untouched
  // repo B. ---
  await page.getByRole("button", { name: "Last updated" }).click();
  async function indexOf(path: string): Promise<number> {
    const paths = await page.locator('[data-slot="table-row"] a[href^="/repos/"]').allTextContents();
    const i = paths.indexOf(path);
    if (i === -1) throw new Error(`expected to find ${path} in the rendered repo list: ${paths.join(", ")}`);
    return i;
  }
  expect(await indexOf(repoAPath)).toBeLessThan(await indexOf(repoBPath));

  // Clicking the same header again reverses to oldest-first -- B (never
  // touched since creation) now sorts above A.
  await page.getByRole("button", { name: "Last updated" }).click();
  expect(await indexOf(repoBPath)).toBeLessThan(await indexOf(repoAPath));

  // --- GPT-06: language filtering is a real server-side tree query. The
  // selected repo has a real Rust file on its default branch; the sibling
  // repo is still empty and must disappear from the filtered result. ---
  const languageFilter = page.getByRole("combobox", { name: "Filter by language" });
  await languageFilter.click();
  await page.getByRole("option", { name: "Rust", exact: true }).click();
  await expect(repoARow).toBeVisible();
  await expect(repoBRow).not.toBeVisible();

  // Returning to the neutral option restores the complete real list. This
  // also exercises the filter's explicit "no filter" request path. ---
  await languageFilter.click();
  await page.getByRole("option", { name: "All languages", exact: true }).click();
  await expect(repoBRow).toBeVisible();
});
