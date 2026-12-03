//! Domain events published to the event bus (`ARCHITECTURE.md` §4.2 —
//! Kafka protocol, Redpanda by default). Phase 0 (P0-5) shipped
//! `RepositoryUpdated`, published once per updated ref that a repo's
//! `post-receive` hook reports back to us. P1-6 adds `PolicyChanged`
//! (`ARCHITECTURE.md` §4.4a) — the signal every node's authorization cache
//! (`apps/server/src/policy_relay.rs`) listens for. P1-11 adds
//! `SecretDecrypted` (§4.10) — published by
//! `apps/server/src/secrets_audit.rs`'s `KafkaAuditSink`, the real
//! implementation of `secrets::SecretAuditSink` wired into
//! `KmsEnvelopeSecretStore`. No consumer exists yet for it, same as
//! `PolicyChanged` shipped ahead of `policy_relay`/P1-12's DLQ wrapper —
//! P1-13's audit service is the intended eventual consumer.
//!
//! `NF-18` adds `MergeRequestOpened`/`MergeRequestUpdated`/
//! `ReviewSubmitted`/`CheckRunCompleted`, all published via
//! `outbox::record_event` (`NF-17`) from `apps/server::merge_requests`/
//! `check_runs` — never a direct synchronous `producer.send` from a
//! handler, which is exactly the dual-write bug PFIX-4 Finding 3 already
//! fixed once (see `outbox.rs`'s own module doc). Riding the same
//! `ALL_DOMAIN_EVENT_TOPICS` list gets each one Kafka topic provisioning
//! and `audit_event` row coverage for free via `audit`'s own
//! completeness test — no new audit-side code needed per event.

use rdkafka::admin::{AdminClient, AdminOptions, NewTopic, TopicReplication};
use rdkafka::message::OwnedHeaders;
use rdkafka::producer::{FutureProducer, FutureRecord};
use rdkafka::ClientConfig;
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;
use std::time::Duration;

