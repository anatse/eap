//! Build identity and verification workload identity (EE-1 task 2.1,
//! REQ-UVE-003/004/007). Pure canonical hashing plus a durable Postgres
//! repository for workload intents and per-identity reservations.
//!
//! Identity boundaries (design.md Р1/Р2): build compatibility (may the same
//! compiled binaries be used) and verification execution compatibility (may
//! executions be merged or reused) are computed separately and compared
//! separately — a shared build identity alone never proves execution
//! compatibility. The workload key is candidate + sorted test identities +
//! execution configuration; scenario identity is deliberately not an input,
//! so two scenarios bound to the same checks share one intent.
//!
//! Reservation (REQ-UVE-004): individual test identities are reserved
//! atomically per (identity, execution configuration) with a lease. The
//! lease row survives controller restarts. An expired lease does not prove
//! the old execution stopped (REQ-UVE-007): takeover requires an explicit
//! reconciliation step first, and the intent's fencing `attempt` counter
//! invalidates stale holders.
#![forbid(unsafe_code)]

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const INTENT_STATES: &[&str] = &[
    "planned", "queued", "running", "succeeded", "failed", "cancelled", "timed_out", "lost", "unknown",
];

/// The intent states that mean "a physical execution exists or its result is
/// trusted": a repeated compatible request reuses this intent instead of
/// creating a new execution (REQ-UVE-004).
pub const ACTIVE_OR_TRUSTED_STATES: &[&str] = &["planned", "queued", "running", "succeeded"];

/// Deterministic JSON: object keys sorted recursively, no whitespace.
/// (Serde's default map order is insertion order, which would make the same
/// logical configuration hash differently depending on how it was built.)
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&serde_json::to_string(s).expect("string serialization")),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("key serialization"));
                out.push(':');
                canonical_json(&map[*key], out);
            }
            out.push('}');
        }
    }
}

fn canonical_hash(parts: &[(&str, String)]) -> String {
    let mut sorted: Vec<(&str, String)> = parts.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut digest = Sha256::new();
    for (name, value) in &sorted {
        digest.update(name.as_bytes());
        digest.update([0]);
        digest.update(value.as_bytes());
        digest.update([1]);
    }
    digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn json_line(name: &str, value: &Value) -> (String, String) {
    let mut canonical = String::new();
    canonical_json(value, &mut canonical);
    (name.to_string(), canonical)
}

/// Inputs of the build identity (REQ-UVE-003): repository, candidate SHA,
/// toolchain, target, features, build configuration and the isolation
/// parameters that materially change the produced binaries.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BuildIdentity {
    pub repo_id: String,
    pub candidate_sha: String,
    pub toolchain: String,
    pub target: String,
    pub features: Vec<String>,
    pub build_config: Value,
    pub isolation: Value,
    pub identity_hash: String,
}

/// The declarative split (REQ-UVE-003): build compatibility and verification
/// execution compatibility are separate hashes, compared separately. A
/// shared build identity alone never proves execution compatibility.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExecutionCompatibility {
    /// Hash over the parameters that determine whether the same compiled
    /// binaries can be used.
    pub build_identity_hash: String,
    /// Hash over the execution configuration: runner image, service
    /// fixtures, environment, isolation and verification policy.
    pub execution_config_hash: String,
}

fn sorted_identities(identities: &[String]) -> Vec<String> {
    let mut sorted = identities.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted
}

/// Build identity hash over the canonical form of its inputs.
pub fn build_identity_hash(
    repo_id: &str,
    candidate_sha: &str,
    toolchain: &str,
    target: &str,
    features: &[String],
    build_config: &Value,
    isolation: &Value,
) -> String {
    let features_sorted = sorted_identities(features);
    canonical_hash(&[
        ("repo_id", repo_id.to_string()),
        ("candidate_sha", candidate_sha.to_string()),
        ("toolchain", toolchain.to_string()),
        ("target", target.to_string()),
        ("features", serde_json::to_string(&features_sorted).expect("features serialization")),
        ("build_config", json_line("build_config", build_config).1),
        ("isolation", json_line("isolation", isolation).1),
    ])
}

/// The execution configuration hash: the verification execution
/// compatibility half of REQ-UVE-003 (runner image, service fixtures,
/// environment, isolation, verification policy — whatever the caller
/// recorded as materially significant). Independent of the build identity.
pub fn execution_config_hash(execution_config: &Value) -> String {
    let (name, value) = json_line("execution_config", execution_config);
    canonical_hash(&[(name.as_str(), value)])
}

