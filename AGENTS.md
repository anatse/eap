# AGENTS.md

You are working in the **Enterprise Git Platform** repository — a Rust
workspace plus a React/TypeScript frontend, self-describing through OpenSpec.

**This file is a pointer, not the rules.** The rules live in one place so they
cannot drift into four copies; do not paraphrase them here.

## Read these, in order

1. **`openspec/self-ident.md`** — who you are on this project, the session
   bootstrap order, and how to pick a model for a task.
2. **`openspec/IMPLEMENTATION_PRINCIPLES.md`** — how work is done here
   (vertical slices, "never trust a green test you haven't seen red", §4b
   "a test exercises the artifact, not a copy", light DoD).
3. **`openspec/project.md`** — the map: which capabilities are accepted, which
   changes are in flight, in what order, and which decisions are still the
   user's to make.

The normative form of the working rules is the capability
**`openspec/specs/agent-working-agreement/spec.md`** (REQ-AWA-001…010) — the
two files above are its narrative form, and the capability wins on any
conflict.

## If you reach this platform's own API instead of the checkout

Call **`get_working_agreement(repo_id)`** first. It returns the working
agreement declared for whatever repository you are acting on — never this
repository's, never a platform default.

## Language

Prose in artifacts (proposals, specs, task notes, user-facing summaries) is
Russian. Code, comments, and commit messages are English.
