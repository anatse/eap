//! Evidence (evidence-graph, REQ-EVG-001): an immutable statement about a subject. The table and its immutability trigger are
//! `db/changelogs/0226-evidence.sql`; this module holds what reads and writes it.
//!
//! **The digest (EVG-D9)** is the sha256 of the canonical JSON of `{subject, predicate_type, predicate, produced_by}`: keys sorted at every
//! depth, no whitespace. `id`, `produced_at`, the repository and change references and `signature` are not part of it, so the same
//! statement has the same digest wherever and whenever it is made. The canonical form is written here by an explicit walk over the value and
//! does not lean on `serde_json`'s own object order: the workspace builds `serde_json` with `preserve_order` (through `crates/spec`), which
//! makes the default serialization depend on the order the producer inserted its keys. Numbers are written as `serde_json` holds them, so
//! `1` and `1.0` are different statements.

use common::{Error, RepoId, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgExecutor;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Commit,
    AgentRun,
}

impl SubjectKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SubjectKind::Commit => "commit",
            SubjectKind::AgentRun => "agent_run",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProducerKind {
    Execution,
    Human,
    ExternalSystem,
}

impl ProducerKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProducerKind::Execution => "execution",
            ProducerKind::Human => "human",
            ProducerKind::ExternalSystem => "external_system",
        }
    }
}

/// A statement to record. `repository_change_id` and `agent_task_id` are the links of EVG-D8: they may be missing, and a missing one is
/// not an error.
#[derive(Debug, Clone)]
pub struct NewEvidence {
    pub repo_id: RepoId,
    pub subject_kind: SubjectKind,
    pub subject_ref: String,
    pub predicate_type: String,
    pub predicate: Value,
    pub produced_by_kind: ProducerKind,
    pub produced_by_id: String,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub id: Uuid,
    pub digest: String,
    pub repo_id: Uuid,
    pub subject_kind: String,
    pub subject_ref: String,
    pub predicate_type: String,
    pub predicate: Value,
    pub produced_by_kind: String,
    pub produced_by_id: String,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub produced_at: chrono::DateTime<chrono::Utc>,
}

type EvidenceRow = (Uuid, String, Uuid, String, String, String, Value, String, String, Option<Uuid>, Option<Uuid>, chrono::DateTime<chrono::Utc>);

impl From<EvidenceRow> for Evidence {
    fn from(row: EvidenceRow) -> Self {
        let (id, digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id, produced_at) = row;
        Evidence { id, digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id, produced_at }
    }
}

