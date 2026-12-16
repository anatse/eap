//! `GitBackend` — refs, packs, protocol, object graph (`ARCHITECTURE.md`
//! §3.4). Depends only on `storage` + `common`, never `auth`/`metadata` —
//! the forbidden edges P1-1's lint enforces.
//!
//! **P1-1 scope note (2026-07-27):** Phase 0's actual transport is a full
//! CGI pass-through to `git http-backend` (see [`smart_http`]), which
//! negotiates the smart-HTTP protocol itself as a black box — our code
//! never sees discrete wants/haves. That can't be decomposed into typed
//! `upload_pack`/`receive_pack` trait calls without a real protocol-v2
//! implementation (a genuine later migration, `ARCHITECTURE.md` §6). So:
//! `create_repo` (git-init subprocess) and `list_refs`/`update_ref` (gix,
//! extending the P0-7 read spike) are real; everything else on
//! [`GitBackend`] returns [`common::Error::NotImplemented`], tagged with
//! the task expected to build it for real — see each method's doc comment.

mod git_binary;
pub mod code_rank;
pub mod glob;
pub mod smart_http;
pub mod ssh_transport;
pub mod submodules;

pub use git_binary::{GitBinaryBackend, has_binary_extension, EMPTY_TREE_OID};

use async_trait::async_trait;
use common::{Oid, RepoId, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub name: String,
    pub target: Oid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefUpdate {
    pub name: String,
    pub old: Oid,
    pub new: Oid,
}

/// Placeholder shape for a pack byte stream — real streaming (rather than
/// a buffered `Vec<u8>`) matters once `upload_pack`/`receive_pack` get a
/// real implementation; not before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackStream(pub Vec<u8>);

/// Implemented for P2-3. A tree-to-tree diff: one [`FileChange`] per
/// changed path, in the order `gix`'s own tree-diff walk produces them
/// (path order, not any UI-imposed sort — a caller wanting a specific
/// order sorts it).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TreeDiff {
    pub files: Vec<FileChange>,
    /// REQ-OPS-010: at least one file's line content was left out because
    /// [`DiffBudget`] ran out. The file list itself is always complete, so
    /// this is the only way a caller can tell "nothing more changed" apart
    /// from "we stopped paying for content."
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffContentPage {
    pub content: String,
    pub next_offset: Option<usize>,
}

/// REQ-OPS-010: how much blob content one tree diff may read in order to
/// build line hunks. The bound exists because the hunks are the expensive
/// part: a tree that adds a vendored dependency directory turns into
/// millions of individually allocated [`DiffLine::content`] strings, and a
/// single request then costs gigabytes.
///
/// The budget is checked against each blob's *header* size before its data
/// is read, never after the hunks already exist — a limit applied after
/// materialisation would leave the peak exactly where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffBudget {
    /// Total bytes of blob content this diff may read. A file whose old and
    /// new blobs would not fit in what is left is returned with its path and
    /// change kind but no hunks, marked [`FileChange::truncated`].
    pub max_content_bytes: u64,
}

impl DiffBudget {
    /// Enough for an ordinary review diff — a few thousand changed lines —
    /// while a vendored tree or a generated lockfile dump hits the bound.
    pub const DEFAULT_MAX_CONTENT_BYTES: u64 = 4 * 1024 * 1024;

    pub fn new(max_content_bytes: u64) -> Self {
        Self { max_content_bytes }
    }

    /// For the callers that genuinely need every byte (indexing a
    /// repository's whole content, not showing it to a human). Named, so
    /// that "this call is unbounded" is a visible decision at the call site
    /// rather than the silent default it used to be.
    pub fn unlimited() -> Self {
        Self { max_content_bytes: u64::MAX }
    }
}

impl Default for DiffBudget {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_CONTENT_BYTES)
    }
}

/// What kind of change happened to one path between the two trees.
/// `Renamed`/`Copied` carry the source path and a `similarity_percent`
/// (0–100, `gix`'s own rewrite-detection score — the same concept `git
/// diff -M`'s "R” status line percentage names) rather than a bare
/// boolean, since "is this really the same file, renamed" is a threshold
/// judgment call the UI (or a caller) may want to see the confidence of,
/// not just a yes/no this type would otherwise flatten away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Deleted,
    Modified,
    Renamed { from: String, similarity_percent: u8 },
    Copied { from: String, similarity_percent: u8 },
}

