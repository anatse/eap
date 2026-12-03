import { test, expect, type Route } from "@playwright/test";

// agent-images-and-run-journal 2.7 (REQ-ATH-002): the history of a task shows the chain over all its runs in order, opens the rounds of a
// run that wrote a journal, and says so for a run that did not. The API is intercepted -- the route and its rights are proven against a real
// database by `apps/server`'s own test.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const taskId = "11111111-1111-4111-8111-111111111111";
const runA = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const runB = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const event = (seq: number, kind: string, extra: Record<string, unknown> = {}) => ({
  seq, kind, run_id: null, actor: null, data: {}, recorded_at: `2026-10-08T08:0${seq}:00Z`, journal: null, ...extra,
});

test("the history shows the chain of runs in order and opens the journal of the run that wrote one", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  const requests: string[] = [];
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/tasks`) {
      await route.fulfill({ json: [{
        id: taskId, repo_id: repoId, title: "Kotlin task", description: "", status: "open", priority: "normal", claimed_by: null, author_subject: "alice",
        created_at: "2026-10-08T08:00:00Z", updated_at: "2026-10-08T08:00:00Z", skill_tags: ["kotlin"],
      }] });
    } else if (url.pathname === `/repos/${repoId}/tasks/${taskId}/history`) {
      const after = Number(url.searchParams.get("after_seq") ?? "0");
      requests.push(`history after=${after}`);
      if (after === 0) {
        await route.fulfill({ json: { task_id: taskId, diagnostics: { status: "present", events: [] }, dispatch_evaluation: { state: "waiting", reason: "no_profile_for_stack", excluded_candidates: [{ reason: "missing_capability", count: 2 }, { reason: "credential_configuration", count: 1 }], updated_at: "2026-10-08T08:02:00Z" }, next_after_seq: 3, events: [
          event(1, "created", { actor: "alice" }),
          event(2, "diagnostic", { data: { code: "no_eligible_profile", stage: "profile_selection", retryable: true, next_action: "retry_after_profile_change" }, diagnostic: { seq: 2, run_id: null, recorded_at: "2026-10-08T08:02:00Z", code: "no_eligible_profile", stage: "profile_selection", retryable: true, next_action: "retry_after_profile_change", last_progress_at: null, retry_at: null } }),
          event(3, "run_started", { run_id: runA, data: { profile_id: "kotlin-worker" }, journal: { enabled: true, incomplete: false, entries: 2, state: "written" } }),
        ] } });
      } else {
        await route.fulfill({ json: { task_id: taskId, diagnostics: { status: "present", events: [] }, dispatch_evaluation: { state: "waiting", reason: "no_profile_for_stack", excluded_candidates: [{ reason: "missing_capability", count: 2 }, { reason: "credential_configuration", count: 1 }], updated_at: "2026-10-08T08:02:00Z" }, next_after_seq: null, events: [
          event(4, "run_finished", { run_id: runA, data: { status: "failed", failure_class: "test_failed" }, journal: { enabled: true, incomplete: false, entries: 2, state: "written" } }),
          event(5, "retry_scheduled", { run_id: runB }),
          event(6, "run_started", { run_id: runB, journal: { enabled: false, incomplete: false, entries: 0, state: "not_written" } }),
        ] } });
      }
    } else if (url.pathname === `/repos/${repoId}/agent-runs/${runA}/journal`) {
      requests.push("journal A");
      await route.fulfill({ json: {
        run: { enabled: true, incomplete: false, first_missing_seq: null },
        entries: [
          { seq: 1, kind: "model_request", round: 1, recorded_at: "2026-10-08T08:03:01Z", truncated: false, original_size_bytes: 10, body: { messages: [{ role: "user", content: "PROMPT-OF-RUN-A" }] }, error: null },
          { seq: 2, kind: "model_response", round: 1, recorded_at: "2026-10-08T08:03:02Z", truncated: false, original_size_bytes: 10, body: { text: "ANSWER-OF-RUN-A", usage: { prompt_tokens: 10, completion_tokens: 5 }, duration_ms: 1000 }, error: null },
        ],
        next_after_seq: null,
      } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
  await page.goto(`/repos/${repoId}/tasks`);

  await page.getByTestId(`task-history-open-${taskId}`).click();
  const history = page.getByTestId("task-history");
  await expect(history.getByTestId("history-event-1")).toContainText("created");
  await expect(history.getByTestId("history-diagnostic-2")).toContainText("no_eligible_profile");
  await expect(history.getByTestId("history-diagnostic-2")).toContainText("Unknown");
  await expect(history.getByTestId("history-diagnostic-2")).toContainText("retry_after_profile_change");
  await expect(history.getByTestId("task-dispatch-evaluation")).toContainText("No profile is available for this stack");
  await expect(history.getByTestId("task-dispatch-evaluation")).toContainText("Missing required capability: 2");
  await expect(history.getByTestId("task-dispatch-evaluation")).toContainText("Credential configuration: 1");
  // The journal is not fetched until it is asked for.
  // (The dev build mounts a component twice, so the first page may be asked for twice.)
  expect(requests.filter((r) => r !== "history after=0")).toEqual([]);

  // The next page continues the chain, with the second run after the first and the retry between them.
  await history.getByRole("button", { name: "Load more" }).click();
  await expect(history.getByTestId("history-event-6")).toContainText("run started");
  const order = await history.getByTestId(/history-event-\d/).evaluateAll((nodes) => nodes.map((n) => n.getAttribute("data-testid")));
  expect(order).toEqual([1, 2, 3, 4, 5, 6].map((n) => `history-event-${n}`));
  await expect(history.getByTestId("history-event-5")).toContainText("retry scheduled");

  // The run that did not write a journal says so; the one that did opens a round with its prompt.
  await expect(history.getByTestId("history-no-journal-6")).toContainText("No detailed journal was written for this run");
  await history.getByTestId("history-journal-toggle-3").click();
  const journal = history.getByTestId("run-journal");
  await expect(journal.getByTestId("journal-round-1")).toContainText("10 → 5 tokens");
  await journal.getByText("model request", { exact: true }).click();
  await expect(journal.getByText("PROMPT-OF-RUN-A")).toBeVisible();
  expect(requests).toContain("journal A");
});
