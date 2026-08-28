//! The Postgres projection of a System's parsed OpenSpec tree (task 9a-4,
//! `db/changelogs/0065-spec-projection.sql`). Owns `spec_source`/
//! `spec_capability`/`spec_requirement`/`spec_scenario`/`spec_finding`
//! directly — the same "domain-specific tables, not routed through
//! `metadata`" convention `crates/architecture` and `crates/secrets`
//! already established. See `0065`'s own migration comment for why the
//! schema is shaped the way it is, in particular why `requirement_key`
//! carries a *second* uniqueness constraint keyed on `repo_id` alone —
//! that is decision **D5** (a requirement id is claimed once across a
//! whole System's spec repository) enforced as a database guarantee, not
//! only by `crate::check_unique_ids` at parse time.
//!
//! **Git is the source of truth; this is a pure projection.** Every row
//! here is fully determined by the current spec tree, so
//! [`SpecStore::replace_specs`] deletes and reinserts wholesale in one
//! transaction — the same discipline [`crate::store`]'s sibling
//! `crates/architecture::ArchitectureStore::replace_model` already uses,
//! and deliberately *unlike* the planned `repository_change` (task 9b-2,
//! decision **D19**), which mixes git-declared scope with
//! agent-mutated execution state and must be reconciled instead of
//! replaced. `spec_requirement` has no such mutable half (yet), so it
//! doesn't need that machinery.
//!
//! [`SpecStore::record_import_error`] and [`SpecStore::replace_specs`]
//! both key off `repo_id` alone (`spec_source`'s own primary key) —
//! §9's "reimport by fact, not by monotonicity," matching
//! `ArchitectureStore`'s own module doc: a caller compares the pushed
//! commit sha against [`SpecStore::current_source_sha`] and acts on any
//! divergence; this module does not try to reconstruct history itself.

use crate::{Capability, ChangeDelta, ChangeOperation, ChangeTask, Finding, FindingKind, Requirement, RequirementId, Scenario};
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// Distinguishes the two ways a repository ends up carrying a
/// `spec_source` row (**D14**), matching `spec_source.scope`'s own `CHECK`
/// constraint: a System's dedicated `role = 'SPEC'` repository
/// (`system_repository`, `0064`) versus a single ordinary repository
/// carrying its own `openspec/` directory for its own use. Application
/// logic decides which case a given push is — this store only records
/// the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecScope {
    System,
    Repository,
}

impl SpecScope {
    fn as_db_str(self) -> &'static str {
        match self {
            SpecScope::System => "SYSTEM",
            SpecScope::Repository => "REPOSITORY",
        }
    }

    /// The inverse of [`SpecScope::as_db_str`] — every value this ever
    /// needs to parse back was written by `as_db_str` itself in the same
    /// migration's own column, so an unrecognized string here means the
    /// schema and this match fell out of sync, not a real runtime input
    /// to validate defensively against.
    fn from_db_str(raw: &str) -> SpecScope {
        match raw {
            "SYSTEM" => SpecScope::System,
            "REPOSITORY" => SpecScope::Repository,
            other => unreachable!("spec_source.scope {other:?} was never written by SpecScope::as_db_str"),
        }
    }
}

impl FindingKind {
    fn as_db_str(self) -> &'static str {
        match self {
            FindingKind::MissingId => "MISSING_ID",
            FindingKind::MisplacedId => "MISPLACED_ID",
            FindingKind::MalformedId => "MALFORMED_ID",
        }
    }

    /// The inverse of [`FindingKind::as_db_str`] — same "never written by
    /// anything but our own match arm" guarantee as [`SpecScope::from_db_str`].
    fn from_db_str(raw: &str) -> FindingKind {
        match raw {
            "MISSING_ID" => FindingKind::MissingId,
            "MISPLACED_ID" => FindingKind::MisplacedId,
            "MALFORMED_ID" => FindingKind::MalformedId,
            other => unreachable!("spec_finding.kind {other:?} was never written by FindingKind::as_db_str"),
        }
    }
}

impl ChangeOperation {
    fn as_db_str(self) -> &'static str {
        match self {
            ChangeOperation::Added => "ADDED",
            ChangeOperation::Modified => "MODIFIED",
            ChangeOperation::Removed => "REMOVED",
        }
    }

    /// Same "never written by anything but our own match arm" guarantee
    /// as [`SpecScope::from_db_str`]/[`FindingKind::from_db_str`].
    fn from_db_str(raw: &str) -> ChangeOperation {
        match raw {
            "ADDED" => ChangeOperation::Added,
            "MODIFIED" => ChangeOperation::Modified,
            "REMOVED" => ChangeOperation::Removed,
            other => unreachable!("spec_change_delta.operation {other:?} was never written by ChangeOperation::as_db_str"),
        }
    }
}