/// One changed path. `old_oid`/`new_oid` are `None` exactly when there is
/// no old/new blob — `Added` has no `old_oid`, `Deleted` has no `new_oid`.
/// `hunks` is empty for a binary file (or a rename/copy with no content
/// change) — `is_binary` is what a caller checks *first*, since an empty
/// `hunks` alone can't distinguish "binary" from "renamed with identical
/// content."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub kind: ChangeKind,
    pub old_oid: Option<Oid>,
    pub new_oid: Option<Oid>,
    pub is_binary: bool,
    pub hunks: Vec<DiffHunk>,
    /// REQ-OPS-010: this path changed, but its content was not read because
    /// the [`DiffBudget`] was already spent. `hunks` is empty for the same
    /// reason a binary file's is, so a caller must check this before
    /// rendering "no content changes". `is_binary` is `false` here because
    /// nothing was read to decide it — not because the file is known text.
    pub truncated: bool,
}

/// REQ-OPS-011: one changed path's identity and change kind, with no blob
/// content read at all — not even the cheap header-only `blob_size` check
/// [`GitBackend::diff_tree`]'s own [`DiffBudget`] performs per file before
/// deciding whether to skip it. A rename/copy still carries its
/// `similarity_percent` (`gix` computes that from tree metadata during the
/// same walk, not from blob content), but there is no `is_binary` or
/// `hunks` field here — determining either requires reading content, which
/// this type exists specifically to avoid needing. Produced by
/// [`GitBackend::diff_tree_paths`]; see that method's own doc for why this
/// is a distinct type and call, not [`FileChange`] with its content fields
/// left at some default value that could be misread as "known empty"
/// rather than "never read."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathChange {
    pub path: String,
    pub kind: ChangeKind,
    pub old_oid: Option<Oid>,
    pub new_oid: Option<Oid>,
}

/// One unified-diff-style hunk — the same shape `git diff`'s own
/// `@@ -old_start,old_lines +new_start,new_lines @@` header describes,
/// so a UI rendering this needs no translation layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStrategy {
    Recursive,
    Ort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeResult {
    pub tree: Oid,
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub email: String,
}

/// NF-23: a tracked blob's git mode, the three real shapes `git
/// update-index --cacheinfo` accepts for a *file* entry. `040000` (tree)
/// and `160000` (gitlink/submodule) are deliberately not represented
/// here — both are structural, never something a single blob write
/// produces, and [`GitBackend::write_tree_with_files`] only ever writes
/// blobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileMode {
    Regular,
    Executable,
    /// A symlink's real git content **is** its target path, as plain
    /// text bytes — the same content a real `ln -s <target> <path>`
    /// followed by `git add` would hash. No separate "target" field:
    /// [`FileOp::Write`]'s own `content` carries it.
    Symlink,
}

impl FileMode {
    /// The exact string `git update-index --cacheinfo <mode>,<sha>,<path>`
    /// expects.
    pub fn as_cacheinfo_str(&self) -> &'static str {
        match self {
            FileMode::Regular => "100644",
            FileMode::Executable => "100755",
            FileMode::Symlink => "120000",
        }
    }
}

/// NF-23: one file operation inside a [`GitBackend::write_tree_with_files`]
/// call — a real write (add or replace, with a real mode), a delete, or a
/// patch. `path` is the tree path (`git update-index`'s own convention: no
/// leading `/`, `/`-separated for a nested path).
///
/// `Patch` exists for the MCP `propose_file_change` tool's own diff-mode
/// (the architectural gap named live: a full-content `Write` forces a
/// caller to reproduce a large file byte-for-byte just to change a few
/// lines, and a caller that gets that reconstruction wrong silently
/// corrupts every untouched byte it never needed to touch at all). It reads
/// the *current* content of `path` — the running write-tree-with-files
/// batch's own pending value for `path` if an earlier op in the same call
/// already wrote it, otherwise `path`'s real blob at `base` — requires
/// `old_content` to occur in it **exactly once**, and replaces that one
/// occurrence with `new_content`. Anything else (path missing at `base`,
/// content not valid UTF-8, zero or more-than-one occurrence) is a real
/// error, never a guessed match — the same unambiguity contract a local
/// find-and-replace edit already gives a caller working against its own
/// checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOp {
    Write { path: String, mode: FileMode, content: Vec<u8> },
    Delete { path: String },
    Patch { path: String, mode: FileMode, old_content: String, new_content: String },
}

impl FileOp {
    fn path(&self) -> &str {
        match self {
            FileOp::Write { path, .. } => path,
            FileOp::Delete { path } => path,
            FileOp::Patch { path, .. } => path,
        }
    }
}

/// One commit's full metadata, as [`GitBackend::commit_log`] walks it —
/// P2-6's own read shape for `ARCHITECTURE.md` §4.8's `COMMIT` read-model
/// ("sha, author, committer, message, parents, authored/committed
/// timestamps"). `author`/`author_time` and `committer`/`committer_time`
/// are deliberately separate (a rebase, cherry-pick, or `git commit
/// --amend` changes the committer without touching the author) — the same
/// distinction `create_commit`'s own doc names as real and not collapsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub oid: Oid,
    /// Zero for a root commit, one for an ordinary commit, two or more
    /// for a merge — never collapsed or truncated, unlike `rebase`'s own
    /// linear-replay restriction elsewhere in this trait.
    pub parents: Vec<Oid>,
    pub author: Signature,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub committer: Signature,
    pub committer_time: chrono::DateTime<chrono::Utc>,
    pub message: String,
}

