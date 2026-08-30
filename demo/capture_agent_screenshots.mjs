// Capture fixed browser evidence for scenario_agent_showcase.sh.
// Uses the same real Keycloak login and the same Playwright package as web/e2e.

import { chromium } from "./../web/node_modules/playwright/index.mjs";
import { readFileSync, mkdirSync } from "node:fs";
import { resolve } from "node:path";

const artifactDir = resolve(process.argv[2] ?? "demo/evidence/agent-showcase");
const webBase = process.env.DEMO_WEB_URL ?? "https://127.0.0.1:5173";
const manifest = JSON.parse(readFileSync(resolve(artifactDir, "manifest.json"), "utf8"));
mkdirSync(artifactDir, { recursive: true });

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
const page = await context.newPage();

await page.goto(`${webBase}/`, { waitUntil: "domcontentloaded" });
if (await page.getByRole("button", { name: "Sign in" }).isVisible().catch(() => false)) {
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081|localhost:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:5173|localhost:5173/),
    page.locator("#kc-login").click(),
  ]);
  // The callback URL matches the web origin before the SPA has exchanged
  // the code for tokens. Wait for a real authenticated page, not merely the
  // redirect landing point.
  await page.getByRole("heading", { name: "Repositories" }).waitFor({ state: "visible", timeout: 15_000 });
}

async function capture(name, path, readyText) {
  await page.goto(`${webBase}${path}`, { waitUntil: "networkidle" });
  if (readyText) await page.getByText(readyText, { exact: false }).first().waitFor({ state: "visible", timeout: 15_000 });
  await page.screenshot({ path: resolve(artifactDir, name), fullPage: true });
  console.log(`captured ${name}`);
}

await page.goto(`${webBase}/repos/${manifest.repo_id}/spec`, { waitUntil: "networkidle" });
await page.getByText("Session Authentication", { exact: true }).first().waitFor({ state: "visible", timeout: 15_000 });
await page.getByText("Session Authentication", { exact: true }).first().click();
await page.getByText("Expired sessions are rejected", { exact: true }).waitFor({ state: "visible", timeout: 15_000 });
await page.screenshot({ path: resolve(artifactDir, "01-open-specification.png"), fullPage: true });
console.log("captured 01-open-specification.png");
await capture("09-architecture-model.png", `/repos/${manifest.repo_id}/architecture`, "Session Authentication");
await capture("02-merge-request-build.png", `/repos/${manifest.repo_id}/merge-requests/${manifest.mr_id}?tab=builds`, "agent/validate");
await capture("03-agent-activity.png", `/repos/${manifest.repo_id}/agent-activity`, "via MCP");
await capture("06-stacked-mr-agent-two.png", `/repos/${manifest.repo_id}/merge-requests/${manifest.child_mr_id}`, "Add current-session regression");
await capture("07-stacked-mr-agent-three.png", `/repos/${manifest.repo_id}/merge-requests/${manifest.third_agent_mr_id}`, "Add session boundary regression");
await capture("08-stacked-mr-parent-after-merge.png", `/repos/${manifest.repo_id}/merge-requests/${manifest.mr_id}`, "Reject expired sessions");

// The MCP PAT belongs to the service-account identity used by the black-box
// client, while this browser is the real `demo` user. Mint a separate,
// browser-owned grant through the same REST API so the screenshot proves the
// human-facing grant/revocation surface without ever displaying the MCP
// secret. Revoke it through the actual UI button, then capture the audit row.
const browserToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
const browserGrant = await page.evaluate(async ({ token, repoId }) => {
  const response = await fetch("https://127.0.0.1:8080/pats", {
    method: "POST",
    headers: { "Authorization": `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify({
      name: "agent-showcase-browser-view",
      kind: "agent",
      repo_ids: [repoId],
      path_globs: ["src/*"],
      tool_allowlist: ["get_file_content", "get_diff"],
    }),
  });
  if (!response.ok) throw new Error(`browser grant mint failed: HTTP ${response.status}`);
  return await response.json();
}, { token: browserToken, repoId: manifest.repo_id });
if (!browserGrant?.id) throw new Error("browser grant mint returned no id");

await capture("04-agent-grant-active.png", "/agent-grants", "agent-showcase-browser-view");
const grantRow = page.locator("li", { hasText: "agent-showcase-browser-view" }).first();
await grantRow.getByRole("button").click();
await page.getByText("Revoked", { exact: true }).waitFor({ state: "visible", timeout: 15_000 });
await page.screenshot({ path: resolve(artifactDir, "05-agent-grant-revoked.png"), fullPage: true });
console.log("captured 05-agent-grant-revoked.png");

await browser.close();
