import { test, expect } from "@playwright/test";
import { createHmac } from "node:crypto";
import { createServer, type Server } from "node:http";
import { API_BASE, pushOverHttp, seedWebhookFixture } from "./fixtures";

// UI-12 DoD: webhook list/create/delete + delivery log, driven end to
// end against the real backend -- a real local HTTP receiver (verifying
// its own HMAC-SHA256 signature, the same real check
// `crates/auth`'s Rust `spawn_webhook_receiver` test helper performs),
// a real webhook registered through the real UI, a real `git push` over
// the real HTTP transport (never `disk_path` -- that never reaches the
// outbox -> Kafka pipeline a delivery rides, `pushOverHttp`'s own doc),
// and the real delivery log rendered from real `response_status`/
// `response_body` columns (NF-13).

interface ReceivedRequest {
  signatureValid: boolean;
  body: string;
}

function startWebhookReceiver(secret: string): Promise<{ server: Server; url: string; requests: ReceivedRequest[] }> {
  const requests: ReceivedRequest[] = [];
  return new Promise((resolve) => {
    const server = createServer((req, res) => {
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => chunks.push(chunk));
      req.on("end", () => {
        const body = Buffer.concat(chunks).toString("utf8");
        const expected = `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`;
        requests.push({ signatureValid: req.headers["x-hub-signature-256"] === expected, body });
        res.writeHead(200, { "Content-Type": "text/plain" });
        res.end("received by e2e receiver");
      });
    });
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      if (addr === null || typeof addr === "string") throw new Error("expected the e2e webhook receiver to bind a TCP port");
      resolve({ server, url: `http://127.0.0.1:${addr.port}/webhook`, requests });
    });
  });
}

test("register a webhook through the UI, see a real delivery in its log, then delete it", async ({ page }) => {
  const suffix = Date.now();
  const orgName = `Acme Webhooks ${suffix}`;
  const orgSlug = `acme_webhooks_${suffix}`;
  const secret = "e2e-webhook-secret";

  const { server, url: receiverUrl, requests } = await startWebhookReceiver(secret);
  try {
    await page.goto("/");
    await Promise.all([
      page.waitForURL(/127\.0\.0\.1:8081/),
      page.getByRole("button", { name: "Sign in" }).click(),
    ]);
    await page.fill("#username", "demo");
    await page.fill("#password", "Demo-Password-1!");
    await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
    await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

    await page.getByRole("link", { name: "Organizations" }).click();
    await expect(page).toHaveURL(/\/orgs$/);
    await page.getByRole("button", { name: "New organization" }).click();
    await page.getByPlaceholder("Name").fill(orgName);
    await page.getByPlaceholder("Slug").fill(orgSlug);
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page.getByText(orgName)).toBeVisible();

    const accessToken = await page.evaluate(() => sessionStorage.getItem("access_token"));
    const orgsRes = await fetch(`${API_BASE}/orgs`, { headers: { Authorization: `Bearer ${accessToken}` } });
    const orgs = (await orgsRes.json()) as { id: string; name: string }[];
    const org = orgs.find((o) => o.name === orgName);
    if (!org) throw new Error(`expected to find the just-created org ${orgName} in GET /orgs`);

    const fixture = await seedWebhookFixture(accessToken!, org.id);

    // --- Register the webhook through the real UI ---
    await page.goto("/");
    await page.getByRole("link", { name: fixture.repoPath }).click();
    await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/tree$`));
    await page.getByRole("link", { name: "Webhooks" }).click();
    await expect(page).toHaveURL(new RegExp(`/repos/${fixture.repoId}/webhooks$`));
    await expect(page.getByText("No webhooks configured.")).toBeVisible();

    await page.getByRole("button", { name: "New webhook" }).click();
    await page.getByPlaceholder("https://example.com/hooks/git").fill(receiverUrl);
    await page.getByPlaceholder("Signing secret").fill(secret);
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page.getByText(receiverUrl, { exact: true })).toBeVisible();

    const webhooksRes = await fetch(`${API_BASE}/repos/${fixture.repoId}/webhooks`, { headers: { Authorization: `Bearer ${accessToken}` } });
    const webhooks = (await webhooksRes.json()) as { id: string; url: string }[];
    const webhookId = webhooks.find((w) => w.url === receiverUrl)?.id;
    if (!webhookId) throw new Error("expected the just-created webhook to appear in GET /repos/{id}/webhooks");

    // --- A real push over the real HTTP transport, so the outbox ->
    // Kafka -> webhook-notifier pipeline actually fires ---
    await pushOverHttp(accessToken!, fixture.repoId, fixture.repoPath, org.id, "a.txt", "hello\n", "trigger webhook");

    // Poll the real delivery-log API directly first (same reasoning as
    // `seedSearchableCommit`/`seedTaskReferenceFixture`: the UI's own
    // delivery panel fetches once on mount and never re-polls on its
    // own, so racing a live re-render would be asserting on a stale
    // "No deliveries yet" that the panel never refreshes out of).
    const deadline = Date.now() + 30_000;
    let delivered = false;
    while (Date.now() < deadline) {
      const res = await fetch(`${API_BASE}/repos/${fixture.repoId}/webhooks/${webhookId}/deliveries`, { headers: { Authorization: `Bearer ${accessToken}` } });
      const deliveries = (await res.json()) as { status: string }[];
      if (deliveries.some((d) => d.status === "delivered")) {
        delivered = true;
        break;
      }
      await new Promise((resolve) => setTimeout(resolve, 500));
    }
    if (!delivered) throw new Error("webhook delivery never reached 'delivered' within 30s");

    // --- Expand the row and see the real delivery, real response
    // status included (NF-13) ---
    await page.reload();
    await page.getByText(receiverUrl, { exact: true }).click();
    // Scoped to the inner delivery-log list, not the outer webhook `<li>`
    // -- the outer row's own text also contains "refs/heads/main" once
    // its `WebhookDeliveriesPanel` is expanded inside it, which a bare
    // `page.locator("li", { hasText: ... })` would match too (found by
    // hand: a real strict-mode violation, two matches).
    const deliveryRow = page.locator("ul.divide-y.rounded-lg.border.bg-background li", { hasText: "refs/heads/main" });
    await expect(deliveryRow).toBeVisible();
    await expect(deliveryRow.getByText("200", { exact: true })).toBeVisible();

    expect(requests.length).toBeGreaterThan(0);
    expect(requests.every((r) => r.signatureValid)).toBe(true);

    // --- Delete through the UI ---
    await page.getByTitle("Delete webhook").click();
    await expect(page.getByText("No webhooks configured.")).toBeVisible();
  } finally {
    server.close();
  }
});