/// One immediate entry inside a tree, as [`GitBackend::list_tree`] lists
/// them — a directory listing, not a recursive walk (a caller wanting a
/// subdirectory's own contents calls again with that entry's own path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub name: String,
    pub oid: Oid,
    pub is_dir: bool,
    /// Git mode `160000`: a pinned submodule commit, not a readable blob.
    /// Keeping this distinct prevents browse callers from asking the blob
    /// reader to decode a commit object as file content.
    pub is_submodule: bool,
}

/// One line of one file that contains a searched substring
/// ([`GitBackend::grep_tree`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepHit {
    pub path: String,
    /// 0-based, like a SCIP occurrence's `start_line`.
    pub line: usize,
    /// The line, without its newline, cut to 240 characters.
    pub text: String,
}

/// What [`GitBackend::search_tree`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeSearch {
    pub files: Vec<code_rank::FileMatch>,
    /// Files with at least one matching line, before the cut to `max_files`.
    pub files_matched: usize,
    /// The walk stopped at the byte limit before the whole tree was read.
    pub truncated: bool,
}

/// Bounds of one [`GitBackend::grep_tree`] walk: the platform, not the caller's
/// pattern, decides how much of a repository a search may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepLimits {
    /// Directories (or files) by repository-relative prefix that are not entered.
    pub exclude_prefixes: Vec<String>,
    pub max_hits: usize,
    /// Larger files are skipped, not truncated.
    pub max_file_bytes: u64,
    /// The walk stops once this many bytes of file content have been read.
    pub max_total_bytes: u64,
}

/// One line of a file at a given commit, as [`GitBackend::blame`] attributes
/// it — `line_number` is that line's 1-indexed position in the file at
/// `commit` (not at the commit that introduced it), so a straight iteration
/// over the returned `Vec` reconstructs the file top to bottom, one
/// [`CommitInfo`]-shaped attribution per line, the shape a blame-view UI
/// gutter needs directly without any client-side re-sorting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    pub oid: Oid,
    pub author: Signature,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub summary: String,
    pub line_number: usize,
    pub content: String,
}

/// The result of [`GitBackend::rebase`] — either every commit in the
/// replayed range landed, or the first one that conflicted stopped it,
/// matching `git rebase`'s own "stop at the first conflict" behavior
/// (P2-2 does not implement conflict-resolution continuation, only
/// detection — see the trait method's own doc).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebaseOutcome {
    Completed { new_tip: Oid },
    ConflictAt { new_tip_before_conflict: Option<Oid>, conflicting_commit: Oid, conflicts: Vec<String> },
}

#[derive(Clone, PartialEq, Eq, Default)]
pub struct RemoteCredentials {
    pub username: Option<String>,
    pub password_or_token: Option<String>,
    pub ssh_private_key: Option<String>,
    pub known_hosts: Option<String>,
}

impl std::fmt::Debug for RemoteCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteCredentials")
            .field("username", &self.username.as_ref().map(|_| "<redacted>"))
            .field("password_or_token", &self.password_or_token.as_ref().map(|_| "<redacted>"))
            .field("ssh_private_key", &self.ssh_private_key.as_ref().map(|_| "<redacted>"))
            .field("known_hosts", &self.known_hosts.as_ref().map(|_| "<configured>"))
            .finish()
    }
}



#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchReport {
    pub updated_refs: Vec<RefUpdate>,
    pub diverged_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushReport {
    pub updated_refs: Vec<RefUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefSpec(pub String);

/// `receive-pack` quarantines a push's incoming objects in a temp directory
/// until `pre-receive` returns, invisible to any process opening the repo
/// by path — including the long-running server process `merge_base` runs
/// in (Finding 1, 2026-07-30 cross-architecture review). `pre-receive`'s
/// own environment has `GIT_OBJECT_DIRECTORY` pointing at that quarantine
/// directory (whose own `objects/info/alternates` git writes to point back
/// at the real store) and `GIT_ALTERNATE_OBJECT_DIRECTORIES` alongside it;
/// forwarding both, captured from the hook's real environment, is what
/// lets `merge_base` resolve objects that haven't landed in the repo's
/// permanent `objects/` directory yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineObjectDirs {
    pub object_directory: String,
    pub alternate_object_directories: Option<String>,
}

#[async_trait]
pub trait GitBackend: Send + Sync {
    async fn create_repo(&self, id: RepoId) -> Result<()>;