pub const REPOSITORY_UPDATED_TOPIC: &str = metadata::outbox::REPOSITORY_UPDATED_TOPIC;
/// P1-6. One partition, like `REPOSITORY_UPDATED_TOPIC` — a
/// cache-invalidation signal has no per-key ordering requirement to
/// preserve (unlike ref updates, which do matter per-repo), but it must
/// never reorder relative to *itself* across nodes, and Kafka only
/// guarantees ordering within a partition, so a single one is the simplest
/// way to get that for free rather than reasoning about partition
/// assignment for a low-volume control-plane topic.
pub const POLICY_CHANGED_TOPIC: &str = "policy-changed";
/// P1-11. One partition, same reasoning as `POLICY_CHANGED_TOPIC`: an
/// audit-trail signal needs no per-key ordering to preserve, only "never
/// reorders relative to itself" — the audit consumer (P1-13) will care
/// about completeness, not ordering across different secrets.
pub const SECRET_DECRYPTED_TOPIC: &str = "secret-decrypted";
/// `NF-18`. Keyed by `mr_id` (see `MergeRequestOpened`/`MergeRequestUpdated`
/// below) — real per-MR ordering matters to a future consumer the way a
/// repo's ref updates already do, so this gets its own topic rather than
/// reusing `REPOSITORY_UPDATED_TOPIC`.
pub const MERGE_REQUEST_OPENED_TOPIC: &str = "merge-request-opened";
/// `NF-18`. Every state-changing transition after creation — title/
/// description edits, `mark_ready`, `close`, `merge` — publishes here,
/// not a separate topic per transition kind: a consumer that cares about
/// "this MR changed" (search reindexing, a notification service) wants
/// one topic to watch, not N; `payload.status` carries which state it
/// landed in.
pub const MERGE_REQUEST_UPDATED_TOPIC: &str = "merge-request-updated";
/// `NF-18`. Keyed by `mr_id`, same reasoning as the two topics above.
pub const REVIEW_SUBMITTED_TOPIC: &str = "review-submitted";
pub const PRODUCT_PROCESS_HUMAN_GATE_TOPIC: &str = "product-process-human-gate";
/// `evidence-gated-transitions`: a dispatch topic like the one above, written by `metadata::evidence::record` for every statement
/// about a commit; `product_process_evidence` decides again the transitions that wait for it.
pub const EVIDENCE_RECORDED_TOPIC: &str = metadata::outbox::EVIDENCE_RECORDED_TOPIC;
/// `agent-task-orchestration` task 3.2 (design.md, Развилка 8): a
/// dedicated, narrow topic for exactly "this MR just became ready for
/// review" — not a filter over `MERGE_REQUEST_UPDATED_TOPIC`'s own
/// `payload.status`, which also carries title/description edits, close,
/// and merge. A reviewer worker subscribed to the wide topic would have
/// to know that internal shape and reliably tell `mark_ready` apart from
/// everything else it publishes; a dedicated topic makes that
/// distinction the platform's job, once, rather than every subscriber's.
/// Published from `mark_ready` alongside `MERGE_REQUEST_UPDATED_TOPIC`,
/// not instead of it.
pub const REVIEW_REQUESTED_TOPIC: &str = "review-requested";
/// `NF-18`. Only published when a check run reaches `status = completed`
/// (`queued`/`in_progress` are not terminal, nothing downstream needs to
/// react to them yet) — keyed by `repo_id` since a consumer reacting to
/// CI outcomes (`NF-24`'s automatic triggering, eventually) cares about
/// per-repo ordering, not per-commit.
pub const CHECK_RUN_COMPLETED_TOPIC: &str = "check-run-completed";
/// `NF-19`. Published by `mcp_audit::KafkaMcpAuditPublisher` (the real
/// implementation of `metadata::McpAuditPublisher`) once per real MCP
/// tool call that already carries a `repo_id` — keyed by `resource_ref`,
/// matching the other per-resource topics above; per-repo ordering isn't
/// a real requirement here (an audit trail cares about completeness, same
/// reasoning `SECRET_DECRYPTED_TOPIC` already gives), but a per-resource
/// key still gives a human something to grep an audit UI for.
pub const MCP_TOOL_CALL_TOPIC: &str = "mcp-tool-call";
/// task-webhooks (REQ-TWH-002). Published from
/// `apps/server::agent_tasks`'s own claim/release/complete/cancel
/// handlers and, independently, from `crates/agentgw`'s MCP
/// `claim_task`/`release_task`/`complete_task` tools -- `agentgw` cannot
/// depend on this crate (a library depending on a bin-only crate; see
/// `TaskTrackerConnector`'s own doc for the identical constraint), so
/// each path builds and inserts its own outbox row for the same logical
/// event, the same shape `MERGE_REQUEST_OPENED_TOPIC` already accepts
/// from its own MCP-side publisher. Keyed by `task_id` -- a consumer
/// (this crate's own `webhooks::spawn_consumer`) cares about one task's
/// own transition history, not cross-task ordering.
pub const TASK_STATUS_CHANGED_TOPIC: &str = "task-status-changed";

/// `agent-work-continuity` 2.2. Published transactionally with a successful
/// checkpoint resume. The controller uses the three identifiers to resolve
/// fresh credentials and the selected worker profile through the platform;
/// no grant token or workspace contents are carried over Kafka.
pub const AGENT_CHECKPOINT_RECOVERY_TOPIC: &str = "agent-checkpoint-recovery";

/// `model-provider-admin` (REQ-MPA-002). One provider, deployment or runtime
/// created, versioned or refused (`denied`) for an administrator. Keyed and
/// partitioned by organization: the catalog is organization-scoped, and the
/// outbox's first column is only a partition key, not a repository foreign key.
pub const MODEL_CATALOG_CHANGED_TOPIC: &str = "model-catalog-changed";

/// `NF-37`. Published once a repository's `repository` row (and every
/// row that cascades from it via `ON DELETE CASCADE`) is gone from
/// Postgres — the signal `search_indexer`/`code_search_indexer` need to
/// delete that repo's own tantivy documents, since neither index is a
/// Postgres table a `DELETE` cascade can ever reach. Keyed by `repo_id`,
/// same reasoning as every other per-repository topic above.
pub const REPOSITORY_DELETED_TOPIC: &str = "repository-deleted";

