//! A boot regression test: the whole server (`serve`, the function behind `async_main`)
//! starts against a Kafka broker of its own and answers. Nothing else exercises the boot
//! order, the config overrides or the background tasks, so a change to `main.rs` could break
//! them with every other test green.
//!
//! The broker is a Redpanda container started with `podman` (the image of
//! `docker-compose.yml`) on a free port and removed when the test ends. It is a private one on
//! purpose: the consumers join fixed consumer groups (`audit-service`, `commit-indexer`, ...),
//! and on the stand's broker they would take partitions from the running server.
//!
//! Without `podman` or the image the test says so and returns; set `BOOT_TEST_REQUIRED=1`
//! (CI) to make that a failure.

use super::*;
use rdkafka::consumer::{BaseConsumer, Consumer};
use rdkafka::ClientConfig;
use std::process::Command;
use std::time::Duration;

const REDPANDA_IMAGE: &str = "docker.io/redpandadata/redpanda:v26.1.2";

/// A Redpanda container on `127.0.0.1:<free port>`, removed on drop (also on panic).
struct PrivateRedpanda {
    name: String,
    brokers: String,
}

impl PrivateRedpanda {
    fn start() -> Result<Self, String> {
        let podman = |args: &[&str]| Command::new("podman").args(args).output();
        podman(&["--version"]).map_err(|e| format!("podman is not available: {e}"))?;
        if !podman(&["image", "exists", REDPANDA_IMAGE]).map(|o| o.status.success()).unwrap_or(false) {
            return Err(format!("the image {REDPANDA_IMAGE} is not in the local podman store (podman pull {REDPANDA_IMAGE})"));
        }
        // A free port, advertised as it is: the client must reach the broker at the address the
        // broker tells it, so the port inside and outside the container is the same.
        let port = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?.local_addr().map_err(|e| e.to_string())?.port();
        let name = format!("egp-boot-test-{}", Uuid::new_v4());
        let publish = format!("127.0.0.1:{port}:{port}");
        let kafka = format!("--kafka-addr=PLAINTEXT://0.0.0.0:{port}");
        let advertise = format!("--advertise-kafka-addr=PLAINTEXT://127.0.0.1:{port}");
        let out = podman(&[
            "run", "-d", "--rm", "--name", &name, "--label", "egp-test=boot", "-p", &publish, REDPANDA_IMAGE,
            "redpanda", "start", "--smp=1", "--memory=512M", "--reserve-memory=0M", "--overprovisioned", "--node-id=0", "--check=false", &kafka, &advertise,
        ])
        .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("podman run failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let broker = Self { name, brokers: format!("127.0.0.1:{port}") };
        broker.wait_until_ready()?;
        Ok(broker)
    }

    fn wait_until_ready(&self) -> Result<(), String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while std::time::Instant::now() < deadline {
            if self.topics().is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Err(format!("the private Redpanda {} did not answer in 120 s", self.name))
    }

    fn topics(&self) -> Result<Vec<String>, String> {
        let consumer: BaseConsumer = ClientConfig::new().set("bootstrap.servers", &self.brokers).set("group.id", "boot-test-probe").create().map_err(|e| e.to_string())?;
        let metadata = consumer.fetch_metadata(None, Duration::from_secs(3)).map_err(|e| e.to_string())?;
        Ok(metadata.topics().iter().map(|t| t.name().to_string()).collect())
    }
}

impl Drop for PrivateRedpanda {
    fn drop(&mut self) {
        let _ = Command::new("podman").args(["rm", "-f", &self.name]).output();
    }
}

/// A booted server keeps blocking threads (consumers, git, SSH) that a runtime waits for when it
/// is dropped, so a test that fails halfway would hang instead of failing. The runtime is shut
/// down with a timeout, after the test body has panicked or returned, and the panic is re-raised.
#[test]
fn the_whole_server_boots_against_a_private_broker_and_answers() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(boot_and_check())));
    runtime.shutdown_timeout(Duration::from_secs(5));
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn boot_and_check() {
    let broker = match PrivateRedpanda::start() {
        Ok(broker) => broker,
        Err(why) => {
            assert!(std::env::var("BOOT_TEST_REQUIRED").is_err(), "the boot test is required but cannot run: {why}");
            eprintln!("SKIPPED the boot test (set BOOT_TEST_REQUIRED=1 to make this a failure): {why}");
            return;
        }
    };
    assert_ne!(broker.brokers, "127.0.0.1:9092", "the boot test must never use the stand's broker");

    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    let cfg = AppConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        ssh_bind_addr: "127.0.0.1:0".to_string(),
        repo_root: path("repos"),
        search_index_dir: path("search-index"),
        ssh_host_key_path: path("ssh_host_key"),
        keycloak_jwks_state_path: path("keycloak-jwks.json"),
        blob_store_backend: "fs".to_string(),
        blob_store_fs_root: path("blob-store"),
        tls_enabled: false,
        intelligence_enabled: false, // the ONNX bundle is loaded by the stand, not by a unit run
        otlp_endpoint: None,
        kafka_brokers: broker.brokers.clone(),
        database_url: test_support::ephemeral_db_url().await,
        ..AppConfig::default()
    };

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let mut server = tokio::spawn(serve(cfg, BootOptions { ready: Some(ready_tx), install_tracing: false }));
    let info = tokio::select! {
        info = ready_rx => info.expect("the server stopped before it reported that it is ready"),
        finished = &mut server => panic!("the server ended during boot: {finished:?}"),
        _ = tokio::time::sleep(Duration::from_secs(180)) => panic!("the server was not ready in 180 s"),
    };

    // Every request is bounded: a server that booted but does not answer is a red test, not a hang.
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap();
    let base = format!("http://{}", info.http);

    // The public listener answers, and the compiled build is the one that runs.
    let health = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    assert_eq!(health.text().await.unwrap(), "ok");

    // A real credential reaches a real handler (identity provider, PAT, authorizer, database).
    let pool = test_support::ephemeral_db_pool().await;
    let auth = tokio::time::timeout(Duration::from_secs(30), authenticated_as(&pool, "boot-test-user")).await.expect("minting a PAT took more than 30 s");
    let build: serde_json::Value =
        client.get(format!("{base}/build-info")).header("authorization", &auth).send().await.unwrap().json().await.unwrap();
    assert_eq!(build["git_sha"], option_env!("APP_BUILD_GIT_SHA").unwrap_or("unknown"));
    let repos = client.get(format!("{base}/repos")).header("authorization", &auth).send().await.unwrap();
    assert_eq!(repos.status(), 200, "an authenticated list of repositories must answer");

    let unauth = client.get(format!("{base}/build-info")).send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    // `apply_config` took effect: the default config is strict about organizations, while
    // `build_state` alone builds a non-strict authorizer, so a repository without an
    // organization is refused only when the override ran.
    let no_org = client
        .post(format!("{base}/repos"))
        .header("authorization", &auth)
        .json(&serde_json::json!({"path": format!("boot-no-org-{}", Uuid::new_v4())}))
        .send()
        .await
        .unwrap();
    let no_org_status = no_org.status();
    let no_org_body = no_org.text().await.unwrap();
    assert!(no_org_status.is_client_error() && no_org_body.contains("org_id"), "strict org scoping must be on after boot, got {no_org_status}: {no_org_body}");

    // The second git transport serves SSH, and the hook listener is bound.
    let mut ssh = tokio::net::TcpStream::connect(info.ssh).await.expect("the SSH port must accept");
    let mut banner = [0u8; 8];
    tokio::time::timeout(Duration::from_secs(10), tokio::io::AsyncReadExt::read_exact(&mut ssh, &mut banner)).await.expect("no SSH banner in 10 s").unwrap();
    assert_eq!(&banner[..7], b"SSH-2.0", "the SSH port must speak SSH");
    tokio::net::TcpStream::connect(info.internal).await.expect("the internal hooks listener must accept");

    // The background tasks ran: their consumers provisioned their topics on the private broker.
    let mut topics = broker.topics().unwrap();
    for _ in 0..30 {
        if BOOT_TOPICS.iter().all(|expected| topics.iter().any(|t| t == expected)) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        topics = broker.topics().unwrap();
    }
    topics.sort();
    eprintln!("topics on the private broker after boot: {topics:?}");
    for expected in BOOT_TOPICS {
        assert!(topics.iter().any(|t| t == expected), "the topic {expected} was not provisioned; a background task did not start. Topics: {topics:?}");
    }

    server.abort();
    let _ = server.await;
}

/// The dead-letter topic of every consumer `serve` spawns when the intelligence layer is off.
/// `ensure_topic_exists` creates each one while its consumer starts, so each is a trace of one
/// `spawn_*` call; the domain topics are left out because the broker creates those itself, when a
/// consumer subscribes, and not at a moment the test can rely on under load.
const BOOT_TOPICS: &[&str] = &[
    "agent-run-feedback.dlq",
    "ai-review-trigger.dlq",
    "architecture-conformance-trigger.dlq",
    "architecture-import.dlq",
    "audit-events.dlq",
    "code-search-indexer.dlq",
    "commit-indexer.dlq",
    "policy-changed.dlq",
    "push-mirror-indexer.dlq",
    "search-indexer.dlq",
    "spec-import.dlq",
    "spec-traceability-trigger.dlq",
    "verify-trigger.dlq",
    "webhook-deliveries.dlq",
];