    /// Not yet implemented — P1-8 (`ForkAwareRepositoryStorage`).
    async fn create_repo_as_fork(&self, id: RepoId, network_root: RepoId) -> Result<()>;

    async fn list_refs(&self, id: RepoId) -> Result<Vec<Ref>>;

    /// Idempotent: if `name` is already at `new`, returns `Ok(())` rather
    /// than a CAS-conflict error — absorbs duplicate delivery from
    /// stateless, non-sticky routing (§4.3) without requiring any
    /// per-repo lock.
    ///
    /// **`old` all-zeros (`"0".repeat(40)`) means "create `name`, and
    /// reject if it already exists"** — the same sentinel real git's own
    /// `git-receive-pack` wire protocol already uses for "this is a new
    /// ref," reused here rather than inventing a second convention
    /// (Phase 7's `propose_file_change` is this branch's first real
    /// caller; every prior caller only ever CAS-updates a ref it already
    /// knows the current tip of). **`new` all-zeros means "delete `name`,
    /// CAS'd against `old`"** — the symmetric other half of that same
    /// wire-protocol convention (NF-16, `branches::delete_branch` this
    /// half's first real caller).
    async fn update_ref(&self, id: RepoId, name: &str, old: Oid, new: Oid) -> Result<()>;

    /// Update an existing source branch while verifying a distinct target
    /// branch tip in the same repository and ref transaction.
    async fn update_ref_with_target_guard(
        &self,
        id: RepoId,
        source: &str,
        expected_source: &Oid,
        new_source: &Oid,
        target: &str,
        expected_target: &Oid,
    ) -> Result<()>;

    /// Not yet implemented — real protocol-v2 negotiation, tracked under
    /// §6's gitoxide-transport migration. Phase 0's actual transport
    /// bypasses this entirely (see [`smart_http`]).
    async fn upload_pack(&self, id: RepoId, wants: &[Oid], haves: &[Oid]) -> Result<PackStream>;
    /// Not yet implemented — see `upload_pack`.
    async fn receive_pack(&self, id: RepoId, pack: PackStream) -> Result<Vec<RefUpdate>>;

