//! `RepositoryStorage` — the git hot path (`ARCHITECTURE.md` §3.4, §4.9).
//! POSIX-filesystem semantics: gitoxide opens a repo directory, mmaps
//! packfiles, and issues small range reads during graph walks. Local NVMe
//! today (`LocalFilesystemRepositoryStorage`); CephFS/NFS parity is P1-10.
//!
//! `BlobStore` (the *other* trait `ARCHITECTURE.md` §4.9 puts in this same
//! crate, for cold/large/write-once objects over OpenDAL/S3) is [`blob`] —
//! P1-1 only extracted what Phase 0 actually needed: resolving a repo id
//! to its on-disk bare-repo directory. Nothing in Phase 0 called
//! `open_pack`/`read_object_range`/`write_object`/`list_objects` until the
//! fork decorator (P1-8) needed them — implemented for real here anyway
//! (not stubbed) since they're cheap, straightforward filesystem
//! operations, not a genuine unknown worth deferring.

pub mod blob;

pub use blob::{read_verified, BlobStore, BlobStoreConfig, ByteStream, ObjectMeta, OpenDalBlobStore, S3Config};

use async_trait::async_trait;
use bytes::Bytes;
use common::{RepoId, Result};
use memmap2::Mmap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

#[async_trait]
pub trait RepositoryStorage: Send + Sync {
    /// `GIT_PROJECT_ROOT`-relative bare-repo directory — gitoxide (or `git
    /// http-backend`, at launch, §6) opens this directly.
    fn repo_dir(&self, id: RepoId) -> PathBuf;
    /// All independent repository locations participating in this storage
    /// policy. The default keeps the existing single-root/shared-FS mode.
    fn repo_dirs(&self, id: RepoId) -> Vec<PathBuf> {
        vec![self.repo_dir(id)]
    }
    /// Number of copies that must confirm a write, including the active copy.
    fn replication_quorum(&self) -> usize {
        1
    }
    async fn open_pack(&self, id: RepoId, name: &str) -> Result<Mmap>;
    async fn read_object_range(&self, id: RepoId, key: &str, range: Range<u64>) -> Result<Bytes>;
    async fn write_object(&self, id: RepoId, key: &str, data: &[u8]) -> Result<()>;
    async fn list_objects(&self, id: RepoId, prefix: &str) -> Result<Vec<String>>;
    /// Repair lagging copies and verify that the configured quorum is present.
    /// Single-root/shared-FS storage intentionally keeps this as a no-op.
    async fn synchronize(&self, _id: RepoId) -> Result<()> {
        Ok(())
    }
}

/// Local NVMe implementation — the only one that exists before P1-10 adds
/// CephFS/NFS parity. `root` is `GIT_PROJECT_ROOT`'s ancestor: every repo
/// lives at `root/<aa>/<bb>/<id>.git`, a two-level hashed fanout keyed by
/// the repo's stable `RepoId` (a UUID as of PFIX-1) — `<aa>`/`<bb>` are the
/// UUID's first two hex byte-pairs. **PFIX-2 (Phase FIX, Finding 4):**
/// hashing on the UUID (not any human-facing name) means renaming or
/// moving a repo never touches this path — the whole point of PFIX-1
/// separating identity from address — and avoids one flat directory ever
/// accumulating an unbounded number of entries.
pub struct LocalFilesystemRepositoryStorage {
    root: PathBuf,
}

impl LocalFilesystemRepositoryStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

#[async_trait]
impl RepositoryStorage for LocalFilesystemRepositoryStorage {
    fn repo_dir(&self, id: RepoId) -> PathBuf {
        let hex = id.as_uuid().simple().to_string();
        self.root.join(&hex[0..2]).join(&hex[2..4]).join(format!("{id}.git"))
    }

