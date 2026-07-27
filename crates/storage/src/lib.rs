//! `RepositoryStorage` — the git hot path (`ARCHITECTURE.md` §3.4, §4.9).
//! POSIX-filesystem semantics: gitoxide opens a repo directory, mmaps
//! packfiles, and issues small range reads during graph walks. Local NVMe
//! today (`LocalFilesystemRepositoryStorage`); CephFS/NFS parity is P1-10.
//!
//! `BlobStore` (the *other* trait `ARCHITECTURE.md` §4.9 puts in this same
//! crate, for cold/large/write-once objects over OpenDAL/S3) is P1-9's
//! job, not this one — P1-1 only extracts what Phase 0 actually needed:
//! resolving a repo id to its on-disk bare-repo directory. Nothing in
//! Phase 0 called `open_pack`/`read_object_range`/`write_object`/
//! `list_objects` yet (they're unexercised until gitoxide plumbing or the
//! fork decorator, P1-8, needs them) — implemented for real here anyway
//! (not stubbed) since they're cheap, straightforward filesystem
//! operations, not a genuine unknown worth deferring.

use async_trait::async_trait;
use bytes::Bytes;
use common::{RepoId, Result};
use memmap2::Mmap;
use std::ops::Range;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

#[async_trait]
pub trait RepositoryStorage: Send + Sync {
    /// `GIT_PROJECT_ROOT`-relative bare-repo directory — gitoxide (or `git
    /// http-backend`, at launch, §6) opens this directly.
    fn repo_dir(&self, id: RepoId) -> PathBuf;
    async fn open_pack(&self, id: RepoId, name: &str) -> Result<Mmap>;
    async fn read_object_range(&self, id: RepoId, key: &str, range: Range<u64>) -> Result<Bytes>;
    async fn write_object(&self, id: RepoId, key: &str, data: &[u8]) -> Result<()>;
    async fn list_objects(&self, id: RepoId, prefix: &str) -> Result<Vec<String>>;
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

#[cfg(test)]
mod tests {
    use super::*;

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

        storage.write_object(id.clone(), "info/marker", b"hello storage").await.unwrap();
        let bytes = storage.read_object_range(id, "info/marker", 0..13).await.unwrap();
        assert_eq!(&bytes[..], b"hello storage");
    }

    #[tokio::test]
    async fn read_object_range_reads_only_the_requested_slice() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let id = repo_id();

        storage.write_object(id.clone(), "blob", b"0123456789").await.unwrap();
        let bytes = storage.read_object_range(id, "blob", 3..6).await.unwrap();
        assert_eq!(&bytes[..], b"345");
    }

    #[tokio::test]
    async fn list_objects_lists_directory_entries_under_prefix() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalFilesystemRepositoryStorage::new(root.path());
        let id = repo_id();

        storage.write_object(id.clone(), "objects/pack/pack-a.pack", b"a").await.unwrap();
        storage.write_object(id.clone(), "objects/pack/pack-b.pack", b"b").await.unwrap();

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
            .write_object(id.clone(), "objects/pack/pack-x.pack", b"PACK-fake-contents")
            .await
            .unwrap();
        let mmap = storage.open_pack(id, "pack-x.pack").await.unwrap();
        assert_eq!(&mmap[..4], b"PACK");
    }
}
