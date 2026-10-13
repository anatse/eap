import { test, expect } from "@playwright/test";

// The page is titled "Code search", so a query typed on it must search the files, not commit
// messages: the header link opens /search without a `type`, and the first Enter used to hit
// /search/commits, so the file results only appeared after a click on the other tab.
test("a query typed on the search page searches the code at once", async ({ page }) => {
  await page.goto("/");
  await Promise.all([
    page.waitForURL(/127\.0\.0\.1:8081/),
    page.getByRole("button", { name: "Sign in" }).click(),
  ]);
  await page.fill("#username", "demo");
  await page.fill("#password", "Demo-Password-1!");
  await Promise.all([page.waitForURL(/127\.0\.0\.1:5173/), page.click("#kc-login")]);
  await expect(page.getByRole("heading", { name: "Repositories" })).toBeVisible();

  await page.getByRole("link", { name: /Search/ }).first().click();
  await expect(page).toHaveURL(/\/search$/);
  await expect(page.getByRole("tab", { name: "Code" })).toHaveAttribute("data-state", "active");

  const codeRequest = page.waitForRequest((r) => r.url().includes("/search/code?q=lifecycle"));
  await page.getByRole("textbox").first().fill("lifecycle");
  await page.keyboard.press("Enter");
  await codeRequest;
  await expect(page).toHaveURL(/\/search\?q=lifecycle&type=code$/);
  await expect(page.getByRole("tab", { name: "Code" })).toHaveAttribute("data-state", "active");

  // The Commits tab is still one click away and keeps its own results.
  await page.getByRole("tab", { name: "Commits" }).click();
  await expect(page).toHaveURL(/type=commits/);
});
