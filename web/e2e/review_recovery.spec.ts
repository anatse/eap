import { test, expect, type Route } from "@playwright/test";

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const mrId = "d0cca3cf-850f-42af-b77d-01b674d7b85e";
const commentId = "44444444-4444-4444-8444-444444444444";
const timestamp = "2026-10-14T17:00:00Z";

// Exercise the shipped page and its API request with bounded transport fixtures.
// Database acceptance/authorization is verified in metadata's regression test.
for (const initialState of ["open", "addressed"] as const) {
  test(`human can dismiss and retry their ${initialState} review remark`, async ({ page }) => {
    await page.addInitScript(() => {
      sessionStorage.setItem("access_token", "ui-test-token");
      sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
      localStorage.setItem("i18nextLng", "en");
    });
    let state: string = initialState;
    const transitions: Array<{ state: string; reason?: string }> = [];
    let failNextDismiss = true;
    const pageErrors: string[] = [];
    page.on("pageerror", error => pageErrors.push(error.message));
    const comment = () => ({
      id: commentId, repo_id: repoId, mr_id: mrId, sha: null,
      author_subject: "alice", author_kind: "human", body: "Review recovery sentinel",
      category: "issue", severity: "blocking", review_state: state, created_at: timestamp,
    });
    const fulfillApi = async (route: Route) => {
      const request = route.request();
      const url = new URL(request.url());
      const pathname = url.pathname.replace(/^\/api(?=\/)/, "");
      if (pathname === `/repos/${repoId}/comments/${commentId}/review-task/transition`) {
        expect(request.method()).toBe("POST");
        const body = request.postDataJSON() as { state: string; reason?: string };
        transitions.push(body);
        if (body.state === "dismissed" && failNextDismiss) {
          failNextDismiss = false;
          await route.fulfill({ status: 503, body: "temporary review failure" });
        } else {
          state = body.state;
          await route.fulfill({ json: comment() });
        }
      } else if (pathname === `/repos/${repoId}/merge-requests/${mrId}`) {
        await route.fulfill({ json: {
          id: mrId, target_repo_id: repoId, source_repo_id: repoId,
          source_branch: "feature", target_branch: "master", title: "Review recovery",
          description: "", author_subject: "alice", status: "open", is_draft: true,
          created_at: timestamp, updated_at: timestamp, stacked_on: null, children: [],
          mergeability: { status: "UNKNOWN", conflicting_paths: [], blocked_by_base: null },
        } });
      } else if (pathname.endsWith("/comments")) {
        await route.fulfill({ json: [comment()] });
      } else if (pathname.endsWith("/diff")) {
        await route.fulfill({ json: { source_oid: "a".repeat(40), target_oid: "b".repeat(40), files: [] } });
      } else if (pathname.endsWith("/requested-reviewers")) {
        await route.fulfill({ json: { subjects: [] } });
      } else if (pathname.endsWith("/replies")) {
        await route.fulfill({ json: { replies: [], has_more: false } });
      } else if (pathname === `/repos/${repoId}`) {
        await route.fulfill({ json: { id: repoId, path: "review-fixture", updated_at: timestamp } });
      } else if (pathname === "/me") {
        await route.fulfill({ json: { subject: "alice", display_name: "Alice", realm_roles: [] } });
      } else {
        await route.fulfill({ json: [] });
      }
    };
    await page.route("**/api/**", fulfillApi);
    await page.route("https://127.0.0.1:8080/**", fulfillApi);
    await page.goto(`/repos/${repoId}/merge-requests/${mrId}`);
    await expect(page.getByText("Review recovery sentinel")).toBeVisible();
    const dismiss = page.getByRole("button", { name: "Dismiss remark", exact: true });
    await expect(dismiss).toBeVisible();
    if (initialState === "open") {
      await expect(page.getByRole("button", { name: "Resolve remark", exact: true })).toHaveCount(0);
    }

    page.once("dialog", dialog => dialog.dismiss());
    await dismiss.click();
    expect(transitions).toHaveLength(0);
    page.once("dialog", dialog => dialog.accept("   "));
    await dismiss.click();
    expect(transitions).toHaveLength(0);

    page.once("dialog", dialog => dialog.accept("  accepted risk  "));
    await dismiss.click();
    await expect(page.getByText(/temporary review failure/)).toBeVisible();
    await expect(dismiss).toBeEnabled();
    page.once("dialog", dialog => dialog.accept("accepted risk"));
    await dismiss.click();
    await expect(page.getByRole("button", { name: "Reopen remark", exact: true })).toBeVisible();
    expect(transitions.slice(0, 2)).toEqual([
      { state: "dismissed", reason: "accepted risk" },
      { state: "dismissed", reason: "accepted risk" },
    ]);
    await page.getByRole("button", { name: "Reopen remark", exact: true }).click();
    await expect(page.getByRole("button", { name: "Mark addressed", exact: true })).toBeVisible();
    expect(transitions.at(-1)).toEqual({ state: "open" });
    expect(pageErrors).toEqual([]);
  });
}
