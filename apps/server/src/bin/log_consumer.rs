//! Tiny standalone consumer (P0-5 DoD deliverable): subscribes to the
//! `RepositoryUpdated` topic and logs every message it sees. Not part of
//! the server's own request path — this is a separate, independently
//! runnable process, for manual verification and as a template for a
//! real future consumer (search-indexing, audit, etc. per
//! `ARCHITECTURE.md` §4.2).
//!
//! Run alongside the server: `cargo run --bin log_consumer`
//! (Cargo auto-discovers `src/bin/*.rs` files by their filename stem —
//! underscore, not hyphen; confirmed by running it, not assumed.)

use rdkafka::consumer::{Consumer, StreamConsumer};
use rdkafka::{ClientConfig, Message};

#[tokio::main]
async fn main() {
    let brokers =
        std::env::var("APP_KAFKA_BROKERS").unwrap_or_else(|_| "127.0.0.1:9092".to_string());

    let consumer: StreamConsumer = ClientConfig::new()
        .set("bootstrap.servers", &brokers)
        .set("group.id", "log-consumer")
        .set("auto.offset.reset", "earliest")
        .create()
        .expect("failed to create Kafka consumer");

    consumer
        .subscribe(&["repository-updated"])
        .expect("failed to subscribe to repository-updated topic");

    println!("log-consumer: listening on topic 'repository-updated' (brokers={brokers})");

    loop {
        match consumer.recv().await {
            Ok(msg) => {
                let key = msg.key_view::<str>().and_then(Result::ok);
                let payload = msg.payload().map(|p| String::from_utf8_lossy(p).to_string());
                println!("[repository-updated] key={key:?} payload={payload:?}");
            }
            Err(e) => eprintln!("error receiving message: {e}"),
        }
    }
}
