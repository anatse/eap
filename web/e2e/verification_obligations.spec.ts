import { test, expect } from "@playwright/test";
import { API_BASE, createMrViaApi, seedMrFixture, getUserAccessToken } from "./fixtures";

// EE-1 task 3.3 (REQ-UVE-012): the existing MR page shows the merge
// gate's per-obligation explanation — required checks with their states
// (missing/failed/running/satisfied), the reuse being visible: a
// satisfied obligation reads as covered by the already-completed shared
// run, i.e. no separate acceptance job was started for it. No separate
// dashboard: the panel lives on the existing MR detail page's overview
// tab. Real Keycloak login, a real fixture repo, no mocks — the same
// standing as merge_requests.spec.ts.

async function loginAndCreateOrg(page: import("@playwright/test").Page, orgName: string, orgSlug: string): Promise<{ accessToken: string; orgId: string }> {
  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:517[34]/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  await page.getByRole("link", { name: "Organizations" }).click();
  await expect(page).toHaveURL(/\/orgs$/);
  await page.getByRole("button", { name: "New organization" }).click();
  await page.getByPlaceholder("Name", { exact: true }).fill(orgName);
  await page.getByPlaceholder("Slug", { exact: true }).fill(orgSlug);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(orgName)).toBeVisible();

  const accessToken = await getUserAccessToken();
  const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
  const orgs = (await orgsRes.json()) as { id: string; name: string }[];
  const org = orgs.find((o) => o.name === orgName);
  if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);
  return { accessToken: accessToken!, orgId: org.id };
}

/// Reports the required context's check run through the real
/// `POST .../check-runs` route (write on the repo, same standing a real
/// CI credential holds) — success or failure, per REQ-UVE-012's states.
async function reportCheckRun(accessToken: string, repoId: string, sha: string, conclusion: "success" | "failure"): Promise<void> {
  const res = await fetch(`${API_BASE}/repos/${repoId}/commits/${sha}/check-runs`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({
      context: "architecture/conformance",
      status: "completed",
      conclusion,
      details_json: { summary: "e2e obligations fixture" },
    }),
  });
  if (!res.ok) {
    throw new Error(`failed to report the obligations check run: HTTP ${res.status}`);
  }
}

test("the MR page explains the merge gate per obligation, with the reuse visible", async ({ page }) => {
  const suffix = Date.now();
  const { accessToken, orgId } = await loginAndCreateOrg(page, `Obligations ${suffix}`, `obligations_${suffix}`);
  const fixture = await seedMrFixture(accessToken, orgId);

  // `main` requires the conformance check; the MR has no run for it yet,
  // so the gate is blocked with a missing obligation.
  const ruleRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/branch-protection`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({
      pattern: fixture.targetBranch,
      block_direct_push: false,
      block_force_push: true,
      required_approvals: 0,
      required_human_approvals: 0,
      allowed_pushers: [],
      required_check_contexts: ["architecture/conformance"],
    }),
  });
  expect(ruleRes.ok()).toBeTruthy();

  const mr = await createMrViaApi(accessToken, fixture.repoId, fixture.sourceBranch, fixture.targetBranch, "Obligations MR");

  await page.goto(`/repos/${fixture.repoId}/merge-requests/${mr.id}`);
  const panel = page.getByTestId("verification-obligations");
  await expect(panel).toBeVisible();
  const obligation = panel.getByTestId("verification-obligation").filter({ hasText: "architecture/conformance" });
  await expect(obligation).toBeVisible();
  await expect(obligation.getByTestId("obligation-missing")).toBeVisible();

  // A failed run is a failed obligation, not a missing one — and it never
  // creates positive evidence (REQ-UVE-009's own rule, visible here).
  await reportCheckRun(accessToken, fixture.repoId, fixture.sourceOid, "failure");
  await page.reload();
  await expect(obligation.getByTestId("obligation-failed")).toBeVisible();

  // The success of the shared run satisfies the obligation and the reuse
  // is visible: covered by the completed run, no separate job started.
  await reportCheckRun(accessToken, fixture.repoId, fixture.sourceOid, "success");
  await page.reload();
  await expect(obligation.getByTestId("obligation-satisfied")).toBeVisible();
  await expect(obligation.getByText(/no separate acceptance job/i)).toBeVisible();
});