/// One `openspec/changes/<slug>/` (or its archived counterpart), ready for
/// [`SpecStore::replace_changes`] — the store-facing input shape,
/// mirroring [`SpecStore::replace_specs`]'s own `&[Capability]` parameter:
/// the caller (`apps/server/src/spec_import.rs`) assembles this from
/// several separately-read files (`proposal.md`, `tasks.md`, one
/// `specs/<capability>/spec.md` per capability, via [`crate::change`]'s
/// own per-file parse functions) before handing it to the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChangeInput {
    pub slug: String,
    pub title: Option<String>,
    pub proposal: Option<String>,
    pub created_from_sha: String,
    /// The archival fact read from the `openspec/changes/archive/
    /// <YYYY-MM-DD>-<slug>/` directory name (`crate::change::
    /// parse_archived_dir_name`), at midnight UTC — `None` for a change
    /// that is still active. **The identity is `slug`, never the
    /// directory basename** — see `0067`'s own migration comment.
    pub archived_at: Option<DateTime<Utc>>,
    pub deltas: Vec<ChangeDelta>,
    pub tasks: Vec<ChangeTask>,
}

/// [`SpecStore::get_changes`]'s own row shape — a summary, not the full
/// deltas/tasks (that's [`SpecStore::get_change`], one change at a time;
/// task 9b-4 is expected to flesh the read side out further).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChangeSummary {
    pub slug: String,
    pub title: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<DateTime<Utc>>,
    pub delta_count: usize,
    pub task_count: usize,
}

/// One change, in full — [`SpecStore::get_change`]'s own return shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChange {
    pub slug: String,
    pub title: Option<String>,
    pub proposal: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<DateTime<Utc>>,
    pub deltas: Vec<ChangeDelta>,
    pub tasks: Vec<ChangeTask>,
}

/// The full stored projection for one repo's spec tree, as
/// [`SpecStore::get_specs`] read it back — `spec_source`'s own metadata
/// plus the reconstructed capabilities and findings. A caller (9a-5's own
/// REST route) reads `parse_error`/`last_good_sha` to tell "healthy" from
/// "declared but currently broken" apart, the same distinction
/// `crates/architecture::StoredModel` already makes for `arch_source`.
///
/// `findings` is flat, not nested under each [`Capability`] — matching
/// `spec_finding`'s own schema (`repo_id`-scoped, no `capability_id`
/// column; see `0065`'s migration comment for why). Every [`Capability`]
/// returned here therefore comes back with an empty `findings` vec of its
/// own; the real findings for the whole import are this field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSpecs {
    pub system_id: Option<Uuid>,
    pub scope: SpecScope,
    pub source_sha: String,
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
    pub capabilities: Vec<Capability>,
    pub findings: Vec<Finding>,
}

// Row shapes for `get_specs`'s three `sqlx::query_as` reads — named
// instead of inlined, purely to keep clippy's `type_complexity` lint
// (correctly) quiet; each is used exactly once, right next to its query.
type CapabilityRow = (Uuid, String, Option<String>, Option<String>, i32);
type RequirementRow = (Uuid, Uuid, String, bool, String, String, i32);
type ScenarioRow = (Uuid, String, String, i32);

#[derive(Clone)]
pub struct SpecStore {
    db_pool: PgPool,
}