/// `agent-task-orchestration` task 3.3. Published from `apps/server::
/// commit_comments::create_comment` (a commit-anchored comment) and
/// `apps/server::merge_requests::create_mr_comment` (an MR-anchored
/// one) alike -- both post through the same `commit_comment` row shape,
/// so one publisher covers both REST call sites -- and, independently,
/// from `crates/agentgw`'s MCP `post_comment` tool, same crate-boundary
/// reason `TaskStatusChanged`'s own doc gives. Keyed by the comment's
/// own id: unlike `push`/`task-status-changed`/`review-requested`,
/// which have no single natural row to key on and so compose a
/// dedup key from several fields, a comment already has one real,
/// unique primary key per occurrence.
pub const COMMENT_POSTED_TOPIC: &str = "comment-posted";

/// P1-13: the single source of truth for "every domain event topic that
/// exists" — used both by [`EventProducer::new`] (topic provisioning) and
/// by `audit::spawn_consumer` (subscription list), so the two can't
/// silently drift apart the way two independently hand-typed lists did
/// before Finding 6's `GATED_ROUTES` fix (2026-07-29 review). This is the
/// completeness gate's actual mechanism: `audit`'s own completeness test
/// asserts every topic named here produces an `audit_event` row, so a
/// topic added here with no working audit handler fails a test, and a
/// topic *never* added here is the one gap this list structurally cannot
/// catch (same honest limit `GATED_ROUTES`'s own doc names) — adding a
/// new domain event topic and forgetting to list it here is a mistake
/// this mechanism cannot see, only a mistake in *using* an already-listed
/// topic.
pub const ALL_DOMAIN_EVENT_TOPICS: &[&str] = &[
    REPOSITORY_UPDATED_TOPIC,
    POLICY_CHANGED_TOPIC,
    SECRET_DECRYPTED_TOPIC,
    MERGE_REQUEST_OPENED_TOPIC,
    MERGE_REQUEST_UPDATED_TOPIC,
    REVIEW_SUBMITTED_TOPIC,
    REVIEW_REQUESTED_TOPIC,
    CHECK_RUN_COMPLETED_TOPIC,
    MCP_TOOL_CALL_TOPIC,
    TASK_STATUS_CHANGED_TOPIC,
    REPOSITORY_DELETED_TOPIC,
    COMMENT_POSTED_TOPIC,
    AGENT_CHECKPOINT_RECOVERY_TOPIC,
    MODEL_CATALOG_CHANGED_TOPIC,
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepositoryUpdated {
    pub repo: String,
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub old: String,
    pub new: String,
}

/// A binding (or the org tree itself, via a move/rename — see
/// `apps/server/src/orgs.rs`) changed in a way that can affect
/// authorization decisions at or below `org_path`. Every node's
/// authorization cache invalidates its own subtree on receipt
/// (`policy_relay::spawn_consumer`).
///
/// **Deliberately not outbox-backed**, unlike `RepositoryUpdated`
/// (PFIX-4). A lost `RepositoryUpdated` is a permanently missed event with
/// no other path to recovery; a lost `PolicyChanged` only means another
/// node's cache stays stale until its own TTL memo entries naturally
/// expire (`CasbinAuthorizer`'s `DEFAULT_MEMO_TTL`) — Postgres is still the
/// source of truth and a restart or any later `invalidate` call on that
/// node self-heals it. That bounded, self-healing staleness is exactly
/// what the TTL is *for*, so building a second reliability mechanism on
/// top of it here would be solving an already-solved problem.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PolicyChanged {
    pub org_path: String,
}

/// A `SecretStore::resolve` call actually decrypted a secret (§4.10: "every
/// resolve is a distinct, audited capability"). `secret_id` only —
/// deliberately no plaintext, no hint at what the secret is for, and no
/// subject/caller identity yet (`secrets::SecretAuditSink::record_decrypt`
/// doesn't carry one — nothing calls `SecretStore::resolve` from an
/// authenticated request path yet, since no consumer exists; whichever
/// task adds the first real caller should thread the caller's identity
/// through at that point, not invent one here ahead of a need).
///
/// **Deliberately not outbox-backed**, same reasoning as `PolicyChanged`:
/// a lost `SecretDecrypted` costs audit-trail completeness for that one
/// decrypt, not a silently-missed ref update with no other record — and
/// P1-13's own DoD ("build fails if a new domain event ships without an
/// audit handler") is a static completeness gate, not a delivery-guarantee
/// mechanism. If P1-13 decides audit events need outbox-level durability,
/// that's its call to make, not retrofitted here ahead of that design.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecretDecrypted {
    pub secret_id: String,
}