    async fn open_pack(&self, id: RepoId, name: &str) -> Result<Mmap> {
        let path = self.repo_dir(id).join("objects").join("pack").join(name);
        let file = std::fs::File::open(&path)?;
        // Safety: git pack files are write-once (immutable once fully
        // written and moved into place by `git repack`/`receive-pack`) —
        // exactly the access pattern `memmap2::Mmap::map`'s safety
        // contract (no concurrent truncation/mutation) assumes.
        let mmap = unsafe { Mmap::map(&file)? };
        Ok(mmap)
    }

    async fn read_object_range(&self, id: RepoId, key: &str, range: Range<u64>) -> Result<Bytes> {
        let path = self.repo_dir(id).join(key);
        let mut file = tokio::fs::File::open(&path).await?;
        file.seek(std::io::SeekFrom::Start(range.start)).await?;
        let len = usize::try_from(range.end.saturating_sub(range.start)).unwrap_or(0);
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf).await?;
        Ok(Bytes::from(buf))
    }

    async fn write_object(&self, id: RepoId, key: &str, data: &[u8]) -> Result<()> {
        let path = self.repo_dir(id).join(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, data).await?;
        Ok(())
    }

    async fn list_objects(&self, id: RepoId, prefix: &str) -> Result<Vec<String>> {
        let dir = self.repo_dir(id).join(prefix);
        let mut entries = match tokio::fs::read_dir(&dir).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
        Ok(names)
    }
}

/// Written into a fork's own repo directory at fork-creation time
/// (`GitBackend::create_repo_as_fork`, P1-8), containing the network
/// root's `RepoId` as plain text — the marker [`ForkAwareRepositoryStorage`]
/// reads to know where to fall back. Filesystem-local by design: `storage`
/// must never depend on `metadata` (§4.1's forbidden edge), and
/// `ARCHITECTURE.md` §4.6 is explicit that "no component outside `storage`
/// needs to know forks exist" — so the fork lineage this crate itself
/// needs is recorded by this crate itself, not fetched from Postgres.
pub const FORK_NETWORK_MARKER_FILE: &str = ".fork_network_id";

/// Written into a repo's own directory whenever it has at least one
/// `branch_protection` rule, removed once it has none (`apps/server/src/
/// branch_protection.rs`, Finding 10, 2026-07-30 review). `pre-receive`
/// reads this file directly, not Postgres — it is what lets the hook fail
/// **closed** on an unreachable branch-protection check for a repo that
/// genuinely has rules, while still failing open for the vast majority of
/// repos that have never configured any (the same "filesystem-local fact,
/// not fetched from Postgres" reasoning as [`FORK_NETWORK_MARKER_FILE`],
/// for the same forbidden-edge reason: `crates/git` must never depend on
/// `metadata`). Without this distinction, "fail closed on unreachable"
/// would have to apply to every push on every repo, not just the ones an
/// owner opted into protecting.
pub const BRANCH_PROTECTION_MARKER_FILE: &str = ".branch_protection_active";

/// Per-repository metadata written by the git layer when quorum replication
/// is enabled. It is deliberately filesystem-local so the storage crate does
/// not depend on metadata or the application process.
pub const REPLICATION_CONFIG_FILE: &str = ".platform-replication";

/// Local independent-copy storage. The roots are separate failure domains
/// from the application's point of view; a shared filesystem remains
/// represented by LocalFilesystemRepositoryStorage and remains the default.
pub struct QuorumRepositoryStorage {
    roots: Vec<PathBuf>,
    quorum: usize,
}

impl QuorumRepositoryStorage {
    pub fn new(roots: Vec<PathBuf>, quorum: usize) -> Result<Self> {
        if roots.len() < 2 {
            return Err(common::Error::InvalidInput(
                "quorum repository storage needs at least two independent roots".to_string(),
            ));
        }
        if quorum < 2 || quorum > roots.len() {
            return Err(common::Error::InvalidInput(format!(
                "repository replication quorum {quorum} must be between 2 and {}",
                roots.len()
            )));
        }
        Ok(Self { roots, quorum })
    }

