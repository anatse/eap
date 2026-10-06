import { test, expect, type Page, type Route } from "@playwright/test";

// reopen-cancelled-task 2.1 (REQ-RCT-003): a cancelled task offers "Return to the queue", the call is the reopen route, the list is
// read again after it, and a refusal of the platform is shown instead of a silent failure. The API is intercepted.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";

function task(id: string, title: string, status: string) {
  return {
    id, repo_id: repoId, title, description: "", status, priority: "normal", author_subject: "alice",
    created_at: "2026-10-06T08:00:00Z", updated_at: "2026-10-06T08:00:00Z", skill_tags: [],
  };
}

async function mock(page: Page, state: { tasks: ReturnType<typeof task>[]; reopened: string[]; refuse: string[] }) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    const reopen = new RegExp(`^/repos/${repoId}/tasks/([^/]+)/reopen$`).exec(url.pathname);
    if (url.pathname === `/repos/${repoId}/tasks` && request.method() === "GET") {
      await route.fulfill({ json: state.tasks });
    } else if (reopen && request.method() === "POST") {
      const id = reopen[1] ?? "";
      state.reopened.push(id);
      if (state.refuse.includes(id)) {
        await route.fulfill({ status: 409, json: "a run under way; it cannot return to the queue now" });
      } else {
        state.tasks = state.tasks.map((t) => (t.id === id ? { ...t, status: "open" } : t));
        await route.fulfill({ json: state.tasks.find((t) => t.id === id) });
      }
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
}

test("only a cancelled task offers the return; it reads the list again and the task is open", async ({ page }) => {
  const state = { tasks: [task("t-cancelled", "Cancelled by mistake", "cancelled"), task("t-done", "Finished task", "done"), task("t-open", "Waiting task", "open")], reopened: [] as string[], refuse: [] as string[] };
  await mock(page, state);
  await page.goto(`/repos/${repoId}/tasks`);
  await expect(page.getByText("Cancelled by mistake")).toBeVisible();

  // One button on the page: the cancelled task's. The done and the open task have none.
  const buttons = page.getByRole("button", { name: "Return to the queue", exact: true });
  await expect(buttons).toHaveCount(1);
  await expect(page.locator("li", { hasText: "Cancelled by mistake" }).getByRole("button", { name: "Return to the queue", exact: true })).toHaveCount(1);

  await buttons.click();
  await expect.poll(() => state.reopened).toEqual(["t-cancelled"]);
  // The list was read again: the task is open now and no longer offers the return.
  await expect(buttons).toHaveCount(0);
  await expect(page.locator("li", { hasText: "Cancelled by mistake" })).toContainText("Waiting for dispatch");
});

test("a refusal is shown and the task stays cancelled", async ({ page }) => {
  const state = { tasks: [task("t-busy", "Cancelled with a run under way", "cancelled")], reopened: [] as string[], refuse: ["t-busy"] };
  await mock(page, state);
  await page.goto(`/repos/${repoId}/tasks`);
  await page.getByRole("button", { name: "Return to the queue", exact: true }).click();
  await expect(page.getByRole("alert")).toContainText("a run under way");
  await expect(page.getByRole("button", { name: "Return to the queue", exact: true })).toHaveCount(1);
});