/// The sha256 of the canonical JSON of one value (keys sorted at every depth, no whitespace), as 64 lowercase hex characters. The same
/// value has the same hash whatever the insertion order of its keys, which `serde_json::to_vec` does not give under `preserve_order`.
pub fn canonical_json_sha256(value: &Value) -> String {
    let mut canonical = String::new();
    write_canonical(value, &mut canonical);
    Sha256::digest(canonical.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The digest of a statement, as 64 lowercase hex characters (EVG-D9).
pub fn canonical_digest(subject_kind: SubjectKind, subject_ref: &str, predicate_type: &str, predicate: &Value, produced_by_kind: ProducerKind, produced_by_id: &str) -> String {
    let mut canonical = String::new();
    // The four parts are written in sorted key order by hand: `predicate`, `predicate_type`, `produced_by`, `subject`.
    canonical.push_str("{\"predicate\":");
    write_canonical(predicate, &mut canonical);
    canonical.push_str(",\"predicate_type\":");
    write_string(predicate_type, &mut canonical);
    canonical.push_str(",\"produced_by\":{\"id\":");
    write_string(produced_by_id, &mut canonical);
    canonical.push_str(",\"kind\":");
    write_string(produced_by_kind.as_str(), &mut canonical);
    canonical.push_str("},\"subject\":{\"kind\":");
    write_string(subject_kind.as_str(), &mut canonical);
    canonical.push_str(",\"ref\":");
    write_string(subject_ref, &mut canonical);
    canonical.push_str("}}");
    Sha256::digest(canonical.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn write_string(text: &str, out: &mut String) {
    out.push_str(&Value::String(text.to_owned()).to_string());
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (index, (key, inner)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_canonical(inner, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, inner) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(inner, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// Records one statement as a new row and returns it. A repeated statement is a new row, never a change of an earlier one. It takes an
/// executor, so a producer can write it in the transaction of the thing it reports.
///
/// A statement about a commit also writes an [`crate::outbox::EVIDENCE_RECORDED_TOPIC`] event in the same statement, so the event exists
/// exactly when the row does and every producer emits it without knowing about it (`evidence-gated-transitions`: a transition waiting
/// for `requires` is decided again when its Evidence arrives). The wake-up `NOTIFY` is delivered only after commit.
pub async fn record<'e>(executor: impl PgExecutor<'e>, new: &NewEvidence) -> Result<Evidence> {
    if !new.predicate.is_object() {
        return Err(Error::InvalidInput("an evidence predicate must be a JSON object".into()));
    }
    let digest = canonical_digest(new.subject_kind, &new.subject_ref, &new.predicate_type, &new.predicate, new.produced_by_kind, &new.produced_by_id);
    let row: EvidenceRow = sqlx::query_as(
        "WITH recorded AS ( \
            INSERT INTO evidence (digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id) \
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
            RETURNING id, digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id, produced_at \
         ), announced AS ( \
            INSERT INTO outbox (repo_id, topic, event_key, payload) \
            SELECT repo_id, $11, subject_ref, jsonb_build_object('repo_id', repo_id::text, 'evidence_id', id::text, 'sha', subject_ref) \
              FROM recorded WHERE subject_kind = 'commit' \
            RETURNING repo_id \
         ), woken AS (SELECT count(pg_notify($12, repo_id::text)) AS n FROM announced) \
         SELECT recorded.id, recorded.digest, recorded.repo_id, recorded.subject_kind, recorded.subject_ref, recorded.predicate_type, recorded.predicate, \
                recorded.produced_by_kind, recorded.produced_by_id, recorded.repository_change_id, recorded.agent_task_id, recorded.produced_at \
           FROM recorded CROSS JOIN woken",
    )
    .bind(&digest)
    .bind(new.repo_id.as_uuid())
    .bind(new.subject_kind.as_str())
    .bind(&new.subject_ref)
    .bind(&new.predicate_type)
    .bind(&new.predicate)
    .bind(new.produced_by_kind.as_str())
    .bind(&new.produced_by_id)
    .bind(new.repository_change_id)
    .bind(new.agent_task_id)
    .bind(crate::outbox::EVIDENCE_RECORDED_TOPIC)
    .bind(crate::outbox::OUTBOX_NOTIFY_CHANNEL)
    .fetch_one(executor)
    .await
    .map_err(|error| Error::Other(format!("evidence persistence failed: {error}")))?;
    Ok(row.into())
}

/// The change and the task that an agent commit belongs to, if the platform recorded one (EVG-D8): the latest provenance row of the commit
/// that carries a link. A commit nobody recorded, such as one pushed by a person, has none, and its evidence is still written without them.
pub async fn links_of_commit<'e>(executor: impl PgExecutor<'e>, repo_id: RepoId, sha: &str) -> Result<(Option<Uuid>, Option<Uuid>)> {
    let links: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT repository_change_id, agent_task_id FROM agent_provenance \
         WHERE repo_id = $1 AND commit_sha = $2 AND repository_change_id IS NOT NULL ORDER BY created_at DESC LIMIT 1",
    )
    .bind(repo_id.as_uuid())
    .bind(sha)
    .fetch_optional(executor)
    .await
    .map_err(|error| Error::Other(format!("evidence persistence failed: {error}")))?;
    Ok(links.unwrap_or((None, None)))
}

/// What a run said when it reached a terminal status (REQ-EVG-003).
pub struct AgentReport<'a> {
    pub repo_id: RepoId,
    pub run_id: Uuid,
    /// The principal that ran it: the one who reported.
    pub subject: &'a str,
    pub status: &'a str,
    pub outcome: Option<&'a str>,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
}

/// Records the report of a run that reached a terminal status: the subject is the run, not a commit, and the statement is what the
/// agent said about itself, so it confirms no check, build or execution. The caller calls it once, in the transaction of the status
/// change; a terminal run has no way back, so there is one for each run.
pub async fn record_agent_reported<'e>(executor: impl PgExecutor<'e>, report: &AgentReport<'_>) -> Result<Evidence> {
    record(
        executor,
        &NewEvidence {
            repo_id: report.repo_id,
            subject_kind: SubjectKind::AgentRun,
            subject_ref: report.run_id.to_string(),
            predicate_type: "agent.reported".to_string(),
            // The outcome is optional on a run, so the status that ended it is kept beside it: a failed run that named no outcome still
            // says that it failed.
            predicate: serde_json::json!({ "outcome": report.outcome, "status": report.status }),
            produced_by_kind: ProducerKind::ExternalSystem,
            produced_by_id: report.subject.to_string(),
            repository_change_id: report.repository_change_id,
            agent_task_id: report.agent_task_id,
        },
    )
    .await
}

/// What to read back. A missing filter does not narrow; the repository always does.
#[derive(Debug, Clone, Default)]
pub struct EvidenceFilter {
    /// A commit: matches the statements whose subject is that commit, with or without a change behind them.
    pub sha: Option<String>,
    pub repository_change_id: Option<Uuid>,
    pub predicate_type: Option<String>,
    pub limit: i64,
}

/// The evidence of one repository, newest first. The repository is part of the query, so another repository's statements cannot appear.
pub async fn list<'e>(executor: impl PgExecutor<'e>, repo_id: RepoId, filter: &EvidenceFilter) -> Result<Vec<Evidence>> {
    let rows: Vec<EvidenceRow> = sqlx::query_as(
        "SELECT id, digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id, produced_at \
         FROM evidence WHERE repo_id = $1 \
           AND ($2::text IS NULL OR (subject_kind = 'commit' AND subject_ref = $2)) \
           AND ($3::uuid IS NULL OR repository_change_id = $3) \
           AND ($4::text IS NULL OR predicate_type = $4) \
         ORDER BY produced_at DESC, id DESC LIMIT $5",
    )
    .bind(repo_id.as_uuid())
    .bind(&filter.sha)
    .bind(filter.repository_change_id)
    .bind(&filter.predicate_type)
    .bind(filter.limit)
    .fetch_all(executor)
    .await
    .map_err(|error| Error::Other(format!("evidence persistence failed: {error}")))?;
    Ok(rows.into_iter().map(Evidence::from).collect())
}