impl SpecStore {
    pub fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }

    /// The `source_sha` a `spec_source` row currently reflects (whether
    /// its last import attempt succeeded or not), or `None` if this repo
    /// has never had one. Lets a caller skip re-reading and re-parsing a
    /// tree it already knows is unchanged, without this module having to
    /// know anything about git itself.
    pub async fn current_source_sha(&self, repo_id: RepoId) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT source_sha FROM spec_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the current spec source_sha: {e}")))
    }

    /// Records that importing `source_sha` for `repo_id` failed to parse,
    /// leaving whatever the previous good projection was (if any)
    /// completely untouched — the DoD this task exists for: a broken spec
    /// push on a real System is recorded, never a blocked push, never a
    /// wiped projection. Upserts `spec_source` even on a repo's
    /// first-ever import: the row's mere existence with `parse_error` set
    /// is what distinguishes "declared, currently broken" from "never
    /// declared anything" (no row at all).
    ///
    /// Deliberately touches only `spec_source`. `last_good_sha` is never
    /// in the `SET` clause below, so `ON CONFLICT` leaves it exactly as
    /// it was; `spec_capability`/`spec_requirement`/`spec_scenario`/
    /// `spec_finding` are not referenced at all, so the last good
    /// projection's rows survive byte-for-byte.
    pub async fn record_import_error(&self, repo_id: RepoId, system_id: Option<Uuid>, scope: SpecScope, source_sha: &str, error: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO spec_source (repo_id, system_id, scope, source_sha, parse_error, imported_at) \
             VALUES ($1, $2, $3, $4, $5, now()) \
             ON CONFLICT (repo_id) DO UPDATE SET \
                 system_id = EXCLUDED.system_id, scope = EXCLUDED.scope, \
                 source_sha = EXCLUDED.source_sha, parse_error = EXCLUDED.parse_error, imported_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(system_id)
        .bind(scope.as_db_str())
        .bind(source_sha)
        .bind(error)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record a spec import error: {e}")))?;
        Ok(())
    }

    /// Replaces the entire projection for `repo_id` with `capabilities`,
    /// parsed from `source_sha` — delete-then-insert in one transaction,
    /// `ArchitectureStore::replace_model`'s own discipline, keyed by
    /// `repo_id` alone: there is exactly one current projection per repo,
    /// not one row per historical commit. Source order is preserved via
    /// the `position` columns on all three levels — Postgres gives no
    /// ordering guarantee across a delete+insert cycle, and the order
    /// requirements/scenarios appear in the file is meaningful to a human
    /// or agent reading them back.
    pub async fn replace_specs(&self, repo_id: RepoId, system_id: Option<Uuid>, scope: SpecScope, source_sha: &str, capabilities: &[Capability]) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        sqlx::query(
            "INSERT INTO spec_source (repo_id, system_id, scope, source_sha, last_good_sha, parse_error, imported_at) \
             VALUES ($1, $2, $3, $4, $4, NULL, now()) \
             ON CONFLICT (repo_id) DO UPDATE SET \
                 system_id = EXCLUDED.system_id, scope = EXCLUDED.scope, source_sha = EXCLUDED.source_sha, \
                 last_good_sha = EXCLUDED.last_good_sha, parse_error = NULL, imported_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(system_id)
        .bind(scope.as_db_str())
        .bind(source_sha)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to upsert spec_source: {e}")))?;

        // Pure projection: wholesale delete-then-insert, no reconciliation
        // needed (contrast the planned `repository_change`, D19).
        // `spec_capability`'s `ON DELETE CASCADE` chain takes
        // `spec_requirement`/`spec_scenario` with it.
        sqlx::query("DELETE FROM spec_capability WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous capabilities: {e}"))
        })?;
        sqlx::query("DELETE FROM spec_finding WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous findings: {e}"))
        })?;

        for (cap_position, capability) in capabilities.iter().enumerate() {
            let capability_id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_capability (id, repo_id, capability_key, title, purpose, position) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(capability_id)
                .bind(repo_id.as_uuid())
                .bind(&capability.id)
                .bind(&capability.title)
                .bind(&capability.purpose)
                .bind(cap_position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert capability {}: {e}", capability.id)))?;

            for (req_position, requirement) in capability.requirements.iter().enumerate() {
                let requirement_id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO spec_requirement (id, capability_id, repo_id, requirement_key, is_stable, name, text, position) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(requirement_id)
                .bind(capability_id)
                .bind(repo_id.as_uuid())
                .bind(requirement.id.as_str())
                .bind(requirement.id.is_stable())
                .bind(&requirement.name)
                .bind(&requirement.text)
                .bind(req_position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert requirement {}: {e}", requirement.id.as_str())))?;

                for (scenario_position, scenario) in requirement.scenarios.iter().enumerate() {
                    sqlx::query("INSERT INTO spec_scenario (id, requirement_id, name, text, position) VALUES ($1, $2, $3, $4, $5)")
                        .bind(Uuid::new_v4())
                        .bind(requirement_id)
                        .bind(&scenario.name)
                        .bind(&scenario.text)
                        .bind(scenario_position as i32)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| Error::Other(format!("failed to insert scenario {}: {e}", scenario.name)))?;
                }
            }

            for finding in &capability.findings {
                sqlx::query("INSERT INTO spec_finding (id, repo_id, kind, requirement_name, detail) VALUES ($1, $2, $3, $4, $5)")
                    .bind(Uuid::new_v4())
                    .bind(repo_id.as_uuid())
                    .bind(finding.kind.as_db_str())
                    .bind(&finding.requirement)
                    .bind(&finding.detail)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to insert a finding for {}: {e}", capability.id)))?;
            }
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the spec import: {e}")))?;
        Ok(())
    }

    /// Allocates `count` consecutive, previously-unused requirement ids
    /// of the shape `REQ-<prefix>-<NNN>` (zero-padded to at least 3
    /// digits, growing naturally past 999) for `system_id`, task 9a-6
    /// (**D5**: a requirement id is claimed once across a whole System).
    /// `prefix`/`count` are assumed already validated by the caller (the
    /// REST handler) — this only allocates.
    ///
    /// **Why a dedicated counter, not `SELECT MAX(...)` over
    /// `spec_requirement`:** that table only holds ids that have already
    /// been *pushed*. Two agents drafting a change concurrently would
    /// both read the same `MAX` and both pick the same next id, and
    /// neither would be wrong *at read time* — by the time either push
    /// lands it's too late. `spec_requirement_id_allocation` (`0066`) is
    /// a reservation that exists before the file that will carry the id
    /// does.
    ///
    /// **Concurrency-safe by construction, not by locking:** the whole
    /// allocation (seed included) is a single `INSERT ... ON CONFLICT
    /// (system_id, prefix) DO UPDATE SET next_number = next_number +
    /// $count RETURNING next_number`. Two concurrent callers targeting
    /// the same `(system_id, prefix)` serialize on that row's own unique
    /// index — whichever `INSERT` loses the race sees the winner's
    /// already-committed `next_number` in its own `DO UPDATE`, never a
    /// value either caller read itself. There is no `SELECT` immediately
    /// before the write, and no advisory lock.
    ///
    /// **Seeding on first use:** the very first allocation for a
    /// `(system_id, prefix)` pair must start above any id that already
    /// exists in the System's *projection* — a real System may carry
    /// hand-written ids that were never allocated through this table at
    /// all, and colliding with one on the first call would itself be a
    /// D5 violation. The seed (`MAX` of the numeric tail over
    /// `spec_requirement` joined to `spec_source` by `system_id`,
    /// matching `requirement_key`s of exactly this prefix, or `0` if
    /// none match) is computed and used in the same transaction as the
    /// upsert, so a concurrent first call can't seed from a stale read.
    /// It only ever supplies the value for a genuinely fresh `INSERT`
    /// (the `DO UPDATE` branch ignores it entirely and adds to the row
    /// that's actually there), so a losing racer's own seed computation
    /// being stale is harmless — only the winner's seed is ever stored.
    ///
    /// **A returned id is a reservation, not a fact** — it may never
    /// appear in any file (an agent abandons a draft after allocating).
    /// Gaps in the sequence are expected and are not an error. Ids are
    /// never reclaimed or compacted: D4 makes them immutable once
    /// written, and reuse would silently re-point history onto a
    /// different requirement.
    pub async fn allocate_requirement_ids(&self, system_id: Uuid, prefix: &str, count: i64) -> Result<Vec<String>> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        // Seed: one past the highest numeric tail already present in this
        // System's projection for this exact prefix, or 0 (so the first
        // allocated id is 1) if none match. `regexp_match` returns NULL
        // (excluded by MAX) for a `requirement_key` that doesn't match --
        // `prefix` is already validated to contain only `[A-Z0-9]`, so no
        // regex metacharacter can sneak in through the concatenation.
        let seed: Option<i64> = sqlx::query_scalar(
            "SELECT MAX((regexp_match(r.requirement_key, '^REQ-' || $2 || '-([0-9]+)$'))[1]::BIGINT) \
             FROM spec_requirement r JOIN spec_source s ON s.repo_id = r.repo_id \
             WHERE s.system_id = $1",
        )
        .bind(system_id)
        .bind(prefix)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to compute the allocation seed: {e}")))?;
        let seed = seed.unwrap_or(0);

        // The single atomic statement (this method's own doc): the
        // `VALUES` seed is only ever used by whichever caller's `INSERT`
        // actually wins the race for this `(system_id, prefix)`; every
        // other concurrent caller takes the `DO UPDATE` branch and adds
        // `count` to the row that's actually committed.
        let next_number: i64 = sqlx::query_scalar(
            "INSERT INTO spec_requirement_id_allocation (system_id, prefix, next_number) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (system_id, prefix) DO UPDATE \
                 SET next_number = spec_requirement_id_allocation.next_number + $4 \
             RETURNING next_number",
        )
        .bind(system_id)
        .bind(prefix)
        .bind(seed + count)
        .bind(count)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to allocate requirement ids: {e}")))?;

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the id allocation: {e}")))?;

        let start = next_number - count;
        Ok((1..=count).map(|i| format!("REQ-{prefix}-{:03}", start + i)).collect())
    }

    /// Reads back the stored projection for `repo_id`, or `None` if this
    /// repo has never declared a spec tree at all. Returns `Some` even
    /// when `parse_error` is set: a first-ever import that failed to
    /// parse still has a real row, `capabilities`/`findings` just come
    /// back empty in that case, reflecting the schema honestly rather
    /// than hiding the distinction one layer down (`ArchitectureStore::
    /// get_model`'s own precedent).
    pub async fn get_specs(&self, repo_id: RepoId) -> Result<Option<StoredSpecs>> {
        let Some((system_id, scope, source_sha, last_good_sha, parse_error)) = sqlx::query_as::<_, (Option<Uuid>, String, String, Option<String>, Option<String>)>(
            "SELECT system_id, scope, source_sha, last_good_sha, parse_error FROM spec_source WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_source: {e}")))?
        else {
            return Ok(None);
        };

        let capability_rows: Vec<CapabilityRow> = sqlx::query_as(
            "SELECT id, capability_key, title, purpose, position FROM spec_capability WHERE repo_id = $1 ORDER BY position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_capability: {e}")))?;

        let requirement_rows: Vec<RequirementRow> = sqlx::query_as(
            "SELECT r.id, r.capability_id, r.requirement_key, r.is_stable, r.name, r.text, r.position \
             FROM spec_requirement r JOIN spec_capability c ON c.id = r.capability_id \
             WHERE c.repo_id = $1 ORDER BY r.capability_id, r.position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_requirement: {e}")))?;

        let scenario_rows: Vec<ScenarioRow> = sqlx::query_as(
            "SELECT s.requirement_id, s.name, s.text, s.position \
             FROM spec_scenario s JOIN spec_requirement r ON r.id = s.requirement_id \
             JOIN spec_capability c ON c.id = r.capability_id \
             WHERE c.repo_id = $1 ORDER BY s.requirement_id, s.position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_scenario: {e}")))?;

        let mut scenarios_by_requirement: HashMap<Uuid, Vec<Scenario>> = HashMap::new();
        for (requirement_id, name, text, _position) in scenario_rows {
            scenarios_by_requirement.entry(requirement_id).or_default().push(Scenario { name, text });
        }

        let mut requirements_by_capability: HashMap<Uuid, Vec<Requirement>> = HashMap::new();
        for (id, capability_id, requirement_key, is_stable, name, text, _position) in requirement_rows {
            let req_id = if is_stable { RequirementId::Stable(requirement_key) } else { RequirementId::Provisional(requirement_key) };
            requirements_by_capability.entry(capability_id).or_default().push(Requirement {
                id: req_id,
                name,
                text,
                scenarios: scenarios_by_requirement.remove(&id).unwrap_or_default(),
            });
        }

        let capabilities = capability_rows
            .into_iter()
            .map(|(id, capability_key, title, purpose, _position)| Capability {
                id: capability_key,
                title,
                purpose,
                requirements: requirements_by_capability.remove(&id).unwrap_or_default(),
                findings: Vec::new(),
            })
            .collect();

        let findings = sqlx::query_as::<_, (String, Option<String>, String)>(
            "SELECT kind, requirement_name, detail FROM spec_finding WHERE repo_id = $1 ORDER BY kind, requirement_name, detail",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_finding: {e}")))?
        .into_iter()
        .map(|(kind, requirement, detail)| Finding { kind: FindingKind::from_db_str(&kind), requirement, detail })
        .collect();

        Ok(Some(StoredSpecs {
            system_id,
            scope: SpecScope::from_db_str(&scope),
            source_sha,
            last_good_sha,
            parse_error,
            capabilities,
            findings,
        }))
    }

    // -------------------------------------------------------------------
    // Task 9b-1: `openspec/changes/<slug>/` (`spec_change`/
    // `spec_change_delta`/`spec_change_task`, `0067`). Same "pure
    // projection, wholesale delete-then-insert keyed by repo_id" shape as
    // `replace_specs` above — nothing about a change's own declared
    // content (proposal, deltas, tasks) is agent-mutated the way a future
    // `repository_change` (9b-2, D19) will be, so it needs no
    // reconciliation.
    // -------------------------------------------------------------------

    /// Replaces every change currently projected for `repo_id` with
    /// `changes` — delete-then-insert in one transaction, `replace_specs`'s
    /// own discipline. `system_id` is required (unlike `spec_source`'s own
    /// optional one): `spec_change.system_id` is `NOT NULL` (`0067`'s own
    /// migration comment explains why), so a caller must only call this
    /// for a repository that is actually a System's `role = 'SPEC'`
    /// member — `apps/server/src/spec_import.rs` enforces that by simply
    /// never calling this method when `spec::spec_scope` resolved to
    /// [`SpecScope::Repository`].
    pub async fn replace_changes(&self, repo_id: RepoId, system_id: Uuid, changes: &[ParsedChangeInput]) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        // `spec_change`'s own `ON DELETE CASCADE` chain takes
        // `spec_change_delta`/`spec_change_task` with it.
        sqlx::query("DELETE FROM spec_change WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous changes: {e}"))
        })?;

        for change in changes {
            let change_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO spec_change (id, system_id, repo_id, slug, title, proposal, created_from_sha, archived_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(change_id)
            .bind(system_id)
            .bind(repo_id.as_uuid())
            .bind(&change.slug)
            .bind(&change.title)
            .bind(&change.proposal)
            .bind(&change.created_from_sha)
            .bind(change.archived_at)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to insert spec_change {:?}: {e}", change.slug)))?;

            for (position, delta) in change.deltas.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(Uuid::new_v4())
                .bind(change_id)
                .bind(&delta.capability_key)
                .bind(&delta.requirement_key)
                .bind(delta.operation.as_db_str())
                .bind(&delta.name)
                .bind(&delta.text)
                .bind(position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert a delta for change {:?}: {e}", change.slug)))?;
            }

            for (position, task) in change.tasks.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7)",
                )
                .bind(Uuid::new_v4())
                .bind(change_id)
                .bind(&task.section)
                .bind(&task.number)
                .bind(&task.text)
                .bind(task.done)
                .bind(position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert a task for change {:?}: {e}", change.slug)))?;
            }
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the change import: {e}")))?;
        Ok(())
    }

    /// Every change projected for `system_id`, newest-slug-first is *not*
    /// promised — ordered by `slug` for a stable, boring listing (9b-4 is
    /// expected to add richer ordering/filtering). Delta/task counts come
    /// from one grouped query rather than N+1 round trips.
    pub async fn get_changes(&self, system_id: Uuid) -> Result<Vec<StoredChangeSummary>> {
        type ChangeSummaryRow = (String, Option<String>, String, Option<DateTime<Utc>>, i64, i64);
        let rows: Vec<ChangeSummaryRow> = sqlx::query_as(
            "SELECT c.slug, c.title, c.created_from_sha, c.archived_at, \
                    COUNT(DISTINCT d.id), COUNT(DISTINCT t.id) \
             FROM spec_change c \
             LEFT JOIN spec_change_delta d ON d.spec_change_id = c.id \
             LEFT JOIN spec_change_task t ON t.spec_change_id = c.id \
             WHERE c.system_id = $1 \
             GROUP BY c.id, c.slug, c.title, c.created_from_sha, c.archived_at \
             ORDER BY c.slug",
        )
        .bind(system_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|(slug, title, created_from_sha, archived_at, delta_count, task_count)| StoredChangeSummary {
                slug,
                title,
                created_from_sha,
                archived_at,
                delta_count: delta_count as usize,
                task_count: task_count as usize,
            })
            .collect())
    }

    /// One change by its slug — **the slug, never an archive directory's
    /// date-prefixed basename** (`0067`'s own migration comment) — with
    /// its deltas and tasks in the source file's own order.
    pub async fn get_change(&self, system_id: Uuid, slug: &str) -> Result<Option<StoredChange>> {
        type ChangeRow = (Uuid, Option<String>, Option<String>, String, Option<DateTime<Utc>>);
        let Some((id, title, proposal, created_from_sha, archived_at)) = sqlx::query_as::<_, ChangeRow>(
            "SELECT id, title, proposal, created_from_sha, archived_at FROM spec_change WHERE system_id = $1 AND slug = $2",
        )
        .bind(system_id)
        .bind(slug)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change: {e}")))?
        else {
            return Ok(None);
        };

        type DeltaRow = (String, String, String, String, String, i32);
        let delta_rows: Vec<DeltaRow> = sqlx::query_as(
            "SELECT capability_key, requirement_key, operation, name, text, position \
             FROM spec_change_delta WHERE spec_change_id = $1 ORDER BY position",
        )
        .bind(id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change_delta: {e}")))?;
        let deltas = delta_rows
            .into_iter()
            .map(|(capability_key, requirement_key, operation, name, text, _position)| ChangeDelta {
                capability_key,
                requirement_key,
                operation: ChangeOperation::from_db_str(&operation),
                name,
                text,
            })
            .collect();

        type TaskRow = (Option<String>, Option<String>, String, bool, i32);
        let task_rows: Vec<TaskRow> = sqlx::query_as(
            "SELECT section, number, text, done, position FROM spec_change_task WHERE spec_change_id = $1 ORDER BY position",
        )
        .bind(id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change_task: {e}")))?;
        let tasks = task_rows.into_iter().map(|(section, number, text, done, _position)| ChangeTask { section, number, text, done }).collect();

        Ok(Some(StoredChange { slug: slug.to_string(), title, proposal, created_from_sha, archived_at, deltas, tasks }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_repo() -> (SpecStore, RepoId) {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        (SpecStore::new(pool), repo_id)
    }

    /// `spec_source.system_id` is a real FK into `organization`, so any
    /// test exercising a non-`None` `system_id` needs a real row there
    /// first — same helper shape `metadata::system_repository`'s own
    /// tests already use.
    async fn make_system(pool: &sqlx::PgPool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(id)
            .bind(format!("system-{id}"))
            .bind(id.simple().to_string())
            .execute(pool)
            .await
            .unwrap();
        id
    }

    fn stable(id: &str) -> RequirementId {
        RequirementId::Stable(id.to_string())
    }

    fn sample_capabilities() -> Vec<Capability> {
        vec![
            Capability {
                id: "release".to_string(),
                title: Some("Release Management".to_string()),
                purpose: Some("Govern how changes reach production.".to_string()),
                requirements: vec![Requirement {
                    id: stable("REQ-REL-001"),
                    name: "Releases are tagged".to_string(),
                    text: "Every release MUST carry an immutable tag.".to_string(),
                    scenarios: vec![
                        Scenario { name: "A release is cut".to_string(), text: "- **WHEN** a release is cut\n- **THEN** a tag is created".to_string() },
                        Scenario { name: "A tag already exists".to_string(), text: "- **WHEN** the tag exists\n- **THEN** the release is rejected".to_string() },
                    ],
                }],
                findings: vec![],
            },
            Capability {
                id: "billing".to_string(),
                title: Some("Billing".to_string()),
                purpose: None,
                requirements: vec![Requirement {
                    id: stable("REQ-BIL-001"),
                    name: "Charges are idempotent".to_string(),
                    text: "A retried charge MUST NOT double-bill.".to_string(),
                    scenarios: vec![],
                }],
                findings: vec![Finding {
                    kind: FindingKind::MissingId,
                    requirement: Some("Refunds settle within 24h".to_string()),
                    detail: "no `<!-- id: -->` comment; projected under the provisional key PROV-BILLING-REFUNDS-SETTLE-WITHIN-24H".to_string(),
                }],
            },
        ]
    }

    #[tokio::test]
    async fn current_source_sha_on_a_repo_that_never_imported_is_none() {
        let (store, repo_id) = store_with_repo().await;
        assert!(store.current_source_sha(repo_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn get_specs_on_a_repo_that_never_declared_one_is_none() {
        let (store, repo_id) = store_with_repo().await;
        assert!(store.get_specs(repo_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn get_specs_round_trips_a_replaced_projection_exactly() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let capabilities = sample_capabilities();

        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &capabilities).await.unwrap();

        let stored = store.get_specs(repo_id).await.unwrap().expect("a row must exist after replace_specs");
        assert_eq!(stored.system_id, Some(system_id));
        assert_eq!(stored.scope, SpecScope::System);
        assert_eq!(stored.source_sha, "sha1");
        assert_eq!(stored.last_good_sha, Some("sha1".to_string()));
        assert!(stored.parse_error.is_none());

        // Capabilities/requirements/scenarios round-trip exactly, except
        // each capability's own `findings` — the schema tracks findings
        // per repo, not per capability (see `StoredSpecs`'s own doc).
        let expected_capabilities: Vec<Capability> =
            capabilities.into_iter().map(|c| Capability { findings: vec![], ..c }).collect();
        assert_eq!(stored.capabilities, expected_capabilities, "a round trip through Postgres must reproduce the exact capabilities that were stored");
        assert_eq!(
            stored.findings,
            vec![Finding {
                kind: FindingKind::MissingId,
                requirement: Some("Refunds settle within 24h".to_string()),
                detail: "no `<!-- id: -->` comment; projected under the provisional key PROV-BILLING-REFUNDS-SETTLE-WITHIN-24H".to_string(),
            }],
            "findings are flattened onto the repo-level projection"
        );
    }

    /// The DoD this task exists for, verified by breaking it rather than
    /// assumed (`IMPLEMENTATION_PRINCIPLES.md` DoD #2): a push of a good
    /// spec, followed by a push of a *broken* one (in real usage: a
    /// duplicate requirement id across two capabilities, which
    /// `crate::check_unique_ids` rejects before this store is ever
    /// called), must leave the previous good projection completely
    /// intact — the error is recorded, nothing is wiped.
    #[tokio::test]
    async fn a_broken_reimport_records_the_error_and_leaves_the_last_good_projection_intact() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let good_capabilities = sample_capabilities();

        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha-good", &good_capabilities).await.unwrap();
        let after_good = store.get_specs(repo_id).await.unwrap().expect("row exists after a good import");

        // The next push carries a spec tree `check_unique_ids` rejected
        // (REQ-REL-001 claimed by two capabilities) — the caller (9a-5)
        // never calls `replace_specs` for it, only `record_import_error`.
        store
            .record_import_error(
                repo_id,
                Some(system_id),
                SpecScope::System,
                "sha-broken",
                "requirement id REQ-REL-001 is claimed by both \"release\" and \"other\"",
            )
            .await
            .unwrap();

        let after_broken = store.get_specs(repo_id).await.unwrap().expect("row still exists after a failed import");
        assert_eq!(after_broken.source_sha, "sha-broken", "source_sha advances even on a failed import");
        assert_eq!(after_broken.last_good_sha, Some("sha-good".to_string()), "last_good_sha must not move");
        assert_eq!(
            after_broken.parse_error,
            Some("requirement id REQ-REL-001 is claimed by both \"release\" and \"other\"".to_string())
        );
        assert_eq!(after_broken.capabilities, after_good.capabilities, "every capability/requirement/scenario row from the last good import must survive untouched");
        assert_eq!(after_broken.findings, after_good.findings, "findings from the last good import must survive untouched too");

        // current_source_sha reflects the latest attempt, good or not --
        // this is what lets a caller skip a byte-identical reimport.
        assert_eq!(store.current_source_sha(repo_id).await.unwrap(), Some("sha-broken".to_string()));
    }

    #[tokio::test]
    async fn record_import_error_on_a_first_ever_failed_import_leaves_last_good_sha_none() {
        let (store, repo_id) = store_with_repo().await;
        store.record_import_error(repo_id, None, SpecScope::Repository, "bad-sha", "capability directory is not a usable id").await.unwrap();

        let stored = store.get_specs(repo_id).await.unwrap().expect("a first-ever failed import still leaves a row");
        assert_eq!(stored.source_sha, "bad-sha");
        assert!(stored.last_good_sha.is_none());
        assert_eq!(stored.parse_error, Some("capability directory is not a usable id".to_string()));
        assert!(stored.capabilities.is_empty());
        assert!(stored.findings.is_empty());
    }

    /// D5 as a database guarantee (this migration's own header comment):
    /// two capabilities of the same repo cannot claim the same
    /// `requirement_key`, even bypassing `crate::check_unique_ids`
    /// entirely by inserting both capabilities in the same
    /// `replace_specs` call.
    #[tokio::test]
    async fn replace_specs_rejects_a_duplicate_requirement_key_across_two_capabilities() {
        let (store, repo_id) = store_with_repo().await;
        let duplicating = vec![
            Capability {
                id: "one".to_string(),
                title: None,
                purpose: None,
                requirements: vec![Requirement { id: stable("REQ-DUP-001"), name: "First".to_string(), text: "text".to_string(), scenarios: vec![] }],
                findings: vec![],
            },
            Capability {
                id: "two".to_string(),
                title: None,
                purpose: None,
                requirements: vec![Requirement { id: stable("REQ-DUP-001"), name: "Second".to_string(), text: "text".to_string(), scenarios: vec![] }],
                findings: vec![],
            },
        ];

        let err = store.replace_specs(repo_id, None, SpecScope::Repository, "sha1", &duplicating).await.unwrap_err();
        let message = err.to_string();
        assert!(message.contains("REQ-DUP-001") || message.to_lowercase().contains("duplicate") || message.to_lowercase().contains("unique"), "unexpected error: {message}");
    }

    // -----------------------------------------------------------------
    // Task 9a-6: id allocation (`spec_requirement_id_allocation`, `0066`).
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn allocate_requirement_ids_starts_at_1_and_increments_sequentially() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let first = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(first, vec!["REQ-REL-001".to_string()]);

        let second = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(second, vec!["REQ-REL-002".to_string()]);
    }

    #[tokio::test]
    async fn allocate_requirement_ids_returns_count_consecutive_ids_in_one_call() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let batch = store.allocate_requirement_ids(system_id, "REL", 5).await.unwrap();
        assert_eq!(
            batch,
            vec!["REQ-REL-001".to_string(), "REQ-REL-002".to_string(), "REQ-REL-003".to_string(), "REQ-REL-004".to_string(), "REQ-REL-005".to_string()]
        );

        // The next call, of any size, continues right after the batch.
        let next = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(next, vec!["REQ-REL-006".to_string()]);
    }

    #[tokio::test]
    async fn allocate_requirement_ids_grows_past_three_digits_without_truncating() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        // Fast-forward the counter directly rather than looping 998 real
        // allocations -- what's under test is the formatting at the
        // rollover, not the loop itself. `next_number = 998` means 998
        // ids have already been allocated (REQ-REL-001..REQ-REL-998), so
        // the next allocation must start at 999.
        sqlx::query("INSERT INTO spec_requirement_id_allocation (system_id, prefix, next_number) VALUES ($1, 'REL', 998)")
            .bind(system_id)
            .execute(&store.db_pool)
            .await
            .unwrap();

        let ids = store.allocate_requirement_ids(system_id, "REL", 2).await.unwrap();
        assert_eq!(ids, vec!["REQ-REL-999".to_string(), "REQ-REL-1000".to_string()]);
    }

    #[tokio::test]
    async fn allocate_requirement_ids_is_scoped_independently_per_prefix() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let rel = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        let bil = store.allocate_requirement_ids(system_id, "BIL", 1).await.unwrap();
        assert_eq!(rel, vec!["REQ-REL-001".to_string()]);
        assert_eq!(bil, vec!["REQ-BIL-001".to_string()], "a different prefix on the same System starts its own sequence at 1");
    }

    /// **The seeding rule, stated in this method's own doc**: the first
    /// allocation for a `(system_id, prefix)` must start above any id
    /// already present in the System's *projection* — a real System's
    /// spec repository may carry hand-written ids that predate this
    /// endpoint entirely. Broken deliberately and watched fail: see
    /// `tasks/phase-9-context.md`'s 9a-6 section for the transcript.
    #[tokio::test]
    async fn first_allocation_seeds_above_an_id_already_present_in_the_projection() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;

        let existing = vec![Capability {
            id: "release".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement { id: stable("REQ-REL-005"), name: "Hand-written".to_string(), text: "text".to_string(), scenarios: vec![] }],
            findings: vec![],
        }];
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &existing).await.unwrap();

        // This is the very first call to `allocate_requirement_ids` for
        // this (system_id, "REL") pair -- nothing has ever been written
        // to `spec_requirement_id_allocation` for it.
        let allocated = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(allocated, vec!["REQ-REL-006".to_string()], "the seed must start above REQ-REL-005, which already exists in the projection");
    }

    /// A prefix that shares no requirements with an existing projection
    /// still seeds independently at 1, even when *other* prefixes in the
    /// same System's projection have high numbers -- the seed query is
    /// scoped to the exact prefix, not the System as a whole.
    #[tokio::test]
    async fn seeding_is_scoped_to_the_exact_prefix_not_the_whole_system() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;

        let existing = vec![Capability {
            id: "release".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement { id: stable("REQ-REL-050"), name: "Hand-written".to_string(), text: "text".to_string(), scenarios: vec![] }],
            findings: vec![],
        }];
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &existing).await.unwrap();

        let allocated = store.allocate_requirement_ids(system_id, "BIL", 1).await.unwrap();
        assert_eq!(allocated, vec!["REQ-BIL-001".to_string()]);
    }

    /// **The concurrency property this whole task exists for.** Many
    /// simultaneous allocations against a real, shared Postgres pool must
    /// never produce the same id twice -- the same "prove it against the
    /// real database, not by reasoning about it" discipline
    /// `lease.rs::exactly_one_of_many_concurrent_claimants_wins` already
    /// established. Broken deliberately (atomic upsert swapped for a
    /// SELECT-then-UPDATE) and watched fail: see `tasks/phase-9-context.md`'s
    /// 9a-6 section for the transcript.
    #[tokio::test]
    async fn many_concurrent_allocations_never_collide() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;

        let mut handles = Vec::new();
        for _ in 0..40 {
            let pool = pool.clone();
            handles.push(tokio::spawn(async move {
                let store = SpecStore::new(pool);
                store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap()
            }));
        }

        let mut all_ids = Vec::with_capacity(handles.len());
        for h in handles {
            all_ids.extend(h.await.unwrap());
        }

        assert_eq!(all_ids.len(), 40);
        let unique: std::collections::HashSet<&String> = all_ids.iter().collect();
        assert_eq!(unique.len(), 40, "40 concurrent allocations must yield 40 distinct ids, got duplicates: {all_ids:?}");
    }

    /// The other half of task 9a-6's own DoD note (item 5): a freshly
    /// allocated id must round-trip through the *real* parser as
    /// [`RequirementId::Stable`] -- exercising `crate::parser::parse`
    /// itself, not a re-implementation of its `STABLE_ID` regex (`§4b`),
    /// which is the one check that keeps allocation and parsing from
    /// silently drifting apart.
    #[tokio::test]
    async fn a_freshly_allocated_id_is_accepted_by_the_real_parser_as_stable() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let allocated = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        let id = &allocated[0];

        let content = format!("### Requirement: A freshly allocated requirement\n<!-- id: {id} -->\nSome requirement text.\n");
        let cap = crate::parser::parse("release", &content).expect("a minimal spec carrying a freshly allocated id must parse");

        assert_eq!(cap.requirements.len(), 1);
        assert_eq!(cap.requirements[0].id, RequirementId::Stable(id.clone()), "the allocated id must be accepted as a stable identity, not fall back to provisional");
        assert!(cap.findings.is_empty(), "a well-formed, correctly-placed id must not produce any finding: {:?}", cap.findings);
    }
}
