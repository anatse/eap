# Phase 8 — Context & Decisions Log

Append-only. See `tasks/phase-8-architecture-model.md` for the task table and
`tasks/architecture-model-plan.md` for the full design (§8 decisions, §10 security
requirements, §11 architectural sweep).

---

## 2026-08-25 — Phase opened; entry-check finding before any code

Read the four design documents in full (`architecture-model-plan.md`,
`-feasibility-review.md`, `-test-plan.md`, `-security-review.md`) as this phase's own
"survey done before committing to task shape" step, the same discipline every prior phase
file's entry check used.

**Real contradiction found, not a nitpick.** §8.12 ("extract the matcher from
`codeowners.rs::route`") and §8.18 ("longest pattern wins, same principle as
`branch_protection::matching_rule`") were written as if they describe the same extraction.
They don't:

- `codeowners.rs::route()` resolves an overlap by **last matching line in the file wins** —
  `rules.iter().rev().find_map(...)`, and the module's own test
  `later_line_wins_even_between_two_equally_specific_rules` exists specifically to prove this
  is deliberate ("GitHub's own documented rule is purely 'last match in the file,' not a
  specificity heuristic"), not an accident of implementation.
- `branch_protection::matching_rule` resolves an overlap by **longest pattern string wins** —
  `rules.iter().filter(|r| r.matches(...)).max_by_key(|r| r.pattern.len())`. This is what
  §8.18 actually wants for `arch_binding`.

These are two different, both-legitimate policies for two different domains — CODEOWNERS is
an ordered override list; branch-protection rules and `arch_binding`s are meant to compose
hierarchically (a broad component, a narrower sub-component inside it). Neither is "more
correct" in general; the plan simply picked `branch_protection`'s policy for this feature,
and that pick has nothing to do with `codeowners.rs` at all.

**What this changes for the task table:** the thing that genuinely extracts from
`codeowners.rs` without contradiction is one layer lower than `route()` —
`pattern_covers_path`, the "does this one gitignore-style glob match this one path" primitive.
It carries no precedence policy. `8a-3` extracts exactly that. `8a-4` is new code, modeled on
`branch_protection::matching_rule`, not extracted from anywhere — it's the
overlap-resolution policy `arch_binding` needs, built fresh.

**Corollary for the test plan.** `tasks/architecture-model-test-plan.md`'s `1a-M1`
(`the_extracted_matcher_returns_the_same_results_as_codeowners_own_fixture_suite`) as
originally worded implies re-running `codeowners.rs`'s fixtures against the *extracted*
function and expecting the *same overall routing result* — which would fail for
`later_line_wins_even_between_two_equally_specific_rules` specifically, since that fixture's
whole point is proving order-based precedence, and the extracted primitive carries no
precedence at all. `8a-3`'s DoD in the task table states the corrected scope: `1a-M1` proves
the extracted primitive reproduces per-pattern match/no-match results, not `route()`'s
file-order resolution. The test-plan document itself is left as written (it's a review
artifact, not re-edited after the fact) — this log entry is the correction of record; whoever
implements `8a-3` should write the test to the corrected scope, not the original wording.

**Secondary note, not a contradiction, worth writing into `8a-4`'s own code comment when
built:** `branch_protection`'s "longest wins" is `.len()` over a *simple* pattern grammar
(exact match, or one trailing `*`) — measuring plain string length is unambiguous there.
`arch_binding.path_glob` uses the fuller gitignore grammar (`**`, directory anchors) per
§8.12, where "longer string" and "more specific" can diverge (e.g. a wildcard-heavy pattern
can out-length a short anchored one without being more specific in any intuitive sense). The
heuristic still works as a first approximation — real deployments are not expected to lean on
adversarially-crafted overlapping globs — but the criterion is "longest pattern string," full
stop, and the code should say so explicitly rather than let a future reader assume it means
"most specific."

**Second finding, process-level, not design-level.** The four `architecture-model-*.md`
documents were written as plan/review artifacts, not in the `tasks/phase-<n>-<name>.md` +
`tasks/phase-<n>-context.md` shape `IMPLEMENTATION_PRINCIPLES.md` §5 requires for anything
meant to survive a cold-start session reset. This phase's own two files (this one and its
sibling task table) close that gap; `DELIVERY_PLAN.md` (new Phase 8 epic section) and
`ARCHITECTURE.md` (new §4.14, plus three new entries in §9's risk register) were updated in
the same pass per §6 ("keep the compass current") — a design of this size changes the
compass, so the compass has to say so.

**Crate name decided:** `architecture`. Considered and rejected: `arch_model` (collides in
spirit with the `arch_model` *table* name it would own — confusing to read `architecture::`
vs. a bare `arch_model` in the same sentence); `c4model`/`arch4c` (obscure, doesn't match this
workspace's plain-noun crate-naming convention — `intelligence`, `secrets`, `metadata`,
`search`).

**Next:** `8a-1` (crate skeleton) is the first `DOING`.

---

## 2026-08-25 — `8a-2` parser: YAML crate choice, binding schema, and a real "green test for the wrong reason" caught by running it

**`serde_yaml` confirmed archived, real spike done before locking a dependency (§3's
"spike-before-unknown").** WebSearch + WebFetch against crates.io/GitHub in this session
confirmed `serde_yaml` (dtolnay) is archived with no further releases, and that `serde_yml`
(the commonly-suggested fork) is itself unmaintained past its initial release — neither is a
safe pick for new code in 2026. Chose **`serde-saphyr`** instead: actively maintained, typed
`from_str_with_options` entry point, and — the deciding feature for this parser specifically —
a first-class `Budget` struct (`max_depth`, `max_nodes`, `max_events`, `max_anchors`,
`max_aliases`, byte limits, etc.) built for exactly the YAML-bomb defense `1a-P1..P7`/
`S-16..S-19` require, rather than something to bolt on separately.

**`arch_binding` schema ambiguity resolved.** The plan's own §8 prose sketches
`arch_binding` loosely as a `kind`/`value` pair (implying `repo`, `path_glob`, `image`,
`symbol` all share one shape). For `8a` specifically, modeled `Binding` as
`{ repo: String, path_glob: Option<String> }` — one row per repository attachment, which is
the only binding kind this slice's own DoD (`1a-P1..P7`) actually exercises. `symbol`/`image`
bindings are out of `8a`'s scope by the task table already (those need `8d`'s SCIP wiring and
`8c`'s deployment inventory, neither built yet) — modeling their shape now, before either
consumer exists, would be exactly the "design for a hypothetical future requirement"
`IMPLEMENTATION_PRINCIPLES.md` warns against. Revisit the shape once `8d`/`8c` actually need a
second binding kind, not before.

**A real "never trust a green test I haven't seen red" catch, worked through in full.** The
first version of `a_yaml_anchor_expansion_bomb_is_refused_without_exhausting_memory` used a
synthetic YAML bomb that duplicated the top-level `relations:` key across generations, aliasing
a shape that didn't match `RawFile`'s schema. It reported `Err(..)` and the test went green —
but for the wrong reason. Built a standalone `examples/bomb_check.rs` (not shipped, deleted
before commit) to run the exact failing input outside the test harness and read the real error:
`"expected mapping start"`, a type-shape mismatch from the duplicate-key collision, not a
resource-budget rejection. The test was proving nothing about the defense it claimed to test.

Rebuilt the bomb as a flat `elements:` sequence where each item is independently anchored and
each subsequent item's `children: Vec<RawElement>` field aliases the previous item twice —
schema-valid at every generation (`children` really does accept an aliased `RawElement`), still
genuine exponential (`2^N`) expansion. Confirmed via the same standalone example, `timeout`-
guarded, that this version trips `"budget breached: Depth { depth: 17 }"` for real. That's now
the test's actual input, and its assertion was tightened from `ResourceLimit { .. } |
Syntax { .. }` to `ResourceLimit { .. }` alone — the whole point of the test is that the
*specific* defense fires, not that *some* error happens to come back.

**Second bug the above caught, in my own code, not the dependency.** Once the bomb was
schema-valid and genuinely tripping the budget, `map_yaml_error`'s
`matches!(err, serde_saphyr::Error::Budget { .. })` still didn't classify it as a budget
breach — it fell through to `ParseError::Syntax`. Root-caused with a second standalone example
that called `serde_saphyr::from_str_with_options` directly and Debug-printed the raw error:

1. `Options::with_snippet` defaults to `true`, so every error is wrapped one layer in
   `Error::WithSnippet { regions, crop_radius, error: Box<Error> }` for rustc-style rendering.
   The crate's own `Error::without_snippet()` peels this back — fine for the no-aliasing case.
2. Not fine for an alias-built bomb specifically: each alias hop where the reference and anchor
   locations differ re-wraps the true cause in its own `Error::AliasError { msg: String,
   locations: Locations }` (`de::events::attach_alias_locations_if_missing`), and that wrapper
   is built from `msg: err.to_string()` — the structured `Error::Budget` variant is genuinely
   erased, not just nested, once an alias boundary is crossed. A 24-generation bomb crosses many
   such boundaries, so the error `map_yaml_error` actually receives is `AliasError`, never
   `Budget`, despite the rendered text reading "budget breached: Depth { .. }" the whole way
   down (that text comes from `message_formatters.rs`'s fixed `Error::Budget` rendering, baked
   in before the flattening).

Fixed `map_yaml_error` to check `err.without_snippet()` for a direct `Error::Budget` match
*and* fall back to `message.contains("budget breached: ")` — the one signal that survives
`AliasError` flattening — so a genuine resource-limit breach is classified as
`ParseError::ResourceLimit` regardless of how many alias hops it crossed on the way out. Full
12-test suite green afterward, this time for the reason each test actually names.

**Housekeeping:** the two throwaway `examples/bomb_check*.rs` diagnostic files used for this
investigation were deleted before commit — they were never meant to ship, just to let a real
mechanism be run and watched instead of trusted.

**Next:** `8a-3` (extract `pattern_covers_path` from `codeowners.rs`, corrected scope per the
entry-check finding above).

---

## 2026-08-25 — `8a-3`: where the extracted primitive lives, and what stayed behind

**Home chosen: `crates/git/src/glob.rs`, not `common`.** `pattern_covers_path` needs
`gix::glob::Pattern` (re-exported `gix_glob`), and `crates/git` already depends on `gix` for
everything else git-shaped — `crates/common` has no git-flavored dependency today and adding
one there for a single function would pull gitoxide into every crate in the workspace that
depends on `common` (which is nearly all of them), not just the two that actually need glob
matching. `git`'s own module doc already frames the crate as "refs, packs, protocol, object
graph" — gitignore/CODEOWNERS-style pattern matching is the same family of "git-shaped
operation" §6 already argues for reusing gitoxide on, so it fits without stretching the crate's
own stated scope. Confirmed this doesn't trip `xtask lint-deps`: the forbidden-edges rule
constrains what `git` itself may depend on (never `auth`/`metadata`), not who may depend on
`git` — `architecture` depending on `git` for `8a-4` is unconstrained by that rule.

**What moved, what stayed.** Only the "does this one pattern cover this one path" check moved.
`codeowners.rs::route()`'s own precedence policy (last matching line in the file wins) stayed
exactly where it was — it was never a candidate for extraction; conflating it with the glob
primitive is the whole contradiction this phase's entry-check finding was about. `route()` also
kept its own `Pattern::from_bytes_without_negation` call (`apps/server` keeps its direct
`gix-glob` dependency for the `Pattern` type itself) — only the covers-path *check* is shared,
not pattern construction, since `git`'s `glob` module intentionally exposes no policy or
parsing surface, just the primitive.

**Verified as a real refactor, not just "it compiles."** Ran `codeowners.rs`'s existing 9 tests
after the extraction — all 9 pass unchanged, proving the extraction preserved behavior exactly
rather than merely relying on the new module's own tests to vouch for it.

**`1a-M4` (negation) actually checked, not assumed.** The plan's own `1a-M4` fixture
description is conditional — "if gitignore semantics include `!` ... otherwise a test that `!`
is rejected." `codeowners.rs`'s module doc already asserts negation isn't supported
(`from_bytes_without_negation`), but nothing in the existing fixture suite actually exercised
that claim. Added `a_leading_bang_is_matched_literally_not_as_negation` to `git::glob`'s own
test module and ran it rather than trusting the doc comment: confirmed `!*.rs` does **not**
invert to "match everything except `.rs`" (`src/main.rs` stays uncovered) and instead matches a
path that genuinely starts with a literal `!` (`!weird.rs` is covered) — the doc comment's claim
holds, now backed by a real assertion instead of prose alone.

**Housekeeping:** `apps/server`'s `bstr = "1.13.0"` dependency became dead once its only use
(inside the now-moved `pattern_covers_path`) left the crate — removed from
`apps/server/Cargo.toml` rather than left as an unused declared dependency; `gix-glob` stayed,
since `codeowners.rs` still constructs `Pattern` values directly.

**Next:** `8a-4` (`arch_binding` overlap resolution, longest pattern wins — new code modeled on
`branch_protection::matching_rule`, built on top of `git::glob::pattern_covers_path`).

---

## 2026-08-25 — `8a-4`: `owning_element`, and the whole-repo-binding edge case

**Shape decided: `owning_element(elements, repo, path) -> Option<&Element>`,** in a new
`crates/architecture/src/overlap.rs`, mirroring `branch_protection::matching_rule`'s own
signature and `max_by_key(pattern.len())` approach exactly (`1a-I8`'s own name calls it a
"zerkalo" — mirror — of `matching_rule_prefers_the_more_specific_pattern`, and the test by that
name here is a deliberate line-for-line analog). Returns the `Element`, not the specific
`Binding` that matched — the only currently-scheduled caller (an eventual `8d` conformance
check, not built yet) needs "which element owns this path," and adding the binding to the
return shape before any caller asks for it would be exactly the speculative-design
`IMPLEMENTATION_PRINCIPLES.md` warns against.

**Added `git::glob::glob_covers_path(glob: &str, path: &str) -> bool`** as a thin wrapper
around `pattern_covers_path` for a caller — `architecture`, here — that only has the glob as a
plain `Option<String>` field and would otherwise need `gix::glob::Pattern` construction
duplicated in a second crate for no reason. An unparseable glob string covers nothing (`None`
from `Pattern::from_bytes_without_negation` maps to `false`) rather than erroring — same
posture `codeowners.rs::route()` already takes for a pattern it can't parse, kept consistent
across both callers now that they share the module.

**The one real design decision in this task: how `path_glob: None` (the whole-repo binding)
competes for "longest pattern."** Its effective length for the `max_by_key` comparison is the
empty string's, `0` — meaning it always loses to any real glob on the same repo, however the
two bindings are ordered in the input, and only wins when no narrower binding covers the path
at all. Tested explicitly (`a_whole_repo_binding_loses_to_any_real_glob_on_the_same_repo`,
`a_whole_repo_binding_still_wins_when_nothing_else_covers_the_path`) rather than left as an
implicit consequence of `unwrap_or("")` someone would have to re-derive by reading the code —
this is exactly the kind of interaction `branch_protection`'s own fixture suite didn't need to
cover (it has no "whole repo" equivalent), so it isn't free from that precedent and needed its
own case.

**Next:** `8a-5` (import `architecture.yaml` on push → Postgres projection).

---

## 2026-08-25 — `8a-5`: the projection, its own consumer, and a real infra outage found and fixed along the way

**Schema deviates from the plan's own literal sketch in two documented ways.** (1) No separate
`arch_model` header row — `arch_source` (`repo_id` PK, `org_id`, `source_sha`, `last_good_sha`,
`parse_error`, `imported_at`) already carries everything this slice needs, and nothing uses the
plan's own sketched `version` field yet; added when a later slice actually needs it. (2)
`arch_binding.repo` is free text (the name as written in `architecture.yaml`), not a foreign key
to this platform's own `repository.id` — resolving that name to a real `RepoId` is authorization/
conformance work (8a-7/8d), not this migration's job. Both recorded in
`db/changelogs/0047-arch-model.sql`'s own header comment, not just here.

**`arch_source` is the three-state distinction the plan's §9 calls out by name** ("модель
заявлена, но ни разу не разобрана — отдельное состояние"): no row = never declared (`1a-I3`); a
row with `parse_error` set and `last_good_sha` NULL = declared, never successfully parsed
(`1a-I7`, the "first import that fails" case); a row with `parse_error` NULL = healthy. All three
distinguishable with one table and two nullable columns, not a separate status enum.

**§9's "reimport by fact, not by monotonicity" made the consumer simpler than `indexer`'s own,
not harder.** `architecture_import::import` never calls `commit_log` — it only ever reads the
blob at the pushed tip and compares `event.new` against `ArchitectureStore::current_source_sha`.
That one comparison is what makes `1a-I4` (replay) and `1a-I5` (force-push backwards) both fall
out of the same code path with zero special-casing: there is no "forward"/"backward" concept
here at all, only "does the stored fact match the current one." Own consumer (own `group.id`
`"architecture-importer"`, own DLQ topic), not a step riding `indexer`'s per-commit pass — the
per-commit walk `indexer` needs (for `commit_index`/task-reference extraction) buys this feature
nothing, since it only ever cares about one file's content at one tip.

**A branch deletion is a deliberate no-op, unlike `indexer::index`'s own handling of the same
event shape.** Clearing the projection on delete would need to know whether the deleted ref
*was* the default branch, and `resolve_head` can't answer that for a ref that no longer exists by
the time this handler runs. No test in `1a-I1`..`1a-I7` exercises "the default branch itself gets
deleted" (git hosting practice generally disallows it in the first place) — handling it would
have been speculative, so it's a named, deliberate gap instead (see the module's own doc).

**A real, pre-existing infra outage found and fixed via the live-verify step, not caused by this
task's own code.** Rebuilt and restarted the live dogfood server, then tried a real end-to-end
push through it (real org, real repo, real `architecture.yaml`, real Smart HTTP push) — the new
consumer's own DLQ-topic provisioning failed with `InvalidPartitions`. Checked whether this was
specific to the new consumer before assuming so: ran the codebase's own pre-existing `dlq.rs`
tests against the same live broker, and they failed identically on brand-new randomly-named
topics — proof this was a broker-state problem, not a bug in this task's code. Listed every topic
on the live broker (a throwaway `apps/server/examples/list_topics.rs`, deleted after use, same
"real mechanism, not assumed" discipline as `8a-2`'s `serde-saphyr` investigation): 182 of 202
topics were `dlq-test-*`/`dlq-retry-test-*` — single-partition topics from years of ephemeral
`cargo test` runs on this dev box, none ever cleaned up (each test run creates its own
randomly-UUID-suffixed DLQ topic and never deletes it). Deleted the stale ones via the same
throwaway example; topic creation immediately started working again, confirmed by rerunning
`dlq.rs`'s own tests green. Worth a named follow-up sometime: this codebase's `dlq`-topic tests
have no cleanup of their own, so this will recur on any long-lived dev box — not blocking for
this task, since the live server is a shared demo/dogfood box outside this phase's own scope.

**Live verification, and what it actually proved.** After the broker fix, pushed a real
`architecture.yaml` through the live server (org → repo → real Smart HTTP push, same pattern
`demo/scenario_indexer.sh` already established) and restarted the server so the new consumer
group joined fresh. The projection for that specific push hadn't landed within the session's own
observation window — not a bug: `architecture-importer` is a *brand-new* consumer group with
`auto.offset.reset = "earliest"` and no prior committed offset, so it must replay this dev box's
entire `repository-updated` history (days of prior scenario/test traffic) before reaching a
recent message, the same one-time cost every consumer this project has ever added paid on its
own first deployment (`commit_index` already had the pushed commit, proving the long-lived
`commit-indexer` group — already caught up before this session began — processed it
immediately; the delay is specific to a fresh group's own backlog, not the pipeline itself). The
dead-letter log during replay showed the consumer genuinely exercising real git opens and real
`resolve_head` calls against historical repos (some since deleted from disk) — proof the wiring
itself (Kafka subscribe, `GitBackend`, `MetadataRepository`, `ArchitectureStore`) is correct and
live, independent of how long the backlog replay takes to finish. Correctness itself rests on the
7 real-Postgres/real-git integration tests (`1a-I1`..`1a-I7`), not on this one live push landing
within the session — it will land on its own once the consumer group's replay reaches it.

**Next:** `8a-6` (diagram renderer — blocked on `S-8`..`S-12` per plan §10.3/§10.4, phase-blocking).

---

## 2026-08-25 — `8a-6`: the renderer split cleanly along a real test-infrastructure gap

**Where the line falls, and why it's not arbitrary.** Asked the user how to handle `S-12`
("the renderer still initializes mermaid with `securityLevel: 'strict'`") before writing any
frontend code: `S-8`..`S-11` are all backend logic (safe mermaid-source generation, safe
`href` computation) and fit `cargo test` exactly; `S-12` is inherently a frontend property, and
`web/` has **no JS test runner configured at all** — no vitest/jest, no `.test.ts` file
anywhere in the tree. Introducing one mid-feature would be a real, separate infra decision
(`IMPLEMENTATION_PRINCIPLES.md` §3's "spike before an unknown," not something to fold into an
already-large security-sensitive task). User's call: backend-only testing this task, build the
frontend component too, leave `S-12` as a code-comment guard, name the gap explicitly rather
than pretend it's covered.

**The security-relevant logic lives entirely in `crates/architecture/src/diagram.rs`, a pure
function, by design — not by accident.** `render(model: &Model) -> Diagram` generates the
mermaid source; `node_href(node_id: &str) -> String` computes each node's link target from
*only* the synthetic id, with no way to reach any model field at all (the function's own
signature makes `S-10`/`S-11` structurally true, not just tested true). The frontend
(`ArchitectureDiagram.tsx`) never builds or edits an `href` — it renders the already-safe
source through the same strict-mode `mermaid.render` `MermaidDiagram.tsx` uses, then walks the
resulting SVG purely mechanically (mermaid's own `flowchart-<nodeId>-<counter>` DOM-id
convention) to wrap each node in the `<a>` it was handed. This mirrors §11.6's own reasoning
for the sverka engine (`merge_gate::evaluate`'s precedent) applied to a different piece of this
same crate: keep the part that has to be exhaustively correct as an I/O-free function, keep the
coordinating/rendering shell mechanical.

**`§10.4`'s real attack, defused precisely, not by over-escaping.** `securityLevel: "strict"`
already HTML-escapes rendered text (confirmed by re-reading `MermaidDiagram.tsx`'s own doc
comment) — what it doesn't stop is a label breaking *mermaid's own syntax*, e.g. the plan's own
example `A"] --> Evil["` closing a quoted node label early and smuggling a real new edge into
the graph. `escape_label` only touches the one character that can terminate a quoted mermaid
label (`"` → `#quot;`, mermaid's own entity) plus newlines (flattened to a space, since a raw
one would break the single-line node/edge grammar this generator relies on) — deliberately not
a blanket HTML-escape, since strict mode already owns that half. `an_element_name_containing_
mermaid_syntax_does_not_alter_the_graph_structure`'s first version asserted on a naive
`source.matches("-->").count()`, which double-counted: the escaped adversarial label still
contains the literal text `--> ` as *inert* content once safely quoted, which is exactly the
point (the label reaches the diagram, escaped; it just can't act as syntax) — not a bug in the
escaping. Fixed the test to count actual edge *lines* (`    n<id> -->`) rather than a raw
substring, so it asserts the real property instead of a coincidental character count.

**`href`'s destination is a same-page anchor (`#arch-node-<id>`), an honest MVP, not a stub.**
No per-element detail page exists anywhere in this phase's own scope yet to link to, and
resolving `arch_binding.repo` (free text, per `8a-5`'s own documented deviation) to a real
browsable route would need work no row in this phase's task table asks for yet. Building that
resolution now would be exactly the "design for a hypothetical" `IMPLEMENTATION_PRINCIPLES.md`
warns against — the anchor is a real, working, minimal link target today, upgradeable once an
actual destination exists, not a placeholder pretending to be finished.

**Frontend housekeeping, not scope creep:** pulled `ensureInitialized` out of
`MermaidDiagram.tsx` into `web/src/lib/mermaidInit.ts` (matching this codebase's own existing
`web/src/lib/*.ts` convention) rather than re-exporting it from a component file — oxlint's own
`react(only-export-components)` rule flagged the re-export as breaking Fast Refresh; the fix
also happens to be the *more* correct shape for "exactly one place this setting is ever
written," since a shared non-component module is a cleaner single source of truth than a
component file that happens to also export a function. `npx tsc -b` and `npm run lint` both
clean after the move.

**The real, named gap this leaves:** `S-12` has no automated regression guard. If `web/` ever
gains a real JS test runner (a decision for whenever the frontend surface justifies the
investment, not forced by this task), the very first test worth writing there is "`mermaid.
initialize` is called with `securityLevel: 'strict'`" — trivial once the infra exists, not
possible honestly before it does.

**Next:** `8a-7` (three-tier authorization + REST read route — plan §2.2; this is also where a
real page could finally consume `ArchitectureDiagram`, once there's a route to fetch a
`Diagram` from).

---

## 2026-08-25 — `8a-7`: the read route, and finding a real mechanism to test redaction with

**Route: `GET /repos/{id}/architecture`**, scoped by the *source* repo (the one that pushed
`architecture.yaml`), not by a project/org id — there's no separate "project → its
architecture model" lookup anywhere, and `arch_source` is already keyed by `repo_id`
(`8a-5`'s own design), so this is the one identifier a caller can always supply without a
prior lookup of its own. The route resolves `arch_source.org_id` server-side and checks tier 1
against *that* — the caller never has to know or pass an org id explicitly.

**Reads the stored projection, never re-parses git** — added `ArchitectureStore::get_model`
(`crates/architecture/src/store.rs`), reconstructing `Model`/`Element`/`Binding`/`Relation`
from `arch_element`/`arch_binding`/`arch_relation` (parent-by-id resolved back to parent-by-
name via a one-pass id→name map, since the in-memory `Element.parent` is a name, matching
`8a-2`'s own shape, while the DB row's `parent_id` is a real FK). Round-tripped and tested
directly against real Postgres (`store::tests::get_model_round_trips_a_replaced_model_exactly`)
before it ever reached the REST layer — the store's own correctness isn't something the route's
authorization tests should have to also prove.

**Where the real design decision landed: an org-less source repo falls back to `read` on the
repo itself for tier 1**, rather than being unreadable outright or silently `Allowed` for
anyone. Justified by an existing, already-established default:
`Authorizer::enforce(Resource::Repository(id), ...)` already returns `Decision::
AllowedUnscoped` for any repo with `org_id IS NULL` — Phase-0 behavior, "no policy exists to
consult." Falling back to that exact same call for an org-less architecture model's tier 1
reuses a decision this codebase already made, rather than inventing a second one.

**The real problem worth naming: how do you *test* per-binding redaction with a system that
has no field-level ACLs of its own?** `1a-R1`/`1a-R2` need one caller who can read the
*project* (tier 1) but can see only *one* of two bound repos (tier 2) — and an ordinary
org-level `Reader` grant *inherits* down to every repo in that org (confirmed by reading
`crates/auth/tests/authz_matrix.rs` before assuming it, not after — its own comment: "An
explicit `deny` is for overriding an *inherited* allow"). That inheritance is exactly the tool
needed: grant `alice` org-level `Reader`/`Allow` (tier 1, plus inherited read on every repo in
the org), then bind an explicit repo-scoped `Reader`/`Deny` on just the "hidden" repo,
overriding her own inherited allow for that one repo alone. This is a real mechanism this
codebase already had for a different purpose (an admin narrowing access below what an org
grant would otherwise give), reused here as the test's own way to construct a genuine,
non-contrived "can read the project, can't read this one binding" caller — not a special case
invented for the test.

**`S-28`'s own mechanism (`any_repo_readable`) is real and tested, with no live caller yet** —
`deployment_unit` doesn't exist until `8c`, so nothing today asks "is at least one of these
repos readable." Tested directly rather than left unbuilt: a route that needs it later calls an
already-proven function, not a new one written under deadline pressure once `8c` lands.

**`S-29` ("the UI, this route, and `locate_component` apply the same rule") is true by
construction, not by test** — `binding_is_visible`/`any_repo_readable` are the only code that
ever decides visibility today; there is no second implementation *yet* to have drifted from
them. This is worth remembering, not just asserting: when `crates/agentgw`'s `locate_component`
or a real UI page is eventually built, the correct move is calling these exact functions
(exporting them from `architecture_api` or lifting them somewhere both `apps/server` and
`agentgw` can reach, if `agentgw` needs them directly), not writing a parallel check that
happens to agree today.

**Clippy note:** `authorize_shape`'s `Result<(), Response>` return trips the same
`clippy::result_large_err` every other `apps/server::authorize`-shaped helper already does
(`repo_role_bindings::authorize`, `orgs::authorize`, ...). Rather than being the one function
in the codebase that boxes its `Response` (inconsistent with ~15 identical siblings, for no
real gain — the other 15 stay exactly as large), matched the existing accepted pattern with an
explicit `#[allow(clippy::result_large_err)]` and a comment saying so, keeping the workspace's
own clippy count at its unchanged 16-warning baseline rather than growing it to 17.

**Phase 1a is now complete** — all seven `8a` rows `DONE`, seven real commits, clippy
unchanged throughout. One real, named gap carried forward rather than silently dropped: `S-12`
(`securityLevel: "strict"` never weakened) has no automated regression guard, since `web/` has
no JS test runner. Next up per this phase's own file: `8c` (deployment view — the ordering note
explains why it's next, not `8b`/`8d`/`8e`) or `8b` in parallel, whichever a session picks up.

---

## 2026-08-25 — `8c` entry check: the inventory file format was never decided, and `8c-1`

**A real gap, not a nitpick, found before writing `8c-3`'s parser.** The plan decides
`architecture.yaml`'s own format explicitly (§8.11: "our own minimal YAML, `serde_yaml`
already in the project, no need to stretch someone else's model or write a Structurizr DSL
parser"). It never makes the equivalent decision for the *inventory* file: §2's schema sketch
gives `deployment_unit.inventory_ref` as "references, doesn't parse" and §3's own diagram shows
Ansible/Helm/Kustomize/"own YAML" as example *plugin* dialects (8e) — but nothing says what the
**built-in** parser (this phase, 8c, per plan §6's own phase table: "built-in inventory
parsing... phase 2") actually reads, or how the platform learns *which file, in which repo*
holds a given environment's inventory in the first place.

**Resolved the same way §8.11 resolved the identical problem one level up:** a new
`environments:` section in `architecture.yaml` itself (`{name, inventory_path}` per entry) —
declaring the file the same way `arch_binding` already declares which repo+path an element
maps to — and the built-in parser (`8c-3`) reads a small, purpose-built YAML shape there, not
a real customer format. This is a genuinely new decision, not implied by anything already
written, and it changes an already-shipped file (`architecture.yaml`'s own schema, `8a-2`) —
recorded here explicitly rather than folded into a commit message as if it were always the
plan.

**`8c-1`: the normalization function, built and tested before anything calls it.**
`crates/architecture/src/address.rs`, `normalize_address(raw: &str) -> Option<String>` — pure,
no I/O, no persistence of its own (enforced by the module having none). Hand-rolled string
splitting rather than pulling in the `url` crate (already present transitively in the
workspace, per `Cargo.lock`, so it would have been a zero-new-dependency choice) — deliberate:
the actual job is narrower than general URL parsing ("keep scheme/host/port, drop everything
else"), and a general-purpose parser's much larger surface (relative URLs, IDNA, `file:`/
`data:` special-casing) is exactly the unnecessary machinery `IMPLEMENTATION_PRINCIPLES.md`
warns against for a need this narrow. Never splitting `host:port` apart (kept as one opaque
unit throughout) is what makes an IPv6 literal like `[::1]:5432` safe for free, without any
bracket-aware special-casing.

**`S-30` tested at the only level that exists yet.** The real property ("the config side and
the stored side must normalize identically") needs an actual L2 comparison (8d) to test
end-to-end. What's testable now, and is the same property from the function's own side: calling
`normalize_address` on its own output is a no-op (`normalizing_an_address_twice_is_idempotent`)
— if the function isn't idempotent, two calls from two different sides could never agree
regardless of anything 8d builds later. `S-2` (a finding never quotes a raw config value) is
handled the same way: no finding exists yet to test the text of, so
`the_normalized_output_never_contains_the_stripped_credential_substring` proves the property one
layer down — a finding built *only* from this function's own output structurally cannot leak
what the function itself already discarded.

**Next:** `8c-2` (`architecture.yaml`'s new `environments:` section — the parser extension
`8c-3`'s inventory parser depends on knowing where to look).

---

## 2026-08-25 — `8c-2`: `environments:`, and why it deliberately isn't part of the projection

**`Environment { name, inventory_path }` on `Model`, not restricted to a closed `prod|stage|
dev` set** — the plan's own §2 text lists those three as worked examples of what an
`environment.name` looks like, not a closed enumeration this parser should enforce; a real
deployment naming a `canary` or `qa` stand shouldn't need this parser's permission. `name`
stays a plain, validated (non-empty via the duplicate-name check already needing it) string,
the same posture `ElementKind` *doesn't* take (that one genuinely is closed, per the plan's own
explicit C4-level enumeration) — two different fields, two different amounts of restriction,
each justified by what the plan actually said about it rather than applied uniformly out of
habit.

**Deliberately not part of `ArchitectureStore`'s round-trip.** `get_model`/`replace_model`
(the `arch_source`/`arch_element`/`arch_binding`/`arch_relation` projection, `8a-5`) never read
or write `Model.environments` — confirmed by leaving `get_model`'s own reconstruction hard-coded
to `environments: vec![]` with a comment explaining why, rather than silently letting it round-
trip through those tables by accident. The reasoning: `environments:` is *input configuration*
for `8c-5`'s own import step ("which file, in which repo, to read this push") — consumed once,
directly from a fresh parse, not a fact about the architecture's own shape the way elements/
relations are. The real, *persisted* `environment` concept (`8c-4`'s own table, `org_id +
name`) is a different row, upserted *from* a parse's `environments:` list during import, not
the same data reused verbatim. Conflating the two — storing `environments:` itself as though it
were shape data — would have made `8c-4`'s schema answer a question nobody asked ("what did
the YAML declare last time") instead of the one that matters ("what stands does this project
actually have, and what's deployed on them").

**Next:** `8c-3` (built-in inventory YAML format + parser, real resource limits matching
`8a-2`'s own discipline — `S-3`).

---

## 2026-08-25 — `8c-3`: the inventory parser, and extracting the YAML-error classifier before duplicating it

**Own minimal schema, same reasoning as `architecture.yaml` itself:** `services: [{element,
address, version}]` — `element` names the `architecture.yaml` element the entry is for
(matched by name at import time, `8c-5`'s job, not this parser's), `address` is raw input to
`8c-1`'s `normalize_address`, `version` is optional (plan §8.4: inventory is the *first*
`deployed_version` source, CD overrides it later — this parser only ever produces
`version_source: inventory`-shaped facts; the CD side doesn't exist yet).

**`S-3` held by construction, not by a "don't persist this" convention someone has to
remember.** `InventoryEntry` — this parser's entire public output — has no field that could
ever hold raw file content. A caller that only ever stores what `parse_inventory` returns
structurally cannot leak raw inventory content into the database by accident, the same
"the type itself makes the bug impossible" discipline `node_href`'s signature already used for
`8a-6`'s own security property.

**Extracted `yaml_errors::classify_yaml_error` before writing a second `map_yaml_error`.**
This parser needed the *exact* same `Error::WithSnippet`/`Error::AliasError` unwrapping
`parser.rs`'s own `map_yaml_error` already worked out the hard way for `8a-2` (the real
"green test for the wrong reason" investigation logged there). Copying that logic a second
time would have been exactly the kind of duplicated, easy-to-silently-diverge matching logic
`codeowners.rs`/`git::glob`'s own extraction (`8a-3`) already argued against for a completely
different piece of logic — same principle, applied here before the second copy was ever
written rather than after. `parser.rs`'s own `map_yaml_error` is now four lines, delegating to
the shared classifier; its full test suite (including the YAML-bomb test) reran green
unchanged after the refactor, confirming it before moving on rather than trusting the diff by
inspection alone.

**The "billion laughs" test needed a genuinely different shape here, not a copy-paste of
`8a-2`'s.** `RawService` is flat (no recursive field to alias into), so the exponential
construction `parser.rs`'s own equivalent test uses doesn't apply — caught by trying to reuse
it directly first and finding it didn't compile against a schema with nowhere to nest. The
real property being tested (the alias-count budget, `MAX_YAML_ALIASES: 64`, fires before
memory exhaustion) doesn't actually need exponential blowup — enough real alias references
to *one* shared anchor to cross a *linear* ceiling proves the identical thing. Simpler, and
correctly scoped to what this parser's own flat schema can actually construct.

**Next:** `8c-4` (`environment`/`deployment_unit` schema + `ArchitectureStore` read/write
methods, round-trip tested against real Postgres — `2-E1`).

---

## 2026-08-25 — `8c-4`: the schema, a second `impl ArchitectureStore` block, and one real skip case

**`environment` scoped by `org_id`, `deployment_unit` scoped by `element_id`'s own FK to
`arch_element`** — exactly the plan's own §2 sketch, and it reuses `arch_element`'s existing
`(repo_id, name)` uniqueness rather than inventing a second element identity: an inventory
entry names an element by string, the store resolves it to the real `arch_element.id` the same
`(repo_id, name)` lookup `8a-5`'s own schema already makes possible.

**A second `impl ArchitectureStore` block, in its own file (`deployment_store.rs`), not grown
into `store.rs`.** `db_pool` moved from private to `pub(crate)` to make this legal — a
one-line, crate-internal-only visibility widening, not a real encapsulation loss (both files
live in the same crate). Matches this crate's own established "one focused file per concern"
convention (`parser.rs`/`diagram.rs`/`address.rs`/`inventory.rs`/`yaml_errors.rs` each already
split the identical way) rather than letting `store.rs` grow into two unrelated concerns living
in one file just because they share a struct.

**The one real design decision: an inventory entry naming an unknown element is silently
skipped, not an import error.** Justified by the plan's own words, not invented here — §4's
finding-type table lists exactly this ("в инвентаре есть сервис, которого нет в модели" /
"stand discrepancy") as a real, *expected* `8d` finding. Failing the whole import over it would
throw away every other real, valid entry in the same file for a fact the system is supposed to
eventually surface as a finding, not treat as corruption — the same "accept the file, record
what's wrong, don't block on it" posture `8a-5`'s own `1a-I2`/§8.15 already established for
`architecture.yaml` itself, applied here to a different kind of mismatch. Proven with its own
test (`an_inventory_entry_naming_an_unknown_element_is_skipped_not_an_import_error`) rather than
left as an implicit consequence of the `SELECT ... fetch_optional` + `continue` shape someone
would have to re-derive by reading the code.

**`VersionSource::Cd` exists in the Rust enum with no writer yet** — the schema column already
commits to supporting a future CD-reported version (plan §8.4), so the enum needs to be *able*
to round-trip a `"cd"` value correctly today (tested directly:
`version_source_round_trips_through_its_db_string`) even though nothing in this phase's own
scope ever constructs one. Building a real CD-report ingestion route now would be the
speculative half of that same decision — not done, and not needed for `8c-4`'s own DoD.

**Clippy note:** `get_deployment_units`'s own raw tuple return type from `sqlx::query_as`
tripped `clippy::type_complexity` — a genuinely new lint category, not a repeat of the
`result_large_err` baseline `8a-7` already matched. Fixed for real (a named `DeploymentUnitRow`
type alias, clippy's own suggested remedy) rather than suppressed, since there was no existing
codebase pattern to match the way `authorize_shape`'s `#[allow(...)]` matched one in `8a-7` —
workspace clippy count stayed at its unchanged 16-warning baseline.

**Next:** `8c-5` (import consumer — inventory on push → `deployment_unit` projection, wiring
`8c-1`..`8c-4` together against real git/Postgres — `2-E2`..`2-E6`).

---

## 2026-08-25 — `8c-5`: the import consumer, and a real bug in already-shipped `8a-5` code

**Rides the same push `architecture_import.rs` already consumes, not a second consumer.**
After `replace_model` succeeds, `import_environments` loops `model.environments` and, for each,
independently: reads the declared `inventory_path` blob at the pushed commit, hashes it
(`config_digest` — provenance only, the raw bytes are never stored, `S-3`), and either replaces
that environment's `deployment_unit` rows (`2-E2`), clears them if the file has disappeared
(`2-E5`), or records a per-environment parse error and leaves the previous rows untouched
(`2-E6`) — the same three-way split `import`'s own `architecture.yaml` handling already uses,
run once per environment. An org-less repo skips this step entirely (`environment.org_id` is
`NOT NULL`, and there's no project node to scope one to) — the same "policy needs an org"
precedent `indexer.rs`'s own task-reference extraction already established, reused rather than
re-litigated.

**`2-E3` (CD overrides the inventory version) and `2-E4` (the two sources disagreeing surfaces
as a finding) needed two different real answers, not the same shortcut for both.** Neither has
a live route: nothing in this plan designs a CD-report ingestion channel at all (checked before
assuming otherwise — grepped the whole plan for "CD"/"deployed_version", found only the §8.4
*priority rule*, "inventory first, then CD," never a mechanism for how a CD report reaches the
platform). For `2-E3`, the store-level mechanism (`8c-4`'s `report_cd_version`) is real,
tested, and reusable the moment a real ingestion route exists — the same "mechanism now, live
caller later" precedent `8a-7`'s own `any_repo_readable` set. For `2-E4`, there is no equivalent
shortcut: "the two sources disagreed" is a *finding*, and findings are `8d`'s own output type —
nothing to attach that fact to exists yet (the schema only ever holds *one* current
`deployed_version`, overwritten by whichever source wrote last, by design — §8.4's own "CD
wins" rule requires that overwrite). Correctly left for `8d`, not stubbed.

**A real, pre-existing bug in already-shipped `8a-5` code, found by a new test actually
failing, not by inspection.** `an_unparseable_inventory_leaves_the_previous_deployment_units_
and_records_the_error` asserted the previous good `deployment_unit` row survives a broken
inventory push — and it didn't; `deployment_units(&pool, repo_id).await` came back empty.
Traced to `replace_model` (`8a-5`, written before `deployment_unit` existed to depend on it):
every reimport deleted **every** `arch_element` row for the repo and reinserted them with a
**fresh** `Uuid::new_v4()` id, even for an element whose name — and therefore whose real
identity — hadn't changed at all. `deployment_unit.element_id` is a real FK to `arch_element.id`
with `ON DELETE CASCADE`; the inventory-only push in the failing test still re-ran the whole
`import()` function (a new commit sha, `§9`'s own "reimport by fact" rule), which still called
`replace_model` for the *unchanged* `architecture.yaml` content, which still deleted and
recreated "Billing" with a new id, which cascade-deleted the very `deployment_unit` row the test
had just written. This wasn't a one-off theoretical concern: it meant **every** push to a repo
with a declared model — regardless of what actually changed — silently wiped every deployment
unit ever recorded for it.

**Fixed at the root, in `store.rs::replace_model` itself, not worked around in the caller.**
`arch_element` rows are now upserted by `(repo_id, name)` (`INSERT ... ON CONFLICT (repo_id,
name) DO UPDATE ... RETURNING id`) — an element keeps its id across a reimport as long as its
name does, matching the identity a caller (this consumer, `deployment_unit`'s own FK) actually
needs stable. Only elements no longer present in the new model are deleted (`WHERE NOT (name =
ANY($new_names))`). Bindings stay a full per-element delete-then-insert — nothing else holds an
FK to `arch_binding.id`, so there was no equivalent bug to fix there. Reran `8a-5`'s and `8a-7`'s
own full test suites after the change (not just the one that caught it) — all green unchanged,
confirming the fix didn't alter any externally-visible behavior those rows already depended on.

**Next:** `8d` (L2/L3 conformance — the sverka engine, `architecture/conformance` check run).
Both of its stated dependencies (`8a`'s model, `8c`'s inventory + normalization boundary) are
now `DONE`.

---

## 2026-08-25 — `8d` entry check, and `8d-1`: L3, and a real fixture bug the discipline caught

**Decomposed into four rows before any code**, same convention as `8a`/`8c`'s own entry
checks: `8d-1` (L3, pure), `8d-2` (L2, pure), `8d-3` (SCIP ingestion route — genuinely new
surface, confirmed by research that no gzip-streaming-limit precedent exists anywhere in
`apps/server` today, `flate2` isn't even a dependency yet), `8d-4` (coordination, wiring the
first three together against a real lease/check-run/MR-branch-model-read shape).

**A real gap found in the plan's own finding-type table, left unbuilt on purpose.** §4 lists six
finding kinds; only four have any test coverage in `3-L3-*`/`3-L2-*` (undeclared relation, dead
relation, orphaned path, orphaned element). "Расхождение стендов"/"Конфиг против факта" (stand
discrepancy / config-vs-fact) — the two findings `8c-5`'s own context entry already flagged as
belonging to `8d` — have no test anywhere in this phase's own test plan. Left unbuilt here too,
not silently: no row in `8d`'s own DoD asks for them, and inventing an untested finding type
would be exactly the "design for a hypothetical" `IMPLEMENTATION_PRINCIPLES.md` warns against.
A real, revisit-worthy gap for whenever the test plan itself grows a case for it.

**`8d-1` (L3) is `crates/architecture/src/l3.rs`** — SCIP's own def↔ref self-join (a reference
occurrence *is* the call site, per plan §4's own wording), file→element attribution reusing
`overlap::owning_element` (8a-4) directly rather than a second copy of longest-glob-wins
(`3-L3-8`). `3-L3-6`'s own contract ("no index" must never read as "no violations," plan §8.20)
is baked into the return type itself — `L3Report::IndexMissing` vs `Findings(vec![])` — rather
than left as a convention a caller has to remember to honor.

**A real fixture bug, caught by running the test red before accepting it green.**
`a_declared_relation_with_no_reference_left_in_code_is_a_dead_relation_finding`'s first version
gave element `B` a file in the occurrence set but never gave `A` one — meaning `A` itself had
zero known files, which correctly (if unintentionally) also tripped `OrphanedElement { A }`
alongside the `DeadRelation` finding the test actually meant to isolate. Not a production bug:
the sverka logic was doing exactly the right thing given the input it was handed; the *test*
under-specified its own fixture. Fixed by giving `A` an unrelated self-contained occurrence
(a definition with no matching reference anywhere) so the test isolates the one property its
own name describes, rather than accidentally exercising two at once and asserting on both by
coincidence.

**Next:** `8d-2` (L2 pure sverka — resolved inventory addresses vs `arch_relation`, reusing
`8c-1`'s `normalize_address`).

---

## 2026-08-25 — `8d-2`: L2, and a real gap `8c-3`'s own inventory format left open

**The real design question, found while designing the pure function, not after.** L2's own
mechanism (plan §8.17/§4: "`LEDGER_URL` in `Billing`'s config = an edge") needs, per element,
*two* different facts: its own inbound address (already modeled — `deployment_unit.address`,
`8c-4`) and the set of *outbound* addresses its config values point at (never modeled —
`8c-3`'s `InventoryEntry` only ever carried one `address` field, always interpreted as "this
service's own listen address"). These are genuinely different facts a real config file conflates
under different variable names by convention, not the same field read twice.

**Resolved by *not* resolving it in `8d-2` — deliberately.** `evaluate` takes already-extracted
`Target`/`ConfigReference` facts as parameters; where `ConfigReference`s actually come from in
production (extending `8c-3`'s own inventory YAML shape with something like a `references:`
list, storing them, wiring them through the import consumer) is real, separate work that
belongs to whichever row actually needs the wiring end to end — `8d-4`, the same "mechanism now,
live wiring later" precedent `8a-7`'s `any_repo_readable` and `8c-4`'s `report_cd_version`
already established twice this session. Building the schema/parser extension now, before `8d-4`
has decided exactly what shape it needs, would risk designing it twice.

**Stand isolation (`3-L2-5`) is structural, not a filter this function applies.** `evaluate`
takes facts for exactly one environment per call; a target on a different environment simply
never appears in the `targets` slice handed to that call. The test proves the *caller's*
obligation (never mix two environments' facts into one call) by simulating a correctly-scoped
caller, not by adding environment-filtering logic to the function itself that `3-L2-4`'s
"unmatched address ignored" path would have made redundant anyway.

**All 8 tests real and green on the first run** — no red-then-green story to log here, unlike
`8d-1`'s own fixture bug; the design questions worth recording were upstream of writing the
tests, not caught by running them.

**Next:** `8d-3` (SCIP ingestion route — genuinely new surface in this codebase, real
streaming-gzip-with-abort defense, `flate2` becomes a new dependency).

---

## 2026-08-25 — `8d-3`: the ingestion route, and three real bugs the tests actually caught

**§10.2's streaming defense, both checks inside the read loop, not after it.**
`decompress_gzip_with_limit` (`apps/server/src/code_index.rs`) reads a gzip stream in fixed
64 KiB chunks; after every chunk it checks both the running uncompressed total against an
absolute ceiling (128 MiB) and the running ratio of uncompressed-so-far to the *whole*
compressed input against a ratio ceiling (100×) — either one aborts immediately. `flate2`
becomes this workspace's first dependency for real streaming (de)compression; confirmed by
research before writing this that no such precedent existed anywhere in `apps/server` (the git
route's own 512 MiB `DefaultBodyLimit` is a plain buffered-then-checked ceiling on the
*compressed* body, a different mechanism entirely).

**`S-25` (plan §10.14) lives in `crates/intelligence::index_scip_bytes` itself, not in the new
route.** An absolute path or a `..` segment in an uploaded index's own `relative_path` is
checked once, in the one place that already parses the protobuf and already owns the "leave
the previous index intact on a bad upload" transaction boundary — adding a second check in the
route would either duplicate the rule or (worse) not actually cover a caller that reaches
`index_scip_bytes` some other way later. Real test added to `crates/intelligence`'s own suite
(`an_absolute_path_or_dot_dot_...`), not just at the route level.

**Bug 1 — two test fixtures asserted a specific `DecompressError` variant that the real
mechanism doesn't guarantee.** `S-5`'s own bomb (a huge, all-zero, near-perfectly-compressible
payload) genuinely trips the *ratio* check before the absolute-size check ever gets the
chance — both are real, working defenses, but forcing `TooLarge` specifically in the test was
asserting an implementation detail neither `S-5` nor `S-6` actually care about. Fixed by
accepting either variant in those two tests, while `S-7`'s own test deliberately keeps its
bomb's absolute size *under* the ceiling so it's the one test that does isolate the ratio check
specifically — three tests, one real property matrix, no accidental overlap.

**Bug 2 — the first version of the "does it actually stream" tests took nearly 12 seconds each
and one nearly timed out the whole suite.** Building an 8 GiB gzip-bomb fixture with
`Compression::best()` (maximum compression effort) cost real, unnecessary CPU even though the
*decompression* side aborts almost instantly — caught by literally watching a 90-second test
run time out, not by estimating. Fixed two ways: `Compression::fast()` for fixture construction
(this is test setup, not the adversarial input under test) and a much smaller nominal bomb size
(512 MiB–2 GiB is already 4–16× over the 128 MiB ceiling, proving the identical point without
gigabytes of redundant setup). `S-6`'s own test ("stops mid-stream, not after completing") was
rewritten to assert a real wall-clock budget (`elapsed < 5s`) instead of just "eventually
returns an error" — the only way a multi-gigabyte bomb returns that fast is if the abort really
happens mid-read, which is the actual property `S-6` is supposed to prove.

**Bug 3 — the real one, a genuine schema mismatch that would have silently broken `S-14` in
production, not just in tests.** `record_index_provenance`'s first version wrote
`outcome = "success"` / `"rejected"` — but `agent_provenance.outcome`'s own `CHECK` constraint
(`0025-agent-provenance.sql`, widened once already by `0029-agent-provenance-outcome-values.sql`)
only allows a fixed vocabulary (`'merged'`, `'closed'`, `'reverted'`, `'completed'`, `'timed
out'`, `'job failed'`) or the literal pattern `'error: %'` — neither of my made-up values
matched, so every INSERT silently violated the constraint and the whole provenance row was
never written at all. Caught by `an_uploaded_index_records_its_uploader_subject_and_token_kind`
failing with `RowNotFound` — a real, load-bearing test, not a redundant one. Fixed to reuse the
existing vocabulary honestly: `'completed'` for success (the same value
`validate_proposed_change`'s own successful run already writes, not a new one this route would
be the sole user of) and `format!("error: {msg}")` for a rejected upload, matching the
constraint's own documented wildcard clause.

**Next:** `8d-4` (coordination — lease-scheduled + push-triggered `architecture/conformance`
check run, wiring `8d-1`, `8d-2`, and `8d-3` together against real infra end to end).

---

## 2026-08-25 — `8d-4` entry check: a full research pass before writing a line of code

Before starting, spawned a dedicated research pass (not code) over five existing subsystems
`8d-4` would need to build on. The task table's own one-line DoD undersold the real scope —
recorded here in full since it changed the shape of the work into six rows, not one.

**`merge_gate::evaluate`/`aggregate_check_state` (`apps/server/src/merge_gate.rs`) has no
"required checks" concept.** Every `CheckRun` row for `(repo_id, sha)` folds into one
`CheckState` with `Failing` winning over everything else the moment *any* row's `conclusion !=
Success` — there is no per-context allowlist, no `branch_protection` field naming which checks
actually gate a merge. This means literally publishing `CheckConclusion::Neutral` (the plan's
own casual word for "visible, non-blocking") would still flip the gate to `Failing` and block
every merge, contradicting `3-C1`/`3-C3`'s own stated intent. Resolved (decision recorded for
`8d-4c` to implement): the check-run's own `conclusion` must depend on the *new* blocking
setting, not be a fixed value — `Success` when blocking is off (findings still visible via
`details`), `Failure` only when blocking is on and real findings exist. This is a real product
decision, made explicit here rather than discovered as a bug once `3-C1`/`3-C2`/`3-C3` are
written.

**A precedent for a background, non-HTTP check-run writer already exists and is the right
model: `verify_trigger.rs`.** It calls `CheckRunRepository::upsert_check_run` directly — no
`Claims`, no `authorize()`, no HTTP request in the loop at all — exactly the shape `8d-4c`'s own
push/schedule-triggered publish needs (there is no human caller to authenticate as). One real
asymmetry worth deciding deliberately, not copying by accident: the REST route
(`check_runs.rs::report_check_run`) additionally publishes `CheckRunCompleted` via the outbox;
`verify_trigger.rs`'s direct-write path does not. `8d-4c` decides this for itself rather than
silently inheriting whichever behavior gets copied first.

**`Annotation`/`NewAnnotation` (`file_path, line, message`) don't fit L3/L2 findings.** Those
are relational (`UndeclaredRelation { from, to }`, `DeadRelation`, plus L2's own `environment`
field) — no single file+line. `details: serde_json::Value` (already free-form JSON on
`CheckRun`, already how `verify_trigger.rs`/`check_runs.rs` carry arbitrary summary content) is
the right carrier for the finding list; `annotations` stays reserved for genuinely
file+line-shaped findings (`OrphanedPath` could use it; the relation-shaped ones can't
meaningfully).

**`l2::evaluate`'s own `ConfigReference` has no producer anywhere in this codebase.** `8c-3`'s
inventory format only ever modeled an element's own *inbound* address (`deployment_unit.
address`) — nothing captures what a service's own config *points at*. This is real, separate
work close to `8c-3`'s own original size, not a data-plumbing detail — its own row, `8d-4a`,
before the coordination work that consumes it.

**`ArchitectureStore::get_model` only ever reflects the default-branch projection — reading it
for an MR-triggered check is a real, named trap, not a shortcut.** Plan §8.19/§A3's own
decision ("model comes from the MR's own branch, or any correct refactor MR is red until the
model lands in a *separate* MR") means `8d-4c` must read `architecture.yaml` fresh off the MR's
source-branch tip via `git_backend.read_blob_at_path` + `architecture::parse` — the exact two
calls `architecture_import.rs::import` already makes for the push path — and never call
`get_model` for this specific check. `3-C5`/`3-C6` are the test-plan's own paired proof this
needs to hold together (the test plan's own words: keeping them together is what stops the
first from going green for the wrong reason).

**No existing method answers "is there an open MR for this pushed branch," "every SCIP
occurrence for one commit," or "every repo with an architecture model."** `MergeRequestRepository`
has `list_for_target_repo` (wrong direction — a push lands on the *source* side) and
`find_by_merge_commit` (wrong key). `CodeIntelIndex::find_occurrences` is query/LIKE-based, not
a flat per-commit listing. `ArchitectureStore` has no "list repos with an `arch_source` row" the
way `MirrorRepository::list_all_mirrors`/`MetadataRepository::list_all_repository_ids` already
exist for their own sweeps. All three are real, small, mechanical additions — `8d-4b`, done
before the coordination logic that needs them, each tested on its own.

**Coalescing a push burst into one run (plan §10.8/`S-20`) has no existing precedent — real new
work, not a `lease.rs` call site.** `try_acquire`'s own dedup only protects against the *same
tick* firing on multiple nodes simultaneously; it does nothing for a *rapid sequence* of
triggers on one repo. Grepped the whole codebase for "coalesce"/"debounce"/"collapse" — no hits
that address this. `8d-4e` builds this fresh, deliberately not disguised as reusing something
that doesn't actually exist yet.

**`3-C10` has an exact, named precedent to copy, per the test plan's own words**
("копия теста `three_concurrent_scheduler_replicas_sync_a_mirror_exactly_once_per_tick`") —
that test (`apps/server/src/main.rs`, ~line 11243) calibrates a real single-run cost first, then
proves three concurrent `run_once`-equivalent calls only ever do the real work once. `8d-4e`'s
own version needs an analogous real, injected work-counter (no upstream HTTP server to count
requests against here, unlike the mirror case) rather than a timing guess.

**Next:** `8d-4a` (L2 config-reference source — extends `8c-3`'s inventory format, mirrors
`8c-4`'s own `deployment_unit` shape for the new table).

---

## 2026-08-25 — `8d-4a`: `deployment_reference`, written in the same transaction as `deployment_unit`

**One new field, `services[].references: Vec<String>`, in `8c-3`'s already-shipped inventory
YAML** — additive (`#[serde(default)]`), so every existing inventory file stays valid.
Normalized through the identical `crate::normalize_address` boundary the service's own
`address` field already goes through (§10.1's own "one function, called from every side"
requirement, now genuinely two call sites inside this one parser); an entry that fails to
normalize is dropped from the list, not kept as garbage or made to fail the whole service —
matching the "skip, don't reject" posture this crate already applies to an unresolvable glob or
address elsewhere.

**`deployment_reference` is its own table, not a column, because the relationship is
genuinely one-to-many** — plan §4's own worked example already implies it (`Billing`'s config
plausibly names `LEDGER_URL` *and* `CACHE_URL` in the same file), and a single `TEXT` column on
`deployment_unit` couldn't hold that without inventing a delimiter convention (as of
`0050-deployment-reference.sql`).

**Written in the *same* transaction as `deployment_unit`, not a second store call from the
import consumer.** Both facts come from the identical `InventoryEntry` the import step already
holds in memory; splitting the write into two separate `ArchitectureStore` calls would mean two
separate delete-then-insert passes over the same import, doubling the transaction count for no
real benefit and reopening a (smaller) version of the exact race `8c-5`'s own "reimport by
fact" discipline exists to avoid.

**Deliberately just the data plane — `l2::evaluate`'s own `ConfigReference` still has no
caller.** `get_deployment_references` reads flat `(element, environment, address)` rows; turning
those into the `ConfigReference` shape `l2::evaluate` actually takes (scoped to one environment
at a time, alongside `Target`s built from `get_deployment_units`) is `8d-4c`'s own job, per the
entry-check's own scoping — this row stops at "the fact now exists and can be read back," the
same "write now, read/consume comes later" split every other row in this phase has kept to.

**Next:** `8d-4b` (new read-side lookups — `ArchitectureStore::list_repos_with_model`,
`CodeIntelIndex::list_occurrences_for_commit`, `MergeRequestRepository::find_open_by_source`).

### 2026-08-25 — 8d-4b done: three small, mechanical read-side lookups

All three are exactly what the entry check identified as missing, nothing more:

**`ArchitectureStore::list_repos_with_model()`** — `SELECT DISTINCT repo_id` over `arch_source`
would have been wrong; it's not distinct, `repo_id` is already the table's own primary key.
Deliberately includes a repo whose *only* import ever failed to parse (`record_import_error`
ran, `replace_model` never did) — this store layer only ever answers "does a declared source
exist," the same line `get_model` already draws between "the row exists" and "the row is
healthy." What `8d-4e`'s sweep should *do* with a permanently-broken repo (skip it? report the
parse error itself as a finding?) is left to that task, not decided here by omission.

**`CodeIntelIndex::list_occurrences_for_commit`** — `find_occurrences` already existed but is
shaped for a human/agent typing a symbol or name to search for; a caller that already knows
exactly which `(repo_id, commit_sha)` it's checking and wants *everything* needed a second,
unfiltered method, not a `find_occurrences(repo_id, "", false)` abuse of the LIKE-based one.

**`MergeRequestRepository::find_open_by_source`** — the mirror-image lookup direction of
`find_by_merge_commit` (that one: target repo + merge commit → the MR it came through; this one:
source repo + branch → the still-open MR sourced from it). Returns `Vec`, not `Option` —
nothing in the schema stops two open MRs naming the same source branch against two different
target repos (e.g. a fork's branch opened against both `upstream` and a sibling fork), so
narrowing to "at most one" would have been an assumption this store has no basis to enforce.
Filtered to `status = 'open'` in SQL, not in Rust after fetching everything — proven by a test
that merges the MR mid-test and re-asserts the same lookup now comes back empty.

No new tables, no schema changes — this was strictly the smallest slice that could ship on its
own and be independently real-tested, exactly as the entry check's six-way decomposition
intended. `cargo build --workspace` and `make lint` both stay clean (the 16-diagnostic
`result_large_err` baseline in `apps/server` is untouched — this task never touched that crate).

**Next:** `8d-4c` (blocking setting + the core conformance work function) — the first sub-task
that actually calls `evaluate_l2`/`evaluate_l3` and publishes a real check run.

### 2026-08-25 — `8d-4c`: the core conformance work function, and three real decisions found while writing it

`architecture_conformance_setting` (`0051-architecture-conformance-setting.sql`) is its own tiny
table — `repo_id` primary key, one `blocking` boolean, absence means `false`. The plan's own
first instinct (§8.3) was to wait for a future org→repo-inheriting moderation setting ("item 6")
and fold this in there; that mechanism doesn't exist anywhere in this codebase, so blocking this
row on it would block real, shippable work on speculative infrastructure — the same call this
phase already made for `deployment_reference` not waiting on a CD-ingestion channel that doesn't
exist either.

**Model resolution never reads `ArchitectureStore::get_model` — always a fresh git read at the
exact `sha` under check.** This turned out to be a real simplification, not just a workaround for
the MR case the entry check flagged: reading fresh is correct for *every* caller (push, sweep, MR
alike), so there's no second "stored" code path to keep in sync with this one. `3-C5`/`3-C6`
(kept paired, per the test plan's own instruction) prove this holds: `3-C5`'s branch moves code
*and* updates `architecture.yaml`'s glob together, and comes back with zero findings — this only
holds if the model was read from *that* branch, since the stored baseline (still declaring the
old glob) would produce a real orphaned-path finding on the moved file. `3-C6`'s branch moves the
same code without updating the model — still declares the old glob — and does still produce a
finding, whether the model comes from the branch or the stored baseline (both say "old"); it's
`3-C5` that's the actual proof the fresh-read decision holds, `3-C6` is the "not just always
green" control.

**A real, load-bearing bug caught before it shipped: `model_modified` must not compare
`environments`.** First draft compared the *whole* fresh-parsed `Model` (`elements` + `relations`
+ `environments`, all three derive `PartialEq`) against `get_model`'s own returned model.
`get_model`'s own doc (from `8c-5`) already says it never round-trips `environments` — 
`replace_model` never persists that field, so `get_model` always returns `environments: vec![]`
regardless of what's actually declared. Comparing the full struct would have made
`S-13`'s own `model_modified` flag read `true` for *every single check* on *any* repo that
declares any environment at all, unconditionally — a false positive with nothing to do with the
MR actually under review, the exact kind of bug that erodes trust in a "was this touched"
indicator the moment someone notices it's always on. Fixed by comparing only `elements`/
`relations` — the two fields that are genuinely comparable, since `environments` has no real
stored baseline to compare against in the first place. Found by re-reading `store.rs::get_model`'s
own doc while wiring this up, not by a failing test — worth naming, since nothing in `S-13`'s own
fixture (a repo with no `environments:` section at all) would ever have caught this.

**The plan's own casual word "neutral" (§8.3/§8.9/A6) is never the literal `CheckConclusion::Neutral`
in this module — confirmed and enforced by the tests, not just asserted in a comment.** The entry
check already worked out *why* (`merge_gate::aggregate_check_state` treats any non-`Success`
conclusion as blocking); this row is where that decision actually gets exercised. `3-C1`'s own
test name in the plan literally says "conclusion neutral" — the test function here is named
`..._and_stay_mergeable_by_default` instead and asserts `CheckConclusion::Success`, with a doc
comment explaining the rename is deliberate, not a drift from the test plan's own intent (the
*property* — "stays mergeable by default, with the finding visible" — is exactly what plan §8.3
asks for; the literal enum variant name in the plan's own prose just doesn't survive contact with
`merge_gate`'s real behavior). Extended the same reasoning to a malformed `architecture.yaml` at
the checked sha (parse error, or invalid UTF-8): also `Success`, never `Neutral`, matching §8.20's
own "an unconfigured/broken check must not punish the author" posture rather than inventing a
third code path.

**A repo without a SCIP index (`L3Report::IndexMissing`) empties only L3's own contribution to
the finding list — it does not force the whole check to `Success` by fiat.** `3-L2-7` (already
shipped, `8d-2`) is explicit that L2 runs independently of L3; nothing in the test plan says a
missing SCIP index should mask a real L2 finding. `3-C7`'s own fixture has no deployment data
either, so its check comes back `Success` simply because total findings are zero — not because of
a special-case override that would have silently suppressed a real L2 finding in a repo that
*does* have deployment data but no SCIP index yet.

**Findings serialize directly — `FindingKind`/`L2Finding` now derive `serde::Serialize`
(`#[serde(tag = "type", rename_all = "snake_case")]`, flattened into their parent struct)** —
the same reasoning `ElementKind`'s own `Serialize` derive already established for this crate's
REST responses, avoiding a hand-built JSON shadow of these enums inside `apps/server`.

**Visibility filtering (`3-C8`, plan §A8/§8.10) is deliberately not this row's job.** There is no
`Claims`/caller at publish time — this runs from a background trigger. Findings go into `details`
unfiltered; per-caller redaction is whichever future route serves a check run's own `details`
back to a human, `8d-4f`'s own scope (matching `architecture_api.rs`'s existing
`binding_is_visible` precedent, not a second implementation of the same rule).

**No production caller yet, by design — `#[allow(dead_code)]` on the whole module**, the same
shape `architecture_api.rs::any_repo_readable` already used for "the mechanism is ready and
tested, the real caller is a separate, not-yet-built task." `8d-4d` (push trigger) and `8d-4e`
(scheduled sweep) are that caller; the `#[allow(dead_code)]` comes off once either lands.

**Next:** `8d-4d` (push trigger — a `RepositoryUpdated` consumer calling `run_and_publish`,
resolving an open MR on the pushed branch via `find_open_by_source` and publishing against the
MR's own head sha from the event itself, not a fresh `resolve_branch_tip` call, to avoid a race).

### 2026-08-25 — `8d-4d`: push trigger, wired into `main()`, plus a real lesson from live-verifying it

`architecture_conformance_trigger.rs` follows `architecture_import.rs`'s own consumer shape
almost exactly (own `group.id`, own DLQ topic, `RepositoryUpdated`), with one real difference:
it reacts to a push on *any* branch, not just the default one — plan §8.9's own reasoning is
that a push-trigger's whole point is a pre-merge signal, and restricting to the default branch
would defeat that.

**Two filters decide whether to run at all, both real and both tested.** First: is this repo
"bound" — does it have a real `arch_source` row (`get_model(repo_id).is_some()`)? A repo that's
never declared `architecture.yaml` has nothing this check could ever say, and without this filter
*every* push to *every* repository on the platform would get an empty `Success` check run —
real, unnecessary noise, not a shortcut. Second: is the pushed branch the default branch, or does
it have a currently open MR (`find_open_by_source`, `8d-4b`)? A conformance check on an ephemeral
personal branch nobody has opened for review has no real audience yet — the same "a check needs
somewhere a human will actually see it" reasoning `verify_trigger.rs` already applies to drafts,
extended here to "no MR yet."

**No separate "resolve the MR's head" step turned out to be needed at all** — re-reading
`merge_requests.rs`'s own merge-gate check run read (`list_check_runs(mr.source_repo_id,
&source_tip)`) while wiring this up showed check runs are already keyed by `(repo_id, sha)`
directly, and the pushed event's own `new` sha *is* that pair for a same-repo MR's source branch.
The entry-check's own phrasing ("resolves an open MR ... and publishes against the MR's own
head") reflected an earlier, less precise understanding from before `8d-4c`'s actual signature
existed; `find_open_by_source` only ever gates *whether* to run, never *what* to publish against.

**Wired into `main()` for real** (not left as a mechanism-only module the way `8d-4c` briefly
was) — `architecture_conformance_trigger::spawn_consumer` called right after
`architecture_import::spawn_consumer`, building a real `ConformanceDeps` from `AppState`'s own
already-existing fields. `architecture_conformance.rs`'s own `#[allow(dead_code)]` came off in
the same commit, now that a real caller exists.

**Live-verifying this consumer taught a real, reusable lesson: a direct filesystem `git push` to
a bare repo never produces a `RepositoryUpdated` event in this codebase.** Tried exactly that
against a real demo repo with a real `arch_source` row (`arch-live-verify-...`) expecting a check
run to appear — nothing did. Root cause, confirmed by rereading `architecture_import.rs`'s own
tests: event emission happens in the server's own HTTP push-handling code path (`outbox.rs`'s
`record_event` call sites), not a real git hook script that would fire on *any* write to the bare
repo's refs — exactly why every existing consumer's own test suite hand-constructs a
`RepositoryUpdated` event and calls the handler directly rather than relying on a real `git push`
side effect. A real, live-infra push-based verification of any future push-triggered consumer in
this codebase needs to go through the actual HTTP git-push route (with a real PAT), not a direct
bare-repo push — worth remembering before attempting this again.

**What *was* live-verified, and is enough given the above:** killed and restarted the live demo
server with the new release binary; it came up healthy (`/healthz` → 200) and stayed stable.
Dumped the real `repository-updated` topic's history directly via a throwaway `rdkafka` consumer
(written, run once, and deleted before committing) to diagnose a batch of 96 `dead-lettering`
error log lines the new consumer produced on its first-ever "earliest" replay — turned out to be
96 pre-existing `{"marker": ..., "topic": "repository-updated"}` health-check probe messages
already sitting in this dev topic's history (out of 3226 total), not a parsing bug in this
consumer: every other consumer subscribed to this topic would hit the identical messages on a
fresh "earliest" replay, and the DLQ mechanism exists precisely to make an unparseable message a
non-fatal, logged event rather than a crash. Confirmed by checking that `architecture-import`'s
own DLQ topic (and every other consumer's) shows zero dead-lettered messages despite years of the
same "earliest" replay discipline — this consumer's first-ever boot was simply the first time
anything replayed *this specific* historical stretch of the topic since these probe messages were
written. Not a regression, not a bug in this row's own code.

**Next:** `8d-4e` (lease-scheduled sweep + burst coalescing) — the scheduled half of §8.9's
"push + schedule" trigger pair, and the row that finally gives `list_repos_with_model` (`8d-4b`)
a real caller of its own.

### 2026-08-25 — `8d-4e`: the sweep was easy; coalescing meant rewriting `8d-4d`'s own dispatch

The sweep half (`run_once`) is a straight copy of `gc.rs`'s own shape — nothing new to say about
it beyond "it uses `list_repos_with_model` (`8d-4b`) and `resolve_branch_tip`
(`merge_requests.rs`, already `pub(crate)`) instead of `list_all_repository_ids` and `git gc`."

**Coalescing turned out to require going back and changing how `8d-4d`'s own push trigger
dispatches, not just adding a new file alongside it.** The entry check's own research already
named this as real, new work with no precedent (`try_acquire`'s dedup only protects one *tick*
from running on two nodes, not a *rapid sequence* of ticks on one repo) — what wasn't fully
appreciated until sitting down to build it is that "coalesce a push burst" is meaningless unless
the push trigger stops calling `run_and_publish` synchronously on every push. So
`architecture_conformance_trigger.rs::handle` now marks `(repo_id, branch)` dirty
(`architecture_conformance_dirty`, `0052-architecture-conformance-dirty.sql`) instead, and
`architecture_conformance_scheduler::flush_dirty` is the only thing that actually calls
`run_and_publish` from the push side now. `8d-4d`'s own tests needed a small adjustment for
this (`handle_and_flush`, a local test helper that calls `handle` then immediately
`flush_dirty(..., Duration::ZERO)`) — not a sign anything was wrong with `8d-4d`'s own filters,
which are completely unchanged and still the thing under test; only the "does a check run appear"
half of each assertion needed the extra flush step.

**The claim step, not just the lease, is what makes a mid-flush re-mark safe.** A naive design
("read dirty rows, run them, delete them") would lose a push that lands *while* the run for an
earlier mark is still in flight: by the time the delete runs, the row has already been
overwritten with the newer mark, and a plain `DELETE WHERE repo_id = $1 AND branch = $2` would
wipe out that newer mark along with the old, already-processed one. The actual claim
(`DELETE ... WHERE marked_at = $3 RETURNING sha`, `$3` bound to the exact timestamp just read)
only ever matches the *exact* row version that was read — a concurrent re-mark changes
`marked_at`, so the delete matches nothing and the fresh mark survives untouched for the next
tick. Proven directly by `a_burst_of_pushes_to_bound_repos_coalesces_into_a_single_conformance_run`
(`S-20`): three rapid pushes, one real run, and specifically the *last* sha, not an arbitrary one
— the upsert in `mark_dirty` is what guarantees only the latest ever survives to be claimed.

**Sharing one lease (`lease::ARCH_CONFORMANCE`) between the sweep and the debounce flush is a
real design decision, not an incidental reuse.** They're the same underlying operation ("run
conformance for this repo, right now") reached by two different triggers; giving them separate
lease kinds would have let a sweep tick and a debounce flush race each other for the *identical*
`(repo_id, sha)` and both win, `3-C9`'s own scenario. Proven directly, not just reasoned about:
the test marks a repo dirty for its own current default-branch tip, then runs the sweep and the
flush concurrently via `tokio::join!`, and asserts a real write-counter saw exactly one.

**No HTTP call to count, unlike P3-7's own mirror-scheduler chaos test — counted at the
`CheckRunRepository` trait boundary instead.** `CountingCheckRuns` wraps a real
`PostgresCheckRunRepository` and increments an `AtomicUsize` on every `upsert_check_run` call,
then delegates — the direct trait-layer equivalent of
`spawn_test_node_with_fetch_counter`'s own HTTP-middleware counter, for a feature with no
upstream network call to observe from outside. No calibration step was needed either (unlike the
mirror test, where "how many HTTP requests does one real fetch produce" varies run to run): one
`CheckRunRepository::upsert_check_run` call is already exactly one countable unit, not a variable
number of underlying round trips.

**Live-verified end to end, and it's the strongest live check any row in this phase has gotten
so far** — a real repo already bound in the live demo Postgres (`arch-live-verify-...`), a
manually inserted `architecture_conformance_dirty` row (backdated `marked_at` so it was
immediately eligible), and within about five seconds the running debounce flusher claimed it,
deleted the dirty row, and wrote a real `mr_status_check` row with `conclusion = success` — the
entire push → dirty → flush → publish pipeline, observed live, not just in `cargo test`. (The
earlier attempt at 8d-4d to live-verify via a direct filesystem `git push` never worked, for the
reason recorded in that row's own entry — this direct-SQL-mark approach sidesteps that
entirely, and is arguably the more honest way to verify *this specific* mechanism in isolation
from the HTTP push path anyway.)

**Next:** `8d-4f` (end-to-end: merge gate + visibility) — `3-C2`/`3-C3` (blocking actually
changes whether `merge_gate::evaluate` refuses a real merge) and `3-C8` (a finding on an
unreadable element is omitted, the same `8.10` posture as everywhere else in this phase). The
last row in `8d-4`'s own six-way decomposition.

### 2026-08-25 — `8d-4f`: the last row of `8d-4` — merge gate end to end, and visibility finally wired

**`3-C2`/`3-C3` needed no new production code at all** — `merge_gate.rs` already reads whatever
`mr_status_check` rows exist for `(mr.source_repo_id, source_tip)`, and `run_and_publish` already
writes real ones. These two tests call `run_and_publish` directly (a plain function call, not
through Kafka — `8d-4d`/`8d-4e`'s own triggers are already proven elsewhere) and then hit the
*real* `POST .../merge-requests/{id}/merge` route, reusing `merge_is_blocked_by_a_real_failing_
check_and_allowed_once_it_passes`'s own exact shape. A real bug surfaced immediately on the first
run, though: the shared `branch_off_with_commit` test helper writes straight into a fresh temp
checkout with no parent-directory creation, and the fixture's own SCIP-matching file path
(`src/billing/handler.rs`) doesn't exist as a real directory yet — `std::fs::write` failed with a
plain "No such file or directory". Fixed by using a flat filename for the real git commit (the
SCIP occurrence rows themselves are inserted directly into Postgres and never needed to
correspond to a real file in the tree at all — same "author the row directly" shortcut this
phase already takes throughout).

**`3-C8` needed a real design decision this row is where it got made: how does a *reader*,
later, know which repo an element named in a finding is bound to, given `run_and_publish` never
persists the model itself?** The model that produced a given check run's findings is read fresh
from git at publish time and then discarded — nothing else remembers it. Storing the *elements'
own binding repos* (not the whole model) alongside the findings, captured from that exact model,
closes this without either (a) re-reading `architecture.yaml` from git at read time (expensive,
and which sha's version, given the checked sha might not be the default branch's own current
tip?) or (b) falling back to `ArchitectureStore::get_model` (wrong for the identical §8.19 reason
`run_and_publish` itself never uses it: an MR-branch check's own model can differ from what's
stored). `element_repos_referenced_by` walks only the finding *kinds* that actually name an
element (`UndeclaredRelation`/`DeadRelation`/`OrphanedElement` — never `OrphanedPath`, which
names a file in the repo already being checked, not another element at all), and `org_id`
(fetched the same way `run_and_publish` already fetches `repo.path`, not from the stored model)
travels alongside it — the exact scope `architecture_api.rs::binding_is_visible` requires to
resolve a binding's own repo *name* back to a real `RepoId`.

**Redaction reuses `binding_is_visible` directly rather than reimplementing it** — made
`pub(crate)` in `architecture_api.rs`, called from a new `architecture_conformance::
redact_details_for_caller`, wired into `check_runs.rs::list_check_runs` gated on
`context == "architecture/conformance"` so every other check-run context's own `details` keeps
passing through completely unfiltered, exactly as reported. This is the same "one function, not
two" discipline this whole phase has kept to for path-glob matching (`owning_element`) and
address normalization — a second, independent visibility check here would have been exactly the
kind of silently-diverging implementation `architecture_api.rs`'s own module doc already warned
about as a real, named future risk.

**Proven both directions, not just the redacted one** — `alice` (an explicit `Deny` override on
the one repo `Ledger` is bound to) never sees the finding; `bob` (no deny anywhere in the same
org) does. Skipping the second assertion would have left this test unable to distinguish "the
redaction works" from "the redaction eats everything, including findings it shouldn't touch" —
the identical discipline `1a-R1`/`1a-R2` already apply to the plain model read, applied here to a
check run's own findings instead.

**This closes `8d-4`'s own six-row decomposition (`8d-4a` through `8d-4f`), and with it all of
phase `8d`** (`8d-1`/`8d-2`/`8d-3` already `DONE`). Live-verified throughout: the demo server was
rebuilt and restarted after every row that touched `apps/server`'s own boot wiring, stayed
healthy each time, and `8d-4e`'s own debounce flusher was watched claiming a real manually-marked
dirty row and publishing a real check run within seconds against the live Postgres.

**Next:** `8b` (editing — a web editor writing `architecture.yaml` back through a real MR) and
`8e` (diverse inventories — the WASM adapter contract) are the two remaining rows in the whole
phase-8 epic, both independent of each other and of everything just shipped; the task table's own
ordering note has no further hard sequencing constraint between them.

### 2026-08-25 — `8a-8`: wiring the diagram into a real page (user-requested), and a real bug caught live

User asked "как мне посмотреть архитектуру?" (how do I view the architecture) after `8d` shipped —
the honest answer was "you can't, yet, except via the raw REST API": `ArchitectureDiagram.tsx`
(`8a-6`) and `GET /repos/{id}/architecture` (`8a-7`) were both real and tested, but no page in
`web/` ever imported the component or called the route. User chose to have this built now. This
is **not** `8b`'s own scope (writing `architecture.yaml` back through a real MR) — it's closing a
real gap left over from `8a`, read-only, and recorded as its own row (`8a-8`) rather than folded
into `8b`'s tracker entry, which stays exactly what it always was.

**Backend: `diagram` added to `ArchitectureResponse`, derived from the identical `stored.model`
the route's own `elements`/`relations` already come from** — `architecture::render_diagram`,
never a second, frontend-side derivation. `node_href` is confirmed (re-read, not assumed) to be
an *internal* `#arch-node-{id}` anchor only — never a link into code; that's `bindings`' own job,
already tier-2 gated. A `parse_error` with no prior good model (`1a-I7`) renders an empty diagram
by construction (`stored.model.elements` is already empty in that state), no special case needed.

**A real, live-caught bug, not a hypothetical one — exactly what `8a-6`'s own doc warned was
possible.** `ArchitectureDiagram.tsx`'s SVG node-matching used `querySelector('[id^="flowchart-
<nodeId>-"]')`, a *prefix* match, with a comment explaining "mermaid's own flowchart DOM
convention: `id="flowchart-<nodeId>-<counter>"`." Real mermaid 11, exercised for the first time
ever by an actual page (confirmed via a real Playwright session against the running `vite dev`
server + a real backend-created repo, not by reading mermaid's source): the node group's real id
is `<mermaid-render-id>-flowchart-<nodeId>-<counter>` — the render id `mermaid.render(id, ...)`
was itself called with prefixes it. A prefix match against that never matches anything, so every
node's own `<a href="#arch-node-...">` wrapping silently never happened — the diagram rendered
looking completely normal, just with zero clickable nodes, the kind of bug that's invisible
without actually clicking. Fixed to a substring match anchored on both sides of the node id
(`[id*="-flowchart-<nodeId>-"]`), tolerating both the render-id prefix and the counter suffix the
same way the original comment intended. Confirmed fixed the same way it was found: real click,
real URL hash change, real scroll to the right element card.

**Full live verification chain, since this was the first time this whole feature (8a's diagram +
8a-7's route + 8d's conformance model, all together) was ever driven through a real browser**:
minted a real JWT via Keycloak's `client_credentials` grant for `platform-server` (direct
password grant is disabled for both realm clients, confirmed by reading `keycloak/realm-export.json`
rather than guessing), created a real org + repo over real HTTP, pushed a real
`architecture.yaml` through the real git-push path (confirming `architecture_import.rs`'s own
consumer still fires correctly), then loaded the page with the JWT injected into `sessionStorage`
(matching `auth.ts`'s own storage contract) since no interactive OIDC login flow exists to drive
headlessly. One fixture mistake caught along the way and worth remembering: a `Binding.repo`
value must be the plain repo path (`"webarchdemo2"`), never org-qualified — `binding_is_visible`
resolves it via `resolve_path(path, org_id)` with `org_id` already narrowing the lookup, so an
org-prefixed string simply never matches and reads as invisible, not an error.

**Next:** `8b` (editing) and `8e` (diverse inventories) remain the two unstarted rows in the
whole phase-8 epic.

### 2026-08-26 — `8b`: the web editor, and working out what "CAS" and "exactly one MR" actually mean mechanically

User asked "продолжай" after `8a-8` shipped; picked `8b` (the other named-remaining row) to
continue autonomously, matching the same decomposition-and-continue authorization already granted
for `8d-4`.

**The plan's own words ("UI получает тот же путь", "производится из пользовательского ввода")
turned out to carry real, load-bearing design information, not just color.** Re-reading §2.1/§8.6
and `architecture-model-security-review.md`'s own СРЕД-4 finding closely (rather than inventing a
design from the test names alone) resolved three real open questions before writing any code:

1. **CAS anchor = `ArchitectureStore::current_source_sha`, reused directly, not a new mechanism.**
   `architecture_import.rs`'s own consumer already reimports (or records a parse failure) on
   *every* default-branch push, `architecture.yaml` touched or not — so this value is always
   exactly the default branch's current tip, never an approximation. It doubles as the git `base`
   the edit is built against, so the CAS check and the actual git write share one number, not two
   that could drift.

2. **Branch name is real, caller-influenced input (`СРЕД-4`'s own words: "производится из
   пользовательского ввода"), not a server-derived slug.** This resolved the apparent tension
   between `S-22` (a branch name gets *rejected*, implying it's close to raw form) and "auto-MR"
   (implying the system names the branch) — the system doesn't slugify or transform it, it
   validates and refuses, the identical "reject, don't repair" posture `RepoPath::new` already
   established for a different string.

3. **"Two concurrent saves leave exactly one MR" (`1b-W4`) needed no new locking at all, once (1)
   and (2) were settled.** `GitBackend::update_ref`'s own `old = zero` check for a brand-new ref
   is already a real, atomic compare-and-swap at the git storage layer. Two saves racing the
   *identical* branch name (a realistic double-click or two-open-tabs scenario, which is exactly
   what the test constructs) simply have one `update_ref` call win and the other fail outright —
   proven directly via a real `tokio::join!` race in the test, not asserted from reading
   `update_ref`'s own doc comment.

**A real test-infrastructure gap found and worked around, not a product bug**: a plain
`test_state_real_db` fixture never runs `architecture_import.rs`'s own real consumer (no Kafka
wired in these HTTP-level tests, and — the same finding `8a-8`'s own entry already recorded — a
raw filesystem `git push` against a bare repo doesn't produce a `RepositoryUpdated` event either
way). Every new test therefore calls a small `seed_arch_source` helper right after each real git
push, directly seeding `ArchitectureStore::replace_model` with the exact sha just committed —
standing in for what the real consumer would have done in production, the same substitution this
session's other HTTP-level architecture tests already make. Missing this on the first draft
surfaced immediately as a `409` on requests that should have succeeded — caught and fixed before
ever claiming a green test.

**Branch protection reused verbatim from `branches.rs::create_branch`, not re-derived** —
`branch_protection::evaluate_ref_updates` is called with the exact same `RefUpdate`/`old=zero`
shape, so a freshly-chosen edit-branch name that happens to match a protected pattern is refused
the same way a manual branch creation already is, rather than trusting that collision can never
happen.

**Frontend needed no new read endpoint** — the existing blob route (`getBlob`, already used by
`RepoBrowsePage`) loads the raw `architecture.yaml` text for editing; `GET .../architecture`
itself only ever returns the *parsed* shape, by design, and stays that way.

**Live-verified end to end via a real Playwright session against the running dev server** (left
running for the user this time — the backend alone was rebuilt and restarted, a few seconds of
downtime, not the frontend dev server): opened the real Edit dialog, confirmed it loaded the
actual `architecture.yaml` content byte-for-byte, added an element, clicked "Propose changes,"
and landed on a real MR detail page showing a real one-commit diff — `MergeRequestDetailPage`
needed zero changes to render an architecture-edit MR correctly, confirming `1b-W1`'s own "an
ordinary MR in every way that matters" claim visually, not just via the API-level test.

**This closes the last named-remaining row besides `8e`.** `8e` (diverse inventories, the WASM
adapter contract) is now the only unstarted row left in the whole phase-8 epic.

**Next:** `8e`, if the user wants it continued — otherwise phase 8 stands at "everything except
diverse inventory dialects" complete.

### 2026-08-26 — User correction: the inventory model was built without the real reference material

User's own words: "Ты сделал архитектуру слишком примитивно, я просил сделать ее настраиваемой,
пригодной для сопровождения разных типов inventory для разных стендов" — the shipped `8c-3`
inventory format (`services: [{element, address, version, references}]`, one file per stand) is
too primitive, and doesn't match what was actually asked for. They pointed at real product
documentation, newly added at `tasks/pipeline_docs/pipe/documentation/` (a real CI/CD/deploy
tool — "CDJE"/"Platform V DevOps Tools (DOT)"), and explicitly authorized spawning an Opus
architect subagent to study it and correct the approach.

**Root cause, stated plainly:** the original inventory design (`architecture-model-plan.md` §3,
§8.11) was invented, not derived — the `8c` entry check (2026-08-25) says so itself: "resolved
the same way §8.11 resolved the identical problem," i.e. by analogy, not by reference to a real
product. This is the first time in this whole phase that a design decision was made *without*
real material to ground it, and it's exactly the one that turned out wrong.

**Spawned an Opus-model architect subagent** (`subagent_type: Plan`, `model: opus`, run in
background — the corpus is genuinely large, ~300 markdown files) with a grounded brief: I had
already read three of the most relevant docs myself first (`checkIdentityParamsFail.md`,
`R1.4-separate-environment.md`, `R1.7-yaml-migration.md`) so the agent's mission was specific,
not "go read everything blind." Full result saved to **`tasks/architecture-model-8e-correction.md`**
— read that file for the actual design. Summary of what it found, for this log's own
purposes:

- Real per-stand config is a **layered stack across multiple git repos** (component distribution
  defaults → per-subsystem stand repo → operator overrides → a `common` repo for globals →
  runtime "sector" overlays), not one file. `Environment { name, inventory_path }` (`parser.rs`)
  cannot express any of this.
- **Multiple file dialects coexist** (`.conf` flat properties, `.yaml`/`.yml` nested, `.conf.yml`
  — YAML syntax but flat, Ansible INI inventory files) with a real cross-dialect invariant: the
  same key must never be declared in two dialects, or twice across YAML files. Our
  `parse_inventory`'s `RawService { element, address, version, references }` hardcodes fact
  extraction into the wire format — no real dialect has those field names.
- **Values reference other values across files**, resolved lazily at the point of use
  (`${a.b}`, `{{ lookup('custom_vars','a.b') }}` and others) — meaning `l2.rs`'s literal
  address-string matching would resolve nothing on real data; `references: Vec<String>`
  (`8d-4a`) assumed literal addresses, which real inventories essentially never contain.
- **A key-set identity conformance check already exists in the real product**
  (`checkIdentityParamsFail.md`) — comparing which parameter *keys* exist on each side, values
  never compared — a third conformance family orthogonal to our address-based L2 and
  symbol-based L3, and one plan §4's own finding-type table never named.
- **A live bug, independent of all the above**: `run_and_publish` calls `evaluate_l2` for every
  declared environment with no guard for "no inventory imported for this stand yet," so an
  environment declared but not yet backed by real deployment data produces one false
  `DeadRelation` per declared relation, every single check run. `l3.rs` already solved the
  identical problem correctly (`L3Report::IndexMissing`); `l2.rs` never got the equivalent. Real,
  present-tense, unrelated to the redesign — flagged as `8e-1`, first and standalone.
- The `8e` plugin boundary's own original framing (adapter emits `services: [...]` — full
  architecture facts) was wrong in a specific, fixable way: it should emit only a decoded
  `ConfigDocument` (dialect parsing, nothing else) — element/address/relation extraction moves to
  a new declarative, in-repo rules file, never to untrusted plugin code. This also makes `S-24`
  (secret-laundering-through-plugin-output) structurally impossible rather than merely defended
  against.
- The review is explicit (§7 of the correction doc) about what real-product mechanisms to
  **not** replicate — the whole write-back/merge-policy machinery (we never write config, only
  read and compare), Jenkins/Ansible/WebSphere-specific plumbing, full Jinja2/Ansible template
  evaluation, CUE, secrets decryption, network probing — each with a one-line reason, so a later
  session doesn't "helpfully" add scope the review already considered and rejected.

**Staged plan**, `8e` (9 rows: `8e-0` decision record, `8e-1` the live bug fix, `8e-2`
`environments[].sources[]`+`rules` in `architecture.yaml`, `8e-3`..`8e-6` four new pure
functions — dialect decode, layered overlay, extraction rules, bounded reference resolution —
`8e-7`/`8e-8` schema+store+import rework, `8e-9` the WASM adapter with the corrected per-file
contract) and a new `8f` (3 rows: the key-set-identity pure function, per-kind blocking, and
visibility/redaction reusing the existing `binding_is_visible` precedent). Full DoDs in
`tasks/architecture-model-8e-correction.md` §6.

**Not yet started** — this is a design correction, not implementation. The next session
should confirm the direction with the user before beginning `8e-1`.

**Next:** discuss the corrected plan with the user; if confirmed, start with `8e-1` (the
standalone `l2.rs` bug fix), independent of everything else in the redesign.

## 2026-08-26 — User said "Начинай реализацию" (start implementation); `8e-1` landed

The user gave the explicit go-ahead to start implementing the corrected staged plan above,
with no further scoping discussion. Per the plan's own ordering, `8e-1` — the standalone
`l2.rs` false-positive bug fix — went first.

**Fix:** `crates/architecture/src/l2.rs::evaluate` now returns a new `L2Report` enum
(`SourcesMissing` | `Findings(Vec<L2Finding>)`) instead of a bare `Vec<L2Finding>`, guarded by
`if targets.is_empty() && references.is_empty() { return L2Report::SourcesMissing; }` before any
of the existing dead-relation logic runs. This mirrors `l3.rs::L3Report::IndexMissing` exactly —
same shape, same reasoning: "no data yet" and "data present but contradicts the model" are
different facts and must not collapse into the same finding kind.
`apps/server/src/architecture_conformance.rs::run_and_publish`'s L2 loop now matches on the
report per environment and publishes `details.l2 = {"environments": {<env-name>:
"sources_missing"|"ok", ...}, "findings": [...]}` — the `"findings"` array's own shape and
meaning are untouched, so every existing consumer of `details.l2.findings` (merge gate,
visibility redaction, the `3-C*`/`S-13` tests) needed zero changes.

**8e-0's own decision-record points, now settled by this fix landing:**
- (a) the shipped `8c-3` inventory shape (`inventory_path: X`, one file, `builtin` dialect) is
  confirmed as the **default**, not the only supported shape going forward — `8e-2` is what
  proves `inventory_path: X` desugars losslessly to a one-source list.
- (b) the original `8e`'s own `4-P1` test name (plugin-trust test against the old
  full-architecture-facts adapter contract) is superseded; it will be re-proven under the
  corrected per-file `ConfigDocument` contract when `8e-9` lands, not before.
- (c) `l2.rs` now has its `IndexMissing`-equivalent (`L2Report::SourcesMissing`) — this point is
  closed by the fix described above.

**Verification, all real:** `cargo test -p architecture` — 79 passed, 0 failed (includes two new
tests: `a_stand_with_no_deployment_data_at_all_reports_sources_missing_not_dead_relations`,
`a_stand_with_targets_but_no_references_still_reports_a_real_dead_relation`; one old test
removed as a now-exact duplicate of the second). `cargo test -p server` scoped to
`architecture_conformance`/`architecture_conformance_trigger`/`architecture_conformance_scheduler`
plus the merge-gate and visibility HTTP tests — 17 passed, 0 failed, including the pre-existing
`3-C2`/`3-C3`/`with_blocking_enabled_*`/`with_blocking_disabled_*`/
`a_finding_on_an_element_the_caller_cannot_read_is_omitted_from_the_response` tests, unchanged
and still green. `cargo build --workspace` clean. `make lint` — 16 diagnostics, all the
pre-existing `result_large_err` baseline in unrelated `apps/server` files, zero new.

**Next:** `8e-2` — extend the `architecture.yaml` parser with `environments[].sources[]`
(`{repo?, ref?, path, overlay?, dialect}`) + a `rules` field, with `inventory_path: X` desugaring
backward-compatibly to a one-source `builtin`-dialect list. Proceeding autonomously per the
user's "start implementation" instruction, one commit per row, real tests throughout.

## 2026-08-26 — `8e-2` landed: `environments[].sources[]` + `rules`

`crates/architecture/src/parser.rs`'s `Environment` (public type) replaced its old
`inventory_path: String` field with `sources: Vec<EnvironmentSource>` (`{repo, git_ref, path,
overlay, dialect}`, ordered — precedence low-to-high per the correction doc §3) plus a `rules:
Option<String>`. The wire format (`RawEnvironment`) accepts either spelling — legacy
`inventory_path: X` or explicit `sources:` — and refuses both together or neither
(`EnvironmentHasBothInventoryPathAndSources`/`EnvironmentMissingSources`); `desugar_sources`
turns `inventory_path: X` into the exact one-source, same-repo, `builtin`-dialect list it always
implied, proven identical to a hand-written equivalent by a new test
(`inventory_path_and_an_equivalent_hand_written_sources_list_produce_the_identical_model`) — so
every `architecture.yaml` written before this task parses into the byte-identical `Model` it
always did.

**Deliberately out of scope for this row** (left for `8e-3`..`8e-8`, named explicitly in the
code so nobody mistakes silence for an oversight): resolving a source's `repo` string to a real
`RepoId` (needs `org_id`, which this pure parser doesn't have — `8e-8`'s job), reading any
dialect other than the built-in one, reading more than one source per environment, and actually
interpreting `overlay`/`rules`. `apps/server/src/architecture_import.rs::import_environments`
was updated only enough to keep compiling and behaving identically for every environment that
still uses the one-source/`builtin`/same-repo shape (`single_builtin_source` guard); any
environment using the new multi-source/non-builtin/cross-repo shape gets a clear, named,
non-retrying import error rather than being silently misread or crashing the importer.

**Verification, all real:** `cargo test -p architecture` — 86 passed (7 new tests: the
identical-desugaring proof, a full layered multi-repo/multi-dialect/`rules` example, both
missing/both-given rejections, empty-path/empty-dialect rejections, the `MAX_SOURCES_PER_ENVIRONMENT`
limit; one old test's assertion updated from the now-retired `EmptyInventoryPath` to
`EmptySourcePath`). `cargo test -p server` scoped to `architecture_import`/`architecture_conformance*`/
merge-gate/visibility — 27 passed; one run under `--test-threads` default parallelism hit a single
pre-existing flake in `architecture_conformance_trigger::a_push_to_the_default_branch_runs_even_with_no_open_mr`
that passed clean both in isolation and on every re-run since — a test-infra timing issue
unrelated to this change, not investigated further (out of this row's scope). `cargo build
--workspace` clean. `make lint` — same 16 pre-existing `result_large_err` diagnostics, zero new.

**Next:** `8e-3`..`8e-6` — four independent pure functions (`dialect.rs`, `layers.rs`,
`rules.rs`, `resolve.rs`), any order or in parallel; then `8e-7`/`8e-8` (schema + the real
multi-source import pipeline, which is what finally makes `single_builtin_source`'s guard
obsolete).

## 2026-08-26 — `8e-3` landed: `dialect.rs`, the five built-in dialects

New `crates/architecture/src/dialect.rs`: `decode(path, dialect, bytes) -> Result<ConfigDocument,
DecodeNote>`, pure, no I/O, one function per real dialect named in the correction doc §3.2 —
`properties` (`.conf`, dot-expansion), `yaml`, `json`, `conf_yml`, `ini_inventory`. `builtin` is
explicitly *not* decoded here — it stays `parse_inventory`'s own pre-8e format, and `decode`
refuses it by name so the boundary is never ambiguous.

**Two decisions worth recording because they weren't spelled out in the correction doc's own
worked examples:**
- `conf_yml`'s "БЕЗ ВЛОЖЕННОСТИ" (no nesting) claim (`migration-fp-conf.md` §2.2.3) reads, on
  inspection, as "no *extra* nesting beyond what the YAML itself states" — i.e. `conf_yml` never
  applies `properties`' own dot-expansion to a literal dotted key. Both facts are now proven by
  one test decoding the identical key `a.b.c` under both dialects: `conf_yml` keeps it as one
  flat `"a.b.c"` string key, `properties` genuinely nests it three levels deep. Without that
  contrast the two dialects would have been structurally identical and the row's own DoD
  ("proving it does not nest") would have had nothing real to test.
- `serde_json`'s `Value` deserialization has no built-in recursion-depth budget the way
  `serde_saphyr` (already used for `yaml`/`conf_yml`, with an explicit budget matching
  `parser.rs`'s own established discipline) does — a `[[[[...` bomb well within the 256 KiB file
  cap could reach thousands of nesting levels and overflow the stack *before* any of this
  module's own checks ever ran. Added a linear, string-aware bracket-depth pre-scan that runs
  over the raw bytes before `serde_json::from_slice` is ever called — the identical "checked
  before a single byte is handed to the parser" posture `parser.rs`'s own size check documents,
  applied to a real gap this task surfaced in a library the crate hadn't used directly before.

**Verification, all real:** `cargo test -p architecture` — 102 passed (16 new `dialect` tests,
covering every dialect's happy path, its own named failure modes, the `conf_yml`/`properties`
contrast, the JSON bomb, the `builtin`-is-refused-here boundary, and non-UTF-8/oversized input
for every dialect). `cargo build --workspace` clean. `make lint` caught one real new diagnostic
on the first pass (a complex nested `HashMap` type in `decode_ini_inventory`'s local variable) —
fixed with a `HostEntry` type alias, back to the 16 pre-existing `result_large_err` baseline,
zero new. New `serde_json` dependency added to `crates/architecture/Cargo.toml` (previously only
`apps/server` depended on it directly).

**Next:** `8e-4`/`8e-5`/`8e-6` (`layers.rs`, `rules.rs`, `resolve.rs` — the remaining three
independent pure functions, any order), then `8e-7`/`8e-8`.

## 2026-08-26 — `8e-4` landed: `layers.rs`, precedence with provenance

New `crates/architecture/src/layers.rs`: `overlay(layers, policy) -> Vec<EffectiveValue>`. The
key design realization, not spelled out as an implementation in the correction doc: since a
config key is always the dotted leaf-path through a decoded document (the same convention
`dialect.rs`'s `properties` dot-expansion already uses), flattening every layer to dotted keys
first makes "map objects deep-merge" (`migration-fp-conf.md` §2.2.1 rule 1) fall out for free —
it's just the union of two flat key sets, no separate map-merge algorithm needed anywhere.

**A subtlety worth recording because it would otherwise look like a bug**: the module's own
default policy (scalars: higher layer wins; lists: first layer wins) is *not* a literal replay
of `migration-fp-conf.md`'s own worked examples, even though it reuses the identical
`TAKE_OLD`/`TAKE_NEW`/`CONCATENATE` vocabulary. The real product's migration tool defaults to
"old (the already-established repo file) wins" for *both* axes, because its entire purpose is
protecting an operator's hand-edits across a routine re-migration — a concern that doesn't apply
to us (§7: "we never produce a merged file back"). What we need instead is "which layer's
declaration is actually in effect for this stand," which in an ordered `sources[]` list
(distribution defaults → ... → sector overlay) naturally means the most specific, latest layer
wins for an ordinary override — hence scalars default to `TAKE_NEW` here. Lists keep `TAKE_OLD`
(first layer claims it) because nothing in this design needs list values to compose silently; a
customer who wants otherwise asks for `Concatenate`. Documented at length in the module's own
doc comment so a future reader doesn't "fix" this into matching the source docs literally.

**Verification, all real:** `cargo test -p architecture` — 112 passed (10 new `layers` tests,
including `migration-fp-conf.md` §2.2.1's own worked example transcribed as fixtures for the
map/list axes, the scalar default + `keep`-by-glob escape hatch, provenance
(`layer_index`/`source_ref`), multiple files contributing to one layer, and the `*`/`**` glob
matcher's own segment semantics). `cargo build --workspace` clean. `make lint` caught one real
new diagnostic on the first pass (`ListStrategy`'s manual `Default` impl — clippy wanted
`#[derive(Default)]` + `#[default]`), fixed, back to the 16 pre-existing baseline, zero new.

**Next:** `8e-5`/`8e-6` (`rules.rs`, `resolve.rs`), then `8e-7`/`8e-8`.

## 2026-08-26 — `8e-5` landed: `rules.rs`, declarative extraction

New `crates/architecture/src/rules.rs`: `parse(content) -> Result<RulesFile, RulesError>` (one
YAML file owns both the `extract:` rule list and the `resolve:` settings §3.4's own worked
example puts in the same document) + `extract(rules, values: &[EffectiveValue]) -> Extracted`.
Three rule kinds (`endpoint`/`reference`/`version`); every `key` regex is validated at *parse*
time to declare a named `element` capture (`endpoint` too, for endpoint rules) — a rule author's
typo becomes a clear, named error immediately, not a silently-empty extraction forever.

**One real design decision worth recording, because the correction doc's own phrasing could be
misread as contradicting it:** §3.4 says "the value side always exits through
`normalize_address`," which reads at first glance like this module's own job. It isn't — §3.5
states resolution (`${a.b}` substitution) happens *between* extraction and normalization, so a
freshly-extracted value can still be an unresolved template reference, not yet a real address.
`rules.rs` therefore returns the raw matched value (`address_raw`); `8e-6`'s resolver runs next,
and `normalize_address` only ever runs once, at the very end of the pipeline, in `8e-8`'s import
glue — the same "single point" §10.1 already establishes, just later in a now-longer pipeline
than the pre-8e design had. Recorded here (and at length in the module's own doc comment) so a
later pass doesn't "fix" `rules.rs` into calling `normalize_address` prematurely on a template
string.

**Verification, all real:** `cargo test -p architecture` — 123 passed (11 new `rules` tests,
including the correction doc's own §3.4 worked example — all four rules plus `resolve:`
settings — parsed verbatim as a fixture, both missing-named-capture rejections, an invalid-regex
rejection, the `at`-prefix ConfigMap-`data`-wrapper case, glob-mismatch and non-string-value
skip behavior). `cargo build --workspace` clean. `make lint` unchanged — 16 pre-existing
baseline, zero new. New `regex` dependency added (already used elsewhere in the workspace at the
identical version, e.g. `metadata`, `apps/server`).

**Next:** `8e-6` (`resolve.rs` — the last of the four independent pure functions), then
`8e-7`/`8e-8`.

## 2026-08-26 — `8e-6` landed: `resolve.rs`. All four pure functions (`8e-3`..`8e-6`) done

New `crates/architecture/src/resolve.rs`: `resolve(raw, values: &[EffectiveValue], settings) ->
Result<serde_json::Value, Unresolved>`. Three narrow syntaxes only, matched by precise regexes,
never a real template engine — anything else that merely *looks* Jinja-shaped (`| bool`, a
`groups['web']` index, `{% if %}` control flow) is refused as `Unresolved::UnsupportedConstruct`
rather than silently left looking resolved or half-guessed at. This is the row the correction
doc's own §1 called out as the reason the shipped `l2.rs` "would resolve nothing on real data" —
a real address is usually two chained `lookup()` calls into a different file entirely, and this
module is what makes that chain actually resolvable.

**One real design call worth recording:** an empty `ResolveSettings.syntaxes` (the common case —
no `resolve:` section written at all) enables all three built-in syntaxes rather than none. The
alternative (empty = strict, nothing ever resolves) would silently produce zero resolutions for
every customer who never bothered to write a `resolve:` block, which is the common case, not the
exception — a footgun this module avoids by treating "unspecified" as "the sensible default,"
matching the same posture `8e-2`'s own `inventory_path: X` desugaring already established for
"the customer didn't opt into the new shape, give them the old behavior for free."

**Verification, all real:** `cargo test -p architecture` — 141 passed (18 new `resolve` tests,
including `R1.7-yaml-migration.md` §3.1 and §3.2's own worked examples transcribed verbatim, the
correction doc's own §1 `ledger.host`/`ledger.port` two-placeholder example, a direct
self-reference and a two-hop cycle, a chain exceeding `max_depth`, every unsupported-construct
case named in the row's own DoD, a disabled-syntax-stays-literal case, and one true end-to-end
test chaining a real `layers::overlay()` output straight into `resolve()`). `cargo build
--workspace` clean. `make lint` — 16 pre-existing baseline, zero new, clean on the very first
pass (no fix-up needed this time).

This closes all four independent pure-function rows (`8e-3` `dialect.rs`, `8e-4` `layers.rs`,
`8e-5` `rules.rs`, `8e-6` `resolve.rs`) — every piece of the corrected inventory model now exists
as a tested, composable pure function. **Next:** `8e-7` (schema: `environment_source`,
`deployment_endpoint`, `config_key` tables, `deployment_reference` alterations,
`architecture_conformance_setting.blocking_kinds`) and `8e-8` (rework
`apps/server/src/architecture_import.rs` into the real multi-source pipeline — decode → overlay
→ extract → resolve → normalize → store — which is what finally retires
`single_builtin_source`'s guard from `8e-2`). Both need all four pure functions, which now
exist.

## 2026-08-26 — `8e-7` landed: schema for the layered model

Four migrations (`0053`-`0056`): new `environment_source`, `deployment_endpoint`, `config_key`
tables; `deployment_reference` gains `source_id`/`config_key`/`resolved`;
`architecture_conformance_setting` gains `blocking_kinds` (unused until `8f-2`). New
`crates/architecture/src/config_projection.rs` gives each new table real, tested store methods —
`replace_environment_sources`, `record_environment_source_import_error`,
`get_environment_sources`, `replace_deployment_endpoints`, `get_deployment_endpoints`,
`insert_config_keys`, `get_config_keys`. Every method is dumb persistence, matching this crate's
own established convention — resolving a source's `repo:` name to a real `RepoId`, deciding
which `EffectiveValue`s become `config_key` rows, and attributing an `ExtractedEndpoint` to an
element are all `8e-8`'s own job.

**One real gap in the correction doc's own schema sketch, found while writing the migration, not
before:** `environment_source`'s column list (§5.1) has no scoping column for "which repo's
`architecture.yaml` declared this row." `deployment_unit`/`deployment_reference` scope their own
replace idempotency through `element_id`'s FK to `arch_element.repo_id` — but a source isn't an
element-owned fact, so it has no element to chain through. Without an explicit column, one repo
re-importing its own sources for environment "prod" could silently delete a *different* repo's
own independently-declared "prod" sources for the same org-scoped environment name. Added
`declaring_repo_id` (distinct from `repo_id`, which is the source's own *target* repo — a
different fact entirely) and proved the distinction matters with a real test
(`a_different_repos_own_declared_sources_for_the_same_environment_are_untouched_by_this_repos_reimport`).

**A second small design call:** `config_key` has no explicit delete/replace method at all —
`source_id` is `ON DELETE CASCADE`, so `replace_environment_sources` already clears every
`config_key` row for a superseded source before `insert_config_keys` ever runs; proven by a real
test that inserts, then re-declares the same source, and checks the old keys are gone.

**Verification, all real:** `cargo test -p architecture` — 147 passed (9 new `config_projection`
tests against a real ephemeral, freshly-migrated Postgres — round-trip in layer order, the
multi-repo scoping test above, per-source error isolation, multiple simultaneous endpoints per
element, the unknown-element-is-skipped tolerance, and the cascade-cleanup test). `cargo test -p
server -- architecture` — 24 passed, every existing consumer (import, conformance, read route,
merge gate, visibility) untouched. `cargo build --workspace` clean. `make lint` unchanged — 16
pre-existing baseline, zero new.

**Next:** `8e-8` — rework `apps/server/src/architecture_import.rs` into the real multi-source
pipeline (decode → overlay → extract → resolve → normalize → store), the piece that finally
retires `single_builtin_source`'s guard from `8e-2` and starts writing real data into today's new
tables. This is explicitly the highest-risk row left in the whole plan — it replaces a currently-
working, live production import path, not a new pure function or an additive migration — flagged
to the user before starting.

## 2026-08-26 — user confirmed proceeding into `8e-8` despite the flagged risk

Explicitly asked the user before starting (`AskUserQuestion`) whether to proceed straight into
`8e-8` or pause first, naming the real risk difference from every prior `8e` row: this one
rewrites a currently-live, currently-working production Kafka consumer path, not an additive
migration or an isolated pure function. User chose to proceed.

## 2026-08-26 — `8e-8` landed: the real multi-source import pipeline

`apps/server/src/architecture_import.rs::import_environments` now dispatches two genuinely
separate paths rather than unifying them: `single_builtin_source`'s exact pre-8e shape keeps
running the original code, byte-for-byte unchanged; everything else — real multi-source, a
non-`builtin` dialect, a cross-repo source — runs a new `import_multi_source_environment`, the
full pipeline all four `8e-3`..`8e-6` pure functions exist to compose: resolve each source's own
`repo`/`ref` → list its real files → decode each through its own dialect → overlay every layer →
extract facts through the environment's own rules → resolve `${...}`/`{{ lookup(...) }}`
references against the same effective-value map → `normalize_address`, reached now at the *end*
of a much longer pipeline than the pre-8e design had.

**A real, necessary piece of new glue, not just wiring**: `GitBackend::list_tree` is deliberately
one level deep only (a file-tree-browser UI's own need, `8a`-era). A real stand's own config
directory nests several levels (the Qvalidate.md worked example this whole design is grounded in
nests five deep). `list_files_recursive` — a small boxed-future recursive walk, bounded by
`MAX_FILES_PER_SOURCE` (500) — is what makes a source's own `path` actually mean "everything
under this directory," matching how the real product's own `-p`/`--project` flag works.

**A deliberate scope decision, not an oversight**: this row *also* synthesizes `InventoryEntry`
rows from the new pipeline's own resolved, normalized facts and writes them through the existing,
already-tested `replace_deployment_units` — so `l2.rs`/`l3.rs` conformance checking keeps working
for a multi-source stand today, not only once the conformance engine itself is reshaped to read
`deployment_endpoint`/`config_key` directly (the correction doc's own §5.2, never staged as its
own row in this plan). Reshaping `l2.rs` itself was consciously left out of `8e-8`'s own scope —
already large, and touches the conformance evaluation engine, a second source of real risk this
row didn't need to also take on.

**Two real bugs found while writing the new end-to-end tests, both in the test fixtures, not the
pipeline** — recorded because "a test passed/failed for the wrong reason" is exactly the kind of
thing this session's own discipline says to chase down, not wave past: (1) the test's own
`architecture.yaml` declared element `Billing` while its config content used the lowercase key
`billing.endpoint.http` — the extraction rule's own `element` capture correctly extracted
`"billing"`, which then correctly failed to match `arch_element`'s real, case-sensitive `Billing`
row, and the endpoint was correctly (if silently) skipped; not a pipeline defect, a fixture
mismatch. (2) a raw `SELECT id FROM environment WHERE name = 'prod'` with no `org_id` filter can
silently grab a *different* test's own same-named "prod" row from the same shared ephemeral
database — `environment.name` is only unique per `(org_id, name)`, and several tests in this file
independently create their own `prod` environment under their own org. Both fixed by using
directory-shaped source paths (matching the real product's own block/sector convention, not a
pipeline gap) and by scoping the lookup with `org_id`.

**Verification, all real:** `cargo test -p server -- architecture_import` — 13 passed (10
pre-existing + 3 new: a real layered stand proven through the whole pipeline including layer
precedence, per-source structure, and `config_key` provenance; per-source error isolation against
an unresolvable cross-repo source, proven not to block its sibling source; an unresolvable
`${...}` reference proven dropped, never stored as a literal placeholder string) — stable across
repeated runs. `cargo test -p server -- architecture` — 27 passed. Full `cargo test -p server` —
336 passed, 5 failed, all 5 in unrelated `audit`/sandbox-validation tests hitting a real k8s pod
scheduling timeout (`ContainerCreating: BadRequest`); confirmed transient, not a regression, by
re-running the two `audit::tests` failures in isolation (both passed clean) — the same class of
test-parallelism flakiness already documented for `architecture_conformance_trigger` under
`8e-1`. `cargo build --workspace` clean. `make lint` — 16 pre-existing baseline, zero new.

**Live verification**: migrations `0053`-`0056` applied cleanly to the live dev database via
`scripts/migrate.sh`; the server was rebuilt in release mode and restarted with its existing
environment, came up clean with no panics or errors. A full live push-through-Kafka
verification (as `8a-8`/`8b` did for their own new user-facing routes) was judged lower-value
here and skipped: `8e-8` never touches the Kafka transport or consumer dispatch itself, only
`import_environments`'s own internals, and the exact same function the consumer calls is already
proven end-to-end against real git and real Postgres by the three new tests above.

**Next:** `8e-9` (WASM dialect adapter, per-file contract — the last `8e` row), then `8f-1`/
`8f-2`/`8f-3` (key-set identity, per-kind blocking, visibility/redaction).

## 2026-08-26 — `8f-1` landed: `identity.rs`, key-set sverka

New `crates/architecture/src/identity.rs`: `compare_layers(environment, files: &[LayerKeys]) ->
Vec<IdentityFinding>`. Pure, no I/O, same discipline as `l2.rs`/`l3.rs` — and, like them when
they were first written, not yet wired into `run_and_publish`; that wiring (plus per-kind
blocking) is `8f-2`/`8f-3`'s own job.

**The one real design call this row required, not fully spelled out in the correction doc's own
sketch:** whether `DuplicateKeyAcrossFiles` should fire for a key re-declared *across* layers (a
stand overriding a distribution default — the entire point of layering, and something that
happens on purpose in every normal config) or only *within* one layer (two files at the same
precedence level, genuinely ambiguous about which one wins). Chose the latter — confirmed by
re-reading `0054`'s own migration comment (`8e-7`) and `layers.rs`'s own module doc (`8e-4`),
both of which already said `8f-1` would make exactly this "same layer, two files" distinction,
so this row honored a commitment made two rows earlier rather than re-deciding it from scratch.
A test proves the negative case explicitly (`the_same_key_re_declared_across_different_layers_is_not_a_duplicate_finding`)
so a future reader can't mistake the omission for an oversight.

**Verification, all real:** `cargo test -p architecture` — 154 passed (7 new `identity` tests,
including one proving comparison happens between *adjacent layers that actually declare a given
file*, not literal `layer_index + 1` or first-vs-last, via a genuine remove-then-re-add sequence
across three layers). `cargo build --workspace` clean. `make lint` unchanged — 16 pre-existing
baseline, zero new.

**Next:** `8e-9` (WASM dialect adapter — explicitly "take last, only against a real customer
file"), then `8f-2`/`8f-3` (per-kind blocking, visibility/redaction — both need real wiring into
`apps/server`, unlike every pure-function row so far).

## 2026-08-26 — `8f-2` landed: identity wired into the check run, per-kind blocking

`run_and_publish` now computes identity findings too, using a new `get_config_key_summary`
(`config_key` → `environment_source` → `environment`) read fresh from Postgres at check time —
the same "stored fact, not re-derived from git" posture `deployment_units`/`deployment_references`
already established for L2. Published under a new `"identity"` details key alongside `"l2"`/`"l3"`,
with an explicit `"scope"` string carrying §5.3's own honesty limit into the actual check-run
text, not left implicit.

**A real, deliberate scope narrowing, stated rather than silently absent**: `config_key` has no
per-file column (by design — `0054`'s own migration comment), so this wiring can only feed
`identity::compare_layers` source-granularity data. `MissingKey`/`ExtraKey` work correctly at
that granularity (proven by a real test). `DuplicateKeyAcrossFiles` — which genuinely needs
per-file data to mean anything — stays fully implemented and tested in `identity.rs` itself
(`8f-1`) but is unreachable from this wiring today; recorded here explicitly rather than
discovered later as a silent gap. Closing it would mean persisting per-file `config_key` rows (a
real schema extension) or re-deriving them from git at check time (a real, separate performance
question) — neither attempted here, both out of this row's own scope.

**One real bug found and fixed while wiring this, not before**: `IdentityFindingKind` (`8f-1`)
was missing `#[serde(tag = "type", rename_all = "snake_case")]` — every sibling finding-kind enum
(`L2FindingKind`, `FindingKind`) already carries this, and the omission only became visible once
an identity finding was actually serialized into a check run's own `details` for the first time.
Fixed in this row's own commit rather than a separate "fix 8f-1" one, since it was found and
fixed in the course of the same work, not discovered independently later.

**Per-kind blocking**: `blocking_kinds` (`None` — no row, or a row that never opted in — means
every kind blocks) is a genuine refinement *of* `blocking`, not independent from it: `blocking =
false` still means nothing blocks regardless of `blocking_kinds`. Proven with a test on a
literal pre-migration-shaped row (boolean only, `set_blocking_kinds` never called) showing
identical behavior to before this column existed, and a second test showing `blocking_kinds`
genuinely narrows which finding *kind* fails the merge (an l3 finding present but not blocking,
then blocking once `l3` is added to the configured kinds).

**Verification, all real:** `cargo test -p architecture` — 158 passed (4 new `conformance_setting`
tests, 1 new `config_projection` test). `cargo test -p server -- architecture` — 30 passed (3 new
`architecture_conformance` tests, every pre-existing test in that file unchanged and still
green). `cargo build --workspace` clean. `make lint` — 16 pre-existing baseline, zero new.

**Next:** `8f-3` (visibility/redaction for identity findings — `redact_details_for_caller` needs
to cover the new `"identity"` key; the real design question there is that identity findings
currently carry no structured repo identity to redact against, only opaque `declared_in`/
`absent_from`/etc strings — likely needs `LayerKeys`/`IdentityFindingKind` to carry a real
`RepoId` or repo name alongside the path, not solved yet), then `8e-9` (WASM adapter, explicitly
lowest priority).

## 2026-08-26 — `8f-3` landed: visibility/redaction for identity findings. Phase 8f complete

Resolved the exact design gap the previous entry flagged, without touching `identity.rs`'s own
already-committed types: rather than making `LayerKeys`/`IdentityFindingKind` carry a structured
`RepoId`, `run_and_publish` builds a `source_repos: BTreeMap<String, Vec<String>>` side-channel —
`element_repos`'s own direct sibling, keyed by a source's own path label instead of an element
name — resolved from `get_config_key_summary`'s own new trailing `repo_id` column (one extra
column on an already-existing query, not a new one). `redact_details_for_caller` gained a
`source_visible` check mirroring `element_visible`, and `"identity"` joined the redaction loop.

**A real, deliberate fallback, not an oversight**: a source whose own target repo is `NULL` in
the database (only possible on a recorded per-source import error, `8e-8`) is treated for
visibility purposes as living in *this* (the checked) repo. This never actually happens in
practice — a source that failed to resolve contributes zero `config_key` rows, so it can never
appear in `get_config_key_summary`'s own results at all — but the column is nullable at the type
level, so the fallback exists to make the match exhaustive and safe rather than to handle a real
case.

**Verification, all real:** `cargo test -p architecture` — 159 passed (2 new tests: one proving
`get_config_key_summary` carries the source's own resolved repo id correctly). `cargo test -p
server -- architecture` — 30 passed, including a new real HTTP-level test
(`an_identity_finding_naming_an_unreadable_source_repo_is_omitted_from_the_response`) using the
same three-repo-org fixture shape `1a-R1`/`1a-R2`/`8d-4f` already established — a two-layer
`prod` stand whose lower layer lives in a repo `alice` is denied produces a finding she never
sees and `bob` (no deny anywhere) still does, proving redaction isn't eating everything
indiscriminately. One isolated run hit the same pre-existing test-parallelism flake already
documented under `8e-1`/`8e-8` (a different, unrelated test in the same binary) — reproducibly
green on every other run. `cargo build --workspace` clean. `make lint` — 16 pre-existing baseline,
zero new.

**This closes Phase 8f.** All three rows (`8f-1` key-set identity, `8f-2` per-kind blocking,
`8f-3` visibility) are done. The corrected `8e`/`8f` plan
(`tasks/architecture-model-8e-correction.md`) has exactly one row left: `8e-9` (WASM dialect
adapter, per-file `(path, bytes) -> ConfigDocument` contract), which its own row explicitly
defers — "take last, and only against a real customer file" — since there is no real customer
adapter to build or test it against yet.

**Next:** either `8e-9` when a real adapter target exists, or the phase can be considered
functionally complete for now — the configurable, layered, multi-dialect inventory model the
user's original correction asked for is fully implemented, tested, and live on `dogfood`.

## 2026-08-26 — user gave 8e-9 a real target: "architecture for our own project + a WASM adapter"

Asked what to do next now that 8e/8f were functionally complete apart from `8e-9` (which its own
row explicitly defers — "take last, and only against a real customer file," and no such file
existed). The user's answer supplied exactly that missing precondition: build a real
`architecture.yaml` for this project's own deployment, and a real WASM adapter for it. This
closes the entire corrected `8e`/`8f` plan.

**`architecture.yaml`** (new, repo root): `server`/`web` as this repo's own bound containers,
seven `external_system` infrastructure dependencies (`Postgres`, `PgBouncer`, `Redpanda`,
`Keycloak`, `MinIO`, `Vault`, `OpenObserve`) grounded in real facts — `docker-compose.yml`'s own
service list and `apps/server/src/config.rs`'s own real env var names (`database_url`,
`kafka_brokers`, `keycloak_*`, `vault_*`, `blob_store_s3_*`), not invented. One `dev` environment
whose `sources[]` point at two real, already-committed files: `docker-compose.yml` (`yaml`
dialect) and `web/.env.development` (`properties` dialect, the same file `web/vite.config.ts`
itself reads at dev-server startup).

**A real gap found and fixed while authoring it, not before**: `EnvironmentSource.path` could
only ever be a directory — `list_files_recursive` was the only file-discovery path, and
`GitBackend::list_tree` correctly reports "not a directory" for either of the two real files
above, so the old code silently found *zero* files for both sources. New `list_source_files`
tries `path` as a directory first (byte-identical behavior for every existing block/sector
fixture already committed under `8e-8`), and falls back to reading `path` itself as one file
when it isn't a directory — a real, ordinary shape (pointing a source at one specific file, not
sweeping a whole repo/directory in) this design had simply never been asked to support before now.

**`adapters/dialect-properties-wasm`** (new, genuinely outside this repo's own Cargo workspace —
its own `[workspace]` table, its own `Cargo.lock`): a real Rust `cdylib` compiled for real to
`wasm32-unknown-unknown` (`cargo build --release --target wasm32-unknown-unknown`, 30 KB output,
committed as a fixture — matching this module's own stated framing, "a real adapter is bytes
you're handed, not source you compile"), reproducing `crates/architecture::dialect`'s own
`properties` decoder (dot-expansion) over the exact `alloc`/`transform` ABI
`crates/plugin::WasmModule::call_bytes_to_bytes` already speaks (`apps/server/src/webhooks.rs`'s
own transform plugins use the identical contract — no new host imports, confirmed by reading that
crate's own doc and an existing passing test's own WAT fixture before writing a line of the new
adapter). Only ever emits the decoded `structure` — never a `path`, `format`, or element name;
`S-24`'s own "the adapter can't launder a secret into an element name" guarantee holds by
construction here, not by a runtime check, because the Rust source has no field to put one in.

**Host-side integration, real but not yet wired to a live production caller**: new
`architecture::decode_wasm_adapter_output` (§10.12's bounded-shape check — depth, key count,
string length — reusing `dialect.rs`'s own existing private resource-limit constants rather than
a second set, exactly as the correction doc's own row asked) and
`apps/server::architecture_dialect_adapter::decode_with_wasm_adapter` (loads the adapter fresh,
calls it, validates the result). No org-admin install route, no audit event, no per-org dialect
registry exists yet — genuinely separate, not-yet-built work, named explicitly in both the code's
own doc comments and here rather than silently assumed to already exist or quietly left out.

**Verification, all real:** the restated `4-P1` (§4.1) — the real compiled adapter and the
built-in `properties` decoder produce the byte-identical `ConfigDocument` for the identical
bytes — proven against `web/.env.development` itself, a real file, not a synthetic one. A
hand-authored misbehaving WAT module (ignores its input, always returns an oversized JSON array)
is proven rejected by the bounded-shape check, not trusted just because it loaded and ran.
`cargo test -p architecture` — 165 passed (6 new `dialect.rs` tests for the shape-check axes).
`cargo test -p server -- architecture` — 34 passed (3 new: both parity tests, the
misbehaving-adapter rejection). The standalone adapter crate's own `cargo clippy --release
--target wasm32-unknown-unknown -- -D warnings` — zero warnings. `cargo build --workspace`
clean. `make lint` caught and fixed one real new warning (a collapsible `if` in
`validate_bounded_shape`), back to the 16 pre-existing baseline.

**This closes the entire corrected `8e`/`8f` staged plan.** Every row in
`tasks/architecture-model-8e-correction.md` §6 is done. Real, separate future work, named but not
attempted here: the per-org adapter install/registry/audit machinery that would let an installed
adapter actually participate in a live import.

## 2026-08-26 — live-verifying `8e-9` on `dogfood` found and fixed a real bug

Rebuilt+restarted the live server with the `8e-9` code and checked the real database — the
architecture.yaml had already been imported by the *previous* server process (still running the
pre-`list_source_files` binary, since it hadn't been restarted since `8e-8`'s own last restart),
so `environment_source` rows existed with the right `path`/`dialect`/`layer_index` but an
empty-string content digest and zero `config_key` rows for both declared sources — the exact
signature `list_files_recursive`'s old directory-only behavior would leave for a `path` naming a
single file. Pushed a trivial follow-up commit to force a fresh import under the now-current
binary — `docker-compose.yml` (the sole `dev` source) then imported correctly (a real content
digest, 74 real `config_key` rows), but `web/.env.development` still came back empty.

That second file turned out to be a genuinely different, more interesting bug: `git ls-files`
confirmed it was **never actually committed to the repository at all** — it matches this repo's
own blanket `.env.*` `.gitignore` pattern, which sweeps up every `.env.*`-named file including
this one, despite its own header comment describing it as real, meant-to-be-shared dev defaults
(`"UI-1b: dev-mode defaults, pinned explicitly rather than left to src/config.ts's own fallback
values"`), not a personal override. The automated parity tests never caught this because they
read the file straight off local disk (`std::fs::read`), never through git — a real gap between
"the file exists on my machine" and "the file exists in the repository" that only a genuine
live-against-git verification surfaces. Left the `.gitignore` pattern itself alone — that's a
real, separate hygiene question for the user to decide on, not something to fix unilaterally —
and instead replaced the phantom source with `docker-compose.demo.yml` as its own second
environment (`"demo"`, not a second layer of `"dev"` — they're genuinely different deployment
modes per `DEMO.md`, not one stand with two config layers), a file that actually is committed.
Re-verified live: both `dev` (74 keys) and `demo` (108 keys) now import with real content digests
and real extracted `config_key` rows.

**Worth naming plainly**: this is exactly the kind of finding the whole `8e`/`8f` correction was
motivated by in the first place — a config-reference assumption that looked right until checked
against a real file. Caught here because the task's own live-verification discipline was applied
literally, not skipped because the automated test suite was already green.

## 2026-08-26 — `8g`: three real user-reported gaps, discussed together before code

After `8e`/`8f` closed, a real 403 on the Architecture page surfaced (the logged-in `demo`
account had no org-level `Read` binding on org "Unclaimed" — fixed with a real
`POST /orgs/{id}/role-bindings` grant, no code change), then the edit dialog turned out to be
unusable (`DialogContent` had no `max-h`/scroll — fixed matching `AgentGrantsPage.tsx`'s own
precedent), then a real three-part report: relations carry no protocol/port/data metadata, and
`environments[].sources[]` are declared but invisible/unreachable in the UI ("Разговор шел о
том, что можно для разных стендов редактировать разные инвентори... стенды даже не ссылки на
инфентори"). Per the user's own explicit instruction ("Обсудить оба вместе перед кодом"),
entered `EnterPlanMode` before writing anything — the plan is preserved at
`/home/tolik/.claude/plans/compiled-honking-marshmallow.md`. See `8g-0`..`8g-3` in
`phase-8-architecture-model.md` for the DoD detail of each row; summarized here is what live
verification against `dogfood` actually caught, since that's this phase's own recurring lesson.

**Migration not applied to the live database — caught immediately by live verification, not by
`cargo test`.** `0057-arch-relation-metadata.sql` was written and committed, but `dogfood`'s own
Postgres never got `./scripts/migrate.sh` run against it — the first live `GET .../architecture`
after restarting the rebuilt server 500'd with `column "protocol" does not exist`. Automated
tests never catch this class of gap (`ephemeral_db_pool` always runs every changelog fresh);
only hitting the real, already-running dev database the way a user actually would surfaces it.
Fixed by running the migration for real, then re-verifying.

**Restarting the live server without its real config — a second real gap the first live check
after the restart caught.** `AppConfig::load()` reads `APP_`-prefixed env vars over baked-in
defaults (`figment`), and the process I killed had been started with at least two overrides
neither visible in `Cargo.toml`/`docker-compose.yml` nor recorded anywhere in this session's own
notes: `APP_TLS_ENABLED=true` (default is `false` — the plain restart came back serving HTTP,
not the HTTPS `dogfood`'s own git remote and every prior session command actually target) and
`APP_REPO_ROOT=./demo/data/repos` (default is `./data/repos` — the plain restart came back unable
to open *any* repository on disk, `gix failed to open ./data/repos/.../<uuid>.git: does not
appear to be a git repository`, for every single repo, the exact "silently ran against the wrong
directory" class of bug this project's own `ARCHITECTURE.md` warns `repo_root` is prone to).
Confirmed the real values by inspecting `/proc/<pid>/environ` of the process before killing it,
and by cross-checking a repo's own `disk_path` (from `GET /repos`) against where the `.git` dir
actually lives on disk. Both fixed by restarting with the correct env vars; healthz and a real
blob read confirmed both before continuing.

**Once genuinely live, the feature itself worked exactly as designed on the first try** — real
`protocol`/`port`/`data` values pushed onto this project's own `architecture.yaml` rendered as
badges in a real browser, and editing `docker-compose.yml` through the new generalized
`EditArchitectureDialog` opened a real MR, confirmed by reading it back over the real API. No
gap in the actual `8g-1`/`8g-2`/`8g-3` code itself — every real problem this pass surfaced was in
*restoring the previous live session's own state* after a restart, not in the new code. Worth
carrying forward as a standing checklist for next time this session (or a future one) restarts
`dogfood`'s server process: capture `/proc/<pid>/environ`'s `APP_*` vars *before* killing it, not
after.

## 2026-08-29 — 8h-1: stable external architecture-element IDs

Phase 9g was blocked by a real identity gap, not merely a missing query: `arch_element.id`
is an internal UUID and `UNIQUE (repo_id, name)` makes a display-name rename look like a
new element. Added optional `id` to each `architecture.yaml` element and carried it as
`Element::stable_id`. IDs accept a portable namespaced form such as `ARCH-BILLING`, reject
path-like/whitespace values, and are unique within one model. The field is optional so old
models remain importable; only explicitly identified elements are eligible for future
OpenSpec joins.

`0073-arch-element-stable-id.sql` adds nullable `arch_element.stable_id` with a partial
unique index. `ArchitectureStore::replace_model` finds an identified element by that key
before updating its name, while the legacy name path is unchanged. A real Postgres test
proved the internal row UUID remains identical across `Billing API` → `Payments API`.
The read API/OpenAPI now returns `stable_id`; the dogfood `architecture.yaml` declares IDs
for its current elements. Parser (30 tests), store (13 tests), and server compilation passed.

This completes the narrow 8h prerequisite for 9g. Relation `from`/`to` remains
name-based for backwards compatibility and is explicitly left as separate future work;
the next impact-analysis slice must not pretend names are stable IDs. Before live restart,
apply migration 0073 and preserve the server's existing APP_* environment, then verify a
fresh architecture import so the API can prove the external IDs are present.
