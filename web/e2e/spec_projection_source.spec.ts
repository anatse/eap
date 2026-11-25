import { test, expect, type Page, type Route } from "@playwright/test";

// Client incident: a System's implementation repositories each kept their
// own `openspec/specs/`, and the page showed that tree while the change
// history said "this repository is not attached to a System".
//
// `REQ-AGENT-SDD-021` (and `site/spec/resolution`) makes the System's SPEC
// repository the single authority. This checks the part a person sees: the
// page says whose specification is on screen, links to its source, and uses
// the fallback wording only when the System really has no projection yet.
// The resolution itself is proven against a real database by
// `crates/spec`'s and `apps/server`'s own tests.

const implementationRepoId = "aaaaaaaa-0000-4000-8000-000000000001";
const specRepoId = "bbbbbbbb-0000-4000-8000-000000000002";
const systemId = "cccccccc-0000-4000-8000-000000000003";

const repoPaths: Record<string, string> = {
  [implementationRepoId]: "services/checkout",
  [specRepoId]: "platform-spec",
};

function repoInfo(id: string) {
  return { id, name: repoPaths[id], slug: repoPaths[id], path: repoPaths[id], kind: "REPOSITORY", org_id: systemId };
}

const systemSpec = {
  source_sha: "system-sha",
  last_good_sha: "system-sha",
  parse_error: null,
  scope: "SYSTEM",
  system_id: systemId,
  source_repo_id: specRepoId,
  resolution: "system",
  resolution_system_id: systemId,
  requested_repo_has_own_projection: true,
  system_registration_out_of_date: false,
  capabilities: [{ key: "system-cap", title: "System-wide capability", purpose: "What the System requires.", requirement_count: 1 }],
  findings: [],
};

const fallbackSpec = {
  ...systemSpec,
  scope: "REPOSITORY",
  system_id: null,
  source_repo_id: implementationRepoId,
  resolution: "own_system_has_no_spec",
  source_sha: "local-sha",
  last_good_sha: "local-sha",
  capabilities: [{ key: "local-cap", title: "Local capability", purpose: "A leftover tree.", requirement_count: 1 }],
};

const ownSpec = {
  ...fallbackSpec,
  source_repo_id: implementationRepoId,
  resolution: "own",
  resolution_system_id: null,
};

async function mockApi(page: Page, spec: object) {
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace(/^\/api(?=\/)/, "");
    if (path === `/repos/${implementationRepoId}/spec`) {
      await route.fulfill({ json: spec });
    } else if (path === `/repos/${implementationRepoId}` || path === `/repos/${specRepoId}`) {
      await route.fulfill({ json: repoInfo(path.split("/").pop()!) });
    } else if (path === `/systems/${systemId}/spec/changes`) {
      await route.fulfill({ json: [] });
    } else if (path === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
}

async function openSpec(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
    localStorage.setItem("platform.language", "en");
  });
  await page.goto(`/repos/${implementationRepoId}/spec`);
}

test("an implementation with its own specs shows the System's specification and names its source", async ({ page }) => {
  await mockApi(page, systemSpec);
  await openSpec(page);

  const banner = page.getByTestId("spec-projection-source");
  await expect(banner).toBeVisible();
  await expect(banner).toContainText("Showing the System's specification");
  await expect(banner).toContainText("platform-spec");
  await expect(banner).toContainText("This repository's own openspec/specs is not used");
  await expect(banner).toContainText("needs a change in the SPEC repository");
  await expect(banner.getByRole("link")).toHaveAttribute("href", `/repos/${specRepoId}/spec`);

  await expect(page.getByText("System-wide capability")).toBeVisible();
  await expect(page.getByText("Local capability")).toHaveCount(0);

  await expect(page.getByText("This repository is not linked to a System")).toHaveCount(0);
  await expect(page.getByText("No specification changes yet.")).toBeVisible();
});

test("a System without a projection falls back to the local tree and says so instead of claiming there is no System", async ({ page }) => {
  await mockApi(page, fallbackSpec);
  await openSpec(page);

  const banner = page.getByTestId("spec-projection-source");
  await expect(banner).toBeVisible();
  await expect(banner).toContainText("has not been imported yet");
  await expect(banner).toContainText("shown as a fallback");

  await expect(page.getByText("Local capability")).toBeVisible();
  await expect(page.getByText("no imported specification yet")).toBeVisible();
  await expect(page.getByText("This repository is not linked to a System")).toHaveCount(0);
});

test("a repository outside every System shows its own tree without the source banner", async ({ page }) => {
  await mockApi(page, ownSpec);
  await openSpec(page);

  await expect(page.getByTestId("spec-projection-source")).toHaveCount(0);
  await expect(page.getByText("Local capability")).toBeVisible();
  await expect(page.getByText("This repository is not linked to a System")).toBeVisible();
});

test("a participant that never had a local tree is not told that one is being ignored", async ({ page }) => {
  await mockApi(page, { ...systemSpec, requested_repo_has_own_projection: false });
  await openSpec(page);

  const banner = page.getByTestId("spec-projection-source");
  await expect(banner).toBeVisible();
  await expect(banner).toContainText("keeps no openspec/specs of its own");
  await expect(banner).not.toContainText("This repository's own openspec/specs is not used");
});