/// Every statement about any of `shas`, oldest first, whoever wrote it and whatever change it names: a check on a commit is about the
/// commit. Unlike [`list`] there is no limit, because a reader that decides by the last statement per question (the transition gate of
/// `evidence-gated-transitions`) must not lose a statement to a page boundary.
pub async fn list_for_commits<'e>(executor: impl PgExecutor<'e>, repo_id: RepoId, shas: &[String]) -> Result<Vec<Evidence>> {
    let rows: Vec<EvidenceRow> = sqlx::query_as(
        "SELECT id, digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id, produced_at \
         FROM evidence WHERE repo_id = $1 AND subject_kind = 'commit' AND subject_ref = ANY($2) \
         ORDER BY produced_at, id",
    )
    .bind(repo_id.as_uuid())
    .bind(shas)
    .fetch_all(executor)
    .await
    .map_err(|error| Error::Other(format!("evidence persistence failed: {error}")))?;
    Ok(rows.into_iter().map(Evidence::from).collect())
}

/// A question that a statement answers yes to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Satisfied {
    /// The check `context` passed on the commit that is the subject.
    CheckPassed { context: String },
    /// The validation execution passed on the commit that is the subject.
    ValidationPassed { implementation_sha: String },
    /// A Dev verification of the commit that is the subject succeeded and the stand ran the versions that were asked for.
    DevVerified { commit: String },
    /// `reviewer`, a person, approved the commit that is the subject. One reviewer's word is not the whole question: whether it still
    /// stands, and whether anyone asks for changes, is for the caller to read from the order and the reviewers of the rows.
    ReviewApproved { reviewer: String },
}

/// The statement types the platform produces. `satisfies` below is the only place that says which of them is proof; a type outside this
/// list closes nothing, and a scenario that names one is a typo, not a fact (`lifecycle-test`, REQ-LCT-001).
pub const KNOWN_PREDICATE_TYPES: [&str; 7] = ["agent.reported", "check.completed", "validation.completed", "dev_verification.completed", "review.submitted", "spec.approved", "human.accepted"];