    /// Implemented for P2-3 — `gix`'s tree-diff walk (rewrite/rename
    /// detection included, `blob-diff` feature) for the structural half,
    /// `similar` for line-level hunks on non-binary content. In-process,
    /// no subprocess — this is exactly the read-shaped operation §6 names
    /// gitoxide as the right engine for.
    ///
    /// `budget` (REQ-OPS-010) bounds the blob content this call may read to
    /// build hunks. The changed-path list is unaffected by it: every changed
    /// path is always returned, with [`FileChange::truncated`] marking the
    /// ones whose content was skipped.
    async fn diff_tree(&self, id: RepoId, from: Oid, to: Oid, budget: DiffBudget) -> Result<TreeDiff>;
    /// Like [`GitBackend::diff_tree`], but reads blob content only for the
    /// `[offset, offset + limit)` window of changed files. The file list is
    /// complete on every call and the window is stable, so a UI can load a
    /// large diff page by page instead of one request per file: each call opens
    /// the repository once and walks the tree once, never N+1.
    async fn diff_tree_page(&self, id: RepoId, from: Oid, to: Oid, budget: DiffBudget, offset: usize, limit: usize) -> Result<TreeDiff>;
    /// Read one bounded byte window from a single path's unified diff.
    async fn diff_file_page(&self, id: RepoId, from: Oid, to: Oid, path: &str, offset: usize, limit: usize) -> Result<DiffContentPage> {
        let _ = (id, from, to, path, offset, limit);
        Err(common::Error::NotImplemented("GitBackend::diff_file_page"))
    }
    /// REQ-OPS-011: the composition of a diff — changed paths, their kind,
    /// and old/new oids, including rename/copy detection — without building
    /// line hunks or reading any blob content. Not the same as calling
    /// `diff_tree` with `DiffBudget::new(0)`: a zero budget still reads
    /// every changed blob's header to compute its size before deciding it
    /// doesn't fit, so its cost still grows with the number of changed
    /// paths *and* one header read each, where this method's cost is
    /// bounded purely by path count. `design.md`'s own deferred option C
    /// ("split API: path-list endpoint + content-on-demand endpoint") is
    /// this method, not a separate REST/MCP surface — the two write
    /// callers that only ever wanted paths (`CODEOWNERS` routing, an
    /// incremental indexer re-reading content through
    /// [`GitBackend::read_blob_at_path`] itself) call this directly.
    async fn diff_tree_paths(&self, id: RepoId, from: Oid, to: Oid) -> Result<Vec<PathChange>>;
    /// Commits on `start`'s own first-parent chain whose diff against that
    /// parent touched `path`, newest first. Adoption needs "the latest
    /// accepted MR that changed this tasks.md", and asking git to walk the
    /// master line with a pathspec is one bounded read, where checking every
    /// merged MR in the database opened the repository and diffed once per
    /// row (seconds per preview on a busy repository).
    async fn first_parent_commits_touching_path(&self, id: RepoId, start: Oid, path: &str) -> Result<Vec<Oid>>;
    /// Implemented for P2-5 — reads one file's raw bytes out of the tree
    /// `commit_or_tree` resolves to (a commit peels to its tree, matching
    /// `diff_tree`'s own endpoints), via `gix`'s in-process tree lookup —
    /// the same read-shaped, gitoxide-appropriate operation `diff_tree`
    /// is. `Ok(None)` when `path` doesn't exist in that tree — a repo
    /// with no `CODEOWNERS` file (P2-5's own first caller) is the normal
    /// case this exists to represent, not an error.
    async fn read_blob_at_path(&self, id: RepoId, commit_or_tree: Oid, path: &str) -> Result<Option<Vec<u8>>>;
    /// Implemented for UI-1a (`tasks/ui-workstream.md`) — the immediate
    /// entries (files and subdirectories) at `path` inside the tree
    /// `commit_or_tree` resolves to (root when `path` is empty), one
    /// level deep — not recursive, the shape a file-tree browser UI needs
    /// per click/expand, not a whole-tree walk it would have to re-filter
    /// client-side. Same read-shaped, gitoxide-appropriate operation
    /// `read_blob_at_path`/`diff_tree` already are, and the same "absence
    /// is a normal case, not an error" contract: `Ok(None)` when `path`
    /// doesn't exist, or resolves to a file rather than a directory.
    async fn list_tree(&self, id: RepoId, commit_or_tree: Oid, path: &str) -> Result<Option<Vec<TreeEntry>>>;
    /// Deterministic substring search over the text files of the tree
    /// `commit_or_tree` resolves to (agent-coding-iteration REQ-ACI-009: the
    /// platform finds the place to edit without a model). Case-sensitive,
    /// in tree order, so the same commit and needle always give the same hits.
    /// Binary files, files above `limits.max_file_bytes`, submodules and
    /// `limits.exclude_prefixes` are skipped. In-process via `gix`, like
    /// [`list_tree`](Self::list_tree). An empty needle is `InvalidInput`.
    async fn grep_tree(&self, id: RepoId, commit_or_tree: Oid, needle: &str, limits: &GrepLimits) -> Result<Vec<GrepHit>>;
    /// Ranked search of the text files of the tree by the words of a query (`search_code`, see
    /// [`code_rank`]): the best `max_files` files with their best lines, line numbers 1-based. Walks the
    /// tree like [`grep_tree`](Self::grep_tree), with the same bounds, optionally only under `path_prefix`.
    /// `truncated` says the walk stopped at `limits.max_total_bytes` before it saw every file.
    async fn search_tree(&self, id: RepoId, commit_or_tree: Oid, words: &[String], path_prefix: Option<&str>, limits: &GrepLimits, max_files: usize) -> Result<TreeSearch>;
    /// Backlog item 2 (the "about this repository" sidebar): every real
    /// file (not directory) reachable from `commit_or_tree`'s own root,
    /// recursively, with its real blob size in bytes — the language
    /// breakdown and total repository size the sidebar shows both derive
    /// from this one walk. In-process via `gix`, same reasoning as
    /// [`list_tree`](Self::list_tree)/[`read_blob_at_path`](Self::read_blob_at_path):
    /// no subprocess, no shelling out to `git ls-tree`. Errors, rather than
    /// an empty result, on an oid that doesn't resolve to a real tree —
    /// same contract [`diff_tree`](Self::diff_tree) already has; a caller
    /// resolves a real branch/commit tip first (`resolve_head`/a real ref
    /// lookup), same as it already must for every other tree-shaped read
    /// here.
    async fn list_files_with_sizes(&self, id: RepoId, commit_or_tree: Oid) -> Result<Vec<(String, u64)>>;
    /// Implemented for P2-6 — every commit reachable from `include` but
    /// not from `exclude` (`exclude = None` walks the whole history from
    /// `include`), each with full metadata, via `gix`'s in-process
    /// revision walk (`Repository::rev_walk`/`with_hidden`) — the same
    /// read-shaped, gitoxide-appropriate operation `diff_tree` and
    /// `read_blob_at_path` are. Order is whatever `gix`'s own default
    /// walk order produces (unspecified beyond that) — the commit/branch
    /// indexer upserts each row independently, so order is not a
    /// correctness property this method needs to guarantee.
    async fn commit_log(&self, id: RepoId, exclude: Option<Oid>, include: Oid) -> Result<Vec<CommitInfo>>;
    /// Counts `ahead`/`behind` for many tips against one base, opening the
    /// repository once and decoding no commit metadata. The branch list used to
    /// call `commit_log` twice per branch, which re-opened the repository and
    /// loaded every commit's author, committer and message just to count them;
    /// that made a large branch list take seconds.
    async fn branch_divergence(&self, id: RepoId, base: Oid, tips: Vec<Oid>) -> Result<Vec<(i64, i64)>>;
    /// Implemented for UI-2a (`tasks/ui-workstream.md`) — a real page of
    /// history for a commit-list UI, not `commit_log`'s own "the entire
    /// range" shape. Walks from `start` (inclusive) newest-first by commit
    /// time (`gix`'s `Sorting::ByCommitTime(NewestFirst)`, matching `git
    /// log`'s own default order — `commit_log` itself deliberately leaves
    /// order unspecified since its only callers, the commit/search
    /// indexers, upsert each row independently and never depended on it)
    /// and stops lazily after `limit` commits — the walk never touches a
    /// commit beyond what one page needs, so a page request against a
    /// repository with a million-commit history costs the same as one
    /// against a ten-commit repository: `tasks/ui-workstream.md`'s own
    /// "performance acceptable on a large-history repo" requirement for
    /// UI-2, met by construction rather than by later optimization.
    /// Pagination itself is cursor-based at the HTTP layer (`apps/server`):
    /// a caller wanting the next page re-calls with `start` set to the last
    /// commit's own parent, not with an offset this method has no concept
    /// of.
    async fn commit_log_page(&self, id: RepoId, start: Oid, limit: usize) -> Result<Vec<CommitInfo>>;
    /// Backlog item 10 (`tasks/impove_05_09.md`): the primitive behind a
    /// Bitbucket-style branch/commit network graph — one newest-first,
    /// merged, commit-time-ordered walk across every tip in `tips` at
    /// once. `gix::Repository::rev_walk` already accepts a slice of
    /// starting oids, so a multi-branch graph is not a separate
    /// algorithm from `commit_log_page`'s single-tip walk, just a longer
    /// starting slice — the two share their walk implementation.
    /// Deliberately no cursor, unlike `commit_log_page`: a graph view
    /// shows "the last `limit` commits across the whole repo," and
    /// resuming a multi-tip time-ordered walk from a single oid cursor
    /// would silently drop any other tip's commits newer than that oid
    /// — worse than the caller simply asking for a bigger `limit`.
    /// `tips` empty returns `Ok(vec![])` (an empty repository has no
    /// commits to graph, not an error).
    async fn commit_graph_page(&self, id: RepoId, tips: Vec<Oid>, limit: usize) -> Result<Vec<CommitInfo>>;
    /// Implemented for UI-2a — full-file blame of `path` as it exists at
    /// `commit`, one [`BlameLine`] per line, in file order. `Ok(None)` when
    /// `path` doesn't exist at `commit` — the same "absence is normal, not
    /// an error" contract `list_tree`/`read_blob_at_path` already use.
    /// Shells out to the real `git blame --porcelain` (no `gix` blame
    /// support exists in the version this crate depends on — the same
    /// "real `git` subprocess when `gix` doesn't cover it" fallback this
    /// backend already uses for e.g. `merge_trees`/`rebase`), parsed
    /// against `git`'s own documented porcelain format rather than the
    /// human-readable default.
    async fn blame(&self, id: RepoId, commit: Oid, path: &str) -> Result<Option<Vec<BlameLine>>>;
    /// Implemented for P2-6 — the short branch name (`"main"`, not
    /// `"refs/heads/main"`) `HEAD` currently points to, or `Ok(None)` if
    /// `HEAD` is detached or unborn (a freshly `git init --bare`'d repo
    /// with no commits yet) — either is a real, ordinary state, not an
    /// error. This is what lets the commit/branch indexer answer
    /// `BRANCH_METADATA`'s "default-branch flag" for real, rather than
    /// leaving it permanently `false`.
    async fn resolve_head(&self, id: RepoId) -> Result<Option<String>>;
    /// NF-16: repoints `HEAD` at `refs/heads/<branch>` (`branch` is the
    /// short name, matching `resolve_head`'s own convention) — the write
    /// half `resolve_head`'s own doc names as "a feature no route exposes
    /// yet." Deliberately does **not** require `branch` to already exist:
    /// a real `git symbolic-ref HEAD <ref>` never has, and `resolve_head`
    /// itself already treats a symbolic HEAD naming a not-yet-existing
    /// branch as a normal, real state (`Ok(None)`, "unborn," not an
    /// error) — repeating that same validation here would just be a
    /// second copy of a rule this trait already enforces at the read
    /// side. `apps/server`'s own REST handler is where "the caller-chosen
    /// default branch must already exist" is actually decided and
    /// enforced, the same layering `evaluate_ref_updates` (`NF-14`) keeps
    /// business policy in `apps/server`, not in this trait.
    async fn set_head(&self, id: RepoId, branch: &str) -> Result<()>;
    /// The best common ancestor of `a` and `b`. Implemented for P1-7
    /// (branch protection's fast-forward detection needs it sooner than
    /// Phase 2 review-service, its originally-guessed first owner); errors,
    /// including "no common ancestor," are not specially distinguished —
    /// see the impl's doc.
    ///
    /// `quarantine`, when given, is `pre-receive`'s own
    /// `GIT_OBJECT_DIRECTORY`/`GIT_ALTERNATE_OBJECT_DIRECTORIES` forwarded
    /// from the hook that is about to veto or allow the push those objects
    /// belong to (Finding 1, 2026-07-30 review) — pass `None` for any
    /// ancestry query against objects already committed to the repo's
    /// permanent object store (every caller except the branch-protection
    /// hook check).
    async fn merge_base(&self, id: RepoId, a: Oid, b: Oid, quarantine: Option<QuarantineObjectDirs>) -> Result<Oid>;
    /// Implemented for P2-0 ("git binary at launch", §6) — `git merge-tree
    /// --write-tree`, no checkout/index/working-tree involved. Only
    /// [`MergeStrategy::Ort`] is supported by this backend; `Recursive`
    /// returns a real `Error::NotImplemented` rather than being silently
    /// downgraded (`git merge-tree`'s modern mode has no selectable legacy
    /// strategy).
    async fn merge_trees(
        &self,
        id: RepoId,
        base: Oid,
        ours: Oid,
        theirs: Oid,
        strategy: MergeStrategy,
    ) -> Result<MergeResult>;
    /// Implemented for Phase 7, 7A (the `propose_file_change` MCP tool,
    /// `crates/agentgw`), generalized to N files for NF-23 — builds a new
    /// tree from `base` (any tree-ish: a tree oid or a commit oid, both
    /// accepted the same way `git read-tree`/`list_tree`/
    /// `read_blob_at_path` already accept either) with every `ops` entry
    /// applied against it, in order, before the one real resulting tree
    /// is read back. No working tree or checkout involved, matching
    /// `create_commit`/`merge_trees`'s own no-working-copy shape — this
    /// is the one missing primitive between "read a file" (already real,
    /// `read_blob_at_path`) and "commit a change" (already real,
    /// `create_commit`): building the intermediate tree a real file edit
    /// (or a batch of them, atomically — one resulting tree, not a
    /// partial one if a later op in the same call fails) produces.
    /// **Atomic across `ops`**: every op is staged against the same temp
    /// index before `write-tree` ever runs, so a failure partway through
    /// (an invalid path, say) never leaves a not-quite-applied tree
    /// behind for a caller to accidentally use — there is nothing to
    /// return until every op has already succeeded.
    async fn write_tree_with_files(&self, id: RepoId, base: Oid, ops: &[FileOp]) -> Result<Oid>;
    /// Implemented for Phase 7, 7B (the `index_repository` MCP tool,
    /// `crates/agentgw`) — a real working-tree checkout of `commit` at
    /// `dest` (which must already be an empty, existing directory).
    /// Unlike every other `GitBackend` method, this one's whole point
    /// *is* real files on real disk: `rust-analyzer scip` (7B's own
    /// indexer) needs an actual directory tree to analyze, not git
    /// objects. `git archive` (to a real temp file, not a piped
    /// subprocess-to-subprocess stream — the exact class of deadlock
    /// `smart_http.rs`'s own CGI bridge already hit once this project's
    /// history, not worth risking again for what's an on-demand,
    /// non-hot-path operation) + `tar -x` is the whole mechanism; no
    /// working index, no `.git` directory created at `dest`.
    async fn export_worktree(&self, id: RepoId, commit: Oid, dest: &std::path::Path) -> Result<()>;
    /// Implemented for P2-0 — `git commit-tree`, given an already-resolved
    /// tree (e.g. from `merge_trees`) and parent list; does not touch any
    /// ref itself, callers use `update_ref` separately.
    async fn create_commit(
        &self,
        id: RepoId,
        tree: Oid,
        parents: &[Oid],
        author: Signature,
        message: &str,
    ) -> Result<Oid>;

