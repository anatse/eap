//! Keeps the controller's dispatch catalog in step with the platform's
//! (`model-provider-admin` task 3.1, REQ-MPA-004, decisions MPA3/MPA4).
//!
//! The controller polls `GET /agent-catalog` with the ETag it holds; the answer
//! replaces the catalog it dispatches from, without a restart. The platform is
//! authoritative once it has a catalog; until then the JSON from the environment
//! stands. If the platform cannot be reached, or answers something the
//! controller cannot parse, the last good catalog keeps working and the status
//! says how old it is and why the sync failed. A bad answer never replaces a
//! good catalog.

use crate::PlatformTaskClient;
use agent_controller_core::DispatchCatalog;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogSource {
    /// `APP_AGENT_CONTROLLER_PROFILE_CATALOG`, the bootstrap.
    Env,
    /// The platform's catalog, fetched and current.
    Platform,
    /// The platform's catalog, kept because the last sync failed.
    LastGood,
}

impl CatalogSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Platform => "platform",
            Self::LastGood => "last_good",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogStatus {
    pub source: CatalogSource,
    pub etag: Option<String>,
    /// Time since the catalog in use was last confirmed by the platform.
    pub age: Option<Duration>,
    pub error: Option<String>,
}

/// What one poll returned.
#[derive(Debug)]
pub enum Fetched {
    NotModified,
    Catalog { body: Vec<u8>, etag: Option<String> },
}

#[derive(Debug, Default)]
struct State {
    catalog: Option<DispatchCatalog>,
    source: Option<CatalogSource>,
    etag: Option<String>,
    confirmed_at: Option<Instant>,
    error: Option<String>,
}

/// The catalog the event loop dispatches from, shared with the poller and with
/// the metrics endpoint.
#[derive(Debug, Default)]
pub struct CatalogHandle(RwLock<State>);

impl CatalogHandle {
    /// The bootstrap catalog from the environment.
    pub fn seed_env(&self, catalog: Option<DispatchCatalog>) {
        let mut state = self.0.write().unwrap();
        state.source = catalog.as_ref().map(|_| CatalogSource::Env);
        state.catalog = catalog;
    }

    /// A snapshot to dispatch from; a poll that lands afterwards does not
    /// change a dispatch already in progress.
    pub fn current(&self) -> Option<DispatchCatalog> {
        self.0.read().unwrap().catalog.clone()
    }

    pub fn etag(&self) -> Option<String> {
        self.0.read().unwrap().etag.clone()
    }

    pub fn status(&self) -> CatalogStatus {
        self.snapshot().1
    }

    /// REQ-ECI-002: the catalog and the status that describes that very
    /// snapshot, read under one lock. A dispatch that read them separately
    /// could pair one catalog with another snapshot's ETag/source and mistake
    /// an unconfirmed snapshot for a confirmed one.
    pub fn snapshot(&self) -> (Option<DispatchCatalog>, CatalogStatus) {
        let state = self.0.read().unwrap();
        (
            state.catalog.clone(),
            CatalogStatus {
                source: state.source.unwrap_or(CatalogSource::Env),
                etag: state.etag.clone(),
                age: state.confirmed_at.map(|at| at.elapsed()),
                error: state.error.clone(),
            },
        )
    }

    /// Folds one poll's outcome into the state.
    pub fn apply(&self, outcome: anyhow::Result<Fetched>) {
        let mut state = self.0.write().unwrap();
        match outcome {
            Ok(Fetched::NotModified) => {
                // Only a catalog that came from the platform can be "not modified".
                if matches!(state.source, Some(CatalogSource::Platform | CatalogSource::LastGood)) {
                    state.source = Some(CatalogSource::Platform);
                    state.confirmed_at = Some(Instant::now());
                    state.error = None;
                }
            }
            Ok(Fetched::Catalog { body, etag }) => match DispatchCatalog::from_json(&body) {
                Ok(catalog) if catalog.profiles.is_empty() && catalog.deployments.is_empty() && catalog.runtimes.is_empty() => {
                    // The platform has nothing yet: the bootstrap keeps standing.
                    state.error = None;
                }
                Ok(catalog) => {
                    state.catalog = Some(catalog);
                    state.source = Some(CatalogSource::Platform);
                    state.etag = etag;
                    state.confirmed_at = Some(Instant::now());
                    state.error = None;
                }
                Err(error) => Self::fail(&mut state, format!("the platform's catalog could not be parsed: {error}")),
            },
            Err(error) => Self::fail(&mut state, error.to_string()),
        }
    }

