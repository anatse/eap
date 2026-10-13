// Runs the real specNav.ts (node --test); no copy of its logic here.
import assert from "node:assert/strict";
import test from "node:test";
import {
  GROUP_ARCHIVE,
  GROUP_CHANGES,
  GROUP_SPECS,
  ancestorIds,
  buildCrumbs,
  buildSpecTree,
  designFileHref,
  designFilePath,
  NAV_WIDTH_DEFAULT,
  NAV_WIDTH_MAX,
  NAV_WIDTH_MIN,
  clampNavWidth,
  parseStoredNavWidth,
  formatItem,
  parseItem,
  parseFilter,
  filterParam,
  capabilityTitle,
  groupsWithMatches,
  type SpecFilter,
  searchWithItem,
  type NavChangeDetail,
  type NavChangeSummary,
  type SpecItem,
} from "./specNav.ts";

const REPO = "b55623ed-10b1-414b-8985-3f8da06df039";
const active: NavChangeSummary = { source_repo_id: REPO, slug: "ai-product-lifecycle-workbench", title: "Workbench", archived_at: null, task_count: 39, completed_task_count: 6 };
const archived: NavChangeSummary = { source_repo_id: REPO, slug: "old-one", title: null, archived_at: "2026-09-01T00:00:00Z", task_count: 3, completed_task_count: 3 };
const capabilities = [{ key: "spec-reading-view", title: "Reading view" }, { key: "no-title", title: null }];

test("item round-trips through the URL form", () => {
  const items: SpecItem[] = [
    { kind: "capability", key: "spec-reading-view" },
    { kind: "change", slug: "x" },
    { kind: "change_artifact", slug: "x", artifact: "tasks" },
    { kind: "change_artifact", slug: "x", artifact: "design" },
    { kind: "change_delta", slug: "x", capability: "cap" },
  ];
  for (const item of items) assert.deepEqual(parseItem(formatItem(item)), item);
});

test("garbage in the URL is the overview, not an empty page", () => {
  for (const raw of [null, "", "nope", "changes", "changes/x/unknown", "specs/", "changes/x/specs"]) {
    assert.deepEqual(parseItem(raw), { kind: "overview" });
  }
});

test("searchWithItem keeps search and filters, replaces only item", () => {
  const next = searchWithItem(new URLSearchParams("q=abc&status=active&item=specs/a"), { kind: "change", slug: "x" });
  const params = new URLSearchParams(next);
  assert.equal(params.get("q"), "abc");
  assert.equal(params.get("status"), "active");
  assert.equal(params.get("item"), "changes/x");
  assert.equal(searchWithItem(new URLSearchParams("item=specs/a"), { kind: "overview" }), "");
});

test("tree comes from the projection: an artifact never heard of still appears", () => {
  const detail: NavChangeDetail = {
    proposal: "text",
    tasks: [{}],
    // A capability no list in the code mentions.
    deltas: [{ capability_key: "brand-new-capability" }, { capability_key: "brand-new-capability" }, { capability_key: "agent-native-sdd" }],
  };
  const tree = buildSpecTree({ capabilities, changes: [active, archived], details: new Map([[active.slug, detail]]) });
  const changes = tree.find((n) => n.id === GROUP_CHANGES);
  const node = changes?.children?.find((n) => n.id === `changes/${active.slug}`);
  assert.deepEqual(
    node?.children?.map((n) => n.label),
    ["proposal", "design", "tasks", "brand-new-capability", "agent-native-sdd"],
  );
});

test("empty artifacts are not listed; unloaded change has no children yet", () => {
  const detail: NavChangeDetail = { proposal: null, tasks: [], deltas: [] };
  const tree = buildSpecTree({ capabilities, changes: [active, archived], details: new Map([[active.slug, detail]]) });
  const loaded = tree.find((n) => n.id === GROUP_CHANGES)?.children?.[0];
  assert.deepEqual(loaded?.children?.map((n) => n.label), ["design"]);
  const unloaded = tree.find((n) => n.id === GROUP_ARCHIVE)?.children?.[0];
  assert.equal(unloaded?.children, undefined);
  assert.equal(unloaded?.label, "old-one");
});

