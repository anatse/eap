import { test, expect } from "@playwright/test";
import { API_BASE, seedRepoInOrg } from "./fixtures";

// UI-3c DoD: a formal, committed Playwright spec covering the org tree,
// role bindings, and branch protection rules, all driven from the real
// UI against the real backend. The org itself is created *through the
// UI* (not a fixture helper) so the signed-in `demo` user is its real
// Owner -- role bindings and branch protection both require real admin/
// grant standing the auto-Owner grant is what actually provides.

test("org tree, role bindings, and branch protection rules all reflect real repository state", async ({ page }) => {
  const suffix = Date.now();
  const orgName = `Acme ${suffix}`;
  const orgSlug = `acme_${suffix}`;

  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  // --- Org tree: create a real root org through the real UI ---
  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name").fill(orgName);
  await page.getByPlaceholder("Slug").fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  // Seed a real repo inside the org, authenticated as this same signed-in
  // user (their own token, not a service-account shortcut) -- no
  // repo-creation UI exists yet, a named scope limit, not a workaround.
  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);
  const { repoPath } = await seedRepoInOrg(accessToken!, org.id);

  await page.goto(`/orgs/${org.id}`);
  await expect(page.getByRole("heading", { name: orgName })).toBeVisible();

  // --- Role bindings: the real auto-Owner grant, plus a real add/delete ---
  // The page is in tabs; members have their own. One row per person, each binding a chip on it (an `allow` is not spelled out).
  await page.getByTestId("org-tab-members").click();
  const ownerRow = page.locator("li", { hasText: "owner" });
  await expect(ownerRow).toBeVisible();
  await expect(ownerRow.getByText("owner", { exact: true })).toBeVisible();

  // UI-17: a real Keycloak user, picked through the real search picker
  // (NF-26's own `GET /users`) -- `demo` already holds the auto-granted
  // `owner`/`allow` binding above, so a second `reader`/`allow` binding
  // for the same subject is a real, distinct binding (the unique constraint
  // is `(org_id, subject, role)`), not a duplicate -- shown as a second
  // chip on the same person's row.
  await page.getByRole("button", { name: "Select a user…" }).click();
  await page.getByPlaceholder("Search users by name or email…").fill("demo");
  await page.getByLabel("Suggestions").getByText("Demo User").click();
  await page.getByRole("button", { name: "Add", exact: true }).click();

  const readerRow = page.locator("li", { hasText: "reader" });
  await expect(readerRow).toBeVisible();
  await expect(readerRow.getByText("Demo User")).toBeVisible();

  await readerRow.getByRole("button", { name: "Remove binding: reader" }).click();
  await expect(page.locator("li", { hasText: "reader" })).toHaveCount(0);

  // --- UI-8c: task reference patterns, a real add/delete round trip,
  // url_template included so it's real, not just the bare pattern. ---
  await page.getByTestId("org-tab-rules").click();
  await expect(page.getByText("No task reference patterns configured.")).toBeVisible();
  // The form opens on request.
  await page.getByRole("button", { name: "New pattern" }).click();
  await page.getByPlaceholder("Tracker name (e.g. jira)").fill("jira");
  await page.getByPlaceholder("Pattern (regex, e.g. [A-Z]+-[0-9]+)").fill("[A-Z]+-[0-9]+");
  await page.getByPlaceholder("URL template, optional (https://.../browse/{ref})").fill("https://acme.atlassian.net/browse/{ref}");
  await page.getByRole("button", { name: "Add pattern" }).click();
  const patternRow = page.locator("li", { hasText: "jira" });
  await expect(patternRow).toBeVisible();
  await expect(patternRow.getByText("https://acme.atlassian.net/browse/{ref}")).toBeVisible();

  await patternRow.getByTitle("Remove pattern").click();
  await expect(page.getByText("No task reference patterns configured.")).toBeVisible();

  // --- Quick setup: this seeded repo was never pushed to, so it's a
  // real, naturally-empty repository -- GitHub's own "Quick setup" page
  // is what should render, with a real, correctly org-qualified clone
  // URL, not a generic "not found" error. The repositories are on the overview tab.
  await page.getByTestId("org-tab-overview").click();
  await expect(page.getByText(repoPath)).toBeVisible();
  await page.getByTitle("Browse files").click();
  await expect(page).toHaveURL(/\/tree$/);
  await expect(page.getByRole("heading", { name: "Quick setup" })).toBeVisible();
  const cloneUrl = `${API_BASE}/${orgSlug}/${repoPath}.git`;
  await expect(page.getByText(cloneUrl, { exact: true })).toBeVisible();
  // Both the "create a new repository" and "push an existing repository"
  // command blocks legitimately contain their own `git remote add
  // origin <url>` line -- assert there are two, not one specific match.
  await expect(page.getByText(`git remote add origin ${cloneUrl}`)).toHaveCount(2);

  // --- Branch protection: reached from the org's own repo list ---
  await page.goBack();
  await expect(page.getByText(repoPath)).toBeVisible();
  await page.getByText(repoPath).click();
  await expect(page.getByText("No protection rules on this repo.")).toBeVisible();

  await page.getByPlaceholder("Pattern (e.g. main, release/*)").fill("main");
  await page.getByRole("button", { name: "Add rule" }).click();
  await expect(page.getByText("main", { exact: true })).toBeVisible();
  await expect(page.getByText("no force push")).toBeVisible();

  await page.getByTitle("Remove rule").click();
  await expect(page.getByText("No protection rules on this repo.")).toBeVisible();
});
