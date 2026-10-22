import { test, expect, type Route } from "@playwright/test";

// plw 4.48 (REQ-PLW-017): a task that waits because the circuit breaker of its deployment is open shows the wait like any model-limit
// wait, says in its tooltip that it is the breaker and what "Continue now" does to it (closes the breaker for every task of the deployment).
// The API is intercepted; the server side is proven against a real database by `apps/server` and `crates/metadata`.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const waitingId = "33333333-3333-4333-8333-333333333333";

test("a task waiting for an open breaker says so and continues now", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  let waiting = true;
  const resumes: string[] = [];
  const handler = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks` && request.method() === "GET") {
      await route.fulfill({ json: [{
        id: waitingId, repo_id: repoId, title: "Waits for the breaker", description: "", status: "in_progress", priority: "normal", claimed_by: "alice",
        author_subject: "alice", created_at: "2026-10-15T08:00:00Z", updated_at: "2026-10-15T08:00:00Z", skill_tags: [],
        ...(waiting ? { model_limit_wait: { deployment: "guarded-model", deployment_id: "c0764dda-2304-4af2-b798-987f1c43d428", limit_source: "circuit_breaker", resumes_at: "2026-10-15T08:05:00Z", waited_seconds: 120, limit_seconds: 172800 } } : {}),
      }] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${waitingId}/resume-wait` && request.method() === "POST") {
      resumes.push(url.pathname);
      waiting = false;
      await route.fulfill({ json: { retries_resumed: 1, pauses_lifted: 1, breakers_closed: 1 } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", handler);
  await page.route("https://127.0.0.1:8080/**", handler);

  await page.goto(`/repos/${repoId}/tasks`);
  const row = page.getByRole("listitem").filter({ hasText: "Waits for the breaker" });
  await expect(row.getByRole("status")).toContainText("guarded-model");
  await expect(row.getByRole("status")).toContainText("08:05 UTC");
  await expect(row.locator("[title]").filter({ hasText: "guarded-model" }).first()).toHaveAttribute("title", /circuit breaker is open.*closes the breaker for every task/);

  await row.getByRole("button", { name: "Continue now" }).click();
  await expect(row.getByRole("status")).toHaveCount(0);
  expect(resumes).toHaveLength(1);
});
