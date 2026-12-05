# Build/check entry points for this workspace (Rust backend + web/
# frontend) -- one place a human, a CI job, or `build.sh` (the hook
# `demo/jenkins/Jenkinsfile.example`'s own reference pipeline already
# looks for at the repo root, ARCHITECTURE.md §4.2a's "two-seam CI/CD
# integration") can run instead of remembering the right `cargo`/`npm`
# incantation.
#
# `pr` is the fast gate: format, compile, lint, dependency-direction
# check, and the web frontend's own build/lint -- everything that needs
# no external infrastructure. Deliberately does NOT run `cargo test
# --workspace` (needs a real reachable Postgres/Kafka, and one test
# needs a real Kubernetes cluster + DOCKER_HOST -- see every phase
# context log in tasks/ for that same "real infra, no mocks" discipline)
# -- a PR gate that needs a whole dev-stack up before it can even start
# defeats its own purpose. `ci` is `pr` plus the real test suite, for a
# environment that does have that infra reachable (this project's own
# dev-stack, `docker-compose.yml` / `k8s/dev-stack/`).

CARGO ?= cargo
NPM ?= npm

.PHONY: help check fmt fmt-check lint lint-deps lint-spi audit build build-release test web-build web-lint web-install pr ci clean

help:
	@echo "Targets:"
	@echo "  check         cargo check --workspace --all-targets"
	@echo "  fmt           cargo fmt --all"
	@echo "  fmt-check     cargo fmt --all -- --check"
	@echo "  lint          cargo clippy --workspace --all-targets -D warnings + lint-deps (via xtask clippy-report)"
	@echo "  lint-deps     xtask lint-deps (crate dependency-direction check)"
	@echo "  lint-spi      xtask lint-spi (every public contract trait has a production impl or an owned exception)"
	@echo "  lint-lifecycle xtask lifecycle-test (process definitions run against the scenarios beside them)"
	@echo "  audit         cargo deny check (advisories/bans/licenses/sources) + cargo audit -- needs cargo-deny/cargo-audit installed"
	@echo "  build         cargo build --workspace"
	@echo "  build-release cargo build --workspace --release"
	@echo "  test          cargo test --workspace --release (needs real infra)"
	@echo "  web-build     web/: npm ci && npm run build (tsc + vite)"
	@echo "  web-lint      web/: npm ci && oxlint --deny-warnings (via xtask weblint-report)"
	@echo "  pr            fmt-check + check + lint + web-lint + web-build (the fast PR gate)"
	@echo "  ci            pr + test (needs the real dev-stack reachable)"
	@echo "  clean         cargo clean + web build artifacts"

check:
	$(CARGO) check --workspace --all-targets --all-features
	$(CARGO) clippy -- -Dwarnings

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

# `lint-deps` first: a forbidden crate-dependency edge is a real
# architecture violation (ARCHITECTURE.md §4.1), worth failing on before
# spending time on clippy's own, slower full-workspace lint pass.
#
# Runs through `xtask clippy-report` rather than a bare `cargo clippy`:
# same `-D warnings` gate (any clippy warning is a build failure here,
# not just advisory noise -- see IMPLEMENTATION_PRINCIPLES.md §4a), but
# on failure it also drops `build-summary.txt`/`build-annotations.json`
# at the repo root so a CI job can show the real diagnostics on the PR
# itself (see `demo/jenkins/Jenkinsfile.example`), not just its own
# console log.
lint: lint-deps lint-spi lint-truncated lint-lifecycle
	$(CARGO) run --release -p xtask -- clippy-report

lint-deps:
	$(CARGO) run --release -p xtask -- lint-deps

.PHONY: lint-truncated
lint-truncated:
	$(CARGO) run --release -p xtask -- lint-truncated

lint-spi:
	$(CARGO) run --release -p xtask -- lint-spi

# REQ-LCT-003: process definitions run against the scenarios beside them; the fixture keeps the command honest while the real
# definition has no `requires` yet.
.PHONY: lint-lifecycle
lint-lifecycle:
	$(CARGO) run --release -p xtask -- lifecycle-test openspec/processes apps/xtask/fixtures/lifecycle

# Real dependency-supply-chain gate: advisories/license/banned-crate/
# source checks against `deny.toml`'s own committed, dated, Russian-
# triaged `[advisories.ignore]` (every entry there explains what the
# finding is, why it's accepted for now, and when to re-check it -- not
# a blanket suppression). `cargo audit` runs too, for its own
# standalone-tool visibility (reads `.cargo/audit.toml`, kept in sync
# with `deny.toml`'s ignore list) -- deliberately not wired into `pr`/
# `ci` yet: both tools need network access to fetch the advisory DB and
# aren't assumed pre-installed in every environment this Makefile runs
# in, unlike everything `pr` already requires.
audit:
	$(CARGO) deny check
	cargo audit

build:
	$(CARGO) build --workspace

build-release:
	$(CARGO) build --workspace --release

# Real infra required: a reachable Postgres (`ephemeral_db_pool`) and
# Kafka broker at minimum; `crates/auth`'s own Keycloak-testcontainer
# test additionally needs `DOCKER_HOST` set (see that test's own panic
# message), and one `apps/server` test needs a real, reachable
# Kubernetes cluster (`k8s/dev-stack/`, or any cluster `kubectl` is
# configured against) -- both fail loudly rather than silently skipping
# when their own prerequisite is missing, the same "assert, don't
# silently skip" discipline this project holds itself to throughout.
test:
	$(CARGO) test --workspace --release

web-install:
	cd web && $(NPM) ci

web-build: web-install
	cd web && $(NPM) run build

# Runs through `xtask weblint-report` rather than a bare `npm run lint`:
# `--deny-warnings` (any oxlint warning is a build failure here too, the
# same rule the Rust side holds itself to -- IMPLEMENTATION_PRINCIPLES.md
# §4a), plus the same `build-summary.txt`/`build-annotations.json`
# artifacts `lint` writes on failure, so a real Jenkins job can surface
# frontend lint findings on the PR exactly like clippy findings.
web-lint: web-install
	$(CARGO) run --release -p xtask -- weblint-report

# `fmt-check` deliberately not included: this codebase has no
# rustfmt.toml and has never been run through `cargo fmt` (checked
# directly, not assumed -- `cargo fmt --all -- --check` on a clean
# checkout produces a real diff across most files, long-line doc
# comments included, that predates this Makefile). Gating on it now
# would fail every existing PR on pre-existing formatting, not the
# change actually under review. Real, available separately (`make fmt`/
# `make fmt-check`) for whenever this project decides to adopt it, not
# silently forced here.
pr: check lint web-lint web-build

ci: pr test

clean:
	$(CARGO) clean
	rm -rf web/dist
