//! `BlobStore` — COLD/LARGE/write-once object storage (`ARCHITECTURE.md`
//! §3.4/§4.9): LFS blobs, CI artifacts, caches. The opposite access
//! pattern from [`crate::RepositoryStorage`] (streaming + presigned URLs,
//! not mmap + range reads), so it gets a separate trait rather than a
//! second implementation of the same one — Principle 2's whole point
//! ("the *right* trait for each access pattern").
//!
//! Backed by [`opendal`] so the concrete object-store backend is a config
//! swap, never a new implementation: `OpenDalBlobStore` is built once,
//! against whichever [`opendal::Operator`] its config produces, and every
//! trait method after that is backend-agnostic. P1-9's DoD names S3/MinIO
//! specifically; `services-fs` (a plain local directory) is also enabled
//! here — not because a filesystem backend is part of the target
//! architecture, but because running the *same* contract test against two
//! genuinely different real backends, with nothing but a different
//! [`BlobStoreConfig`] value, is the actual proof that "backend selection
//! is config-only" rather than an assertion about the code's shape.

use async_trait::async_trait;
use bytes::Bytes;
use common::{Error, Result};
use futures::{Stream, StreamExt};
use opendal::Operator;
use sha2::Digest;
use std::pin::Pin;
use std::time::Duration;
use url::Url;

/// A chunked byte stream — never buffers a whole object into memory, which
/// is the entire reason this trait exists separately from
/// `RepositoryStorage` (LFS blobs and CI artifacts can be gigabytes).
/// Chunk errors are `std::io::Error`, matching what `opendal`'s own
/// streaming types (and most of the Rust I/O ecosystem) already produce —
/// `common::Error` converts from it via `Error::Io` at the one point a
/// caller needs to fold a stream error into the rest of this crate's error
/// handling.
pub type ByteStream = Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>>;

/// What `stat` reports about a stored object — deliberately minimal (only
/// what every backend `opendal` supports can report), not a full S3
/// `HeadObject` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    pub size: u64,
    pub content_type: Option<String>,
    pub etag: Option<String>,
}

#[async_trait]
pub trait BlobStore: Send + Sync {
    /// Streams `key`'s content — never loads the whole object into memory.
    async fn get_stream(&self, key: &str) -> Result<ByteStream>;
    /// Streams `body` into `key` — same no-full-buffering guarantee on the
    /// write side.
    async fn put_stream(&self, key: &str, body: ByteStream) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
    async fn stat(&self, key: &str) -> Result<ObjectMeta>;
    /// A time-limited URL a client can `GET` directly against the object
    /// store — large transfers go client-to-store, never proxied through
    /// this platform's own pods.
    async fn presign_get(&self, key: &str, ttl: Duration) -> Result<Url>;
    /// The `PUT` counterpart of [`presign_get`](Self::presign_get).
    async fn presign_put(&self, key: &str, ttl: Duration) -> Result<Url>;
}

/// Reads one bounded object and verifies both its declared size and digest.
/// This is the common recovery boundary used by REST/MCP callers: an object
/// that changed after metadata publication is never returned as usable data.
pub async fn read_verified(
    store: &dyn BlobStore,
    key: &str,
    expected_sha256: &str,
    expected_size: u64,
    max_size: u64,
) -> Result<Bytes> {
    let metadata = store.stat(key).await?;
    if metadata.size != expected_size || metadata.size > max_size {
        return Err(Error::Conflict(format!("blob {key} failed size verification")));
    }
    let mut body = store.get_stream(key).await?;
    let mut bytes = Vec::with_capacity(metadata.size as usize);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(Error::Io)?;
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > max_size {
            return Err(Error::Conflict(format!("blob {key} exceeded the read limit")));
        }
    }
    let digest = sha2::Sha256::digest(&bytes);
    let actual_sha256: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if bytes.len() as u64 != expected_size || actual_sha256 != expected_sha256 {
        return Err(Error::Conflict(format!("blob {key} failed digest verification")));
    }
    Ok(Bytes::from(bytes))
}