/// The verification workload identity hash (REQ-UVE-004): candidate SHA +
/// the sorted, deduplicated set of test identities + the execution
/// configuration hash. Scenario identity is not an input: two scenarios
/// bound to the same checks produce one workload.
pub fn workload_identity_hash(candidate_sha: &str, test_identities: &[String], execution_config_hash: &str) -> String {
    let identities = sorted_identities(test_identities);
    canonical_hash(&[
        ("candidate_sha", candidate_sha.to_string()),
        ("execution_config_hash", execution_config_hash.to_string()),
        ("test_identities", serde_json::to_string(&identities).expect("identities serialization")),
    ])
}

/// One durable intent row with its fencing attempt counter.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct WorkloadIntent {
    pub workload_hash: String,
    pub repo_id: String,
    pub candidate_sha: String,
    pub test_identities: Vec<String>,
    pub execution_config_hash: String,
    pub build_identity_hash: String,
    pub state: String,
    /// Fencing token: incremented on every takeover; holders of a stale
    /// attempt may not update the intent.
    pub attempt: i32,
    pub owner: Option<String>,
    pub lease_expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The outcome of reserving a set of test identities (REQ-UVE-004).
#[derive(Debug, Clone, PartialEq)]
pub struct ReservationOutcome {
    /// Identities now owned by this workload.
    pub reserved: Vec<String>,
    /// Identities held by another workload (never taken silently): the
    /// caller plans its execution without them (partial overlap) or waits.
    pub held_elsewhere: Vec<String>,
    /// Identities whose lease expired under another workload: an expired
    /// lease does not prove the old execution stopped (REQ-UVE-007), so
    /// these are withheld until that workload is reconciled.
    pub awaiting_reconciliation: Vec<String>,
}

/// The pure planning rule for one identity against an existing reservation:
/// mine stays mine; a foreign `released` row (reclaimed after its
/// reconciliation) is free again; a foreign `executed` row is a trusted
/// result, never re-executed; a foreign live lease is held elsewhere; and a
/// foreign expired lease needs reconciliation before reuse (REQ-UVE-007).
pub fn plan_identity(existing_holder: Option<&str>, existing_state: &str, existing_expired: bool, my_workload: &str) -> (&'static str, bool) {
    match existing_holder {
        None => ("reserved", false),
        Some(holder) if holder == my_workload => ("reserved", false),
        Some(_) if existing_state == "released" => ("reserved", false),
        Some(_) if existing_state == "executed" => ("held_elsewhere", false),
        Some(_) if existing_expired => ("awaiting_reconciliation", false),
        Some(_) => ("held_elsewhere", false),
    }
}

type ReservationRow = (Option<String>, Option<chrono::DateTime<chrono::Utc>>, Option<String>);
type StateRow = (String, i32);
type IntentRow = (String, String, String, Value, String, String, i32, Option<String>);

/// Durable Postgres storage for workload intents and reservations.
pub struct VerificationIntentRepository {
    pub(crate) pool: sqlx::PgPool,
}

impl VerificationIntentRepository {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    /// Idempotently record the build identity; returns its hash.
    pub async fn ensure_build_identity(&self, identity: &BuildIdentity) -> Result<String, sqlx::Error> {
        let mut details = serde_json::Map::new();
        details.insert("toolchain".into(), Value::String(identity.toolchain.clone()));
        details.insert("target".into(), Value::String(identity.target.clone()));
        details.insert("features".into(), Value::Array(identity.features.iter().map(|f| Value::String(f.clone())).collect()));
        details.insert("build_config".into(), identity.build_config.clone());
        details.insert("isolation".into(), identity.isolation.clone());
        let mut canonical = String::new();
        canonical_json(&Value::Object(details.clone()), &mut canonical);
        let hash = canonical_hash(&[
            ("repo_id", identity.repo_id.clone()),
            ("candidate_sha", identity.candidate_sha.clone()),
            ("details", canonical),
        ]);
        sqlx::query("INSERT INTO verification_build_identity (identity_hash, repo_id, candidate_sha, details) VALUES ($1, $2, $3, $4) ON CONFLICT (identity_hash) DO NOTHING")
            .bind(&hash)
            .bind(uuid::Uuid::parse_str(&identity.repo_id).map_err(|error| sqlx::Error::Configuration(error.into()))?)
            .bind(&identity.candidate_sha)
            .bind(Value::Object(details))
            .execute(&self.pool)
            .await?;
        Ok(hash)
    }

