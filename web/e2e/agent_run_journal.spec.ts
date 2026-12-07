import { test, expect, type Page, type Route } from "@playwright/test";

// agent-images-and-run-journal 2.4 (REQ-ARJ-005): the run page shows the detailed journal round by round -- tokens and time in the header of
// a round, the request and the answer folded and opened on a click -- pages it, says when a run wrote no journal, and says when the journal
// has a gap. The API is intercepted (the server side is proven against a real database and MinIO by `apps/server`'s own tests); this checks
// what the page does with those answers in a real browser.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const journalRun = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const plainRun = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

function run(id: string, extra: Record<string, unknown> = {}) {
  return {
    id, repo_id: repoId, subject: "alice", token_kind: "agent", harness: "managed", status: "completed", model_id: "m",
    created_at: "2026-10-08T08:00:00Z", updated_at: "2026-10-08T08:05:00Z", journal_enabled: true, journal_incomplete: false, journal_first_missing_seq: null, ...extra,
  };
}

const entry = (seq: number, kind: string, round: number, body: unknown, extra: Record<string, unknown> = {}) => ({
  seq, kind, round, recorded_at: "2026-10-08T08:00:01Z", truncated: false, original_size_bytes: 100, body, error: null, ...extra,
});

async function signedIn(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
}