/// `NF-18`, published from `apps/server::merge_requests::create_merge_request`
/// once its own insert succeeds, via `outbox::record_event` inside the
/// same handler (not the same Postgres transaction as the insert — see
/// that call site's own comment for why this crate boundary doesn't
/// expose one — but still outbox-backed, not a direct synchronous
/// publish).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeRequestOpened {
    pub mr_id: String,
    pub target_repo_id: String,
    pub target_branch: String,
    pub source_repo_id: String,
    pub source_branch: String,
}

/// `NF-18`, published from every state-changing MR transition after
/// creation (`update_fields`/`mark_ready`/`close`/`merge_into`) — see
/// `MERGE_REQUEST_UPDATED_TOPIC`'s own doc for why these share one topic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeRequestUpdated {
    pub mr_id: String,
    pub repo_id: String,
    pub status: String,
}

/// `NF-18`, published from `apps/server::merge_requests::submit_review`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewSubmitted {
    pub mr_id: String,
    pub repo_id: String,
    pub reviewer_subject: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_run_id: Option<String>,
}

/// The OpenSpec inputs a reviewer worker needs in order to materialize
/// its own Context Pack. The pack itself is intentionally absent: `run_id`
/// is a strict ownership boundary and the worker must create its own run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewRequestedContext {
    pub system_id: String,
    pub spec_change_id: String,
    pub repository_change_id: String,
    pub change_slug: String,
    pub change_title: Option<String>,
    pub requirements: Vec<ReviewRequestedRequirement>,
    pub tasks: Vec<ReviewRequestedTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewRequestedRequirement {
    pub capability_key: String,
    pub requirement_key: String,
    pub operation: String,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewRequestedTask {
    pub id: String,
    pub section: Option<String>,
    pub number: Option<String>,
    pub text: String,
    pub done: bool,
}

/// `agent-task-orchestration` task 3.2/6.1, published from
/// `apps/server::merge_requests::mark_ready` and, independently, from
/// `crates/agentgw`'s MCP `mark_ready` tool -- same crate-boundary
/// reason `TaskStatusChanged`'s own doc gives (`agentgw` cannot depend
/// on this crate). The context is explicit `null` for an MR with no
/// adopted OpenSpec linkage; otherwise it contains the current repository's
/// delta requirements and tasks so the reviewer does not need to guess
/// which change it is reviewing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewRequested {
    pub mr_id: String,
    pub repo_id: String,
    pub title: String,
    pub source_branch: String,
    pub target_branch: String,
    pub author_subject: String,
    pub occurred_at: String,
    pub context: Option<ReviewRequestedContext>,
}

/// `agent-task-orchestration` task 3.3 (see [`COMMENT_POSTED_TOPIC`]'s
/// own doc for why both REST call sites and the MCP tool alike publish
/// this exact shape). `sha`/`mr_id` mirror `CommitComment`'s own
/// exactly-one-of-two invariant; `category`/`severity` are carried so a
/// subscriber (task 5.1's own claimable "respond to review" task,
/// triggered by `category = "issue"`) never has to fetch the comment
/// back just to read its own classification.
///
/// Deliberately **no** `skip_serializing_if` on the optional fields —
/// this task's own DoD asks for a REST-posted and an MCP-posted comment
/// to give "неотличимую по форме доставку" (indistinguishable delivery
/// shape); the MCP side builds its payload by hand
/// (`crates/agentgw`'s crate-boundary rule), and matching "sometimes
/// omit a null key" behavior across two independently hand-maintained
/// serializers is a needless way to fail that DoD later. Every key is
/// always present; `null` when unset.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommentPosted {
    pub comment_id: String,
    pub repo_id: String,
    pub sha: Option<String>,
    pub mr_id: Option<String>,
    pub author_subject: String,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
    pub category: Option<String>,
    pub severity: Option<String>,
    pub occurred_at: String,
}

