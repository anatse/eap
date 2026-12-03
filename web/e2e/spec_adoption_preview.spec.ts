import { test, expect, type Page, type Route } from "@playwright/test";

// managed-agent-operability 4.2 (REQ-MAR-003): the tasks view of a change
// shows the adoption preview for its repository -- the pinned identity, the
// blockers, and the plan (added, existing queue rows with their live status,
// orphaned rows, dependency edges) -- and links every already-adopted row to
// its own agent activity, so a source-task line carries the runs that
// materialized it. The server side of the preview is proven against a real
// database by `apps/server`'s own tests; this checks what the page does with
// those answers in a real browser. A repeat apply must never offer creating
// queue rows that already exist: with blockers present, or with nothing left
// to add, the panel does not send `POST .../adopt` at all.

const repoId = "b55623ed-10b1-414b-8985-3f8da06df039";
const systemId = "0411f04d-b91e-424a-96b5-e390ba24dcee";
const slug = "managed-agent-operability";
const sourceSha = "6403b71c0439001a6edb4c2909a2c8b5225fe24b";
const approvedSha = "78d7820b847a830a45b1d26a1a0ec41c5a2f19b0";

const previewUrl = `/systems/${systemId}/spec/changes/${slug}/repositories/${repoId}/adoption-preview`;
const adoptUrl = `/systems/${systemId}/spec/changes/${slug}/repositories/${repoId}/adopt`;
const tasksUrl = `/systems/${systemId}/spec/changes/${slug}/tasks`;
const changeUrl = `/systems/${systemId}/spec/changes/${slug}`;
const changesUrl = `/systems/${systemId}/spec/changes`;
const traceUrl = `/systems/${systemId}/spec/trace?change=${slug}`;

const spec = {
  source_sha: sourceSha,
  last_good_sha: sourceSha,
  parse_error: null,
  scope: "REPOSITORY",
  system_id: systemId,
  system_registration_out_of_date: false,
  capabilities: [],
  findings: [],
};

const changeSummary = {
  source_repo_id: repoId,
  slug,
  title: "Unified managed agent operability",
  created_from_sha: sourceSha,
  archived_at: null,
  delta_count: 1,
  task_count: 3,
  completed_task_count: 1,
};

const checklist = [
  {
    section: null,
    number: "4.1",
    text: "Объединить REST/MCP adoption на immutable source с preview DAG/diff/blockers и pinned apply",
    done: true,
    depends_on: [],
    evidence: [],
    requirements: ["REQ-MAR-003"],
  },
  {
    section: null,
    number: "4.2",
    text: "Показать adoption preview/plan status и связи source-task-Run в UI и руководстве",
    done: false,
    depends_on: ["4.1"],
    evidence: [],
    requirements: ["REQ-MAR-003"],
  },
];

const changeDetail = {
  ...changeSummary,
  proposal: "## Why\n\nThe adoption surfaces rest on mutable state.",
  deltas: [
    {
      capability_key: "managed-agent-operability",
      requirement_key: "REQ-MAR-003",
      operation: "MODIFIED",
      name: "Принятие спеки в репозиторий",
      text: "Adoption answers preview first.",
    },
  ],
  tasks: checklist,
  scope: ["managed-agent-operability"],
  repository_changes: [{ id: "facade000-0000-4000-8000-000000000001", spec_change_id: "facade000-0000-4000-8000-000000000002", repo_id: repoId, status: "IN_PROGRESS" }],
  snapshots: [],
  workspaces: [],
};

const adoptedQueue = {
  slug,
  repositories: [
    {
      repo_id: repoId,
      repository_change_id: "facade000-0000-4000-8000-000000000001",
      repository_change_status: "IN_PROGRESS",
      tasks: [
        {
          id: "task1111-1111-4111-8111-111111111111",
          title: "Implement OpenSpec task 4.1: Объединить REST/MCP adoption",
          status: "done",
          spec_change_task_id: "sct22222-2222-4222-8222-222222222222",
          number: "4.1",
        },
      ],
    },
  ],
};