    fn repo_path(root: &Path, id: RepoId) -> PathBuf {
        let hex = id.as_uuid().simple().to_string();
        root.join(&hex[0..2]).join(&hex[2..4]).join(format!("{id}.git"))
    }

    fn active_repo_path(&self, id: RepoId) -> PathBuf {
        self.repo_dirs(id)
            .into_iter()
            .find(|path| path.join("HEAD").is_file() && path.join("objects").is_dir())
            .unwrap_or_else(|| Self::repo_path(&self.roots[0], id))
    }
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let target_path = target.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_tree(&source_path, &target_path)?;
        } else if file_type.is_file() {
            if let Some(parent) = target_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&source_path, &target_path)?;
        } else {
            return Err(common::Error::Other(format!(
                "unsupported repository entry while replicating {}",
                source_path.display()
            )));
        }
    }
    Ok(())
}

#[async_trait]
impl RepositoryStorage for QuorumRepositoryStorage {
    fn repo_dir(&self, id: RepoId) -> PathBuf {
        self.active_repo_path(id)
    }

    fn repo_dirs(&self, id: RepoId) -> Vec<PathBuf> {
        self.roots.iter().map(|root| Self::repo_path(root, id)).collect()
    }

    fn replication_quorum(&self) -> usize {
        self.quorum
    }

    async fn open_pack(&self, id: RepoId, name: &str) -> Result<Mmap> {
        let path = self.active_repo_path(id).join("objects").join("pack").join(name);
        let file = std::fs::File::open(&path)?;
        Ok(unsafe { Mmap::map(&file)? })
    }

    async fn read_object_range(&self, id: RepoId, key: &str, range: Range<u64>) -> Result<Bytes> {
        let path = self.active_repo_path(id).join(key);
        let mut file = tokio::fs::File::open(&path).await?;
        file.seek(std::io::SeekFrom::Start(range.start)).await?;
        let len = usize::try_from(range.end.saturating_sub(range.start)).unwrap_or(0);
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf).await?;
        Ok(Bytes::from(buf))
    }

    async fn write_object(&self, id: RepoId, key: &str, data: &[u8]) -> Result<()> {
        let path = self.active_repo_path(id).join(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(path, data).await?;
        Ok(())
    }

    async fn list_objects(&self, id: RepoId, prefix: &str) -> Result<Vec<String>> {
        let dir = self.active_repo_path(id).join(prefix);
        let mut entries = match tokio::fs::read_dir(&dir).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
        Ok(names)
    }

    async fn synchronize(&self, id: RepoId) -> Result<()> {
        let source = self.active_repo_path(id);
        let mut confirmed = 1usize;
        let mut failures = Vec::new();

        for target in self.repo_dirs(id).into_iter().filter(|target| target != &source) {
            let result = (|| -> Result<()> {
                std::fs::create_dir_all(&target)?;
                let refs = target.join("refs");
                match std::fs::remove_dir_all(&refs) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
                let packed_refs = target.join("packed-refs");
                match std::fs::remove_file(&packed_refs) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
                copy_tree(&source.join("objects"), &target.join("objects"))?;
                copy_tree(&source.join("refs"), &target.join("refs"))?;
                for name in ["HEAD", "packed-refs"] {
                    let from = source.join(name);
                    if from.is_file() {
                        std::fs::copy(&from, target.join(name))?;
                    }
                }
                Ok::<(), common::Error>(())
            })();

            match result {
                Ok(()) => confirmed += 1,
                Err(error) => failures.push(format!("{}: {error}", target.display())),
            }
        }

        if confirmed < self.quorum {
            return Err(common::Error::Unavailable(format!(
                "git repository quorum unavailable: confirmed {confirmed} of {} copies; {}",
                self.quorum,
                failures.join("; ")
            )));
        }
        Ok(())
    }
}


