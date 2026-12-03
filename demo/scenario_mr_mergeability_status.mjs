// openspec/changes/mr-mergeability-status, demonstration block 2.1-2.2.
//
// Drives the real, running app (https://127.0.0.1:5173 + :8080) with a
// real Playwright browser and a real Keycloak login -- the same pattern
// web/e2e/merge_requests.spec.ts already establishes -- plus real git
// pushes straight to each fixture repo's own disk_path (no HTTP push
// auth needed on this machine, matching web/e2e/fixtures.ts's own
// convention).
//
// 2.1: a clean merge request reads MERGEABLE; a real conflicting push
//      flips it to CONFLICT, names the file, and disables the merge
//      button -- all screenshotted from the real page.
// 2.2: a merge request stacked on an unmerged base reads blocked and
//      cannot be merged; once the base is merged for real, it becomes
//      mergeable and is merged through the real button.
//
// Usage: node demo/scenario_mr_mergeability_status.mjs
// (requires the demo stand up: ./demo/run-demo.sh up, or an already
// running server/vite pair, as this session already has)

import { chromium } from "playwright";
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const API_BASE = "https://127.0.0.1:8080";
const ARTIFACT_DIR = process.env.AGENT_ARTIFACT_DIR ?? `demo/evidence/mr-mergeability-status-${new Date().toISOString().replace(/[:.]/g, "-")}`;
import { mkdirSync } from "node:fs";
mkdirSync(ARTIFACT_DIR, { recursive: true });

function git(args, cwd) {
  execFileSync("git", args, { cwd, stdio: "pipe" });
}

let shot = 0;
async function screenshot(page, name) {
  shot += 1;
  const path = join(ARTIFACT_DIR, `${String(shot).padStart(2, "0")}-${name}.png`);
  await page.screenshot({ path, fullPage: true });
  console.log(`  screenshot: ${path}`);
}

function assert(cond, msg) {
  if (!cond) throw new Error(`FAIL: ${msg}`);
  console.log(`PASS: ${msg}`);
}

async function createRepo(accessToken, orgId, path) {
  const res = await fetch(`${API_BASE}/repos`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ path, org_id: orgId }),
  });
  if (!res.ok) throw new Error(`POST /repos -> ${res.status}: ${await res.text()}`);
  return res.json();
}

async function createMr(accessToken, repoId, body) {
  const res = await fetch(`${API_BASE}/repos/${repoId}/merge-requests`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}`, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) throw new Error(`POST /repos/${repoId}/merge-requests -> ${res.status}: ${await res.text()}`);
  return res.json();
}

async function mergeMr(accessToken, repoId, mrId) {
  const res = await fetch(`${API_BASE}/repos/${repoId}/merge-requests/${mrId}/merge`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accessToken}` },
  });
  return { status: res.status, body: await res.json() };
}

