import { test, expect, type Route } from "@playwright/test";

// The tasks page mixes every kind of task (explore, proposal, review follow-ups, tasks adopted from a spec, ad-hoc ones). A
// filter by kind narrows the list, says how many tasks each kind has, and is remembered by the browser; "Refresh" reads the list
// again. The API is intercepted: the point is what the page does with these answers, in a real browser.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";

function task(id: string, title: string, extra: Record<string, unknown> = {}) {
  return {
    id, repo_id: repoId, title, description: "", status: "open", priority: "normal", author_subject: "alice",
    created_at: "2026-10-06T08:00:00Z", updated_at: "2026-10-06T08:00:00Z", skill_tags: [], ...extra,
  };
}

const TASKS = [
  task("t-explore-1", "Explore question one", { skill_tags: ["explore"] }),
  task("t-explore-2", "Explore question two", { skill_tags: ["Explore"] }),
  task("t-propose", "Write the proposal", { skill_tags: ["propose"] }),
  task("t-review", "Answer the review", { merge_request_id: "mr-1" }),
  task("t-spec", "Implement task 1.1", { openspec: { change_slug: "some-change", number: "1.1" } }),
  task("t-other", "Plain ad-hoc task"),
  // An explore task that also came from a spec still counts once, as explore: one kind per task.
  task("t-explore-spec", "Explore with a spec link", { skill_tags: ["explore"], openspec: { change_slug: "some-change", number: "2.1" } }),
];

async function mock(page: import("@playwright/test").Page, counter: { reads: number }, tasks: () => unknown[]) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks` && route.request().method() === "GET") {
      counter.reads += 1;
      await route.fulfill({ json: tasks() });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
}

async function visibleTitles(page: import("@playwright/test").Page) {
  return (await page.locator("ul.divide-y > li").allTextContents()).map((text) => TASKS.find((t) => text.includes(t.title as string))?.id);
}

test("the kind filter narrows the list, counts each kind once, and is remembered", async ({ page }) => {
  const counter = { reads: 0 };
  await mock(page, counter, () => TASKS);
  await page.goto(`/repos/${repoId}/tasks`);
  await expect(page.getByText("Plain ad-hoc task")).toBeVisible();
  // By default the explore tasks, which are many, are left out: 7 tasks, 3 of them explore.
  expect((await visibleTitles(page)).sort()).toEqual(["t-other", "t-propose", "t-review", "t-spec"]);

  const kind = page.getByRole("combobox", { name: "Task type" });
  await kind.click();
  // Counts: explore 3 (the tag is case-insensitive, and the spec link does not move it), proposal 1, review 1, spec 1, other 1.
  await expect(page.getByRole("option", { name: "All except Explore (4)" })).toBeVisible();
  await expect(page.getByRole("option", { name: "All types (7)" })).toBeVisible();
  await expect(page.getByRole("option", { name: "Explore (3)" })).toBeVisible();
  await expect(page.getByRole("option", { name: "Proposal (1)" })).toBeVisible();
  await expect(page.getByRole("option", { name: "MR review (1)" })).toBeVisible();
  await expect(page.getByRole("option", { name: "From a spec (1)" })).toBeVisible();
  await expect(page.getByRole("option", { name: "Other (1)" })).toBeVisible();

  await page.getByRole("option", { name: "Other (1)" }).click();
  expect(await visibleTitles(page)).toEqual(["t-other"]);

  await kind.click();
  await page.getByRole("option", { name: "All types (7)" }).click();
  expect((await visibleTitles(page)).length).toBe(7);

  await kind.click();
  await page.getByRole("option", { name: "Explore (3)" }).click();
  expect((await visibleTitles(page)).sort()).toEqual(["t-explore-1", "t-explore-2", "t-explore-spec"]);

  // Remembered by the browser: a fresh load keeps the choice.
  await page.reload();
  await expect(page.getByText("Explore question one")).toBeVisible();
  expect((await visibleTitles(page)).sort()).toEqual(["t-explore-1", "t-explore-2", "t-explore-spec"]);
  await expect(page.getByText("Plain ad-hoc task")).toHaveCount(0);
});

test("Refresh reads the task list again", async ({ page }) => {
  const counter = { reads: 0 };
  let tasks: unknown[] = [task("t-a", "First task")];
  await mock(page, counter, () => tasks);
  await page.goto(`/repos/${repoId}/tasks`);
  await expect(page.getByText("First task")).toBeVisible();
  const before = counter.reads;

  tasks = [task("t-a", "First task"), task("t-b", "Task that appeared meanwhile")];
  await page.getByRole("button", { name: "Refresh" }).click();

  await expect(page.getByText("Task that appeared meanwhile")).toBeVisible();
  expect(counter.reads).toBeGreaterThan(before);
});

test("when the browser refuses its storage the page still works and starts without the explore tasks", async ({ page }) => {
  const counter = { reads: 0 };
  await page.addInitScript(() => {
    // Only this page's own key is refused: the rest of the app reads its own keys as usual.
    for (const method of ["getItem", "setItem"] as const) {
      const original = Storage.prototype[method] as (this: Storage, key: string, value?: string) => unknown;
      Storage.prototype[method] = function (this: Storage, key: string, value?: string) {
        if (key === "repo_tasks_kind_filter") throw new Error("storage refused");
        return original.call(this, key, value);
      } as never;
    }
  });
  await mock(page, counter, () => TASKS);
  await page.goto(`/repos/${repoId}/tasks`);
  await expect(page.getByText("Plain ad-hoc task")).toBeVisible();
  expect((await visibleTitles(page)).sort()).toEqual(["t-other", "t-propose", "t-review", "t-spec"]);
  const kind = page.getByRole("combobox", { name: "Task type" });
  await kind.click();
  await page.getByRole("option", { name: "Explore (3)" }).click();
  expect((await visibleTitles(page)).length).toBe(3);
});