const verdicts = {
  kind: "change",
  change: { slug, title: changeSummary.title, archived: false },
  tasks: [],
};

// The first read of the preview for a change whose proposal MR was merged but
// whose apply has not happened yet: the identity is pinned, one blocker holds
// the apply, and the plan diff names what the apply would create.
const blockedPreview = {
  slug,
  repo_id: repoId,
  repository_change_id: "facade000-0000-4000-8000-000000000001",
  repository_change_status: "IN_PROGRESS",
  identity: {
    source_repo_id: repoId,
    branch: null,
    approved_commit: approvedSha,
    navigation: "branch_deleted_verified_by_merge",
    intent_sha: "2222222222222222222222222222222222222222",
    spec_sha: "3333333333333333333333333333333333333333",
    proposal_merge_request_id: "88888888-8888-4888-8888-888888888888",
    proposal_state: "merged",
    execution_plan_id: null,
  },
  blockers: [{ code: "task_binding_refused", detail: "8.1 depends on tasks not adopted yet" }],
  plan: {
    added: [
      {
        spec_change_task_id: "sct33333-3333-4333-8333-333333333333",
        number: "4.2",
        text: "Показать adoption preview/plan status и связи source-task-Run в UI и руководстве",
        done: false,
        depends_on: ["4.1"],
      },
    ],
    existing: [
      { task_id: "task1111-1111-4111-8111-111111111111", spec_change_task_id: "sct22222-2222-4222-8222-222222222222", number: "4.1", status: "done" },
    ],
    orphaned: [
      { task_id: "task9999-9999-4999-8999-999999999999", spec_change_task_id: "sct99999-9999-4999-8999-999999999999", number: "9.9", status: "cancelled" },
    ],
    edges: [{ from: "4.2", to: "4.1", cross_repository: false }],
  },
};

// The preview after an apply: nothing to add, the queue rows carry the live
// status, the identity is unchanged.
const settledPreview = (withNewRow: boolean) => ({
  slug,
  repo_id: repoId,
  repository_change_id: "facade000-0000-4000-8000-000000000001",
  repository_change_status: "IN_PROGRESS",
  identity: blockedPreview.identity,
  blockers: [],
  plan: {
    added: [],
    existing: withNewRow
      ? [
          ...blockedPreview.plan.existing,
          { task_id: "task5555-5555-4555-8555-555555555555", spec_change_task_id: "sct33333-3333-4333-8333-333333333333", number: "4.2", status: "open" },
        ]
      : blockedPreview.plan.existing,
    orphaned: [],
    edges: [{ from: "4.2", to: "4.1", cross_repository: false }],
  },
});

// An apply-worthy state: no blockers, one line left to add.
const freshPreview = {
  slug,
  repo_id: repoId,
  repository_change_id: "facade000-0000-4000-8000-000000000001",
  repository_change_status: "IN_PROGRESS",
  identity: blockedPreview.identity,
  blockers: [],
  plan: {
    added: [blockedPreview.plan.added[0]],
    existing: [blockedPreview.plan.existing[0]],
    orphaned: [],
    edges: [{ from: "4.2", to: "4.1", cross_repository: false }],
  },
};

function seqState(beforeApply: object, afterApply?: object) {
  const state = {
    reads: [] as string[],
    adoptPosts: [] as string[],
    applied: false,
    current: () => (state.applied && afterApply ? afterApply : beforeApply),
  };
  return state;
}