/// `NF-18`, published from `apps/server::check_runs::report_check_run`
/// only when the reported status is `completed` (see this event's own
/// topic doc).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckRunCompleted {
    pub repo_id: String,
    pub sha: String,
    pub context: String,
    pub conclusion: String,
    /// Present when the caller knows the MR. Older CI integrations may omit
    /// it; the feedback consumer then resolves open source branches by SHA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_run_id: Option<String>,
}

/// `NF-19`, published from `apps/server::mcp_audit::KafkaMcpAuditPublisher`
/// (the real impl of `metadata::McpAuditPublisher`), one per real MCP
/// tool call `crates/agentgw::AgentGateway::record_provenance` already
/// records — same fields, since that's the one place both already meet.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpToolCall {
    pub repo_id: String,
    pub subject: String,
    pub tool: String,
    pub resource_ref: String,
    pub outcome: Option<String>,
}

/// `NF-37`, published from `apps/server::repos::delete_repo` immediately
/// after the real `repository` row (and everything that cascades from it)
/// is gone. Deliberately just the id — a deleted repository's own
/// `search_indexer`/`code_search_indexer` consumers only ever need it to
/// call `delete_repo` on their own tantivy index; there is no other field
/// to carry once the row itself no longer exists to read one from.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepositoryDeleted {
    pub repo: String,
}

/// `model-provider-admin` (REQ-MPA-002): who did what to the model catalog,
/// where and when. Never carries a secret value or a request body: a body could
/// hold a key someone pasted into the wrong field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelCatalogChanged {
    pub org_id: String,
    pub entity_id: Option<String>,
    pub kind: Option<String>,
    pub slug: Option<String>,
    pub version: Option<i32>,
    /// `created`, `versioned`, `denied`, `secret_resolved`, ...
    pub action: String,
    pub actor: String,
    pub occurred_at: String,
    /// The Agent Run a secret was resolved for, when the action is `secret_resolved`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// task-webhooks (REQ-TWH-002/003). One real status transition of one
/// `agent_task` row, published from both REST and MCP entry points
/// (see [`TASK_STATUS_CHANGED_TOPIC`]'s own doc for why they publish
/// independently rather than sharing code).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskStatusChanged {
    pub task_id: String,
    pub repo_id: String,
    pub title: String,
    pub old_status: String,
    pub new_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    /// `agent-task-orchestration` task 2.1: lets a receiving worker
    /// self-select on a skill it has before reading the task at all --
    /// the whole reason the tag lives *in the event*, not only on the
    /// task row. `[]`, not omitted, for an untagged task -- proposal
    /// п.2/п.3 both depend on the field always being present, since a
    /// worker's own dispatch logic reads it unconditionally.
    #[serde(default)]
    pub skill_tags: Vec<String>,
    pub occurred_at: String,
    /// Present only when the task was adopted from an OpenSpec change --
    /// the same identifying information `RepoSpecPage.tsx` already shows
    /// from the spec side (REQ-TWH-003), not a bare id a receiver would
    /// have to resolve itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openspec: Option<TaskOpenSpecLinkage>,
    /// The task has a plan behind it (adopted from an OpenSpec change or
    /// opened for a merge request); the controller starts a coding agent
    /// for an untagged task only when this is true.
    #[serde(default)]
    pub coding_ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskOpenSpecLinkage {
    pub change_slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub text: String,
}

/// Minimal durable signal for the external recovery controller. The event is
/// intentionally narrower than the REST response: credentials and recovered
/// artifacts stay behind the platform API boundary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentCheckpointRecovery {
    pub repo_id: String,
    pub run_id: String,
    pub checkpoint_id: String,
}

#[derive(Clone)]
pub struct EventProducer {
    producer: FutureProducer,
}

/// The one publisher owned by this server process. `FutureProducer::clone`
/// shares rdkafka's underlying producer and its polling thread; constructing
/// a new `FutureProducer` for every DLQ consumer would create one permanent
/// polling thread per consumer even while the process is idle.
static PROCESS_PUBLISHER: OnceCell<EventProducer> = OnceCell::const_new();