/// The questions that one statement closes (EVG-D7, REQ-EVG-003). This is the only place that says which statements are proof and
/// which are only a message: `agent.reported` closes nothing whatever its outcome says, and so does every statement whose type or
/// subject is not one the platform produces for the question. One row answers for itself only: a later row for the same check may say
/// the opposite, and which one is current is for the caller to read from the order of the rows.
pub fn satisfies(evidence: &Evidence) -> Vec<Satisfied> {
    if evidence.subject_kind != SubjectKind::Commit.as_str() {
        return Vec::new();
    }
    match evidence.predicate_type.as_str() {
        "check.completed" if evidence.predicate["conclusion"] == "success" => {
            evidence.predicate["context"].as_str().map(|context| vec![Satisfied::CheckPassed { context: context.to_owned() }]).unwrap_or_default()
        }
        "validation.completed" if evidence.predicate["status"] == "succeeded" => vec![Satisfied::ValidationPassed { implementation_sha: evidence.subject_ref.clone() }],
        // EVP-D3: a verification that ended `succeeded` is not yet a verified stand; the versions the stand reported must be the ones asked for.
        "dev_verification.completed" if evidence.predicate["status"] == "succeeded" && evidence.predicate["versions_match"] == true => {
            vec![Satisfied::DevVerified { commit: evidence.subject_ref.clone() }]
        }
        // EVP-D4: only a person's approval is proof; an agent's approval and any request for changes close nothing by themselves.
        "review.submitted" if evidence.predicate["state"] == "approved" && evidence.predicate["author_kind"] == "human" => {
            evidence.predicate["reviewer"].as_str().map(|reviewer| vec![Satisfied::ReviewApproved { reviewer: reviewer.to_owned() }]).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::RepoId;
    use uuid::Uuid;

    fn digest_of(predicate: &Value) -> String {
        canonical_digest(SubjectKind::Commit, &"b".repeat(40), "check.completed", predicate, ProducerKind::ExternalSystem, "jenkins")
    }

    fn statement(predicate: Value) -> NewEvidence {
        NewEvidence {
            repo_id: RepoId::generate(),
            subject_kind: SubjectKind::Commit,
            subject_ref: "b".repeat(40),
            predicate_type: "check.completed".into(),
            predicate,
            produced_by_kind: ProducerKind::ExternalSystem,
            produced_by_id: "jenkins".into(),
            repository_change_id: None,
            agent_task_id: None,
        }
    }

    /// The vector was computed outside Rust, from the canonical form written out by hand, so the test pins the formula and not the code.
    #[test]
    fn the_digest_of_a_known_statement_is_the_pinned_one() {
        let predicate: Value = serde_json::from_str(r#"{"context":"ci/test","conclusion":"success","detail":{"b":1,"a":[{"y":true,"x":null}],"é":"\"q\"\n"}}"#).unwrap();
        assert_eq!(digest_of(&predicate), "e12e7354eaf72d55f4f63c2e51b23bdccf9ff86547699d1ec70e2258c0aeb7e4");
    }

    #[test]
    fn the_order_of_the_keys_of_a_body_does_not_change_the_digest() {
        let one: Value = serde_json::from_str(r#"{"context":"ci/test","conclusion":"success","detail":{"a":1,"b":[{"x":1,"y":2}]}}"#).unwrap();
        let other: Value = serde_json::from_str(r#"{"detail":{"b":[{"y":2,"x":1}],"a":1},"conclusion":"success","context":"ci/test"}"#).unwrap();
        // `serde_json` keeps the order of insertion here (`preserve_order`), so the default serialization of the two bodies differs: if it
        // did not, this test would prove nothing about the canonical form.
        assert_ne!(one.to_string(), other.to_string(), "the two bodies must differ in key order as `serde_json` holds them");
        assert_eq!(digest_of(&one), digest_of(&other));
    }

    #[test]
    fn every_part_of_the_statement_changes_the_digest() {
        let predicate: Value = serde_json::json!({"context": "ci/test", "conclusion": "success"});
        let base = digest_of(&predicate);
        assert_eq!(base.len(), 64);
        assert_ne!(base, digest_of(&serde_json::json!({"context": "ci/test", "conclusion": "failure"})), "the predicate");
        assert_ne!(base, canonical_digest(SubjectKind::AgentRun, &"b".repeat(40), "check.completed", &predicate, ProducerKind::ExternalSystem, "jenkins"), "the subject kind");
        assert_ne!(base, canonical_digest(SubjectKind::Commit, &"c".repeat(40), "check.completed", &predicate, ProducerKind::ExternalSystem, "jenkins"), "the subject ref");
        assert_ne!(base, canonical_digest(SubjectKind::Commit, &"b".repeat(40), "validation.completed", &predicate, ProducerKind::ExternalSystem, "jenkins"), "the predicate type");
        assert_ne!(base, canonical_digest(SubjectKind::Commit, &"b".repeat(40), "check.completed", &predicate, ProducerKind::Human, "jenkins"), "the producer kind");
        assert_ne!(base, canonical_digest(SubjectKind::Commit, &"b".repeat(40), "check.completed", &predicate, ProducerKind::ExternalSystem, "other"), "the producer id");
    }

    #[tokio::test]
    async fn a_recorded_statement_keeps_its_digest_and_a_repeat_is_a_new_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo, _) = seeded(&pool).await;
        let mut first = statement(serde_json::from_str(r#"{"context":"ci/test","conclusion":"success"}"#).unwrap());
        first.repo_id = repo;
        let mut second = first.clone();
        second.predicate = serde_json::from_str(r#"{"conclusion":"success","context":"ci/test"}"#).unwrap();
        let (one, two) = (record(&pool, &first).await.unwrap(), record(&pool, &second).await.unwrap());
        assert_ne!(one.id, two.id, "a repeat is a new row");
        assert_eq!(one.digest, two.digest, "the same statement has the same digest, whatever the key order");
        assert_eq!(one.repo_id, repo.as_uuid());
        assert_eq!((one.repository_change_id, one.agent_task_id), (None, None));
        // What the database stores re-derives to the stored digest: the digest can be checked from the row alone, although jsonb stores its
        // own key order.
        let stored: Evidence = sqlx::query_as::<_, EvidenceRow>(
            "SELECT id, digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id, repository_change_id, agent_task_id, produced_at FROM evidence WHERE id = $1",
        )
        .bind(two.id)
        .fetch_one(&pool)
        .await
        .unwrap()
        .into();
        assert_eq!(stored.digest, digest_of(&stored.predicate));
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(repo.as_uuid()).execute(&pool).await.unwrap();
    }

    fn stored(subject_kind: &str, predicate_type: &str, predicate: Value) -> Evidence {
        Evidence {
            id: Uuid::new_v4(),
            digest: "0".repeat(64),
            repo_id: Uuid::new_v4(),
            subject_kind: subject_kind.to_string(),
            subject_ref: "b".repeat(40),
            predicate_type: predicate_type.to_string(),
            predicate,
            produced_by_kind: "external_system".to_string(),
            produced_by_id: "x".to_string(),
            repository_change_id: None,
            agent_task_id: None,
            produced_at: chrono::Utc::now(),
        }
    }

    /// EVG-D7: a passed check and a succeeded execution close their question; nothing else does, and what an agent says never does.
    #[test]
    fn only_a_passed_check_and_a_succeeded_validation_close_a_question() {
        let check = |conclusion: &str| stored("commit", "check.completed", serde_json::json!({ "context": "ci/test", "conclusion": conclusion }));
        assert_eq!(satisfies(&check("success")), vec![Satisfied::CheckPassed { context: "ci/test".into() }]);
        for conclusion in ["failure", "neutral", "cancelled", "timed_out", "action_required", "stale"] {
            assert!(satisfies(&check(conclusion)).is_empty(), "{conclusion}");
        }
        let validation = |status: &str| stored("commit", "validation.completed", serde_json::json!({ "status": status, "manifest_sha256": "a".repeat(64) }));
        assert_eq!(satisfies(&validation("succeeded")), vec![Satisfied::ValidationPassed { implementation_sha: "b".repeat(40) }]);
        for status in ["failed", "cancelled", "timed_out"] {
            assert!(satisfies(&validation(status)).is_empty(), "{status}");
        }
        // What the agent reported closes nothing, however it is worded.
        for outcome in ["verified", "completed", "success", "tests pass"] {
            let reported = stored("agent_run", "agent.reported", serde_json::json!({ "outcome": outcome, "status": "completed" }));
            assert!(satisfies(&reported).is_empty(), "{outcome}");
        }
        // A statement of a type the platform produces, on a subject it does not produce it for, closes nothing either.
        assert!(satisfies(&stored("agent_run", "check.completed", serde_json::json!({ "context": "ci/test", "conclusion": "success" }))).is_empty());
        assert!(satisfies(&stored("commit", "agent.reported", serde_json::json!({ "outcome": "success", "conclusion": "success", "status": "succeeded" }))).is_empty());
        assert!(satisfies(&stored("commit", "check.completed", serde_json::json!({ "conclusion": "success" }))).is_empty(), "a check without its context closes no named question");
    }

    /// evidence-producers EVP-D3, EVP-D4: a Dev verification closes its question only when it succeeded with matching versions, and a
    /// review decision only when a person approved; what an agent says, and what the platform says about another subject, never does.
    #[test]
    fn a_verified_stand_and_a_human_approval_close_their_questions_and_nothing_else_does() {
        let dev = |status: &str, versions_match: serde_json::Value| stored("commit", "dev_verification.completed", serde_json::json!({ "status": status, "versions_match": versions_match }));
        assert_eq!(satisfies(&dev("succeeded", serde_json::json!(true))), vec![Satisfied::DevVerified { commit: "b".repeat(40) }]);
        for (status, versions_match) in [("succeeded", serde_json::json!(false)), ("succeeded", serde_json::Value::Null), ("contaminated", serde_json::json!(true)), ("failed", serde_json::json!(false)), ("unknown", serde_json::json!(false))] {
            assert!(satisfies(&dev(status, versions_match.clone())).is_empty(), "{status}/{versions_match}");
        }
        let review = |state: &str, author_kind: &str| stored("commit", "review.submitted", serde_json::json!({ "state": state, "author_kind": author_kind, "reviewer": "bob" }));
        assert_eq!(satisfies(&review("approved", "human")), vec![Satisfied::ReviewApproved { reviewer: "bob".into() }]);
        assert!(satisfies(&review("approved", "agent")).is_empty(), "an agent's approval closes nothing");
        assert!(satisfies(&review("changes_requested", "human")).is_empty());
        assert!(satisfies(&stored("commit", "review.submitted", serde_json::json!({ "state": "approved", "author_kind": "human" }))).is_empty(), "an approval nobody signed closes nothing");
        assert!(satisfies(&stored("agent_run", "review.submitted", serde_json::json!({ "state": "approved", "author_kind": "human", "reviewer": "bob" }))).is_empty());
        assert!(satisfies(&stored("agent_run", "dev_verification.completed", serde_json::json!({ "status": "succeeded", "versions_match": true }))).is_empty());
    }

    #[tokio::test]
    async fn reading_filters_by_commit_change_and_type_newest_first_and_stays_in_its_repository() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo, _) = seeded(&pool).await;
        let (other_repo, _) = seeded(&pool).await;
        let change = Uuid::new_v4();
        let at = |sha: &str, predicate_type: &str, change: Option<Uuid>, repo_id: RepoId| NewEvidence {
            subject_ref: sha.to_string(),
            predicate_type: predicate_type.to_string(),
            repository_change_id: change,
            ..NewEvidence { repo_id, ..statement(serde_json::json!({ "context": "ci/test", "conclusion": "success" })) }
        };
        let (sha_a, sha_b) = ("a".repeat(40), "c".repeat(40));
        for new in [at(&sha_a, "check.completed", None, repo), at(&sha_a, "validation.completed", Some(change), repo), at(&sha_b, "check.completed", Some(change), repo), at(&sha_a, "check.completed", None, other_repo)] {
            record(&pool, &new).await.unwrap();
        }
        let list_with = |filter: EvidenceFilter| {
            let pool = pool.clone();
            async move { list(&pool, repo, &EvidenceFilter { limit: if filter.limit == 0 { 50 } else { filter.limit }, ..filter }).await.unwrap() }
        };
        let by_sha = list_with(EvidenceFilter { sha: Some(sha_a.clone()), ..Default::default() }).await;
        assert_eq!(by_sha.iter().map(|e| e.predicate_type.as_str()).collect::<Vec<_>>(), ["validation.completed", "check.completed"], "newest first, and only this repository's rows");
        assert!(by_sha.iter().all(|e| e.repo_id == repo.as_uuid() && e.subject_ref == sha_a));
        assert!(by_sha.iter().any(|e| e.repository_change_id.is_none()), "a statement with no change behind it is found by its commit");
        let by_change = list_with(EvidenceFilter { repository_change_id: Some(change), ..Default::default() }).await;
        assert_eq!(by_change.len(), 2);
        assert!(by_change.iter().all(|e| e.repository_change_id == Some(change)), "the change filter does not return the unlinked check");
        assert_eq!(list_with(EvidenceFilter { predicate_type: Some("validation.completed".into()), ..Default::default() }).await.len(), 1);
        assert_eq!(list_with(EvidenceFilter { limit: 2, ..Default::default() }).await.len(), 2, "the limit applies");
    }

    #[tokio::test]
    async fn a_body_that_is_not_an_object_is_refused_before_the_database() {
        let pool = test_support::ephemeral_db_pool().await;
        let error = record(&pool, &statement(serde_json::json!([1]))).await.expect_err("an array is not a body");
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
    }

    /// One row in a real repository of the shared ephemeral database, whose schema `test_support` builds from the migration files.
    async fn seeded(pool: &sqlx::PgPool) -> (RepoId, Uuid) {
        let repo = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, '/tmp/unused')").bind(repo.as_uuid()).bind(format!("evidence-{repo}")).execute(pool).await.unwrap();
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO evidence (digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id) \
             VALUES ($1, $2, 'commit', $3, 'check.completed', '{\"context\":\"ci/test\",\"conclusion\":\"success\"}'::jsonb, 'external_system', 'jenkins') RETURNING id",
        )
        .bind("a".repeat(64))
        .bind(repo.as_uuid())
        .bind("b".repeat(40))
        .fetch_one(pool)
        .await
        .unwrap();
        (repo, id)
    }

    async fn insert(pool: &sqlx::PgPool, repo: RepoId, digest: &str, kind: &str, predicate: &str) -> std::result::Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
        sqlx::query(
            "INSERT INTO evidence (digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id) \
             VALUES ($1, $2, $3, 'x', 'check.completed', $4::jsonb, 'execution', 'run')",
        )
        .bind(digest)
        .bind(repo.as_uuid())
        .bind(kind)
        .bind(predicate)
        .execute(pool)
        .await
    }

    #[tokio::test]
    async fn an_evidence_row_cannot_be_updated_or_deleted() {
        let pool = test_support::ephemeral_db_pool().await;
        let (_repo, id) = seeded(&pool).await;
        for statement in [
            "UPDATE evidence SET predicate = '{\"context\":\"ci/test\",\"conclusion\":\"failure\"}'::jsonb WHERE id = $1",
            "UPDATE evidence SET digest = repeat('c', 64) WHERE id = $1",
            "UPDATE evidence SET signature = '\\x00'::bytea WHERE id = $1",
            "DELETE FROM evidence WHERE id = $1",
        ] {
            let error = sqlx::query(statement).bind(id).execute(&pool).await.expect_err(&format!("the database accepted: {statement}"));
            assert!(error.to_string().contains("evidence is immutable"), "{statement}: {error}");
        }
        let (predicate, digest): (serde_json::Value, String) = sqlx::query_as("SELECT predicate, digest FROM evidence WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(predicate["conclusion"], "success", "a refused statement changed nothing");
        assert_eq!(digest, "a".repeat(64));
    }

    /// The trigger refuses every delete of a row, and the deletion of a repository deletes its evidence: the two must hold together.
    #[tokio::test]
    async fn deleting_a_repository_takes_its_evidence_with_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo, id) = seeded(&pool).await;
        let (other_repo, other_id) = seeded(&pool).await;
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(repo.as_uuid()).execute(&pool).await.expect("a repository with evidence can be deleted");
        let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM evidence WHERE id = ANY($1)").bind(vec![id, other_id]).fetch_all(&pool).await.unwrap();
        assert_eq!(left, vec![other_id], "only the evidence of the deleted repository is gone");
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(other_repo.as_uuid()).execute(&pool).await.unwrap();
    }

    #[tokio::test]
    async fn a_row_of_the_wrong_shape_is_refused_and_the_signature_may_be_empty() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo, id) = seeded(&pool).await;
        let signature: Option<Vec<u8>> = sqlx::query_scalar("SELECT signature FROM evidence WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(signature, None, "nothing writes the signature (EVG-D5)");
        let good = "d".repeat(64);
        assert!(insert(&pool, repo, &good, "commit", "{}").await.is_ok());
        assert!(insert(&pool, repo, "not-a-digest", "commit", "{}").await.is_err(), "a digest is 64 lowercase hex characters");
        assert!(insert(&pool, repo, &good, "branch", "{}").await.is_err(), "the subject kinds are a closed list");
        assert!(insert(&pool, repo, &good, "commit", "[1]").await.is_err(), "a body is a JSON object");
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(repo.as_uuid()).execute(&pool).await.unwrap();
    }
}
