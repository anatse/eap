import assert from "node:assert/strict";
import test from "node:test";
import type { CatalogEntity } from "@/api";
import { buildGraph, lineage, misleadingWord, roleStatus, unlinked } from "./catalogGraph.ts";

let n = 0;
const e = (kind: CatalogEntity["kind"], slug: string, body: Record<string, unknown>): CatalogEntity => ({
  id: `${kind}-${slug}-${n++}`, org_id: "o", kind, slug, version: 1, body, created_by: "t", changed_by: "t", changed_at: "",
});

// The shape of the live `Unclaimed` organization: every runtime points at one deployment, coding has none switched on.
const provider = e("provider", "deepseek", { enabled: true });
const offProvider = e("provider", "qwen", { enabled: false });
const flash = e("deployment", "flash", { provider: "deepseek", enabled: true });
const pro = e("deployment", "pro", { provider: "deepseek", enabled: true });
const qwen = e("deployment", "qwen-coder", { provider: "qwen", enabled: false });
const registry = e("registry", "stand", { enabled: true });
const image = e("image", "wrk-1", { registry: "stand" });
const spare = e("image", "spare", { registry: "stand" });
const explorer = e("profile", "explorer", { ready: true, image: "wrk-1" });
const proposer = e("profile", "proposer", { ready: true, image: "wrk-1" });
const coder = e("profile", "coder", { ready: true, image: "wrk-1" });
const reviewer = e("profile", "reviewer", { ready: true, image: "wrk-1" });
const supervisor = e("profile", "supervisor", { ready: true, image: "wrk-1" });
const rExplore = e("runtime", "r-explore", { role: "explore", profile_id: "explorer", deployment: "flash", enabled: true });
const rPropose = e("runtime", "r-propose", { role: "propose", profile_id: "proposer", deployment: "flash", enabled: true });
const rCoding = e("runtime", "r-coding", { role: "coding", profile_id: "coder", deployment: "flash", enabled: false });
const rReviewer = e("runtime", "r-reviewer", { role: "reviewer", profile_id: "reviewer", deployment: "flash", enabled: true });
const rSupervisor = e("runtime", "r-supervisor", { role: "supervisor", profile_id: "supervisor", deployment: "flash", enabled: true });
const skills = e("skillset", "plan", {});
const all = [provider, offProvider, flash, pro, qwen, registry, image, spare, explorer, proposer, coder, reviewer, supervisor, rExplore, rPropose, rCoding, rReviewer, rSupervisor, skills];
const allReady = { ready: () => true, admitted: () => true };

test("a role is served when an enabled runtime has a whole chain", () => {
  const graph = buildGraph(all);
  const explore = roleStatus(graph, "explore", allReady);
  assert.equal(explore.state, "ok");
  assert.equal(explore.deployment?.slug, "flash");
  assert.equal(explore.profile?.slug, "explorer");
});

test("reviewer and supervisor are separate catalog roles", () => {
  const graph = buildGraph(all);
  assert.equal(roleStatus(graph, "reviewer", allReady).profile?.slug, "reviewer");
  assert.equal(roleStatus(graph, "supervisor", allReady).profile?.slug, "supervisor");
});

test("a role whose runtimes are all switched off is not served and says how many are off", () => {
  const coding = roleStatus(buildGraph(all), "coding", allReady);
  assert.equal(coding.state, "none");
  assert.equal(coding.disabled, 1);
});

test("an enabled runtime whose model was not admitted for its role breaks the role", () => {
  const propose = roleStatus(buildGraph(all), "propose", { ready: () => true, admitted: () => false });
  assert.equal(propose.state, "broken");
  assert.equal(propose.reason, "not_admitted");
});

test("an unverified deployment breaks every role on it", () => {
  const explore = roleStatus(buildGraph(all), "explore", { ready: () => false, admitted: () => true });
  assert.equal(explore.reason, "not_verified");
});

test("entities nothing refers to are listed as unlinked", () => {
  const slugs = unlinked(buildGraph(all)).map((x) => x.slug).sort();
  assert.deepEqual(slugs, ["plan", "pro", "qwen-coder", "spare"]);
});

test("a deployment lights its provider and what runs on it, not the other deployments", () => {
  const lit = lineage(buildGraph(all), flash);
  for (const x of [provider, flash, rExplore, rPropose, rCoding, explorer, proposer, coder, image, registry]) assert.ok(lit.has(x.id), x.slug);
  for (const x of [pro, qwen, spare, offProvider]) assert.ok(!lit.has(x.id), x.slug);
});

test("a runtime lights exactly its chain", () => {
  const lit = lineage(buildGraph(all), rPropose);
  assert.deepEqual([...lit].map((id) => all.find((x) => x.id === id)!.slug).sort(), ["deepseek", "flash", "proposer", "r-propose", "stand", "wrk-1"]);
});

test("a deleted entity is not part of the graph", () => {
  const graph = buildGraph([...all, e("deployment", "gone", { provider: "deepseek", enabled: true, deleted: true })]);
  assert.ok(!graph.of("deployment").some((d) => d.slug === "gone"));
});

test("a runtime named after another model is flagged with the word that misleads", () => {
  const graph = buildGraph([...all, e("runtime", "worker-coding-qwen-propose", { role: "propose", profile_id: "proposer", deployment: "flash", enabled: true })]);
  const named = graph.of("runtime").find((r) => r.slug === "worker-coding-qwen-propose")!;
  assert.equal(misleadingWord(graph, named), "qwen");
  assert.equal(misleadingWord(graph, rPropose), null);
});