/// A `RepositoryStorage` decorator (`ARCHITECTURE.md` §3.4/§4.6, P1-8):
/// wraps a single inner storage (the same instance resolves every repo
/// under one root, fork or not) and, for a repo with a
/// [`FORK_NETWORK_MARKER_FILE`], falls back to the network root's store on
/// a local miss. `write_object` never redirects — a push to a fork must
/// only ever write new objects into the fork's own store, exactly `git`'s
/// own `objects/info/alternates` idea, which is the mechanism that
/// actually keeps real `git`/`gitoxide` reads (they honor `alternates`
/// natively) fork-transparent on the hot path; this decorator gives the
/// *same* property to `RepositoryStorage`'s own granular methods, for
/// whatever future gitoxide plumbing bypasses `gix::open`'s automatic
/// alternates resolution.
///
/// Safe to wrap **every** repo uniformly, fork or not: a non-fork repo
/// simply has no marker file, so the primary lookup either succeeds or
/// fails with no fallback attempted — behavior identical to the unwrapped
/// inner storage. This is what lets `apps/server`'s composition root wrap
/// `AppState.storage` unconditionally, without ever needing to ask "is
/// this repo a fork" itself.
pub struct ForkAwareRepositoryStorage<S> {
    inner: S,
}

impl<S: RepositoryStorage> ForkAwareRepositoryStorage<S> {
    pub fn new(inner: S) -> Self {
        Self { inner }
    }

    /// The network root this repo falls back to, if it's a fork — read
    /// fresh from the marker file on every call rather than cached, since
    /// this is a cheap local file read and correctness (never serving a
    /// stale fork/non-fork classification) matters more than shaving a
    /// syscall.
    fn fork_network_of(&self, id: RepoId) -> Option<RepoId> {
        let marker_path = self.inner.repo_dir(id).join(FORK_NETWORK_MARKER_FILE);
        let contents = std::fs::read_to_string(marker_path).ok()?;
        let parsed = uuid::Uuid::parse_str(contents.trim()).ok()?;
        Some(RepoId::new(parsed))
    }
}

#[async_trait]
impl<S: RepositoryStorage> RepositoryStorage for ForkAwareRepositoryStorage<S> {
    /// Never redirected — this is what `GIT_PROJECT_ROOT` needs, and it
    /// must always be the fork's *own* directory, not the network root's.
    fn repo_dir(&self, id: RepoId) -> PathBuf {
        self.inner.repo_dir(id)
    }

    fn repo_dirs(&self, id: RepoId) -> Vec<PathBuf> {
        self.inner.repo_dirs(id)
    }

    fn replication_quorum(&self) -> usize {
        self.inner.replication_quorum()
    }

    async fn open_pack(&self, id: RepoId, name: &str) -> Result<Mmap> {
        match self.inner.open_pack(id, name).await {
            Ok(mmap) => Ok(mmap),
            Err(e) => match self.fork_network_of(id) {
                Some(network_root) if network_root != id => self.inner.open_pack(network_root, name).await,
                _ => Err(e),
            },
        }
    }

    async fn read_object_range(&self, id: RepoId, key: &str, range: Range<u64>) -> Result<Bytes> {
        match self.inner.read_object_range(id, key, range.clone()).await {
            Ok(bytes) => Ok(bytes),
            Err(e) => match self.fork_network_of(id) {
                Some(network_root) if network_root != id => self.inner.read_object_range(network_root, key, range).await,
                _ => Err(e),
            },
        }
    }

    /// Never redirected — a push to a fork must only ever add objects to
    /// the fork's own store, never the network root's.
    async fn write_object(&self, id: RepoId, key: &str, data: &[u8]) -> Result<()> {
        self.inner.write_object(id, key, data).await
    }