async function mockApi(page: Page, state: ReturnType<typeof seqState>) {
  const fulfillApi = async (route: Route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace(/^\/api(?=\/)/, "");
    if (path === `/repos/${repoId}/spec`) {
      await route.fulfill({ json: spec });
    } else if (path === changesUrl) {
      await route.fulfill({ json: [changeSummary] });
    } else if (path === changeUrl) {
      await route.fulfill({ json: changeDetail });
    } else if (path === tasksUrl) {
      await route.fulfill({ json: adoptedQueue });
    } else if (path === previewUrl) {
      state.reads.push("preview");
      await route.fulfill({ json: state.current() });
    } else if (path === adoptUrl) {
      if (route.request().method() !== "POST") {
        await route.fulfill({ json: [] });
        return;
      }
      state.adoptPosts.push("adopt");
      state.applied = true;
      await route.fulfill({ json: {
        repo_id: repoId,
        repository_change_id: "facade000-0000-4000-8000-000000000001",
        repository_change_status: "IN_PROGRESS",
        tasks: [...adoptedQueue.repositories[0].tasks],
      } });
    } else if (path === traceUrl) {
      await route.fulfill({ json: verdicts });
    } else if (path === "/users") {
      await route.fulfill({ json: { items: [], has_more: false } });
    } else {
      await route.fulfill({ json: [] });
    }
  };
  await page.route("**/api/**", fulfillApi);
  await page.route("https://127.0.0.1:8080/**", fulfillApi);
}

async function openTasksView(page: Page) {
  await page.addInitScript(() => {
    sessionStorage.setItem("access_token", "ui-test-token");
    sessionStorage.setItem("access_token_expires_at", String(Date.now() + 600_000));
    localStorage.setItem("platform.language", "en");
  });
  await page.goto(`/repos/${repoId}/spec?item=${encodeURIComponent(`changes/${slug}/tasks`)}`);
}

test("the tasks view shows the adoption preview: pinned identity, blockers, plan rows and their runs", async ({ page }) => {
  const state = seqState(blockedPreview);
  await mockApi(page, state);
  await openTasksView(page);

  const panel = page.getByTestId("adoption-preview");
  await expect(panel).toContainText("Adoption preview");

  const identity = panel.getByTestId("adoption-preview-identity");
  await expect(identity).toContainText("78d7820");
  await expect(identity).toContainText("approved upon merge, branch deleted");

  const blockers = panel.getByTestId("adoption-preview-blockers");
  await expect(blockers).toContainText("task_binding_refused");
  await expect(blockers).toContainText("8.1 depends on tasks not adopted yet");
  await expect(panel.getByTestId("adoption-apply")).toBeDisabled();

  await expect(panel.getByTestId("preview-added-4.2")).toContainText("depends on 4.1");

  const existing = panel.getByTestId("preview-existing-4.1");
  await expect(existing).toContainText("4.1");
  await expect(existing).toContainText("done");
  await expect(existing.getByRole("link")).toHaveAttribute("href", new RegExp(`agent-activity\\?task=${encodeURIComponent("task1111-1111-4111-8111-111111111111")}`));

  await expect(panel.getByTestId("preview-orphaned")).toContainText("9.9");
  await expect(panel.getByTestId("preview-edges")).toContainText("4.2 → 4.1");
});

test("with everything adopted the panel offers no apply because nothing is left to create", async ({ page }) => {
  const state = seqState(settledPreview(true));
  await mockApi(page, state);
  await openTasksView(page);

  const panel = page.getByTestId("adoption-preview");
  await expect(panel.getByTestId("preview-existing-4.2")).toContainText("open");
  await expect(panel.getByTestId("preview-added-4.2")).toHaveCount(0);
  await expect(panel.getByTestId("adoption-apply")).toBeDisabled();
  // No adopt POST ever fired while the user only read the preview.
  expect(state.adoptPosts).toHaveLength(0);
});

test("apply from the UI posts once, refreshes, and the second look creates no duplicate queue rows", async ({ page }) => {
  const state = seqState(freshPreview, settledPreview(true));  await mockApi(page, state);
  await openTasksView(page);

  const panel = page.getByTestId("adoption-preview");
  await expect(panel.getByTestId("preview-added-4.2")).toBeVisible();

  const button = panel.getByTestId("adoption-apply");
  await expect(button).toBeEnabled();
  await button.click();
  await expect(panel.getByTestId("preview-added-4.2")).toHaveCount(0);
  await expect(panel.getByTestId("preview-existing-4.2")).toContainText("open");
  expect(state.adoptPosts).toHaveLength(1);
});
