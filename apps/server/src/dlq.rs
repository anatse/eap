//! Reusable bounded-retry-then-dead-letter wrapper for bus consumers
//! (P1-12, `ARCHITECTURE.md` §4.2: "poison-message handling is mandatory
//! for every bus consumer, not just webhooks"). Every consumer built so
//! far hand-rolled its own `consumer.recv()` loop with no dead-letter
//! path at all — `policy_relay`'s malformed-payload handling was a silent
//! `continue` (a real, if low-severity and self-healing, gap the
//! 2026-07-29 review's Finding 10 named and deliberately left for this
//! task, see `tasks/phase-1-context.md`). This is the one wrapper every
//! future consumer (P1-13's audit service, P1-14's webhook notifier)
//! should build on instead of writing a fresh ad-hoc loop.

use rdkafka::admin::{AdminClient, AdminOptions, NewTopic, TopicReplication};
use rdkafka::consumer::{CommitMode, Consumer, StreamConsumer};
use rdkafka::{ClientConfig, Message};
use crate::events::EventProducer;
use std::future::Future;
use std::time::Duration;

/// What a per-message handler reports back.
#[derive(Debug)]
pub enum HandlerOutcome {
    /// Fully handled — safe to commit past this message.
    Handled,
    /// This message itself can never succeed no matter how many times
    /// it's retried (e.g. it doesn't deserialize) — dead-letter it
    /// immediately. Retrying would just reproduce the identical failure.
    Poison(String),
    /// Transient — worth retrying up to the caller's bound before giving
    /// up and dead-lettering.
    Retry(String),
}

/// Provisions `<topic>.dlq`, then runs `handler` over every message
/// `consumer` receives, for the life of the calling task — meant to be
/// `tokio::spawn`ed, the same "runs until the process exits" shape as
/// `outbox::spawn_relay`/`policy_relay::spawn_consumer`.
///
/// `consumer` must have `enable.auto.commit` set to `false` — offsets are
/// committed explicitly here, exactly once per message, only *after* that
/// message is fully [`HandlerOutcome::Handled`] or dead-lettered. That is
/// what actually keeps a poison message from wedging the partition (the
/// DoD's own "offset not wedged" requirement) — auto-commit on a timer
/// would risk advancing past a message that's still mid-retry, silently
/// losing it instead of dead-lettering it.
/// `handler` receives the source topic alongside the payload — a single
/// `consumer` may be subscribed to more than one topic (`Consumer::subscribe`
/// accepts a list), which P1-13's audit consumer needs (one consumer, every
/// domain-event topic, dispatching on which topic a message actually came
/// from). Consumers that only ever see one topic (`policy_relay`) simply
/// ignore the parameter.
///
/// `handler` also receives the current 0-indexed attempt number. Most
/// handlers ignore it (retry logic is this wrapper's job, not theirs); it
/// exists for a handler that itself needs to know "is this my last
/// chance" — P1-14's webhook delivery, which records a `dead_lettered`
/// status in its own admin-visible delivery log on the same attempt this
/// wrapper is about to give up on, not react to it after the fact from
/// outside. A handler can compare `attempt` against its own known
/// `max_retries` (the same value it passed to this function) to tell.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub async fn run_with_dlq<F, Fut>(consumer: StreamConsumer, brokers: &str, dlq_topic: String, max_retries: u32, handler: F)
where
    F: FnMut(String, Vec<u8>, u32) -> Fut,
    Fut: Future<Output = HandlerOutcome>,
{
    run_with_dlq_on(consumer, brokers, None, dlq_topic, max_retries, handler).await
}