test("capabilities, active and archived changes land in their groups", () => {
  const tree = buildSpecTree({ capabilities, changes: [active, archived], details: new Map() });
  assert.deepEqual(tree.map((n) => n.id), [GROUP_SPECS, GROUP_CHANGES, GROUP_ARCHIVE]);
  assert.deepEqual(tree[0]?.children?.map((n) => n.label), ["spec-reading-view", "no-title"]);
  assert.deepEqual(tree[0]?.children?.map((n) => n.title), ["Reading view", null]);
  const noArchive = buildSpecTree({ capabilities, changes: [active], details: new Map() });
  assert.deepEqual(noArchive.map((n) => n.id), [GROUP_SPECS, GROUP_CHANGES]);
});

test("design.md is a tree node of the page, its file path follows the archive layout", () => {
  assert.equal(designFilePath(active), "openspec/changes/ai-product-lifecycle-workbench/design.md");
  assert.equal(designFilePath(archived), "openspec/changes/archive/2026-09-01-old-one/design.md");
  assert.equal(designFileHref(archived), `/repos/${REPO}/blob/openspec/changes/archive/2026-09-01-old-one/design.md`);
  const detail: NavChangeDetail = { proposal: null, tasks: [], deltas: [] };
  const tree = buildSpecTree({ capabilities, changes: [active], details: new Map([[active.slug, detail]]) });
  const design = tree[1]?.children?.[0]?.children?.[0];
  // Selecting it keeps the navigator on screen instead of leaving the page.
  assert.deepEqual(design?.item, { kind: "change_artifact", slug: active.slug, artifact: "design" });
  assert.equal("href" in (design ?? {}), false);
});

test("navigator width: clamped, default for junk", () => {
  assert.equal(clampNavWidth(10), NAV_WIDTH_MIN);
  assert.equal(clampNavWidth(5000), NAV_WIDTH_MAX);
  assert.equal(clampNavWidth(333.4), 333);
  assert.equal(parseStoredNavWidth(null), NAV_WIDTH_DEFAULT);
  assert.equal(parseStoredNavWidth("abc"), NAV_WIDTH_DEFAULT);
  assert.equal(parseStoredNavWidth(""), NAV_WIDTH_DEFAULT);
  assert.equal(parseStoredNavWidth("400"), 400);
  assert.equal(parseStoredNavWidth("99999"), NAV_WIDTH_MAX);
});

test("ancestors open exactly the path to the selected item", () => {
  const changes = [active, archived];
  assert.deepEqual(ancestorIds({ kind: "capability", key: "a" }, changes), [GROUP_SPECS]);
  assert.deepEqual(ancestorIds({ kind: "change_artifact", slug: active.slug, artifact: "tasks" }, changes), [GROUP_CHANGES, `changes/${active.slug}`]);
  assert.deepEqual(ancestorIds({ kind: "change", slug: "old-one" }, changes), [GROUP_ARCHIVE]);
  assert.deepEqual(ancestorIds({ kind: "overview" }, changes), []);
});

test("crumbs for tasks of a change", () => {
  const crumbs = buildCrumbs({ kind: "change_artifact", slug: active.slug, artifact: "tasks" }, { capabilities, changes: [active] });
  assert.deepEqual(crumbs, [
    { label: "Workbench", item: { kind: "change", slug: active.slug } },
    { labelKey: "tasks", item: { kind: "change_artifact", slug: active.slug, artifact: "tasks" } },
  ]);
  assert.deepEqual(buildCrumbs({ kind: "overview" }, { capabilities, changes: [] }), []);
  // Unknown slug (changes not loaded yet): the slug itself, never blank.
  assert.equal(buildCrumbs({ kind: "change", slug: "zzz" }, { capabilities, changes: [] })[0]?.label, "zzz");
});

const filterOf = (search: string): SpecFilter => parseFilter(new URLSearchParams(search));
const codes = (tree: ReturnType<typeof buildSpecTree>, group: string) => tree.find((n) => n.id === group)?.children?.map((n) => n.label);

test("filter from the URL: active changes by default, junk falls back", () => {
  assert.deepEqual(filterOf(""), { query: "", status: "active", taskStatus: "all" });
  assert.deepEqual(filterOf("q=%20Spec-Reading%20&status=archived&task_status=completed"), { query: "spec-reading", status: "archived", taskStatus: "completed" });
  assert.deepEqual(filterOf("status=nope&task_status=nope"), { query: "", status: "active", taskStatus: "all" });
  assert.equal(filterParam("status", "active"), null);
  assert.equal(filterParam("status", "all"), "all");
  assert.equal(filterParam("task_status", "all"), null);
});