/// Selects the `opendal` backend `OpenDalBlobStore` runs against. Adding a
/// backend here (a new `opendal` service feature + a new variant) is the
/// entire cost of supporting it — no trait method, no call site anywhere
/// else in the codebase, changes.
#[derive(Debug, Clone)]
pub enum BlobStoreConfig {
    /// Any S3-compatible object store — real AWS S3 or MinIO alike, since
    /// MinIO's entire purpose is speaking the S3 API. `endpoint` is what
    /// actually distinguishes them; there is deliberately no separate
    /// `Minio` variant; a different backend, at this granularity, is a
    /// different `endpoint`, not a different Rust type.
    S3(S3Config),
    /// A plain local directory via `opendal`'s own `fs` service — not part
    /// of the target architecture's backend list, kept here specifically
    /// so the config-only-backend-selection claim can be exercised against
    /// a second, genuinely different real backend without needing a
    /// MinIO container for every test that wants to prove it.
    Fs { root: String },
}

#[derive(Debug, Clone)]
pub struct S3Config {
    pub bucket: String,
    pub endpoint: String,
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

pub struct OpenDalBlobStore {
    operator: Operator,
}

impl OpenDalBlobStore {
    pub fn new(config: &BlobStoreConfig) -> Result<Self> {
        let operator = match config {
            BlobStoreConfig::S3(s3) => {
                // Deliberately does not call `.enable_virtual_host_style()`
                // — MinIO (and most non-AWS S3-compatible stores) need
                // path-style addressing, which is this builder's default.
                let builder = opendal::services::S3::default()
                    .bucket(&s3.bucket)
                    .endpoint(&s3.endpoint)
                    .region(&s3.region)
                    .access_key_id(&s3.access_key_id)
                    .secret_access_key(&s3.secret_access_key);
                Operator::new(builder).map_err(|e| Error::Other(e.to_string()))?
            }
            BlobStoreConfig::Fs { root } => {
                let builder = opendal::services::Fs::default().root(root);
                Operator::new(builder).map_err(|e| Error::Other(e.to_string()))?
            }
        };
        Ok(Self { operator })
    }
}

#[async_trait]
impl BlobStore for OpenDalBlobStore {
    async fn get_stream(&self, key: &str) -> Result<ByteStream> {
        let reader = self.operator.reader(key).await.map_err(|e| Error::Other(e.to_string()))?;
        let stream = reader.into_bytes_stream(..).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(Box::pin(stream))
    }

