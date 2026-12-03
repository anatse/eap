import { test, expect, type Route } from "@playwright/test";

// agent-images-and-run-journal 1.6 (REQ-ARI-004): a task whose stack the organization has no image for says which stack, in words, on the
// tasks page; a task that waits for a free slot keeps its own line. The API is intercepted -- the server side is proven against a real
// database by `crates/metadata` and `apps/server`'s own tests.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";

function task(id: string, title: string, wait: Record<string, unknown>) {
  return {
    id, repo_id: repoId, title, description: "", status: "open", priority: "normal", claimed_by: null, author_subject: "alice",
    created_at: "2026-10-08T08:00:00Z", updated_at: "2026-10-08T08:00:00Z", skill_tags: ["kotlin"], dispatch_wait: wait,
  };
}

test("a task with no image of its stack says which stack is missing", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks`) {
      await route.fulfill({ json: [
        task("11111111-1111-4111-8111-111111111111", "Kotlin task", { kind: "queued", reason: "no_profile_for_stack: kotlin" }),
        task("22222222-2222-4222-8222-222222222222", "Busy task", { kind: "queued", reason: "profile_slot" }),
      ] });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/tasks`);

  const kotlin = page.getByRole("listitem").filter({ hasText: "Kotlin task" });
  await expect(kotlin.getByRole("status")).toContainText("no image of the kotlin stack in the organization");
  const busy = page.getByRole("listitem").filter({ hasText: "Busy task" });
  await expect(busy.getByRole("status")).toContainText("the profile has no free slot");
  await expect(busy.getByRole("status")).not.toContainText("stack");
});
