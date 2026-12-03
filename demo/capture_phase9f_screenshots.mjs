// Capture browser evidence for the Phase 9f live run. The API evidence is
// authoritative; these screenshots make the check run and its finding easy
// to inspect in the human UI.

import { chromium } from "../web/node_modules/playwright/index.mjs";
import { mkdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

const artifactDir = resolve(process.argv[2] ?? "demo/evidence/phase9f-live");
const webBase = process.env.DEMO_WEB_URL ?? "https://127.0.0.1:5173";
const apiBase = process.env.DEMO_API_URL ?? "https://127.0.0.1:8080";
const manifest = JSON.parse(readFileSync(resolve(artifactDir, "manifest.json"), "utf8"));
const phase9e = JSON.parse(readFileSync(resolve(artifactDir, "phase9e/manifest.json"), "utf8"));
mkdirSync(artifactDir, { recursive: true });

async function formToken() {
  const response = await fetch("http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token", {
    method: "POST",
    body: new URLSearchParams({ grant_type: "client_credentials", client_id: "platform-server", client_secret: "platform-server-secret" }),
  });
  return (await response.json()).access_token;
}

const ownerToken = await formToken();
const users = await (await fetch(`${apiBase}/users?search=demo&limit=10`, { headers: { Authorization: `Bearer ${ownerToken}` } })).json();
const demoSub = users.items.find((user) => user.username === "demo")?.sub;
if (!demoSub) throw new Error("demo subject was not found");
await fetch(`${apiBase}/orgs/${manifest.system_id}/role-bindings`, {
  method: "POST",
  headers: { Authorization: `Bearer ${ownerToken}`, "Content-Type": "application/json" },
  body: JSON.stringify({ subject: demoSub, role: "owner" }),
});

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
const page = await context.newPage();

await page.goto(`${webBase}/`, { waitUntil: "domcontentloaded" });
if (await page.getByRole("button", { name: "Sign in" }).isVisible().catch(() => false)) {
  await Promise.all([page.waitForURL(/127\.0\.0\.1:8081|localhost:8081/), page.getByRole("button", { name: "Sign in" }).click()]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173|localhost:5173/), page.locator("#kc-login").click()]);
}
await page.getByRole("heading", { name: "Repositories" }).waitFor({ state: "visible", timeout: 15_000 });

const goodCommitPath = `/repos/${phase9e.implementation_repo_id}/commits/${manifest.reachable_check_sha}`;
await page.goto(`${webBase}${goodCommitPath}`, { waitUntil: "networkidle" });
await page.getByText("spec/traceability", { exact: true }).waitFor({ state: "visible", timeout: 15_000 });
const detailsButton = page.getByRole("button", { name: "Raw details" }).last();
if (await detailsButton.isVisible().catch(() => false)) await detailsButton.click();
await page.screenshot({ path: resolve(artifactDir, "03-reachable-traceability-check.png"), fullPage: true });

await page.goto(`${webBase}/repos/${phase9e.implementation_repo_id}/agent-activity`, { waitUntil: "networkidle" });
await page.getByText("Artifact traceability", { exact: true }).first().waitFor({ state: "visible", timeout: 15_000 });
await page.screenshot({ path: resolve(artifactDir, "04-agent-artifact-traceability.png"), fullPage: true });

await page.goto(`${webBase}/repos/${phase9e.implementation_repo_id}/commits/${manifest.drift_check_sha}`, { waitUntil: "networkidle" });
await page.getByText("spec/traceability", { exact: true }).waitFor({ state: "visible", timeout: 15_000 });
const commitDetails = page.getByRole("button", { name: "Raw details" }).last();
if (await commitDetails.isVisible().catch(() => false)) await commitDetails.click();
await page.screenshot({ path: resolve(artifactDir, "05-structural-drift-finding.png"), fullPage: true });

await browser.close();
console.log(`Captured Phase 9f screenshots in ${artifactDir}`);
