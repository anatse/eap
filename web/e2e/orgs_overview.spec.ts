import { test, expect, type Page, type Route } from "@playwright/test";

process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
const API_BASE = "https://127.0.0.1:8080";

// The organization list folds the organizations automated tests leave behind (a name that ends in a timestamp) and says so, and the
// organization's members tab shows one row per person with each binding a chip on it. The API is intercepted.

const acme = { id: "00000000-0000-4000-8000-0000000000a1", name: "Acme", slug: "acme", path: "acme", kind: "ORGANIZATION" };
const tests = [1, 2, 3].map((n) => ({
  id: `00000000-0000-4000-8000-0000000000b${n}`,
  name: `Acme ${1792834772780 + n}`,
  slug: `acme-${1792834772780 + n}`,
  path: `acme-${1792834772780 + n}`,
  kind: "ORGANIZATION",
}));
const orgs = [acme, ...tests];

async function setup(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 60_000));
    localStorage.setItem("platform.language", "en");
  });
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    url.pathname = url.pathname.replace(/^\/api(?=\/)/, "");
    if (url.pathname === "/orgs") {
      await route.fulfill({ json: orgs });
    } else if (url.pathname === `/orgs/${acme.id}`) {
      await route.fulfill({ json: acme });
    } else if (url.pathname === `/orgs/${acme.id}/role-bindings`) {
      const binding = (id: string, subject: string, role: string) => ({ id, org_id: acme.id, org_path: "acme", subject, role, effect: "allow" });
      await route.fulfill({
        json: [binding("1", "alice", "owner"), binding("2", "alice", "reader"), binding("3", "agent-token-1", "reader")],
      });
    } else if (url.pathname === "/pat-identities") {
      await route.fulfill({ json: [{ subject: "agent-token-1", name: "review-agent" }] });
    } else if (url.pathname === "/users") {
      await route.fulfill({ json: { items: [{ sub: "alice", username: "alice", display_name: "Alice Liddell" }], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route(`${API_BASE}/**`, fulfillApi);
}

test("the list folds the organizations tests created, and a search or the toggle brings them back", async ({ page }) => {
  await setup(page);
  await page.goto("/orgs");

  await expect(page.getByTestId("org-row-acme")).toBeVisible();
  await expect(page.getByTestId("org-row-acme-1792834772781")).toHaveCount(0);
  await expect(page.getByTestId("orgs-hidden-tests")).toBeVisible();

  await page.getByTestId("orgs-show-tests").click();
  for (const t of tests) await expect(page.getByTestId(`org-row-${t.slug}`)).toBeVisible();

  await page.getByTestId("orgs-show-tests").click();
  await page.getByPlaceholder("Find by name or slug").fill("nothing-like-this");
  await expect(page.getByText("Nothing found.")).toBeVisible();
});

test("the members tab lists each person once, with a chip per binding", async ({ page }) => {
  await setup(page);
  await page.goto(`/orgs/${acme.id}?tab=members`);

  const people = page.getByTestId("bindings-people");
  await expect(people.getByTestId("binding-subject")).toHaveCount(1);
  await expect(people.getByText("owner", { exact: true })).toBeVisible();
  await expect(people.getByText("reader", { exact: true })).toBeVisible();
  await expect(page.getByTestId("bindings-token-accounts").getByTestId("binding-subject")).toHaveCount(1);
});