    /// Implemented for P2-2 ("git binary at launch", §6). Replays each
    /// commit reachable from `branch_tip` but not from `upstream` (i.e.
    /// `upstream..branch_tip`, oldest first — `git rev-list --reverse`'s
    /// own definition) onto `onto`, one at a time: each replayed commit's
    /// tree is `merge_trees(base = that commit's own first parent, ours =
    /// the growing rebased tip, theirs = that commit)`, so the operation
    /// applied is "this commit's own change, relative to its own parent,"
    /// re-homed onto a new base — the same idea `git cherry-pick`/`git
    /// rebase` implement, expressed with the same primitive `merge_trees`
    /// already uses for a plain merge. No checkout, index, or working tree
    /// involved, matching `merge_trees`/`create_commit`'s own shape.
    ///
    /// **Real, named scope limits, not silently glossed over:** a replayed
    /// commit's *author* is preserved but its *committer* is not
    /// distinguished from it (both come out as the original author) —
    /// `create_commit`'s existing single-`Signature` shape has no
    /// separate committer field to stamp "who ran this rebase" into, and
    /// extending it would touch P2-0's already-shipped trait signature;
    /// a merge commit encountered mid-range (a commit with more than one
    /// parent) is rejected with `Error::InvalidInput` rather than guessing
    /// which parent to treat as "the" first parent — real `git rebase`
    /// drops merge commits from a linear replay by default, which this
    /// implementation does not attempt to replicate.
    async fn rebase(&self, id: RepoId, onto: Oid, upstream: Oid, branch_tip: Oid) -> Result<RebaseOutcome>;