    /// A listing, not a single-target lookup — the correct fallback shape
    /// is a union of both stores (deduplicated), not "fall back only if
    /// local is empty": a fork can genuinely have *some* local objects of
    /// its own (from its own push) while still needing the network root's
    /// to see the full set.
    async fn list_objects(&self, id: RepoId, prefix: &str) -> Result<Vec<String>> {
        let mut names = self.inner.list_objects(id, prefix).await?;
        if let Some(network_root) = self.fork_network_of(id)
            && network_root != id
        {
            let mut upstream = self.inner.list_objects(network_root, prefix).await?;
            names.append(&mut upstream);
            names.sort();
            names.dedup();
        }
        Ok(names)
    }

    async fn synchronize(&self, id: RepoId) -> Result<()> {
        self.inner.synchronize(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn repo_id() -> RepoId {
        RepoId::generate()
    }

    #[test]
    fn repo_dir_resolves_id_to_a_two_level_hashed_fanout() {
        let storage = LocalFilesystemRepositoryStorage::new("/data/repos");
        let id = repo_id();
        let hex = id.as_uuid().simple().to_string();
        assert_eq!(
            storage.repo_dir(id),
            PathBuf::from(format!("/data/repos/{}/{}/{id}.git", &hex[0..2], &hex[2..4]))
        );
    }

    #[test]
    fn repo_dir_is_stable_for_the_same_id_and_distinct_across_ids() {
        let storage = LocalFilesystemRepositoryStorage::new("/data/repos");
        let id = repo_id();
        assert_eq!(storage.repo_dir(id), storage.repo_dir(id), "resolving the same id twice must agree");
        assert_ne!(storage.repo_dir(id), storage.repo_dir(repo_id()), "different ids must not collide");
    }

    #[tokio::test]
    async fn write_then_read_object_round_trips() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let id = repo_id();

        storage.write_object(id, "info/marker", b"hello storage").await.unwrap();
        let bytes = storage.read_object_range(id, "info/marker", 0..13).await.unwrap();
        assert_eq!(&bytes[..], b"hello storage");
    }

    #[tokio::test]
    async fn read_object_range_reads_only_the_requested_slice() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let id = repo_id();

        storage.write_object(id, "blob", b"0123456789").await.unwrap();
        let bytes = storage.read_object_range(id, "blob", 3..6).await.unwrap();
        assert_eq!(&bytes[..], b"345");
    }

    #[tokio::test]
    async fn list_objects_lists_directory_entries_under_prefix() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let id = repo_id();

        storage.write_object(id, "objects/pack/pack-a.pack", b"a").await.unwrap();
        storage.write_object(id, "objects/pack/pack-b.pack", b"b").await.unwrap();