async function mockApi(page: Page, journalRequests: string[], diagnostics?: { managed: Record<string, unknown>; manual: Record<string, unknown> }) {
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/agent-runs`) {
      await route.fulfill({ json: [run(journalRun, { journal_incomplete: true, journal_first_missing_seq: 7 }), run(plainRun, { journal_enabled: false })] });
    } else if (url.pathname === `/repos/${repoId}/agent-runs/${journalRun}`) {
      await route.fulfill({ json: run(journalRun, { diagnostics: diagnostics?.managed }) });
    } else if (url.pathname === `/repos/${repoId}/agent-runs/${plainRun}`) {
      await route.fulfill({ json: run(plainRun, { harness: "codex", diagnostics: diagnostics?.manual }) });
    } else if (url.pathname === `/repos/${repoId}/agent-runs/${journalRun}/journal`) {
      const after = Number(url.searchParams.get("after_seq") ?? "0");
      journalRequests.push(`after=${after}`);
      if (after === 0) {
        await route.fulfill({ json: {
          run: { enabled: true, incomplete: true, first_missing_seq: 7 },
          entries: [
            entry(1, "model_request", 1, { origin: "coding-edit", messages: [{ role: "user", content: "PROMPT-OF-ROUND-ONE" }] }),
            entry(2, "model_response", 1, { origin: "coding-edit", text: "ANSWER-OF-ROUND-ONE", usage: { prompt_tokens: 1200, completion_tokens: 80 }, duration_ms: 2400 }),
            entry(3, "tool_call", 1, { name: "workspace__read_file", ok: true, result: { content: "FILE-CONTENT" } }),
          ],
          next_after_seq: 3,
        } });
      } else {
        await route.fulfill({ json: {
          run: { enabled: true, incomplete: true, first_missing_seq: 7 },
          entries: [
            entry(4, "model_request", 2, { origin: "coding-edit", messages: [] }, { truncated: true, original_size_bytes: 3_000_000 }),
            entry(5, "model_response", 2, { origin: "coding-edit", text: "done", usage: { prompt_tokens: 1500, completion_tokens: 20 }, duration_ms: 900 }),
            entry(6, "model_response", 2, { provider_contact: "not_sent", outcome: "budget_refused", usage_state: "not_applicable" }),
            entry(7, "model_response", 2, { provider_contact: "confirmed", outcome: "provider_error", usage_state: "unknown" }),
            entry(8, "model_response", 2, { provider_contact: "confirmed", outcome: "response_incomplete", usage_state: "unknown" }),
          ],
          next_after_seq: null,
        } });
      }
    } else if (url.pathname === `/repos/${repoId}/agent-runs/${plainRun}/journal`) {
      await route.fulfill({ json: { run: { enabled: false, incomplete: false, first_missing_seq: null }, entries: [], next_after_seq: null } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else if (url.pathname === "/me") {
      // REQ-AUTH-001: the SPA's auth gate is now GET /me through the proxy
      // session -- this spec is a pure UI mock and answers it itself.
      await route.fulfill({ json: { subject: "demo", username: "demo", display_name: "Demo User", realm_roles: [] } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
}

test("the run page shows rounds with tokens and opens the prompt and the answer, pages on, and says the journal has a gap", async ({ page }) => {
  await signedIn(page);
  const requests: string[] = [];
  await mockApi(page, requests);
  await page.goto(`/repos/${repoId}/agent-activity?run=${journalRun}`);

  const journal = page.getByTestId("run-journal");
  const roundOne = journal.getByTestId("journal-round-1");
  await expect(roundOne).toContainText("Round 1");
  await expect(roundOne).toContainText("1200 → 80 tokens");
  await expect(roundOne).toContainText("2.4 s");
  await expect(roundOne).toContainText("1 tool call");

  // Folded until clicked: the prompt is one click away, not on the page already.
  await expect(journal.getByText("PROMPT-OF-ROUND-ONE")).toBeHidden();
  await roundOne.getByText("model request", { exact: true }).click();
  await expect(journal.getByText("PROMPT-OF-ROUND-ONE")).toBeVisible();
  await roundOne.getByText("model response", { exact: true }).click();
  await expect(journal.getByText("ANSWER-OF-ROUND-ONE")).toBeVisible();
  await roundOne.getByText("tool call", { exact: true }).click();
  await expect(journal.getByText("FILE-CONTENT")).toBeVisible();

  // The gap is said, and the next page adds the second round without losing the first.
  await expect(journal.getByTestId("run-journal-incomplete")).toContainText("entry 7");
  await journal.getByRole("button", { name: "Load more" }).click();
  const roundTwo = journal.getByTestId("journal-round-2");
  await expect(roundTwo).toContainText("1500 → 20 tokens");
  await expect(roundTwo).toContainText("cut, was 3000000 bytes");
  await expect(roundOne).toContainText("Provider contact unknown");
  await expect(roundTwo).toContainText("Not sent to provider");
  await expect(roundTwo).toContainText("Token budget refused");
  await expect(roundTwo).toContainText("Provider error");
  await expect(roundTwo).toContainText("Response incomplete");
  await expect(roundTwo.getByText("Usage unknown", { exact: true })).toHaveCount(3);
  await expect(journal.getByTestId("journal-round-1")).toBeVisible();
  await expect(journal.getByRole("button", { name: "Load more" })).toHaveCount(0);
  // (React's dev double-mount may ask for the first page twice; the second page is asked for once, from where the first ended.)
  expect(requests.filter((request) => request === "after=3")).toHaveLength(1);
  expect(requests.at(-1)).toBe("after=3");
  expect(requests[0]).toBe("after=0");
});

test("a run that wrote no journal says so instead of showing an empty list", async ({ page }) => {
  await signedIn(page);
  await mockApi(page, []);
  await page.goto(`/repos/${repoId}/agent-activity?run=${plainRun}`);

  const journal = page.getByTestId("run-journal");
  await expect(journal).toContainText("No detailed journal was written for this run");
  await expect(journal.getByTestId("journal-round-1")).toHaveCount(0);
  await expect(journal.getByTestId("run-journal-incomplete")).toHaveCount(0);
});

test("the run page explains managed diagnostics and distinguishes a manual run", async ({ page }) => {
  await signedIn(page);
  await mockApi(page, [], {
    managed: {
      status: "present",
      events: [{
        seq: 4,
        run_id: journalRun,
        recorded_at: "2026-10-08T08:04:00Z",
        code: "provider_limit",
        stage: "provider_limit",
        retryable: true,
        next_action: "wait_until_retry",
        last_progress_at: null,
        retry_at: "2026-10-08T08:10:00Z",
      }],
    },
    manual: { status: "manual", events: [] },
  });

  await page.goto(`/repos/${repoId}/agent-activity?run=${journalRun}`);
  const managedDiagnostics = page.getByTestId("agent-run-diagnostics");
  await expect(managedDiagnostics).toContainText("provider_limit");
  await expect(managedDiagnostics).toContainText("Last progress");
  await expect(managedDiagnostics).toContainText("Unknown");
  await expect(managedDiagnostics).toContainText("wait_until_retry");
  await expect(managedDiagnostics).toContainText("2026");

  await page.goto(`/repos/${repoId}/agent-activity?run=${plainRun}`);
  await expect(page.getByTestId("agent-run-diagnostics")).toContainText("This run was started manually");
});
