#![allow(clippy::panic, clippy::unwrap_used, clippy::indexing_slicing)]
// This crate is entirely local dev/CI tooling (lint gating, benchmarks,
// report generation) invoked by `make`/a human at the command line, never
// a service handling real traffic -- the same "no sensible Result-
// returning caller to hand a failure to, fail fast and loud" category
// `apps/server`'s own `fn main()`/bootstrap functions are scoped for, but
// here it is genuinely the *whole* crate rather than a handful of named
// functions: there is no production-handler/test-setup split to draw a
// narrower line through, every file here is the same kind of one-shot
// build-time tool.
//! Workspace utility binary. Two subcommands:
//! - `lint-deps` (P1-1, `ARCHITECTURE.md` §4.1, REQ-WSB-001): checks every
//!   normal (non-dev, non-build) workspace dependency against the table in
//!   `crate-deps.yaml` — today `git` must not depend on `auth`/`metadata`
//!   and `storage`/`secrets` only on `common`. A crate's own test suite
//!   reaching for `test-support` doesn't create the architectural coupling
//!   this guards against. See `lint_deps.rs`.
//! - `lint-spi` (REQ-WSB-002): every public trait of the contract crates in
//!   `spi-contracts.yaml` has an implementation outside `#[cfg(test)]` or an
//!   exception that names an owner phase and a reason. See `lint_spi.rs`.
//! - `lifecycle-test` (REQ-LCT-002): runs the scenarios beside a process definition against the platform's own
//!   `parse_product_process` and `evaluate_requirements` — see `lifecycle_test.rs`.
//! - `bench-storage` (PFIX-5, `tasks/phase-fix-architecture-alignment.md`):
//!   the large-repo `gix`-vs-`git` storage/plumbing bench for
//!   `ARCHITECTURE.md` §9's #1-ranked risk — see `bench_storage.rs`.
//! - `bench-merge` (P2-1, `tasks/phase-2-review-cicd.md`): the gitoxide-
//!   vs-`git`-binary merge-readiness bench §6 names as the trigger for
//!   migrating merge execution — see `bench_merge.rs`.
//! - `seed-pat` (demo stand, 2026-08-12): mints a real PAT for an identity
//!   with no Keycloak user, via the real `auth::pat::create` path — see
//!   `seed_pat.rs`.
//! - `load-test` (P3-1, `tasks/phase-3-scale-out.md`): the Ref-CAS load
//!   test under stateless multi-node concurrency — a thin wrapper that
//!   shells out to the real harness in `apps/server`'s own test module;
//!   see `load_test.rs`'s own doc for why.
//! - `bench-search` (P3-5, `tasks/phase-3-scale-out.md`): tantivy commit-
//!   search indexing throughput and query latency over PFIX-5's own
//!   50k-commit corpus — see `bench_search.rs`.
//! - `clippy-report` (2026-08-17, `IMPLEMENTATION_PRINCIPLES.md` §4a):
//!   what `make lint` actually runs — `cargo clippy -- -D warnings`, plus
//!   turning any diagnostics into `build-summary.txt`/
//!   `build-annotations.json` so a real Jenkins job can surface them on
//!   the PR itself, not just in its own console log — see
//!   `clippy_report.rs`.
//! - `weblint-report` (2026-08-17, same rule): what `make web-lint`
//!   actually runs — `oxlint --deny-warnings`, same treatment as
//!   `clippy-report` for the web/ frontend — see `weblint_report.rs`.
//!   Both share their `build-summary.txt`/`build-annotations.json`
//!   writing logic — see `report.rs`.
//! - `build-report` (2026-08-17): what `build.sh` calls after running
//!   `make pr`'s four steps one at a time — always writes a real
//!   `build-summary.txt` (which steps ran, pass/fail/skip, real
//!   duration), not just on failure, nesting `clippy-report`/
//!   `weblint-report`'s own diagnostic list under a failed lint step, or
//!   a captured log tail under a failed `check`/`web-build` — see
//!   `build_report.rs`.
//! - `nf11-backfill-report` (`tasks/new_features_plan.md` NF-11):
//!   read-only dry run for the org-less-repository backfill migration —
//!   reports the real blast radius (how many repos are org-less today)
//!   against a real Postgres before the migration ever applies — see
//!   `nf11_backfill_report.rs`.
//! - `capability-matrix` (`tasks/new_features_plan.md` NF-31): "a live
//!   capability matrix page is structurally impossible" — generates the
//!   same thing offline instead, from `GATED_ROUTES`, `openapi.yaml`,
//!   real test names, and real `demo/scenario_*.sh` scripts — see
//!   `capability_matrix.rs`.
//!
//! Run via `cargo run -p xtask -- <subcommand>` (see also `.github/workflows/ci.yml`).

mod bench_merge;
mod bench_search;
mod bench_storage;
mod build_report;
mod capability_matrix;
mod clippy_report;
mod lint_deps;
mod lint_spi;
mod lifecycle_test;
mod lint_truncated;
mod load_test;
mod nf11_backfill_report;
mod report;
mod seed_pat;
mod weblint_report;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("bench-storage") => bench_storage::run(&args[1..]),
        Some("bench-merge") => bench_merge::run(&args[1..]),
        Some("bench-search") => bench_search::run(&args[1..]),
        Some("seed-pat") => seed_pat::run(&args[1..]),
        Some("load-test") => load_test::run(&args[1..]),
        Some("clippy-report") => clippy_report::run(&args[1..]),
        Some("weblint-report") => weblint_report::run(&args[1..]),
        Some("build-report") => build_report::run(&args[1..]),
        Some("nf11-backfill-report") => nf11_backfill_report::run(&args[1..]),
        Some("capability-matrix") => capability_matrix::run(&args[1..]),
        Some("lifecycle-test") => lifecycle_test::run(&args[1..]),
        Some("lint-deps") | None => lint_deps::run(),
        Some("lint-spi") => lint_spi::run(),
        Some("lint-truncated") => lint_truncated::run(),
        Some(other) => {
            eprintln!(
                "xtask: unknown subcommand {other:?} (expected `lint-deps`, `lint-spi`, `lint-truncated`, `lifecycle-test`, `bench-storage`, `bench-merge`, `bench-search`, `seed-pat`, `load-test`, `clippy-report`, `weblint-report`, `build-report`, `nf11-backfill-report`, or `capability-matrix`)"
            );
            ExitCode::FAILURE
        }
    }
}
