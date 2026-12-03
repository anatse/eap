import { test, expect, type Page, type Route } from "@playwright/test";

// scheduled-task-start 3.1: the tasks page sets, shows and clears the start time of a task. The browser is put on Tokyo time and its
// clock is fixed, so "tonight at 02:00" is a known instant and the local time differs from UTC: a page that showed one for the other
// fails here. The API is intercepted: the point is what the page sends and what it does with the answers.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
// 22:00 on 6 October in Tokyo (UTC+9).
const NOW = new Date("2026-10-06T13:00:00Z");
const TONIGHT_UTC = "2026-10-06T17:00:00.000Z"; // 02:00 on 7 October in Tokyo

test.use({ timezoneId: "Asia/Tokyo", locale: "en-US" });

function task(id: string, title: string, extra: Record<string, unknown> = {}) {
  return {
    id, repo_id: repoId, title, description: "", status: "open", priority: "normal", author_subject: "alice",
    created_at: "2026-10-06T08:00:00Z", updated_at: "2026-10-06T08:00:00Z", skill_tags: [], ...extra,
  };
}

interface Sent {
  created: Record<string, unknown>[];
  patched: { id: string; body: Record<string, unknown> }[];
}

async function mock(page: Page, tasks: () => unknown[], sent: Sent, refuse: string[] = [], now: Date = NOW) {
  await page.clock.setFixedTime(now);
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const fulfillApi = async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    const taskPath = new RegExp(`^/repos/${repoId}/tasks/([^/]+)$`).exec(url.pathname);
    if (url.pathname === `/repos/${repoId}/tasks` && request.method() === "GET") {
      await route.fulfill({ json: tasks() });
    } else if (url.pathname === `/repos/${repoId}/tasks` && request.method() === "POST") {
      sent.created.push(request.postDataJSON());
      await route.fulfill({ status: 201, json: task("t-new", "created") });
    } else if (taskPath && request.method() === "PATCH") {
      const id = taskPath[1] ?? "";
      sent.patched.push({ id, body: request.postDataJSON() });
      if (refuse.includes(id)) await route.fulfill({ status: 409, json: "a run is under way" });
      else await route.fulfill({ json: task(id, "patched") });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
}

test("the new-task form offers the night presets, says the time on both clocks and sends the instant", async ({ page }) => {
  const sent: Sent = { created: [], patched: [] };
  await mock(page, () => [], sent);
  await page.goto(`/repos/${repoId}/tasks`);
  await page.getByRole("button", { name: "New task" }).click();
  await page.getByRole("dialog").getByRole("textbox").first().fill("Run overnight");

  await page.getByRole("button", { name: "Tonight 02:00" }).click();
  // Tokyo clock and UTC are both named: the person picked 02:00 where they sit, the platform runs on 17:00 UTC.
  await expect(page.getByTestId("start-time-hint")).toContainText("02:00");
  await expect(page.getByTestId("start-time-hint")).toContainText("17:00 UTC");
  await expect(page.getByLabel("Start no earlier than")).toHaveValue("2026-10-07T02:00");

  await page.getByRole("button", { name: "Tomorrow 02:00" }).click();
  await expect(page.getByLabel("Start no earlier than")).toHaveValue("2026-10-08T02:00");
  await page.getByRole("button", { name: "Tonight 02:00" }).click();

  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect.poll(() => sent.created.length).toBe(1);
  expect(sent.created[0]?.start_not_before).toBe(TONIGHT_UTC);
});

test("in the small hours \"tonight\" is the 02:00 still ahead and \"tomorrow\" the one after it", async ({ page }) => {
  const sent: Sent = { created: [], patched: [] };
  // 01:00 on 7 October in Tokyo: today's 02:00 has not come yet.
  await mock(page, () => [], sent, [], new Date("2026-10-06T16:00:00Z"));
  await page.goto(`/repos/${repoId}/tasks`);
  await page.getByRole("button", { name: "New task" }).click();
  await page.getByRole("button", { name: "Tonight 02:00" }).click();
  await expect(page.getByLabel("Start no earlier than")).toHaveValue("2026-10-07T02:00");
  await page.getByRole("button", { name: "Tomorrow 02:00" }).click();
  await expect(page.getByLabel("Start no earlier than")).toHaveValue("2026-10-08T02:00");
});

test("a task created without a time sends none", async ({ page }) => {
  const sent: Sent = { created: [], patched: [] };
  await mock(page, () => [], sent);
  await page.goto(`/repos/${repoId}/tasks`);
  await page.getByRole("button", { name: "New task" }).click();
  await page.getByRole("dialog").getByRole("textbox").first().fill("Run at once");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect.poll(() => sent.created.length).toBe(1);
  expect(sent.created[0]).not.toHaveProperty("start_not_before");
});

test("a waiting task says when it starts on both clocks, or what holds it in the queue, and Run now clears the time", async ({ page }) => {
  const sent: Sent = { created: [], patched: [] };
  const tasks = [
    task("t-night", "Scheduled task", { start_not_before: TONIGHT_UTC, dispatch_wait: { kind: "scheduled", reason: "start_time", until: TONIGHT_UTC } }),
    task("t-queue", "Queued task", { dispatch_wait: { kind: "queued", reason: "profile_slot" } }),
    task("t-paused", "Paused task", { dispatch_wait: { kind: "queued", reason: "deployment_paused" } }),
    task("t-free", "Free task"),
  ];
  await mock(page, () => tasks, sent);
  await page.goto(`/repos/${repoId}/tasks`);

  const scheduled = page.locator("li", { hasText: "Scheduled task" });
  await expect(scheduled.getByTestId("dispatch-wait")).toContainText(/Starts .*02:00.* \(17:00 UTC\)/);
  await expect(page.locator("li", { hasText: "Queued task" }).getByTestId("dispatch-wait")).toContainText("Queued: the profile has no free slot");
  await expect(page.locator("li", { hasText: "Paused task" }).getByTestId("dispatch-wait")).toContainText("the model's limit is reached");
  await expect(page.locator("li", { hasText: "Free task" }).getByTestId("dispatch-wait")).toHaveCount(0);
  // Only the scheduled task offers Run now.
  await expect(page.getByRole("button", { name: "Run now", exact: true })).toHaveCount(1);

  await scheduled.getByRole("button", { name: "Run now", exact: true }).click();
  await expect.poll(() => sent.patched.length).toBe(1);
  expect(sent.patched[0]).toEqual({ id: "t-night", body: expect.objectContaining({ start_not_before: null }) });
});

test("a time set on the selected tasks reaches each of them, and a refused one does not stop the others", async ({ page }) => {
  const sent: Sent = { created: [], patched: [] };
  const tasks = [task("t-1", "First"), task("t-2", "Second"), task("t-3", "Third")];
  await mock(page, () => tasks, sent, ["t-2"]);
  await page.goto(`/repos/${repoId}/tasks`);
  await expect(page.getByText("Third")).toBeVisible();

  await page.getByLabel("Select all shown").first().check();
  await page.getByRole("button", { name: "Set time (3)" }).click();
  await page.getByRole("button", { name: "Tonight 02:00" }).click();
  await page.getByRole("button", { name: "Set", exact: true }).click();

  await expect.poll(() => sent.patched.length).toBe(3);
  expect(sent.patched.map((p) => p.id).sort()).toEqual(["t-1", "t-2", "t-3"]);
  for (const patch of sent.patched) expect(patch.body.start_not_before).toBe(TONIGHT_UTC);
  // The refused task is named, the rest were set, and only the refused one stays selected.
  await expect(page.getByRole("alert").filter({ hasText: "Failed for" })).toContainText("t-2");
  await expect(page.getByRole("button", { name: "Set time (1)" })).toBeVisible();
});

test("Run now on the selected tasks clears the time of each", async ({ page }) => {
  const sent: Sent = { created: [], patched: [] };
  const tasks = [task("t-1", "First"), task("t-2", "Second")];
  await mock(page, () => tasks, sent);
  await page.goto(`/repos/${repoId}/tasks`);
  await expect(page.getByText("Second")).toBeVisible();
  await page.getByLabel("Select all shown").first().check();
  await page.getByRole("button", { name: "Run now (2)" }).click();
  await expect.poll(() => sent.patched.length).toBe(2);
  for (const patch of sent.patched) expect(patch.body).toHaveProperty("start_not_before", null);
});
