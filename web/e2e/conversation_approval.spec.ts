import { test, expect, type Route } from "@playwright/test";

// REQ-AAP-009 (the 2026-11-23 client incident): the approval of a conversation version belongs to
// a person. The page offers it from the session's own durable answer (version_approval), not from
// scanning events -- an approval an agent recorded for itself must not hide the button from the
// person it belongs to, and an approval of the current version by a person must show as done.
// The API is intercepted -- the boundary itself (an agent token refused, only a human approval
// counting) is proven against a real database by `apps/server`'s own tests.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const sessionId = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

const session = (approval: Record<string, unknown> | null) => ({
  id: sessionId, repo_id: repoId, subject: "authoring-agent", title: "The change's conversation",
  mode: "intent", intent_sha: "intent-v1", spec_sha: "spec-v1", status: "open", next_sequence: 4,
  created_at: "2026-11-23T10:00:00Z", updated_at: "2026-11-23T11:00:00Z", version_approval: approval,
});

test("an agent-recorded approval does not hide the person's approval action", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/conversations/${sessionId}`) {
      // What the incident looked like: an approval exists, named by nobody a person recognizes.
      await route.fulfill({ json: session({ approved_by: "authoring-agent", approved_kind: "agent", created_at: "2026-11-23T10:30:00Z" }) });
    } else if (url.pathname === `/repos/${repoId}/conversations/${sessionId}/events`) {
      await route.fulfill({ json: [] });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { subject: "authoring-agent", items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/conversations/${sessionId}`);

  await expect(page.getByTestId("version-approved")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Approve" })).toBeVisible();
});

test("a person's approval of the current version shows as done", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/conversations/${sessionId}`) {
      await route.fulfill({ json: session({ approved_by: "the-person", approved_kind: "human", created_at: "2026-11-23T10:30:00Z" }) });
    } else if (url.pathname === `/repos/${repoId}/conversations/${sessionId}/events`) {
      await route.fulfill({ json: [] });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { subject: "authoring-agent", items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/conversations/${sessionId}`);

  await expect(page.getByTestId("version-approved")).toBeVisible();
  await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);
});