    /// Open the durable intent for one workload identity. Idempotent: an
    /// existing planned/queued/running/succeeded intent is reused as-is
    /// (REQ-UVE-004, no second execution); a terminal intent is reopened
    /// with an incremented fencing attempt (a policy-allowed retry); a
    /// `lost`/`unknown` intent is refused until reconciled (REQ-UVE-007).
    pub async fn open_intent(&self, repo_id: &str, workload_hash: &str, candidate_sha: &str, test_identities: &[String], execution_config: &Value, build_identity_hash: &str) -> Result<WorkloadIntent, sqlx::Error> {
        let config_hash = execution_config_hash(execution_config);
        let identities = serde_json::to_value(sorted_identities(test_identities)).expect("identities serialization");
        let repo = uuid::Uuid::parse_str(repo_id).map_err(|error| sqlx::Error::Configuration(error.into()))?;
        sqlx::query(
            "INSERT INTO verification_workload_intent (workload_hash, repo_id, candidate_sha, test_identities, execution_config, execution_config_hash, build_identity_hash, state) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'planned') \
             ON CONFLICT (workload_hash) DO NOTHING",
        )
        .bind(workload_hash)
        .bind(repo)
        .bind(candidate_sha)
        .bind(&identities)
        .bind(execution_config)
        .bind(&config_hash)
        .bind(build_identity_hash)
        .execute(&self.pool)
        .await?;
        let row: Option<StateRow> = sqlx::query_as(
            "SELECT state, attempt FROM verification_workload_intent WHERE workload_hash = $1",
        )
        .bind(workload_hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some((state, attempt)) = row else {
            return Err(sqlx::Error::RowNotFound);
        };
        if state == "lost" || state == "unknown" {
            // REQ-UVE-007: an unknown outcome belongs to reconciliation, not
            // to a blind retry.
            return Err(sqlx::Error::Configuration(format!("intent {workload_hash} is {state}; reconcile before reopening").into()));
        }
        if !ACTIVE_OR_TRUSTED_STATES.contains(&state.as_str()) {
            // Terminal failed/cancelled/timed_out: reopen as planned with a
            // new fencing attempt (a policy-allowed retry rebinds ownership).
            sqlx::query("UPDATE verification_workload_intent SET state = 'planned', attempt = attempt + 1, owner = NULL, lease_expires_at = NULL, updated_at = now() WHERE workload_hash = $1")
                .bind(workload_hash)
                .execute(&self.pool)
                .await?;
        }
        let _ = attempt;
        self.get(workload_hash).await
    }

    /// Fetch one intent.
    pub async fn get(&self, workload_hash: &str) -> Result<WorkloadIntent, sqlx::Error> {
        let row: Option<IntentRow> = sqlx::query_as(
            "SELECT workload_hash, repo_id::text, candidate_sha, test_identities, execution_config_hash, state, attempt, owner FROM verification_workload_intent WHERE workload_hash = $1",
        )
        .bind(workload_hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some((workload_hash, repo_id, candidate_sha, identities, config_hash, state, attempt, owner)) = row else {
            return Err(sqlx::Error::RowNotFound);
        };
        Ok(WorkloadIntent {
            workload_hash,
            repo_id,
            candidate_sha,
            test_identities: serde_json::from_value(identities).expect("stored identities are an array of strings"),
            execution_config_hash: config_hash,
            build_identity_hash: String::new(),
            state,
            attempt,
            owner,
            lease_expires_at: None,
        })
    }

    /// CAS state transition guarded by the fencing attempt: a holder whose
    /// attempt is stale (another takeover happened meanwhile) is refused.
    /// `from_states` is a fixed whitelist the caller selects from; the query
    /// is built only from those constants.
    pub async fn transition(&self, workload_hash: &str, from_states: &[&str], to: &str, fencing_attempt: i32) -> Result<bool, sqlx::Error> {
        const ALLOWED: &[&str] = &[
            "planned", "queued", "running", "succeeded", "failed", "cancelled", "timed_out", "lost", "unknown",
        ];
        if from_states.iter().any(|state| !ALLOWED.contains(state)) || !ALLOWED.contains(&to) {
            return Err(sqlx::Error::Configuration("unknown intent state".into()));
        }
        // `state = ANY($4)` keeps the query static: `from_states` is bound,
        // never interpolated, and the transition table is checked above.
        let query = sqlx::query(
            "UPDATE verification_workload_intent SET state = $1, updated_at = now() WHERE workload_hash = $2 AND attempt = $3 AND state = ANY($4)",
        )
        .bind(to)
        .bind(workload_hash)
        .bind(fencing_attempt)
        .bind(from_states);
        Ok(query.execute(&self.pool).await?.rows_affected() > 0)
    }

    /// Atomically reserve individual test identities for one workload
    /// (REQ-UVE-004). The transaction inserts every free identity at once;
    /// identities held by another workload (live lease) or awaiting
    /// reconciliation (expired foreign lease) are reported back, never taken
    /// silently.
    pub async fn reserve_identities(&self, workload_hash: &str, config_hash: &str, identities: &[String], lease_seconds: i64) -> Result<ReservationOutcome, sqlx::Error> {
        // Lease timestamps come from this process's own clock everywhere:
        // mixing Postgres `now()` with Rust comparisons broke on clock drift
        // between the database container and the host (found live).
        let now = chrono::Utc::now();
        let new_lease = now + chrono::Duration::seconds(lease_seconds);
        let mut tx = self.pool.begin().await?;
        let mut reserved = Vec::new();
        let mut held_elsewhere = Vec::new();
        let mut awaiting_reconciliation = Vec::new();
        for identity in sorted_identities(identities) {
            let existing: Option<ReservationRow> = sqlx::query_as(
                "SELECT workload_hash, lease_expires_at, state FROM verification_identity_reservation WHERE identity = $1 AND config_hash = $2 FOR UPDATE",
            )
            .bind(&identity)
            .bind(config_hash)
            .fetch_optional(&mut *tx)
            .await?;
            let kind = match &existing {
                None => "reserved",
                Some((holder, _, _)) if holder.as_deref() == Some(workload_hash) => "reserved",
                Some((holder, expires, state)) => {
                    let expired = expires.map(|at| at <= now).unwrap_or(true);
                    plan_identity(holder.as_deref(), state.as_deref().unwrap_or("reserved"), expired, workload_hash).0
                }
            };
            match kind {
                "reserved" => {
                    if existing.is_some() {
                        // Our own renewal, or the takeover of a foreign
                        // released (reconciled) row: the row is updated in
                        // place, the owner simply changes.
                        sqlx::query("UPDATE verification_identity_reservation SET workload_hash = $1, state = 'reserved', lease_expires_at = $2, updated_at = now() WHERE identity = $3 AND config_hash = $4")
                            .bind(workload_hash)
                            .bind(new_lease)
                            .bind(&identity)
                            .bind(config_hash)
                            .execute(&mut *tx)
                            .await?;
                    } else {
                        sqlx::query("INSERT INTO verification_identity_reservation (identity, config_hash, workload_hash, lease_expires_at) VALUES ($1, $2, $3, $4)")
                            .bind(&identity)
                            .bind(config_hash)
                            .bind(workload_hash)
                            .bind(new_lease)
                            .execute(&mut *tx)
                            .await?;
                    }
                    reserved.push(identity);
                }
                "held_elsewhere" => held_elsewhere.push(identity),
                _ => awaiting_reconciliation.push(identity),
            }
        }
        tx.commit().await?;
        Ok(ReservationOutcome { reserved, held_elsewhere, awaiting_reconciliation })
    }

    /// The reservation state of one identity under one execution config:
    /// `reserved`, `executed`, or `released`. `None` when the identity has no
    /// reservation for this config (REQ-UVE-006: distinguish a trusted
    /// executed result from a live lease held by another workload).
    pub async fn identity_reservation_state(
        &self,
        identity: &str,
        config_hash: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT state FROM verification_identity_reservation WHERE identity = $1 AND config_hash = $2",
        )
        .bind(identity)
        .bind(config_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(state,)| state))
    }