    fn fail(state: &mut State, error: String) {
        // Keep dispatching from what works; say that it is no longer confirmed.
        if state.source == Some(CatalogSource::Platform) {
            state.source = Some(CatalogSource::LastGood);
        }
        state.error = Some(error);
    }
}

/// One `GET /agent-catalog`, conditional on the ETag the controller holds.
pub async fn fetch(client: &PlatformTaskClient, etag: Option<&str>) -> anyhow::Result<Fetched> {
    let mut request = client.http.get(format!("{}/agent-catalog", client.base_url)).basic_auth("git", Some(&client.bearer_token));
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let response = request.send().await?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(Fetched::NotModified);
    }
    if !status.is_success() {
        anyhow::bail!("the platform answered HTTP {status} for /agent-catalog");
    }
    let etag = response.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok(Fetched::Catalog { body: response.bytes().await?.to_vec(), etag })
}

pub async fn sync_once(handle: &CatalogHandle, client: &PlatformTaskClient) {
    let etag = handle.etag();
    handle.apply(fetch(client, etag.as_deref()).await);
}

/// Polls for the life of the process. The first poll is immediate, so a
/// controller that starts after the catalog was loaded has it at once.
pub fn spawn_poller(handle: Arc<CatalogHandle>, client: PlatformTaskClient, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            sync_once(&handle, &client).await;
            let status = handle.status();
            match &status.error {
                Some(error) => tracing::warn!(source = status.source.as_str(), %error, "catalog sync failed; dispatching from the last good catalog"),
                None => tracing::debug!(source = status.source.as_str(), etag = ?status.etag, "catalog sync ok"),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_controller_core::DispatchCatalog;

    fn catalog_json(deployments: usize) -> Vec<u8> {
        let deployment = |i: usize| {
            serde_json::json!({"id": format!("d{i}"), "version": 1, "provider": "openai-compatible", "model_id": "m", "base_url": "http://x/v1", "compatibility_profile": "ollama-json-content-v1",
                "credential_ref": {"store": "kubernetes", "name": "k"}, "ready": true, "max_concurrency": 1})
        };
        serde_json::to_vec(&serde_json::json!({
            "profiles": [{"id": "p", "version": 1, "ready": true, "capabilities": [], "isolation": "standard", "image_digest": "i", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60}],
            "deployments": (0..deployments).map(deployment).collect::<Vec<_>>(),
            "runtimes": [], "assignments": []
        }))
        .unwrap()
    }

    fn env_catalog() -> DispatchCatalog {
        DispatchCatalog::from_json(&catalog_json(1)).unwrap()
    }

    fn handle_with_env() -> CatalogHandle {
        let handle = CatalogHandle::default();
        handle.seed_env(Some(env_catalog()));
        handle
    }

    #[test]
    fn the_platform_catalog_replaces_the_environment_one_and_its_etag_is_kept() {
        let handle = handle_with_env();
        assert_eq!(handle.status().source, CatalogSource::Env);
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(2), etag: Some("\"abc\"".into()) }));
        let status = handle.status();
        assert_eq!((status.source, status.etag.as_deref(), status.error), (CatalogSource::Platform, Some("\"abc\""), None));
        assert_eq!(handle.current().unwrap().deployments.len(), 2, "the platform's catalog is the one in use");
    }

    #[test]
    fn a_platform_with_no_catalog_yet_leaves_the_bootstrap_standing() {
        let handle = handle_with_env();
        handle.apply(Ok(Fetched::Catalog { body: serde_json::to_vec(&serde_json::json!({"profiles": [], "deployments": [], "runtimes": [], "assignments": []})).unwrap(), etag: Some("\"e\"".into()) }));
        assert_eq!(handle.status().source, CatalogSource::Env);
        assert_eq!(handle.current().unwrap().deployments.len(), 1);
        assert_eq!(handle.etag(), None, "nothing to be conditional on: it polls again next time");
    }

    #[test]
    fn not_modified_confirms_the_platform_catalog_and_does_not_touch_the_environment_one() {
        let env_only = handle_with_env();
        env_only.apply(Ok(Fetched::NotModified));
        assert_eq!(env_only.status().source, CatalogSource::Env, "a 304 cannot refer to a catalog the controller never had from the platform");
        let handle = handle_with_env();
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(2), etag: Some("\"a\"".into()) }));
        handle.apply(Err(anyhow::anyhow!("down")));
        assert_eq!(handle.status().source, CatalogSource::LastGood);
        handle.apply(Ok(Fetched::NotModified));
        let status = handle.status();
        assert_eq!((status.source, status.error), (CatalogSource::Platform, None), "the platform is confirming what the controller holds");
    }

    #[test]
    fn an_unreachable_platform_keeps_the_last_good_catalog_and_says_how_old_it_is_and_why() {
        let handle = handle_with_env();
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(2), etag: Some("\"a\"".into()) }));
        handle.apply(Err(anyhow::anyhow!("connection refused")));
        let status = handle.status();
        assert_eq!(status.source, CatalogSource::LastGood);
        assert_eq!(status.error.as_deref(), Some("connection refused"));
        assert!(status.age.is_some(), "the age of the catalog in use is reported");
        assert_eq!(handle.current().unwrap().deployments.len(), 2, "dispatching goes on from the last good catalog");
    }

    #[test]
    fn a_failure_before_the_platform_ever_answered_leaves_the_bootstrap_as_it_is() {
        let handle = handle_with_env();
        handle.apply(Err(anyhow::anyhow!("no route")));
        let status = handle.status();
        assert_eq!((status.source, status.error.as_deref()), (CatalogSource::Env, Some("no route")));
        assert_eq!(handle.current().unwrap().deployments.len(), 1);
    }

    #[test]
    fn an_answer_the_controller_cannot_parse_never_replaces_a_good_catalog() {
        let handle = handle_with_env();
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(2), etag: Some("\"a\"".into()) }));
        let mut junk: serde_json::Value = serde_json::from_slice(&catalog_json(3)).unwrap();
        junk["revision"] = serde_json::json!(9);
        handle.apply(Ok(Fetched::Catalog { body: serde_json::to_vec(&junk).unwrap(), etag: Some("\"b\"".into()) }));
        let status = handle.status();
        assert_eq!(status.source, CatalogSource::LastGood);
        assert!(status.error.unwrap().contains("could not be parsed"));
        assert_eq!(handle.current().unwrap().deployments.len(), 2);
        assert_eq!(handle.etag().as_deref(), Some("\"a\""), "the validator still names the catalog that is in use");
    }

    #[test]
    fn recovery_after_a_failure_returns_to_the_platform_catalog() {
        let handle = handle_with_env();
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(2), etag: Some("\"a\"".into()) }));
        handle.apply(Err(anyhow::anyhow!("down")));
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(4), etag: Some("\"c\"".into()) }));
        let status = handle.status();
        assert_eq!((status.source, status.error, status.etag.as_deref()), (CatalogSource::Platform, None, Some("\"c\"")));
        assert_eq!(handle.current().unwrap().deployments.len(), 4);
    }

    /// The real `fetch`, over a real socket: it authenticates as the platform
    /// expects, sends the ETag it holds, understands 304 and 200, and a
    /// platform that goes away leaves the last good catalog in use.
    #[tokio::test]
    async fn sync_once_talks_to_the_platform_conditionally_and_survives_it_going_away() {
        use std::sync::Mutex;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        struct Platform {
            body: Vec<u8>,
            etag: String,
            requests: Vec<(String, Option<String>, Option<String>)>,
            broken: bool,
        }
        let platform = Arc::new(Mutex::new(Platform { body: catalog_json(2), etag: "\"v1\"".into(), requests: Vec::new(), broken: false }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = platform.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let shared = shared.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&raw).to_string();
                    let header = |name: &str| head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix(&format!("{name}:")).map(|v| v.trim().to_owned()));
                    let reply = {
                        let mut p = shared.lock().unwrap();
                        p.requests.push((head.lines().next().unwrap_or("").to_owned(), header("authorization"), header("if-none-match")));
                        if p.broken {
                            "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned().into_bytes()
                        } else if header("if-none-match").as_deref() == Some(p.etag.as_str()) {
                            format!("HTTP/1.1 304 Not Modified\r\netag: {}\r\nconnection: close\r\n\r\n", p.etag).into_bytes()
                        } else {
                            let mut out = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\netag: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", p.etag, p.body.len()).into_bytes();
                            out.extend_from_slice(&p.body);
                            out
                        }
                    };
                    let _ = socket.write_all(&reply).await;
                });
            }
        });

        let client = PlatformTaskClient::new(&base, "the-pat").unwrap();
        let handle = handle_with_env();

        sync_once(&handle, &client).await;
        assert_eq!((handle.status().source, handle.current().unwrap().deployments.len()), (CatalogSource::Platform, 2));
        {
            let p = platform.lock().unwrap();
            assert_eq!(p.requests[0].0, "GET /agent-catalog HTTP/1.1");
            assert!(p.requests[0].1.as_deref().is_some_and(|a| a.starts_with("basic ")), "it authenticates with the PAT: {:?}", p.requests[0].1);
        }

        // Nothing changed: the controller sends the ETag and keeps what it has.
        sync_once(&handle, &client).await;
        assert_eq!(handle.status().error, None);
        assert_eq!(handle.current().unwrap().deployments.len(), 2);
        assert_eq!(platform.lock().unwrap().requests[1].2.as_deref(), Some("\"v1\""), "the second poll is conditional on the ETag it holds");

        // The platform's catalog is edited: the next poll picks it up.
        {
            let mut p = platform.lock().unwrap();
            p.body = catalog_json(5);
            p.etag = "\"v2\"".into();
        }
        sync_once(&handle, &client).await;
        assert_eq!((handle.etag().as_deref(), handle.current().unwrap().deployments.len()), (Some("\"v2\""), 5));

        // The platform breaks: the last good catalog stays in use, with the reason.
        platform.lock().unwrap().broken = true;
        sync_once(&handle, &client).await;
        let status = handle.status();
        assert_eq!(status.source, CatalogSource::LastGood);
        assert!(status.error.unwrap().contains("500"));
        assert_eq!(handle.current().unwrap().deployments.len(), 5);
    }

    /// REQ-ECI-002: a dispatch reads the catalog and the status of that very
    /// snapshot together. The ETag/source never describe another snapshot.
    #[test]
    fn snapshot_returns_the_catalog_and_its_own_status_together() {
        let handle = handle_with_env();
        handle.apply(Ok(Fetched::Catalog { body: catalog_json(2), etag: Some("\"v1\"".into()) }));
        let (catalog, status) = handle.snapshot();
        assert_eq!(catalog.unwrap().deployments.len(), 2);
        assert_eq!((status.source, status.etag.as_deref(), status.error), (CatalogSource::Platform, Some("\"v1\""), None));

        handle.apply(Err(anyhow::anyhow!("down")));
        let (catalog, status) = handle.snapshot();
        assert_eq!(catalog.unwrap().deployments.len(), 2, "the last good catalog stays in use");
        assert_eq!((status.source, status.error.as_deref()), (CatalogSource::LastGood, Some("down")));

        handle.apply(Ok(Fetched::NotModified));
        let (_, status) = handle.snapshot();
        assert_eq!((status.source, status.error), (CatalogSource::Platform, None), "304 reconfirms the same snapshot");
    }
}
