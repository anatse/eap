import { test, expect } from "@playwright/test";

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const sourceSha = "6371cb19c4c030de2963cd2098f14262b5e67923";
const attemptedSha = "9c4611a5e918eb964572fd13d4a388ae0683c578";

test("published product process shows versioned tracks, stage contracts, and transitions", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  await page.route("https://127.0.0.1:8080/**", async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === `/repos/${repoId}`) {
      await route.fulfill({ json: { id: repoId, path: "demo/product" } });
    } else if (url.pathname === `/repos/${repoId}/product-processes`) {
      await route.fulfill({
        json: [{
          slug: "ai-product-lifecycle",
          schema_version: 1,
          source_sha: sourceSha,
          content_sha: "8f".repeat(32),
          document: {
            schema_version: 1,
            slug: "ai-product-lifecycle",
            name: "AI product lifecycle",
            description: "Discovery to delivery.",
            entry_stage: "problem",
            stages: [
              { id: "problem", track: "discovery", adapter: "discussion_intent", role: "reader", inputs: [], outputs: ["problem_statement"], join: "all", gate: "none" },
              { id: "coding", track: "delivery", adapter: "managed_coding_chain", role: "developer", inputs: ["task_dag"], outputs: ["merge_request"], join: "all", gate: "none" },
            ],
            transitions: [{ id: "problem_to_coding", from: "problem", to: "coding", kind: "forward", condition: "specification_approved" }],
          },
        }],
      });
    } else if (url.pathname === `/repos/${repoId}/spec/status`) {
      await route.fulfill({
        json: {
          status: "error",
          current_sha: attemptedSha,
          source_sha: attemptedSha,
          last_good_sha: sourceSha,
          parse_error: 'product-process "ai-product-lifecycle" stage "problem" references unknown profile "openai-compatible-explore-worker-explore-qwen-explorer"',
          scope: "SYSTEM",
          system_id: "0411f04d-b91e-424a-96b5-e390ba24dcee",
          system_registration_out_of_date: false,
          capabilities: [],
          findings: [],
        },
      });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  });

  await page.goto(`/repos/${repoId}/product-processes`);
  await expect(page.getByRole("heading", { name: "Product lifecycles" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "AI product lifecycle" })).toBeVisible();
  await expect(page.getByRole("alert").filter({ hasText: "Import problem" })).toBeVisible();
  await expect(page.getByText(attemptedSha)).toBeVisible();
  await expect(page.getByText(sourceSha).first()).toBeVisible();
  await expect(page.getByText(/unknown profile/)).toBeVisible();
  // Versions are short by default (the full hash is one click away); the whole path is on one screen.
  await expect(page.getByText("8f".repeat(32))).toBeHidden();
  await page.getByText("Version from Git").click();
  await expect(page.getByText("8f".repeat(32))).toBeVisible();
  await expect(page.getByRole("heading", { name: "Discovery" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Delivery" })).toBeVisible();
  await page.getByText("All transitions · 1").click();
  await expect(page.getByTestId("all-transitions").getByText("problem → coding")).toBeVisible();

  // The entry stage is chosen at first; another stage's contract replaces it, and fields with nothing to say are not shown.
  const panel = page.getByTestId("stage-panel");
  await expect(panel).toContainText("problem_statement");
  await expect(panel.getByText("Role", { exact: true })).toBeVisible();
  await expect(panel.getByText("Before skills")).toHaveCount(0);
  await page.getByTestId("stage-coding").click();
  await expect(page.getByTestId("stage-coding")).toHaveAttribute("aria-pressed", "true");
  await expect(panel).toContainText("task_dag");
  await expect(panel).toContainText("merge_request");
  await expect(panel).not.toContainText("problem_statement");
  await expect(panel).toContainText("No transitions out of this stage.");
  await page.getByTestId("stage-problem").click();
  await expect(panel).toContainText("coding · Specification approved");

  const related = page.getByRole("link", { name: "Open related objects" });
  await related.focus();
  await expect(related).toBeFocused();
  await expect(related).toHaveAttribute("href", `/repos/${repoId}/conversations`);
});