async function main() {
  const browser = await chromium.launch();
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();

  console.log("== login as demo ==");
  await page.goto("https://127.0.0.1:5173/");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await page.getByRole("heading", { name: "Репозитории" }).waitFor();
  const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
  assert(!!accessToken, "real Keycloak session established for demo");

  const suffix = Date.now();
  console.log("== org ==");
  await page.getByRole("link", { name: "Организации" }).click();
  await page.getByRole("button", { name: "Новая организация" }).click();
  const orgName = `Mergeability Demo ${suffix}`;
  await page.getByPlaceholder("Название").fill(orgName);
  await page.getByPlaceholder("Код").fill(`mergeability_demo_${suffix}`);
  await page.getByRole("button", { name: "Создать", exact: true }).click();
  await page.getByText(orgName).waitFor();
  const orgs = await (await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } })).json();
  const org = orgs.find((o) => o.name === orgName);
  assert(!!org, "org created through the real UI");

  // ---------------------------------------------------------------------
  // 2.1 -- clean merge reads MERGEABLE, a real conflicting push flips it
  // to CONFLICT with the real file named, and the merge button disables.
  // ---------------------------------------------------------------------
  console.log("== 2.1: mergeability status, real conflict ==");
  const repo1 = await createRepo(accessToken, org.id, `mr-status-conflict-${suffix}`);
  const work1 = mkdtempSync(join(tmpdir(), "mergeability-e2e-"));
  git(["init", "-q", "--initial-branch=main"], work1);
  git(["config", "user.email", "e2e@example.com"], work1);
  git(["config", "user.name", "E2E"], work1);
  writeFileSync(join(work1, "f.txt"), "base\n");
  git(["add", "."], work1);
  git(["commit", "-q", "-m", "base"], work1);
  git(["push", "-q", repo1.disk_path, "main"], work1);
  git(["checkout", "-q", "-b", "feature"], work1);
  writeFileSync(join(work1, "f.txt"), "feature version\n");
  git(["commit", "-q", "-am", "feature edit"], work1);
  git(["push", "-q", repo1.disk_path, "feature"], work1);

  const mr1 = await createMr(accessToken, repo1.id, {
    source_repo_id: repo1.id,
    source_branch: "feature",
    target_branch: "main",
    title: "Update f.txt",
    draft: false,
  });

  await page.goto(`https://127.0.0.1:5173/repos/${repo1.id}/merge-requests/${mr1.id}`);
  await page.getByText("Mergeable", { exact: false }).first().waitFor();
  await screenshot(page, "clean-mr-reads-mergeable");
  assert(true, "clean MR shows a Mergeable badge in the real UI before any merge attempt");
  const restBefore = await (await fetch(`${API_BASE}/repos/${repo1.id}/merge-requests/${mr1.id}`, { headers: { Authorization: `Bearer ${accessToken}` } })).json();
  assert(restBefore.mergeability.status === "MERGEABLE", "REST agrees: MERGEABLE");

  // A real conflicting push lands on main after the MR was opened.
  const workMain1 = mkdtempSync(join(tmpdir(), "mergeability-e2e-main-"));
  git(["clone", "-q", "--branch", "main", repo1.disk_path, "."], workMain1);
  git(["config", "user.email", "e2e@example.com"], workMain1);
  git(["config", "user.name", "E2E"], workMain1);
  writeFileSync(join(workMain1, "f.txt"), "main diverged\n");
  git(["commit", "-q", "-am", "diverge main"], workMain1);
  git(["push", "-q", repo1.disk_path, "main"], workMain1);

  await page.reload();
  await page.getByText("Conflicts", { exact: false }).first().waitFor();
  await screenshot(page, "conflict-blocks-merge-button");
  const mergeButton = page.getByRole("button", { name: "Смёржить", exact: true });
  assert(await mergeButton.isDisabled(), "the real Merge button is disabled once a real conflict exists");
  await page.getByText("f.txt", { exact: false }).first().waitFor();
  assert(true, "the real conflicting file (f.txt) is named on the page");
  const restAfter = await (await fetch(`${API_BASE}/repos/${repo1.id}/merge-requests/${mr1.id}`, { headers: { Authorization: `Bearer ${accessToken}` } })).json();
  assert(restAfter.mergeability.status === "CONFLICT", "REST agrees: CONFLICT");
  assert(JSON.stringify(restAfter.mergeability.conflicting_paths) === JSON.stringify(["f.txt"]), "REST names the exact real file");
  const mergeAttempt = await mergeMr(accessToken, repo1.id, mr1.id);
  assert(mergeAttempt.status === 409, "the server itself also refuses -- the disabled button is not the only guard");
  assert(JSON.stringify(mergeAttempt.body.conflicting_paths) === JSON.stringify(["f.txt"]), "the refusal names the file structurally, not just text");

  // ---------------------------------------------------------------------
  // 2.2 -- a stacked merge request cannot be merged before its own base;
  // once the base merges for real, it becomes mergeable and is merged
  // through the real button.
  // ---------------------------------------------------------------------
  console.log("== 2.2: stacked merge request order ==");
  const repo2 = await createRepo(accessToken, org.id, `mr-status-stack-${suffix}`);
  const work2 = mkdtempSync(join(tmpdir(), "mergeability-e2e-stack-"));
  git(["init", "-q", "--initial-branch=main"], work2);
  git(["config", "user.email", "e2e@example.com"], work2);
  git(["config", "user.name", "E2E"], work2);
  writeFileSync(join(work2, "f.txt"), "base\n");
  git(["add", "."], work2);
  git(["commit", "-q", "-m", "base"], work2);
  git(["push", "-q", repo2.disk_path, "main"], work2);
  git(["checkout", "-q", "-b", "feature-b"], work2);
  writeFileSync(join(work2, "b.txt"), "b\n");
  git(["add", "."], work2);
  git(["commit", "-q", "-m", "b"], work2);
  git(["push", "-q", repo2.disk_path, "feature-b"], work2);
  git(["checkout", "-q", "-b", "feature-c"], work2);
  writeFileSync(join(work2, "c.txt"), "c\n");
  git(["add", "."], work2);
  git(["commit", "-q", "-m", "c"], work2);
  git(["push", "-q", repo2.disk_path, "feature-c"], work2);

  const mrB = await createMr(accessToken, repo2.id, { source_repo_id: repo2.id, source_branch: "feature-b", target_branch: "main", title: "B", draft: false });
  const mrC = await createMr(accessToken, repo2.id, {
    source_repo_id: repo2.id,
    source_branch: "feature-c",
    target_branch: "main", // deliberately wrong -- the server derives the real target from B
    title: "C, stacked on B",
    draft: false,
    stacked_on_mr_id: mrB.id,
  });
  assert(mrC.target_branch === "feature-b", "the server derived C's real target from B, ignoring the client's own value");

  await page.goto(`https://127.0.0.1:5173/repos/${repo2.id}/merge-requests/${mrC.id}`);
  await page.getByText("Waiting on its base merge request", { exact: false }).first().waitFor();
  await screenshot(page, "stacked-mr-blocked-on-unmerged-base");
  const mergeButtonC = page.getByRole("button", { name: "Смёржить", exact: true });
  assert(await mergeButtonC.isDisabled(), "the real Merge button is disabled while C's base is still open");
  const mergeAttemptC = await mergeMr(accessToken, repo2.id, mrC.id);
  assert(mergeAttemptC.status === 409, "the server itself also refuses merging C before B");
  assert(mergeAttemptC.body.blocked_by_base_mr_id === mrB.id, "the refusal names B specifically");

  // Merge B for real, through the actual API (this scenario's own point
  // is the *order* guard, already proven in 2.1's sibling REST tests) --
  // C's target_branch telescopes onto B's own real target automatically.
  const mergedB = await mergeMr(accessToken, repo2.id, mrB.id);
  assert(mergedB.status === 200, `base B merged for real: ${JSON.stringify(mergedB.body)}`);

  await page.goto(`https://127.0.0.1:5173/repos/${repo2.id}/merge-requests/${mrC.id}`);
  await page.getByText("Mergeable", { exact: false }).first().waitFor();
  await screenshot(page, "stacked-mr-mergeable-after-base-merged");
  const restC = await (await fetch(`${API_BASE}/repos/${repo2.id}/merge-requests/${mrC.id}`, { headers: { Authorization: `Bearer ${accessToken}` } })).json();
  assert(restC.target_branch === "main", "C telescoped onto the real trunk, not left pointing at B's abandoned branch");
  assert(restC.mergeability.status === "MERGEABLE", "REST agrees: C is mergeable now that its base merged");

  const mergeButtonC2 = page.getByRole("button", { name: "Смёржить", exact: true });
  assert(!(await mergeButtonC2.isDisabled()), "the real Merge button is enabled now");
  await mergeButtonC2.click();
  // The action buttons only render for an open MR -- once the merge
  // lands and mr.status leaves "open", the whole row (including this
  // button) disappears from the page. Waiting on any "merged" text is
  // ambiguous here: B's own already-merged status badge (in the "stacked
  // on B" line above) already says so before C's own status changes.
  await mergeButtonC2.waitFor({ state: "detached" });
  await screenshot(page, "stacked-mr-merged-through-the-real-button");
  const restCMerged = await (await fetch(`${API_BASE}/repos/${repo2.id}/merge-requests/${mrC.id}`, { headers: { Authorization: `Bearer ${accessToken}` } })).json();
  assert(restCMerged.status === "merged", "C was merged for real, through the actual UI button");

  await browser.close();
  console.log(`\nEvidence: ${ARTIFACT_DIR}`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
