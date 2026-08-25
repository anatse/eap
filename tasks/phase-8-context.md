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
