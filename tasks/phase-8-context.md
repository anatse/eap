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