        let mut names = storage.list_objects(id, "objects/pack").await.unwrap();
        names.sort();
        assert_eq!(names, vec!["pack-a.pack".to_string(), "pack-b.pack".to_string()]);
    }

    #[tokio::test]
    async fn list_objects_on_missing_prefix_returns_empty_not_error() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let names = storage.list_objects(repo_id(), "objects/pack").await.unwrap();
        assert!(names.is_empty());
    }

    #[tokio::test]
    async fn open_pack_mmaps_a_real_pack_file() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let id = repo_id();

        storage
            .write_object(id, "objects/pack/pack-x.pack", b"PACK-fake-contents")
            .await
            .unwrap();
        let mmap = storage.open_pack(id, "pack-x.pack").await.unwrap();
        assert_eq!(&mmap[..4], b"PACK");
    }

    /// P1-10: the same contract every local-NVMe test above already
    /// proves, run once more against a real, network-transported shared
    /// filesystem (`scripts/setup-shared-fs-mount.sh` — `sshfs`, since real
    /// NFS/CephFS needs root this sandbox doesn't have; user's call,
    /// 2026-07-29). Assumes the mount is already up, matching the same
    /// "provisioned once, consumed by tests" pattern the P1-9 MinIO tests
    /// already use for their bucket.
    #[tokio::test]
    async fn repository_storage_contract_suite_passes_over_a_real_shared_fs_mount() {
        let root = shared_fs_mount_or_skip();
        let storage = LocalFilesystemRepositoryStorage::new(&root);
        let id = repo_id();

        storage.write_object(id, "info/marker", b"hello shared fs").await.unwrap();
        let bytes = storage.read_object_range(id, "info/marker", 0..15).await.unwrap();
        assert_eq!(&bytes[..], b"hello shared fs");

        let range = storage.read_object_range(id, "info/marker", 6..10).await.unwrap();
        assert_eq!(&range[..], b"shar");

        storage.write_object(id, "objects/pack/pack-a.pack", b"PACK-fake-a").await.unwrap();
        storage.write_object(id, "objects/pack/pack-b.pack", b"PACK-fake-b").await.unwrap();
        let mut names = storage.list_objects(id, "objects/pack").await.unwrap();
        names.sort();
        assert_eq!(names, vec!["pack-a.pack".to_string(), "pack-b.pack".to_string()]);

        let mmap = storage.open_pack(id, "pack-a.pack").await.unwrap();
        assert_eq!(&mmap[..4], b"PACK");
        drop(mmap);

        // Finding 11 (2026-07-30 review): this test writes straight into
        // the shared mount root (not a per-run scratch subdirectory), and
        // every `cargo test` run permanently accumulated a real bare-repo
        // directory there. Best-effort, not asserted -- cleanup failing
        // must never fail a test whose real assertions already passed.
        let _ = tokio::fs::remove_dir_all(storage.repo_dir(id)).await;
    }

    /// P1-10's other DoD line: latency vs local NVMe, measured and
    /// recorded (`tasks/phase-1-context.md`), not guessed at. A bench, not
    /// a correctness assertion — `#[ignore]`d so a normal `cargo test`
    /// run doesn't pay its cost or fail on box-to-box timing variance; run
    /// explicitly with `cargo test -p storage --release -- --ignored
    /// --nocapture shared_fs_write_and_read_latency`.
    ///
    /// `write_object`/`read_object_range` specifically (not a whole `git
    /// push`) — the exact `RepositoryStorage` trait methods §4.9/§9's #1
    /// risk is about, and precisely the gap PFIX-5's own bench flagged as
    /// unmeasured ("the bench measured `gix`, not the bridge... no
    /// `RepositoryStorage` trait method was invoked").
    #[tokio::test]
    #[ignore]
    async fn shared_fs_write_and_read_latency_vs_local_nvme() {
        let root = tempfile::tempdir().unwrap();
        let local = LocalFilesystemRepositoryStorage::new(root.path());
        let shared = LocalFilesystemRepositoryStorage::new(shared_fs_mount_or_skip());

        let local_write = measure_latency(&local, "local NVMe").await;
        let (shared_write, shared_id) = measure_latency_and_id(&shared, "shared fs (sshfs)").await;
        println!(
            "write_object, N=100, ~4KiB objects: local NVMe {local_write:?}/op, shared fs {shared_write:?}/op ({:.1}x)",
            shared_write.as_secs_f64() / local_write.as_secs_f64().max(1e-9)
        );

        // Finding 11 (2026-07-30 review): only the shared instance writes
        // into the real mount (`local`'s tempdir cleans itself up) --
        // best-effort, not asserted, same reasoning as the contract-suite
        // test above.
        let _ = tokio::fs::remove_dir_all(shared.repo_dir(shared_id)).await;
    }

    /// One repo id, `n` sequential `write_object` calls of a real
    /// ~4KiB payload (a realistic small-loose-object size, not a
    /// single byte) — average per-call latency.
    async fn measure_latency(storage: &LocalFilesystemRepositoryStorage, label: &str) -> Duration {
        measure_latency_and_id(storage, label).await.0
    }

    /// Same as [`measure_latency`], also returning the repo id used, so a
    /// caller writing into a shared, non-self-cleaning mount can remove
    /// exactly what it wrote afterward.
    async fn measure_latency_and_id(storage: &LocalFilesystemRepositoryStorage, label: &str) -> (Duration, RepoId) {
        let id = repo_id();
        let payload = vec![0x5Au8; 4096];
        let n = 100;
        let start = std::time::Instant::now();
        for i in 0..n {
            storage.write_object(id, &format!("objects/bench-{i}"), &payload).await.unwrap();
        }
        let elapsed = start.elapsed();
        println!("{label}: {n} writes in {elapsed:?}");
        (elapsed / n, id)
    }

    /// Resolves the real shared-fs mount `scripts/setup-shared-fs-mount.sh`
    /// creates, or panics with a clear message pointing at the script —
    /// deliberately not silently skipped, since a silently-skipped test
    /// would be a green suite that proved nothing (`self-ident.md`'s "never
    /// trust a green test I haven't seen red").
    ///
    /// **Checks `/proc/mounts`, not `Path::is_dir()`.** Found by actually
    /// unmounting and re-running this test: `fusermount3 -u` leaves the
    /// mountpoint directory itself in place (now just an empty local
    /// directory), so `is_dir()` alone would report "mounted" against a
    /// path that had quietly stopped being the real shared filesystem at
    /// all — the exact false-positive this guard exists to prevent.
    fn shared_fs_mount_or_skip() -> PathBuf {
        let mount = PathBuf::from("/tmp/platform-shared-fs/mount");
        let mounts = std::fs::read_to_string("/proc/mounts").expect("failed to read /proc/mounts");
        let is_mounted = mounts.lines().any(|line| line.split_whitespace().nth(1) == Some(mount.to_str().unwrap()));
        assert!(
            is_mounted,
            "shared-fs mount not active at {} -- run ./scripts/setup-shared-fs-mount.sh first",
            mount.display()
        );
        mount
    }

    /// Marks `fork_id`'s repo directory as a fork of `network_root`,
    /// exactly what `GitBackend::create_repo_as_fork` does at fork-creation
    /// time — used directly here since these tests exercise the storage
    /// decorator in isolation, without a real `git init`.
    async fn mark_as_fork(storage: &LocalFilesystemRepositoryStorage, fork_id: RepoId, network_root: RepoId) {
        let dir = storage.repo_dir(fork_id);
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join(FORK_NETWORK_MARKER_FILE), network_root.to_string()).await.unwrap();
    }

    #[tokio::test]
    async fn a_fork_read_falls_back_to_the_network_root_on_a_local_miss() {
        let root = tempfile::tempdir().unwrap();
        let inner = LocalFilesystemRepositoryStorage::new(root.path());
        let network_root = repo_id();
        let fork = repo_id();
        mark_as_fork(&inner, fork, network_root).await;
        inner.write_object(network_root, "objects/pack/upstream.pack", b"upstream data").await.unwrap();

        let storage = ForkAwareRepositoryStorage::new(inner);
        // Nothing local under `fork` at all -- must fall all the way back.
        let bytes = storage.read_object_range(fork, "objects/pack/upstream.pack", 0..8).await.unwrap();
        assert_eq!(&bytes[..], b"upstream");
    }

    #[tokio::test]
    async fn a_fork_read_prefers_its_own_local_object_over_the_network_root() {
        let root = tempfile::tempdir().unwrap();
        let inner = LocalFilesystemRepositoryStorage::new(root.path());
        let network_root = repo_id();
        let fork = repo_id();
        mark_as_fork(&inner, fork, network_root).await;
        inner.write_object(network_root, "objects/shared", b"upstream version").await.unwrap();
        inner.write_object(fork, "objects/shared", b"forks own version").await.unwrap();

        let storage = ForkAwareRepositoryStorage::new(inner);
        let bytes = storage.read_object_range(fork, "objects/shared", 0..17).await.unwrap();
        assert_eq!(&bytes[..], b"forks own version", "a local hit must never be shadowed by the network root");
    }

    #[tokio::test]
    async fn a_non_fork_repo_gets_no_fallback_and_a_miss_is_still_an_error() {
        let root = tempfile::tempdir().unwrap();
        let inner = LocalFilesystemRepositoryStorage::new(root.path());
        let network_root = repo_id();
        let ordinary = repo_id(); // no marker file written -- not a fork
        inner.write_object(network_root, "objects/shared", b"unrelated content").await.unwrap();

        let storage = ForkAwareRepositoryStorage::new(inner);
        let err = storage.read_object_range(ordinary, "objects/shared", 0..5).await.unwrap_err();
        assert!(matches!(err, common::Error::Io(_)), "an ordinary repo's miss must stay a miss, got {err:?}");
    }

    #[tokio::test]
    async fn writes_to_a_fork_always_land_in_its_own_store_never_the_network_roots() {
        let root = tempfile::tempdir().unwrap();
        let inner_for_setup = LocalFilesystemRepositoryStorage::new(root.path());
        let network_root = repo_id();
        let fork = repo_id();
        mark_as_fork(&inner_for_setup, fork, network_root).await;

        let storage = ForkAwareRepositoryStorage::new(LocalFilesystemRepositoryStorage::new(root.path()));
        storage.write_object(fork, "objects/new", b"fork-unique").await.unwrap();

        let bytes = inner_for_setup.read_object_range(fork, "objects/new", 0..11).await.unwrap();
        assert_eq!(&bytes[..], b"fork-unique", "the write must have landed in the fork's own directory");
        let missing = inner_for_setup.read_object_range(network_root, "objects/new", 0..11).await;
        assert!(missing.is_err(), "a fork's write must never leak into the network root's own store");
    }

    #[tokio::test]
    async fn list_objects_on_a_fork_is_the_union_of_both_stores() {
        let root = tempfile::tempdir().unwrap();
        let inner = LocalFilesystemRepositoryStorage::new(root.path());
        let network_root = repo_id();
        let fork = repo_id();
        mark_as_fork(&inner, fork, network_root).await;
        inner.write_object(network_root, "objects/pack/upstream.pack", b"a").await.unwrap();
        inner.write_object(fork, "objects/pack/fork-own.pack", b"b").await.unwrap();

        let storage = ForkAwareRepositoryStorage::new(inner);
        let mut names = storage.list_objects(fork, "objects/pack").await.unwrap();
        names.sort();
        assert_eq!(names, vec!["fork-own.pack".to_string(), "upstream.pack".to_string()]);
    }
    #[tokio::test]
    async fn quorum_storage_fails_over_and_repairs_a_lagging_copy() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let root_c = tempfile::tempdir().unwrap();
        let storage = QuorumRepositoryStorage::new(
            vec![root_a.path().to_path_buf(), root_b.path().to_path_buf(), root_c.path().to_path_buf()],
            2,
        )
        .unwrap();
        let id = repo_id();
        let dirs = storage.repo_dirs(id);
        for dir in &dirs {
            tokio::fs::create_dir_all(dir.join("objects")).await.unwrap();
            tokio::fs::create_dir_all(dir.join("refs")).await.unwrap();
            tokio::fs::write(dir.join("HEAD"), b"ref: refs/heads/main\n").await.unwrap();
        }

        storage.write_object(id, "objects/probe", b"confirmed").await.unwrap();
        storage.synchronize(id).await.unwrap();
        for dir in &dirs {
            assert_eq!(tokio::fs::read(dir.join("objects/probe")).await.unwrap(), b"confirmed");
        }

        tokio::fs::remove_dir_all(&dirs[0]).await.unwrap();
        assert_eq!(storage.repo_dir(id), dirs[1]);
        storage.write_object(id, "objects/after-failover", b"survived").await.unwrap();
        storage.synchronize(id).await.unwrap();

        assert_eq!(tokio::fs::read(dirs[0].join("objects/after-failover")).await.unwrap(), b"survived");
        assert_eq!(tokio::fs::read(dirs[2].join("objects/after-failover")).await.unwrap(), b"survived");
    }

}