    /// Implemented for P2-4 (`ARCHITECTURE.md` §4.6) — makes the commit
    /// `source_ref` currently points to (resolved against `source_id`)
    /// reachable inside `target_id`'s own object store, writing it to
    /// `dest_ref` in `target_id`'s own refs namespace. A same-host,
    /// internal object transfer (`git fetch <source-repo-path>
    /// <source_ref>:<dest_ref>`, run against the target's bare repo — no
    /// working tree, same "git binary at launch" shape as `merge_trees`/
    /// `rebase`), **not** [`GitBackend::fetch_from_remote`] — that method
    /// is for genuinely external remotes with credentials (P1-8 fork-sync
    /// / P3-T7 mirror-service, still not yet implemented); this is for
    /// making an object visible across two repos this same process
    /// already hosts.
    ///
    /// **Why this needs to exist at all — the missing half of §4.6's
    /// alternates-only fork sharing.** A fork's `objects/info/alternates`
    /// lets *it* see its network root's objects, never the reverse — the
    /// root's own object store never gains visibility into a fork's
    /// fork-unique commits just because the fork exists. A cross-fork
    /// merge request (§4.6: "a PR from a fork into its upstream ... is the
    /// general case with `source_repo_id != target_repo_id`") needs the
    /// source's tip commit to be a real, resolvable object inside the
    /// *target's* store before `merge_base`/`merge_trees` (both scoped to
    /// one `RepoId`) can run against it — this method is that transfer.
    ///
    /// Returns the resolved [`Oid`] of `dest_ref` inside `target_id` after
    /// the fetch. Callers merging within a single repository
    /// (`source_id == target_id`) don't need this at all — the source's
    /// commit is already resolvable via `list_refs`/`merge_base` directly.
    async fn import_ref(&self, target_id: RepoId, source_id: RepoId, source_ref: &str, dest_ref: &str) -> Result<Oid>;