test("one filter drives the tree: code, title, status, task progress", () => {
  const changes = [active, archived, { ...active, slug: "spec-reading-view", title: "Слои чтения спецификации", task_count: 9, completed_task_count: 0 }];
  const tree = (search: string) => buildSpecTree({ capabilities, changes, details: new Map(), filter: filterOf(search) });

  // Default: active only, no archive group at all.
  assert.deepEqual(tree("").map((n) => n.id), [GROUP_SPECS, GROUP_CHANGES]);
  assert.deepEqual(codes(tree(""), GROUP_CHANGES), ["ai-product-lifecycle-workbench", "spec-reading-view"]);
  // By code, case-insensitive, in both capabilities and changes.
  const byCode = tree("q=SPEC-READING");
  assert.deepEqual(codes(byCode, GROUP_SPECS), ["spec-reading-view"]);
  assert.deepEqual(codes(byCode, GROUP_CHANGES), ["spec-reading-view"]);
  assert.deepEqual(byCode.find((n) => n.id === GROUP_CHANGES)?.count, { shown: 1, total: 2 });
  // By the Russian title.
  assert.deepEqual(codes(tree("q=слои"), GROUP_CHANGES), ["spec-reading-view"]);
  // Archive only / everything.
  assert.deepEqual(tree("status=archived").map((n) => n.id), [GROUP_SPECS, GROUP_ARCHIVE]);
  assert.deepEqual(tree("status=all").map((n) => n.id), [GROUP_SPECS, GROUP_CHANGES, GROUP_ARCHIVE]);
  // Task progress.
  assert.deepEqual(codes(tree("task_status=not_started"), GROUP_CHANGES), ["spec-reading-view"]);
  assert.deepEqual(codes(tree("status=all&task_status=completed"), GROUP_ARCHIVE), ["old-one"]);
  // Groups to open while searching: only those with a match.
  assert.deepEqual(groupsWithMatches(tree("q=old&status=all")), [GROUP_ARCHIVE]);
});

test("a change row carries its task progress, as the overview list reads it", () => {
  const changes = [active, archived, { ...active, slug: "fresh", task_count: 11, completed_task_count: 0 }, { ...active, slug: "bare", task_count: 0, completed_task_count: undefined }, { ...active, slug: "old-server", task_count: 5, completed_task_count: undefined }];
  const tree = buildSpecTree({ capabilities, changes, details: new Map(), filter: filterOf("status=all") });
  const progress = (slug: string) => [...(tree.find((n) => n.id === GROUP_CHANGES)?.children ?? []), ...(tree.find((n) => n.id === GROUP_ARCHIVE)?.children ?? [])].find((n) => n.label === slug)?.progress;
  assert.deepEqual(progress("ai-product-lifecycle-workbench"), { kind: "in_progress", done: 6, total: 39 });
  assert.deepEqual(progress("old-one"), { kind: "completed", done: 3, total: 3 });
  assert.deepEqual(progress("fresh"), { kind: "not_started", done: 0, total: 11 });
  assert.deepEqual(progress("bare"), { kind: "no_tasks", done: 0, total: 0 });
  assert.equal(progress("old-server")?.kind, "unknown");
});

test("search matches what a capability row shows, not its hidden suffix", () => {
  const caps = [{ key: "agent-run-journal", title: "agent-run-journal Specification" }, { key: "agent-native-sdd", title: "Agent-native specification development" }];
  const tree = buildSpecTree({ capabilities: caps, changes: [], details: new Map(), filter: filterOf("q=spec") });
  assert.deepEqual(codes(tree, GROUP_SPECS), ["agent-native-sdd"]);
});

test("a capability title is shown only when it says more than the key", () => {
  assert.equal(capabilityTitle({ key: "agent-run-journal", title: "agent-run-journal Specification" }), null);
  assert.equal(capabilityTitle({ key: "code-review", title: "Code review" }), null);
  assert.equal(capabilityTitle({ key: "agent-observability", title: "Agent observability" }), null);
  assert.equal(capabilityTitle({ key: "agent-native-sdd", title: "Agent-native specification development" }), "Agent-native specification development");
  assert.equal(capabilityTitle({ key: "x", title: null }), null);
});