impl EventProducer {
    /// Constructs the producer without making Kafka a startup dependency.
    /// Topic provisioning is retried in the background: a node can serve
    /// repository reads and writes while Redpanda is down, and the durable
    /// outbox retains events until the broker and its topics are available.
    pub async fn new(brokers: &str) -> Result<Self, String> {
        let brokers = brokers.to_owned();
        let publisher = PROCESS_PUBLISHER
            .get_or_try_init(|| {
                let brokers = brokers.clone();
                async move {
                    let producer: FutureProducer = ClientConfig::new()
                        .set("bootstrap.servers", &brokers)
                        .set("message.timeout.ms", "5000")
                        .create()
                        .map_err(|e| format!("failed to construct Kafka producer: {e}"))?;

                    tokio::spawn(Self::provision_topics_until_ready(brokers));
                    Ok::<Self, String>(Self { producer })
                }
            })
            .await?;
        Ok(publisher.clone())
    }

    /// A publisher of its own, not the process one, for a test that must leave nothing on the
    /// broker. The process publisher lives to the end of the process and remembers every topic it
    /// produced to; at each metadata refresh (librdkafka's default is five minutes) the broker
    /// auto-creates again the ones a test has deleted. A standalone publisher dies with its test.
    #[cfg(test)]
    pub(crate) fn standalone(brokers: &str) -> Result<Self, String> {
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .set("message.timeout.ms", "5000")
            .create()
            .map_err(|e| format!("failed to construct Kafka producer: {e}"))?;
        Ok(Self { producer })
    }

    /// Returns the process publisher used by consumers' DLQ paths. The
    /// normal boot path has already called [`Self::new`]; the lazy fallback
    /// keeps isolated consumer tests honest without creating a second
    /// publisher when the first consumer starts before application wiring.
    pub async fn process_publisher(brokers: &str) -> Result<Self, String> {
        if let Some(publisher) = PROCESS_PUBLISHER.get() {
            return Ok(publisher.clone());
        }
        Self::new(brokers).await
    }