    async fn put_stream(&self, key: &str, mut body: ByteStream) -> Result<()> {
        let mut writer = self.operator.writer(key).await.map_err(|e| Error::Other(e.to_string()))?;
        while let Some(chunk) = body.next().await {
            writer.write(chunk.map_err(Error::Io)?).await.map_err(|e| Error::Other(e.to_string()))?;
        }
        writer.close().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<()> {
        self.operator.delete(key).await.map_err(|e| Error::Other(e.to_string()))
    }

    async fn stat(&self, key: &str) -> Result<ObjectMeta> {
        let meta = self.operator.stat(key).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(ObjectMeta {
            size: meta.content_length(),
            content_type: meta.content_type().map(String::from),
            etag: meta.etag().map(String::from),
        })
    }

    async fn presign_get(&self, key: &str, ttl: Duration) -> Result<Url> {
        let req = self.operator.presign_read(key, ttl).await.map_err(|e| Error::Other(e.to_string()))?;
        Url::parse(&req.uri().to_string()).map_err(|e| Error::Other(e.to_string()))
    }

    async fn presign_put(&self, key: &str, ttl: Duration) -> Result<Url> {
        let req = self.operator.presign_write(key, ttl).await.map_err(|e| Error::Other(e.to_string()))?;
        Url::parse(&req.uri().to_string()).map_err(|e| Error::Other(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream;

    /// Assumes `./scripts/`-provisioned dev MinIO with a `blobtest` bucket
    /// already created (`mc mb`) — this crate has no bucket-creation code
    /// of its own, matching real S3/MinIO's own requirement that a bucket
    /// exist before anything can be written to it.
    fn minio_config() -> BlobStoreConfig {
        BlobStoreConfig::S3(S3Config {
            bucket: "blobtest".to_string(),
            endpoint: "http://127.0.0.1:9000".to_string(),
            region: "us-east-1".to_string(),
            access_key_id: "platform".to_string(),
            secret_access_key: "platform123".to_string(),
        })
    }

    fn fs_config(root: &std::path::Path) -> BlobStoreConfig {
        BlobStoreConfig::Fs { root: root.to_string_lossy().to_string() }
    }

    /// The same body, run against two genuinely different real backends —
    /// this is what "backend selection is config-only" actually means: one
    /// code path, unaware which backend it is talking to. Streamed in
    /// three separate chunks, not one buffered write, so this exercises
    /// real streaming rather than a shape that could be satisfied by
    /// buffering everything into memory first and calling it a stream.
    async fn assert_get_put_stat_delete_round_trips(config: &BlobStoreConfig) {
        let store = OpenDalBlobStore::new(config).unwrap();
        let key = format!("contract-{}", uuid::Uuid::new_v4());

        let chunks: Vec<std::io::Result<Bytes>> =
            vec![Ok(Bytes::from_static(b"hello ")), Ok(Bytes::from_static(b"blob ")), Ok(Bytes::from_static(b"store"))];
        let body: ByteStream = Box::pin(stream::iter(chunks));
        store.put_stream(&key, body).await.unwrap();

        let mut received = store.get_stream(&key).await.unwrap();
        let mut collected = Vec::new();
        while let Some(chunk) = received.next().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(collected, b"hello blob store");

        let meta = store.stat(&key).await.unwrap();
        assert_eq!(meta.size, 16);

        store.delete(&key).await.unwrap();
        assert!(store.stat(&key).await.is_err(), "a deleted object must no longer stat");
    }

    #[tokio::test]
    async fn contract_suite_passes_against_a_local_filesystem_backend() {
        let root = tempfile::tempdir().unwrap();
        assert_get_put_stat_delete_round_trips(&fs_config(root.path())).await;
    }

    #[tokio::test]
    async fn verifier_rejects_an_object_corrupted_after_metadata_publication() {
        let root = tempfile::tempdir().unwrap();
        let store = OpenDalBlobStore::new(&fs_config(root.path())).unwrap();
        let key = "fault-injection-object";
        let original = Bytes::from_static(b"published checkpoint bytes");
        let expected: String = sha2::Sha256::digest(&original).iter().map(|byte| format!("{byte:02x}")).collect();
        let upload = original.clone();
        store.put_stream(key, Box::pin(stream::once(async move { Ok(upload) }))).await.unwrap();
        assert_eq!(read_verified(&store, key, &expected, original.len() as u64, 1024).await.unwrap(), original);

        // Simulate a storage-side mutation after the immutable checkpoint row
        // was published. Same-size corruption proves a stat-only check is not
        // enough and must be rejected by the digest boundary.
        std::fs::write(root.path().join(key), b"corrupted checkpoint bytes").unwrap();
        let error = read_verified(&store, key, &expected, original.len() as u64, 1024).await.unwrap_err();
        assert!(error.to_string().contains("digest verification"));
    }

    #[tokio::test]
    async fn contract_suite_passes_against_real_minio() {
        assert_get_put_stat_delete_round_trips(&minio_config()).await;
    }

    /// The DoD's own words: presigned GET/PUT round-trip. Only meaningful
    /// against a real HTTP-addressable object store — `fs` has no URL to
    /// presign against at all, confirmed by `opendal-service-fs` carrying
    /// no `presign_read`/`presign_write` support whatsoever.
    #[tokio::test]
    async fn presigned_get_and_put_round_trip_against_real_minio() {
        let store = OpenDalBlobStore::new(&minio_config()).unwrap();

        // PUT via a presigned URL with a plain HTTP client and NO
        // credentials at all — the entire point of presigning: a client
        // gets a time-limited capability without ever holding real
        // access-key credentials.
        let key = format!("presign-{}", uuid::Uuid::new_v4());
        let put_url = store.presign_put(&key, Duration::from_secs(60)).await.unwrap();
        let put_resp =
            reqwest::Client::new().put(put_url.as_str()).body("uploaded via presigned url").send().await.unwrap();
        assert!(put_resp.status().is_success(), "presigned PUT should succeed: {}", put_resp.status());

        // Confirm it actually landed via the store's own normal read path
        // — not just that the HTTP request didn't error.
        let mut stream = store.get_stream(&key).await.unwrap();
        let mut collected = Vec::new();
        while let Some(chunk) = stream.next().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(collected, b"uploaded via presigned url");

        // GET via a presigned URL, again with no credentials.
        let get_url = store.presign_get(&key, Duration::from_secs(60)).await.unwrap();
        let get_resp = reqwest::Client::new().get(get_url.as_str()).send().await.unwrap();
        assert_eq!(get_resp.status(), reqwest::StatusCode::OK);
        assert_eq!(get_resp.bytes().await.unwrap(), Bytes::from_static(b"uploaded via presigned url"));

        store.delete(&key).await.unwrap();
    }
}