    /// Repository maintenance (P3-3, `ARCHITECTURE.md` §4.3's "claim-and-
    /// lease pattern ... already defines for gc/repack"): a real `git gc`
    /// subprocess run against the bare repo — deliberately not `git gc
    /// --aggressive` (too slow for routine maintenance) or `--auto`
    /// (the caller already decided to run it now, not asking git to
    /// decide via its own trigger heuristic).
    ///
    /// This method has **no opinion about cross-node coordination** —
    /// same division `receive_pack`/`update_ref` already have with the
    /// write lease (§4.1: `git` must never depend on `auth`, and the
    /// lease lives on Postgres, which this crate has no access to
    /// either). Callers dedupe concurrent gc runs across nodes via
    /// `apps/server::lease`'s `GC` job kind before calling this — see
    /// `apps/server::gc`'s own module doc for why that lease exists to
    /// dedupe *gc against gc*, not to serialize gc against a concurrent
    /// push (real git's own concurrency safety already covers that).
    async fn gc(&self, id: RepoId) -> Result<()>;

    /// Not yet implemented — P1-8 fork-sync / P3-T7 mirror-service.
    async fn fetch_from_remote(
        &self,
        id: RepoId,
        remote_url: &str,
        creds: RemoteCredentials,
    ) -> Result<FetchReport>;
    /// Fetches into mirror-owned refs, then only creates or fast-forwards local refs.
    async fn fetch_from_remote_non_force(
        &self,
        id: RepoId,
        mirror_id: &str,
        remote_url: &str,
        creds: RemoteCredentials,
    ) -> Result<FetchReport>;
    /// Not yet implemented — P3-T7 mirror-service.
    async fn push_to_remote(
        &self,
        id: RepoId,
        remote_url: &str,
        creds: RemoteCredentials,
        refspecs: &[RefSpec],
    ) -> Result<PushReport>;
}
