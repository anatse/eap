import { test, expect, type Route } from "@playwright/test";

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";

test("the repository settings turn automatic validation on only with an image and save what was typed", async ({ page }) => {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
  });
  let stored = { repo_id: repoId, enabled: false, image: null as string | null };
  const puts: unknown[] = [];
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === `/repos/${repoId}/validation-autostart`) {
      if (route.request().method() === "PUT") {
        const body = route.request().postDataJSON() as { enabled: boolean; image: string | null };
        puts.push(body);
        stored = { repo_id: repoId, enabled: body.enabled, image: body.image };
      }
      await route.fulfill({ json: stored });
    } else if (url.pathname === `/repos/${repoId}`) {
      await route.fulfill({ json: { id: repoId, path: "platform", name: "platform", default_branch: "master", visibility: "private" } });
    } else if (url.pathname === `/repos/${repoId}/agent-run-action-budget`) {
      await route.fulfill({ json: { repo_id: repoId, low_actions: null, medium_actions: null, high_actions: null, effective_low_actions: 1, effective_medium_actions: 1, effective_high_actions: 1, low_source: "deployment", medium_source: "deployment", high_source: "deployment" } });
    } else if (url.pathname === `/repos/${repoId}/agent-run-path-policy`) {
      await route.fulfill({ json: { repo_id: repoId, allowed_path_globs: [], source: "default" } });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);

  await page.goto(`/repos/${repoId}/settings`);
  const section = page.getByTestId("validation-autostart");
  const enabled = section.getByTestId("validation-autostart-enabled");
  const save = section.getByRole("button", { name: /save|сохранить/i });

  await expect(enabled).not.toBeChecked();
  await expect(save).toBeDisabled();

  await enabled.check();
  await expect(section.getByTestId("validation-autostart-missing-image")).toBeVisible();
  await expect(save).toBeDisabled();

  await section.getByRole("textbox").fill(" registry.example/rust:1 ");
  await expect(section.getByTestId("validation-autostart-missing-image")).toHaveCount(0);
  await expect(save).toBeEnabled();
  await save.click();

  await expect.poll(() => puts.length).toBe(1);
  expect(puts[0]).toEqual({ enabled: true, image: "registry.example/rust:1" });
  await expect(section.getByRole("textbox")).toHaveValue("registry.example/rust:1");
  await expect(save).toBeDisabled();
});