    /// Reconcile a foreign expired reservation after its actual execution
    /// state has been established (REQ-UVE-007): the fence advances, the
    /// reservation is released, and only then can it be re-reserved.
    pub async fn release_reconciled(&self, identity: &str, config_hash: &str, reconciled_workload: &str) -> Result<bool, sqlx::Error> {
        let now = chrono::Utc::now();
        let result = sqlx::query(
            "UPDATE verification_identity_reservation SET workload_hash = $1, state = 'released', updated_at = now() WHERE identity = $2 AND config_hash = $3 AND lease_expires_at <= $4",
        )
        .bind(reconciled_workload)
        .bind(identity)
        .bind(config_hash)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Mark identities executed by their owning workload (the reservation
    /// becomes a durable `executed` fact, no longer lease-bound).
    pub async fn mark_executed(&self, workload_hash: &str, config_hash: &str, identities: &[String]) -> Result<u64, sqlx::Error> {
        let mut rows = 0u64;
        for identity in sorted_identities(identities) {
            let far_future = chrono::Utc::now() + chrono::Duration::days(36500);
            rows += sqlx::query("UPDATE verification_identity_reservation SET state = 'executed', lease_expires_at = $4, updated_at = now() WHERE identity = $1 AND config_hash = $2 AND workload_hash = $3")
                .bind(&identity)
                .bind(config_hash)
                .bind(workload_hash)
                .bind(far_future)
                .execute(&self.pool)
                .await?
                .rows_affected();
        }
        Ok(rows)
    }
}

#[cfg(test)]
#[path = "verification_identity_tests.rs"]
mod verification_identity_tests;