/// [`run_with_dlq`] with the publisher of the dead letters chosen by the caller. `None` is the
/// production choice: the process publisher. A test passes a publisher of its own so that nothing
/// outlives it (see [`EventProducer::standalone`]).
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites
pub(crate) async fn run_with_dlq_on<F, Fut>(
    consumer: StreamConsumer,
    brokers: &str,
    publisher: Option<EventProducer>,
    dlq_topic: String,
    max_retries: u32,
    mut handler: F,
) where
    F: FnMut(String, Vec<u8>, u32) -> Fut,
    Fut: Future<Output = HandlerOutcome>,
{
    ensure_topic_exists(brokers, &dlq_topic)
        .await
        .unwrap_or_else(|e| panic!("failed to provision DLQ topic {dlq_topic}: {e}"));
    let publisher = match publisher {
        Some(publisher) => publisher,
        None => EventProducer::process_publisher(brokers)
            .await
            .unwrap_or_else(|e| panic!("failed to acquire process-lifetime DLQ publisher for {brokers}: {e}")),
    };

    loop {
        let message = match consumer.recv().await {
            Ok(m) => m,
            Err(e) => {
                // A broker hiccup shouldn't turn into a tight,
                // log-spamming loop while it recovers — same reasoning
                // `policy_relay`'s own recv-error arm already used.
                tracing::error!(error = %e, dlq_topic = %dlq_topic, "consumer recv error");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let source_topic = message.topic().to_string();
        let payload = message.payload().map(|p| p.to_vec()).unwrap_or_default();
        let original_offset = message.offset();

        let mut attempt = 0u32;
        let committed = loop {
            match handler(source_topic.clone(), payload.clone(), attempt).await {
                HandlerOutcome::Handled => break true,
                HandlerOutcome::Poison(reason) => {
                    break dead_letter(&publisher, &dlq_topic, &payload, &reason, &source_topic, original_offset).await;
                }
                HandlerOutcome::Retry(reason) => {
                    if attempt >= max_retries {
                        break dead_letter(&publisher, &dlq_topic, &payload, &format!("exhausted {max_retries} retries, last error: {reason}"), &source_topic, original_offset).await;
                    }
                    attempt += 1;
                    tracing::warn!(attempt, max_retries, reason = %reason, "retrying message handler");
                    tokio::time::sleep(Duration::from_millis(100 * u64::from(attempt))).await;
                }
            }
        };

        // A successful handler or a confirmed DLQ publish is safe to
        // acknowledge. If Kafka rejected the DLQ publish, leave the source
        // offset uncommitted so a restart/rebalance can retry the message;
        // acknowledging here would violate at-least-once delivery and lose
        // the only copy of a poison message.
        if committed {
            if let Err(e) = consumer.commit_message(&message, CommitMode::Sync) {
                tracing::error!(error = %e, dlq_topic = %dlq_topic, "failed to commit offset after handling a message");
            }
        } else {
            tracing::warn!(dlq_topic = %dlq_topic, "source offset was not committed because DLQ publish failed");
        }
    }
}

/// `ARCHITECTURE.md` §4.2 promises the dead-lettered message carries "the
/// failure reason and original offset" — attached as headers, not folded
/// into the payload, so a consumer of the DLQ topic can still deserialize
/// the original payload type unmodified when replaying it after a fix.
/// `source_topic` is also attached — needed once a `dlq_topic` can receive
/// dead letters from more than one source topic (a multi-topic consumer
/// sharing one DLQ, e.g. the audit consumer), so a reason/offset pair
/// alone wouldn't say which original topic it came from.
async fn dead_letter(publisher: &EventProducer, dlq_topic: &str, payload: &[u8], reason: &str, source_topic: &str, original_offset: i64) -> bool {
    tracing::error!(dlq_topic = %dlq_topic, reason = %reason, source_topic, original_offset, "dead-lettering message");
    let offset_str = original_offset.to_string();
    let headers = rdkafka::message::OwnedHeaders::new()
        .insert(rdkafka::message::Header { key: "dlq-reason", value: Some(reason) })
        .insert(rdkafka::message::Header { key: "dlq-original-offset", value: Some(&offset_str) })
        .insert(rdkafka::message::Header { key: "dlq-source-topic", value: Some(source_topic) });
    match publisher.publish_dlq(dlq_topic, payload, headers).await {
        Ok(()) => true,
        Err(e) => {
            tracing::error!(
                error = %e, dlq_topic = %dlq_topic,
                "failed to publish to the DLQ -- source offset remains uncommitted for retry"
            );
            false
        }
    }
}

/// Same "explicitly provision, don't rely on `auto.create.topics.enable`"
/// reasoning as `events::EventProducer::ensure_topic_exists` — kept as its
/// own small copy rather than a shared dependency, since this module is
/// deliberately generic over event types and shouldn't need to know about
/// `events.rs`'s specific ones.
pub(crate) async fn ensure_topic_exists(brokers: &str, topic: &str) -> Result<(), String> {
    let admin: AdminClient<rdkafka::client::DefaultClientContext> =
        ClientConfig::new().set("bootstrap.servers", brokers).create().map_err(|e| format!("failed to construct Kafka admin client: {e}"))?;

    let new_topic = NewTopic::new(topic, 1, TopicReplication::Fixed(1));
    let results = admin.create_topics(&[new_topic], &AdminOptions::new()).await.map_err(|e| format!("failed to create topic {topic}: {e}"))?;

    for result in results {
        match result {
            Ok(_) => {}
            Err((topic, err)) if err.to_string().contains("already exists") => {
                tracing::debug!(topic = %topic, "topic already existed");
            }
            Err((topic, err)) => return Err(format!("failed to create topic {topic}: {err}")),
        }
    }
    Ok(())
}

/// The check every consumer that reads a topic outside `events::ALL_DOMAIN_EVENT_TOPICS` shares: started on a broker where its topic
/// does not exist, it must provision the topic itself. Without that the consumer subscribes to a missing topic, logs
/// `UnknownTopicOrPartition` and leaves its group dead until something first publishes.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // see main.rs's own test-module comment for why
pub(crate) mod source_topic_test {
    use rdkafka::admin::{AdminClient, AdminOptions};
    use rdkafka::consumer::{BaseConsumer, Consumer};
    use rdkafka::ClientConfig;
    use sqlx::PgPool;
    use std::time::Duration;
    use uuid::Uuid;

    const BROKERS: &str = "127.0.0.1:9092";

    /// Stops the consumer task and deletes the two topics the test names, also when an assertion fails. A fresh thread and runtime:
    /// `drop` is sync and may run inside the `#[tokio::test]` runtime.
    struct Cleanup {
        topics: Vec<String>,
        task: tokio::task::AbortHandle,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.task.abort();
            let topics = std::mem::take(&mut self.topics);
            // Joined: a detached thread dies with the test process before the delete lands and the topics stay on the broker.
            let _ = std::thread::spawn(move || {
                let Ok(admin) = ClientConfig::new().set("bootstrap.servers", BROKERS).create::<AdminClient<rdkafka::client::DefaultClientContext>>() else { return };
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                let names: Vec<&str> = topics.iter().map(String::as_str).collect();
                for _ in 0..3 {
                    std::thread::sleep(Duration::from_millis(500));
                    let _ = rt.block_on(admin.delete_topics(&names, &AdminOptions::new()));
                }
            })
            .join();
        }
    }

    async fn topic_exists(topic: &str) -> bool {
        let topic = topic.to_string();
        tokio::task::spawn_blocking(move || {
            let probe: BaseConsumer = ClientConfig::new().set("bootstrap.servers", BROKERS).set("group.id", "source-topic-test-probe").create().unwrap();
            let metadata = probe.fetch_metadata(Some(&topic), Duration::from_secs(3)).unwrap();
            metadata.topics().iter().any(|t| t.name() == topic && t.error().is_none())
        })
        .await
        .unwrap()
    }

    /// `spawn` starts the consumer under test with `(brokers, topic, group_id, dlq_topic, pool)`, all of them names of the test's own.
    pub(crate) async fn assert_consumer_provisions_its_topic(prefix: &str, spawn: impl FnOnce(&str, &str, &str, &str, PgPool) -> tokio::task::JoinHandle<()>) {
        let suffix = Uuid::new_v4();
        let topic = format!("{prefix}-test-{suffix}");
        let dlq_topic = format!("{topic}.dlq");
        let pool = test_support::ephemeral_db_pool().await;
        assert!(!topic_exists(&topic).await, "the fixture topic must not exist before the consumer starts");

        let task = spawn(BROKERS, &topic, &format!("{prefix}-test-group-{suffix}"), &dlq_topic, pool);
        let _cleanup = Cleanup { topics: vec![topic.clone(), dlq_topic], task: task.abort_handle() };

        let mut provisioned = false;
        for _ in 0..20 {
            if topic_exists(&topic).await {
                provisioned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert!(provisioned, "the consumer started on a missing topic and never provisioned it");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use rdkafka::message::Headers;
    use rdkafka::producer::{FutureProducer, FutureRecord};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    const BROKERS: &str = "127.0.0.1:9092";

    fn test_producer() -> FutureProducer {
        ClientConfig::new().set("bootstrap.servers", BROKERS).set("message.timeout.ms", "5000").create().expect("failed to build test producer")
    }

    fn test_consumer(topic: &str, group_id: &str) -> StreamConsumer {
        let consumer: StreamConsumer = ClientConfig::new()
            .set("bootstrap.servers", BROKERS)
            .set("group.id", group_id)
            .set("auto.offset.reset", "earliest")
            .set("enable.auto.commit", "false")
            .create()
            .expect("failed to build test consumer");
        consumer.subscribe(&[topic]).expect("failed to subscribe");
        consumer
    }

    async fn publish(producer: &FutureProducer, topic: &str, payload: &[u8]) {
        let record: FutureRecord<'_, (), [u8]> = FutureRecord::to(topic).payload(payload);
        producer.send(record, Duration::from_secs(5)).await.expect("failed to publish test message");
    }

    /// Deletes a test's throwaway per-UUID topics from the broker when it
    /// drops (scope exit or panic-unwind alike). Without this, every run
    /// leaves its `dlq-*-<uuid>` and `<...>.dlq` topics behind, and a few
    /// hundred stale ones later push a single-broker dev cluster past its
    /// FD-derived partition ceiling — redpanda then rejects every further
    /// `create_topics` with `topic_invalid_partitions_fd_limit`, surfaced
    /// to the client as `InvalidPartitions`.
    struct TopicCleanup {
        topics: Vec<String>,
        tasks: Vec<tokio::task::AbortHandle>,
    }

    impl TopicCleanup {
        fn new(topics: Vec<String>) -> Self {
            Self { topics, tasks: Vec::new() }
        }

        /// Remembers a consumer task the test spawned, so that the cleanup stops it before it
        /// deletes anything: a task that is still running dead-letters or provisions
        /// `<topic>.dlq` again right after the delete, and the broker creates the topic anew.
        fn track(&mut self, task: tokio::task::JoinHandle<()>) {
            self.tasks.push(task.abort_handle());
        }
    }

    impl Drop for TopicCleanup {
        fn drop(&mut self) {
            for task in &self.tasks {
                task.abort();
            }
            let topics = std::mem::take(&mut self.topics);
            // A fresh thread + current-thread runtime: `drop` is sync and
            // may run inside the `#[tokio::test]` runtime, where a nested
            // `block_on` would panic.
            let _ = std::thread::spawn(move || {
                let Ok(admin) = ClientConfig::new().set("bootstrap.servers", BROKERS).create::<AdminClient<rdkafka::client::DefaultClientContext>>() else {
                    return;
                };
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                    return;
                };
                let names: Vec<&str> = topics.iter().map(String::as_str).collect();
                // The aborted tasks need a moment to stop. Delete, then look at the broker: a topic
                // that came back is deleted again, until none is left (at most four rounds).
                for _ in 0..4 {
                    std::thread::sleep(Duration::from_millis(400));
                    let _ = rt.block_on(admin.delete_topics(&names, &AdminOptions::new()));
                    std::thread::sleep(Duration::from_millis(400));
                    let present = admin
                        .inner()
                        .fetch_metadata(None, Duration::from_secs(5))
                        .map(|md| md.topics().iter().any(|t| names.contains(&t.name())))
                        .unwrap_or(false);
                    if !present {
                        break;
                    }
                }
            })
            .join();
        }
    }

    /// The DoD's own words: "a malformed event routes to the DLQ and the
    /// consumer group keeps advancing (offset not wedged)." Publishes a
    /// genuinely malformed payload, then a well-formed one, on the same
    /// topic; asserts both halves against real Kafka -- the malformed one
    /// lands on `<topic>.dlq`, and the well-formed one that follows it is
    /// still processed (proving the partition didn't get stuck on the
    /// poison message).
    #[tokio::test]
    async fn a_malformed_message_is_dead_lettered_and_the_consumer_keeps_advancing() {
        let topic = format!("dlq-test-{}", Uuid::new_v4());
        let dlq_topic = format!("{topic}.dlq");
        let mut cleanup = TopicCleanup::new(vec![topic.clone(), dlq_topic.clone()]);
        let group_id = format!("dlq-test-group-{}", Uuid::new_v4());
        ensure_topic_exists(BROKERS, &topic).await.unwrap();
        let producer = test_producer();

        let consumer = test_consumer(&topic, &group_id);
        let handled: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let handled_clone = handled.clone();
        cleanup.track(tokio::spawn(async move {
            run_with_dlq_on(consumer, BROKERS, Some(EventProducer::standalone(BROKERS).unwrap()), dlq_topic.clone(), 2, move |_topic, payload, _attempt| {
                let handled = handled_clone.clone();
                async move {
                    match std::str::from_utf8(&payload).ok().and_then(|s| s.parse::<u32>().ok()) {
                        Some(n) => {
                            handled.lock().unwrap().push(n);
                            HandlerOutcome::Handled
                        }
                        None => HandlerOutcome::Poison(format!("not a u32: {payload:?}")),
                    }
                }
            })
            .await;
        }));

        // Give the consumer group a moment to actually join before
        // publishing -- same reasoning `test_kafka_consumer`'s own
        // throwaway pre-poll uses elsewhere in this workspace.
        tokio::time::sleep(Duration::from_millis(500)).await;

        publish(&producer, &topic, b"not-a-number-this-is-poison").await;
        publish(&producer, &topic, b"42").await;

        // The well-formed message must still get handled -- if the
        // poison message had wedged the partition, this would time out.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if handled.lock().unwrap().contains(&42) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("the well-formed message after the poison one was never handled -- the consumer got wedged");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        // And the poison message must have actually landed on the DLQ,
        // not just vanished.
        let dlq_topic = format!("{topic}.dlq");
        let dlq_consumer = test_consumer(&dlq_topic, &format!("dlq-check-{}", Uuid::new_v4()));
        let msg = tokio::time::timeout(Duration::from_secs(10), dlq_consumer.recv())
            .await
            .expect("timed out waiting for the dead-lettered message")
            .expect("consumer error receiving the dead-lettered message");
        assert_eq!(msg.payload(), Some(b"not-a-number-this-is-poison".as_slice()));
        // `ARCHITECTURE.md` §4.2's promise: "the failure reason and
        // original offset" travel with the dead-lettered message.
        let headers = msg.headers().expect("dead-lettered message should carry headers");
        let reason = headers.iter().find(|h| h.key == "dlq-reason").and_then(|h| h.value).expect("missing dlq-reason header");
        assert!(std::str::from_utf8(reason).unwrap().contains("not a u32"), "unexpected dlq-reason: {reason:?}");
        let offset = headers.iter().find(|h| h.key == "dlq-original-offset").and_then(|h| h.value).expect("missing dlq-original-offset header");
        assert_eq!(std::str::from_utf8(offset).unwrap(), "0", "the poison message was the first one published, so its original offset should be 0");

        // The DoD's literal wording ("offset not wedged") is about the
        // *committed* group offset, not just in-process continuation --
        // querying it from a fresh consumer sharing the same `group_id`
        // is what actually distinguishes "the code kept looping" from
        // "the partition position genuinely advanced," which is what a
        // real restart of this consumer group would rely on.
        let committed_partition = committed_offset(&topic, &group_id, 0).await;
        for _ in 0..50 {
            if committed_offset(&topic, &group_id, 0).await >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let final_offset = committed_offset(&topic, &group_id, 0).await;
        assert!(
            final_offset >= 2,
            "committed offset for group {group_id} should have advanced past both messages (started at {committed_partition}, ended at {final_offset})"
        );
    }

    /// Queries the broker directly for `group_id`'s committed offset on
    /// partition `partition` of `topic` -- via a throwaway consumer that
    /// shares the group id but was never assigned/subscribed, since
    /// `committed_offsets` answers for any partition list regardless of
    /// this consumer instance's own assignment.
    async fn committed_offset(topic: &str, group_id: &str, partition: i32) -> i64 {
        let topic = topic.to_string();
        let group_id = group_id.to_string();
        tokio::task::spawn_blocking(move || {
            let consumer: StreamConsumer = ClientConfig::new()
                .set("bootstrap.servers", BROKERS)
                .set("group.id", &group_id)
                .create()
                .expect("failed to build offset-check consumer");
            let mut tpl = rdkafka::TopicPartitionList::new();
            tpl.add_partition(&topic, partition);
            let result = consumer.committed_offsets(tpl, Duration::from_secs(5)).expect("failed to fetch committed offsets");
            result
                .elements()
                .first()
                .map(|e| match e.offset() {
                    rdkafka::Offset::Offset(o) => o,
                    _ => -1,
                })
                .unwrap_or(-1)
        })
        .await
        .expect("offset-check task panicked")
    }

    /// Two independent consumers must be able to dead-letter different
    /// poison messages concurrently. Both wrappers acquire the same
    /// process-lifetime publisher, but retain their own DLQ topic and source
    /// consumer group; this is the regression that would have been hidden by
    /// testing only one consumer at a time.
    #[tokio::test]
    async fn two_independent_consumers_use_separate_dlqs_and_advance_offsets() {
        let topic_a = format!("dlq-independent-a-{}", Uuid::new_v4());
        let topic_b = format!("dlq-independent-b-{}", Uuid::new_v4());
        let mut cleanup = TopicCleanup::new(vec![topic_a.clone(), topic_b.clone(), format!("{topic_a}.dlq"), format!("{topic_b}.dlq")]);
        let dlq_a = format!("{topic_a}.dlq");
        let dlq_b = format!("{topic_b}.dlq");
        let group_a = format!("dlq-independent-group-a-{}", Uuid::new_v4());
        let group_b = format!("dlq-independent-group-b-{}", Uuid::new_v4());
        ensure_topic_exists(BROKERS, &topic_a).await.unwrap();
        ensure_topic_exists(BROKERS, &topic_b).await.unwrap();

        let consumer_a = test_consumer(&topic_a, &group_a);
        let consumer_b = test_consumer(&topic_b, &group_b);
        cleanup.track(tokio::spawn({
            let dlq_a = dlq_a.clone();
            async move {
                run_with_dlq_on(consumer_a, BROKERS, Some(EventProducer::standalone(BROKERS).unwrap()), dlq_a, 0, |_topic, _payload, _attempt| async {
                    HandlerOutcome::Poison("consumer A poison".to_string())
                })
                .await;
            }
        }));
        cleanup.track(tokio::spawn({
            let dlq_b = dlq_b.clone();
            async move {
                run_with_dlq_on(consumer_b, BROKERS, Some(EventProducer::standalone(BROKERS).unwrap()), dlq_b, 0, |_topic, _payload, _attempt| async {
                    HandlerOutcome::Poison("consumer B poison".to_string())
                })
                .await;
            }
        }));

        tokio::time::sleep(Duration::from_millis(500)).await;
        let producer = test_producer();
        publish(&producer, &topic_a, b"poison-a").await;
        publish(&producer, &topic_b, b"poison-b").await;

        let dlq_consumer_a = test_consumer(&dlq_a, &format!("dlq-independent-check-a-{}", Uuid::new_v4()));
        let dlq_consumer_b = test_consumer(&dlq_b, &format!("dlq-independent-check-b-{}", Uuid::new_v4()));
        let msg_a = tokio::time::timeout(Duration::from_secs(15), dlq_consumer_a.recv())
            .await
            .expect("timed out waiting for consumer A DLQ")
            .expect("consumer A DLQ receive failed");
        let msg_b = tokio::time::timeout(Duration::from_secs(15), dlq_consumer_b.recv())
            .await
            .expect("timed out waiting for consumer B DLQ")
            .expect("consumer B DLQ receive failed");
        assert_eq!(msg_a.payload(), Some(b"poison-a".as_slice()));
        assert_eq!(msg_b.payload(), Some(b"poison-b".as_slice()));
        let source_a = msg_a.headers().unwrap().iter().find(|header| header.key == "dlq-source-topic").and_then(|header| header.value).unwrap();
        let source_b = msg_b.headers().unwrap().iter().find(|header| header.key == "dlq-source-topic").and_then(|header| header.value).unwrap();
        assert_eq!(std::str::from_utf8(source_a).unwrap(), topic_a);
        assert_eq!(std::str::from_utf8(source_b).unwrap(), topic_b);

        for _ in 0..50 {
            if committed_offset(&topic_a, &group_a, 0).await >= 1 && committed_offset(&topic_b, &group_b, 0).await >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(committed_offset(&topic_a, &group_a, 0).await >= 1, "consumer A source offset was not committed after DLQ success");
        assert!(committed_offset(&topic_b, &group_b, 0).await >= 1, "consumer B source offset was not committed after DLQ success");
    }

    /// A transient (`Retry`) failure is retried up to the bound, then
    /// dead-lettered -- distinct from `Poison`, which skips retries
    /// entirely (retrying an unparseable payload can never succeed).
    #[tokio::test]
    async fn a_persistently_failing_handler_is_retried_then_dead_lettered() {
        let topic = format!("dlq-retry-test-{}", Uuid::new_v4());
        let dlq_topic = format!("{topic}.dlq");
        let mut cleanup = TopicCleanup::new(vec![topic.clone(), dlq_topic.clone()]);
        ensure_topic_exists(BROKERS, &topic).await.unwrap();
        let producer = test_producer();

        let consumer = test_consumer(&topic, &format!("dlq-retry-group-{}", Uuid::new_v4()));
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_clone = attempts.clone();
        let max_retries = 2u32;
        cleanup.track(tokio::spawn(async move {
            run_with_dlq_on(consumer, BROKERS, Some(EventProducer::standalone(BROKERS).unwrap()), dlq_topic, max_retries, move |_topic, _payload, _attempt| {
                attempts_clone.fetch_add(1, Ordering::SeqCst);
                async move { HandlerOutcome::Retry("always fails".to_string()) }
            })
            .await;
        }));

        tokio::time::sleep(Duration::from_millis(500)).await;
        publish(&producer, &topic, b"anything").await;

        let dlq_topic = format!("{topic}.dlq");
        let dlq_consumer = test_consumer(&dlq_topic, &format!("dlq-retry-check-{}", Uuid::new_v4()));
        let msg = tokio::time::timeout(Duration::from_secs(15), dlq_consumer.recv())
            .await
            .expect("timed out waiting for the dead-lettered message")
            .expect("consumer error receiving the dead-lettered message");
        assert_eq!(msg.payload(), Some(b"anything".as_slice()));

        // One initial attempt plus `max_retries` retries.
        assert_eq!(attempts.load(Ordering::SeqCst), (max_retries + 1) as usize);
    }
}