    async fn provision_topics_until_ready(brokers: String) {
        loop {
            let mut failure = None;
            for topic in ALL_DOMAIN_EVENT_TOPICS {
                if let Err(error) = Self::ensure_topic_exists(&brokers, topic).await {
                    failure = Some((topic, error));
                    break;
                }
            }

            match failure {
                None => {
                    tracing::info!("Kafka event topics are provisioned");
                    return;
                }
                Some((topic, error)) => {
                    tracing::warn!(topic, %error, "Kafka event topic provisioning is unavailable; retrying in the background");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    async fn ensure_topic_exists(brokers: &str, topic: &str) -> Result<(), String> {
        let admin: AdminClient<rdkafka::client::DefaultClientContext> = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .create()
            .map_err(|e| format!("failed to construct Kafka admin client: {e}"))?;

        let new_topic = NewTopic::new(topic, 1, TopicReplication::Fixed(1));
        let results = admin
            .create_topics(
                &[new_topic],
                &AdminOptions::new()
                    .request_timeout(Some(Duration::from_secs(2)))
                    .operation_timeout(Some(Duration::from_secs(1))),
            )
            .await
            .map_err(|e| format!("failed to create topic {topic}: {e}"))?;

        for result in results {
            match result {
                Ok(_) => {}
                // RDKafkaErrorCode::TopicAlreadyExists — a concurrent
                // creator (another node, an earlier run) got there first.
                // Not our error to report.
                Err((topic, err)) if err.to_string().contains("already exists") => {
                    tracing::debug!(topic = %topic, "topic already existed");
                }
                Err((topic, err)) => {
                    return Err(format!("failed to create topic {topic}: {err}"));
                }
            }
        }
        Ok(())
    }

    /// NF-17: the generic half of every `publish_*` method below — each
    /// of those is now a thin, typed wrapper over this one send. The
    /// outbox relay (`outbox::drain_once`) is this method's own first
    /// caller that never knows a specific event *type* at all, only a
    /// `topic`/`key`/already-serialized `payload` triple read back from
    /// a generic `outbox` row (`NF-17`'s own schema generalization) —
    /// exactly the shape that lets a brand-new domain event (`NF-18`)
    /// ride the identical transactional-outbox delivery guarantee
    /// `RepositoryUpdated` has had since Phase FIX, with no new
    /// `publish_whatever_happened` method needed in this struct at all.
    pub async fn publish(&self, topic: &str, key: &str, payload: &[u8]) -> Result<(), String> {
        self.producer.send(FutureRecord::to(topic).key(key).payload(payload), Duration::from_secs(5)).await.map_err(|(e, _)| e.to_string())?;
        Ok(())
    }

    /// Publishes a dead-letter record through the same process-lifetime
    /// publisher as domain events. DLQ records intentionally have no Kafka
    /// key, while their diagnostic headers remain attached to the original
    /// payload.
    pub async fn publish_dlq(&self, topic: &str, payload: &[u8], headers: OwnedHeaders) -> Result<(), String> {
        let record: FutureRecord<'_, (), [u8]> = FutureRecord::to(topic).payload(payload).headers(headers);
        self.producer.send(record, Duration::from_secs(5)).await.map_err(|(e, _)| e.to_string())?;
        Ok(())
    }

    /// Publishes a `PolicyChanged`, keyed by `org_path` — same per-key
    /// ordering reasoning `publish` itself documents, and it gives a
    /// human something meaningful to grep for in a Kafka UI. Unlike
    /// `RepositoryUpdated` (outbox-backed since Phase FIX, and generic
    /// since NF-17 — see `outbox::record_push`), this one still publishes
    /// straight to Kafka: it's deliberately not outbox-backed (see this
    /// struct's own module doc on `PolicyChanged`).
    pub async fn publish_policy_changed(&self, event: &PolicyChanged) -> Result<(), String> {
        let payload = serde_json::to_vec(event).map_err(|e| e.to_string())?;
        self.producer
            .send(
                FutureRecord::to(POLICY_CHANGED_TOPIC).key(&event.org_path).payload(&payload),
                Duration::from_secs(5),
            )
            .await
            .map_err(|(e, _)| e.to_string())?;
        Ok(())
    }

    /// Publishes a `SecretDecrypted`, keyed by `secret_id` — same per-key
    /// ordering reasoning as the other two `publish_*` methods.
    pub async fn publish_secret_decrypted(&self, event: &SecretDecrypted) -> Result<(), String> {
        let payload = serde_json::to_vec(event).map_err(|e| e.to_string())?;
        self.producer
            .send(
                FutureRecord::to(SECRET_DECRYPTED_TOPIC).key(&event.secret_id).payload(&payload),
                Duration::from_secs(5),
            )
            .await
            .map_err(|(e, _)| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
impl EventProducer {
    /// Skips topic provisioning (no network call at all) — for tests that
    /// need an `AppState` but never actually publish (e.g. `healthz`), so
    /// they don't pick up a live-Kafka dependency they don't need. Same
    /// discipline as `JwtVerifier::empty_for_test()` and the lazy DB pool
    /// helper, applied consistently rather than reinvented per-module.
    pub(crate) fn new_without_ensuring_topic(brokers: &str) -> Result<Self, String> {
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .set("message.timeout.ms", "5000")
            .create()
            .map_err(|e| format!("failed to construct Kafka producer: {e}"))?;
        Ok(Self { producer })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn kafka_unavailability_does_not_block_event_producer_startup() {
        let started = std::time::Instant::now();
        let producer = tokio::time::timeout(
            Duration::from_secs(1),
            EventProducer::new("127.0.0.1:1"),
        )
        .await
        .expect("Kafka outage must not block startup")
        .expect("producer construction should not require a live broker");

        assert!(started.elapsed() < Duration::from_secs(1));
        drop(producer);
    }

    #[test]
    fn checkpoint_recovery_event_is_minimal_and_serializable() {
        let event = AgentCheckpointRecovery {
            repo_id: "repo-1".into(),
            run_id: "run-1".into(),
            checkpoint_id: "checkpoint-1".into(),
        };
        let payload = serde_json::to_value(&event).unwrap();
        assert_eq!(payload["repo_id"], "repo-1");
        assert_eq!(payload["run_id"], "run-1");
        assert_eq!(payload["checkpoint_id"], "checkpoint-1");
        assert_eq!(payload.as_object().unwrap().len(), 3);
        assert!(ALL_DOMAIN_EVENT_TOPICS.contains(&AGENT_CHECKPOINT_RECOVERY_TOPIC));
    }
}