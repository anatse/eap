//! P3-5 (`tasks/phase-3-scale-out.md`) — the tantivy commit-search
//! performance benchmark at a defined corpus size, reusing PFIX-5's
//! existing 50k-commit corpus (`scripts/bench/generate_corpus.sh`) rather
//! than building a new one, per this task's own DoD wording.
//!
//! Same shape as `bench_storage`/`bench_merge`: reads the corpus directly
//! via `gix` (the corpus is a raw bare repo on disk, never registered
//! with the platform's own `MetadataRepository`/`GitBackend`, so there's
//! no `AppState` to build here), builds a fresh on-disk `search::CommitSearchIndex`
//! over every one of its commits, and reports indexing throughput, index
//! size, and query latency for both ends of this corpus's own real
//! cardinality spread — see the module-level doc on why "commit" (every
//! single commit) and a specific commit number (exactly one commit) are
//! the two ends worth measuring, not an arbitrary pair of terms.
//!
//! Run via `cargo run --release -p xtask -- bench-search --corpus <bare-repo-path>`
//! — `--release` matters here (tantivy's own indexing throughput is
//! meaningfully different in debug vs release, unlike `bench-storage`'s
//! RSS-focused measurements).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

pub fn run(args: &[String]) -> ExitCode {
    let corpus = match parse_corpus_arg(args) {
        Some(p) => p,
        None => {
            eprintln!("usage: cargo run --release -p xtask -- bench-search --corpus <bare-repo-path>");
            return ExitCode::FAILURE;
        }
    };
    if !corpus.exists() {
        eprintln!(
            "bench-search: corpus not found at {}\n\
             Build it first: ./scripts/bench/generate_corpus.sh",
            corpus.display()
        );
        return ExitCode::FAILURE;
    }

    println!("bench-search: corpus = {}", corpus.display());
    let commits = match read_all_commits(&corpus) {
        Ok(commits) => commits,
        Err(e) => {
            eprintln!("bench-search: failed to read the corpus: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("bench-search: {} commits read from the corpus", commits.len());

    let index_dir = tempfile::tempdir().expect("failed to create a temp dir for the benchmark index");
    let index = search::CommitSearchIndex::open_or_create(index_dir.path())
        .unwrap_or_else(|e| panic!("failed to create the benchmark search index: {e}"));

    // Batched, not one `index_commits` call for all 50k -- real usage
    // (`search_indexer.rs`) indexes one push's worth of commits at a
    // time, typically a handful; a realistic throughput number comes
    // from many small commits (and their own `commit()` calls), not one
    // giant batch tantivy would happily bulk-optimize in a way real
    // traffic never lets it.
    const BATCH_SIZE: usize = 200;
    let index_start = Instant::now();
    for batch in commits.chunks(BATCH_SIZE) {
        index.index_commits(batch).unwrap_or_else(|e| panic!("failed to index a batch: {e}"));
    }
    let index_wall = index_start.elapsed();
    let commits_per_sec = commits.len() as f64 / index_wall.as_secs_f64();
    println!(
        "bench-search: indexed {} commits in {:?} ({:.1} commits/sec, batch size {BATCH_SIZE})",
        commits.len(),
        index_wall,
        commits_per_sec
    );

    let index_bytes = dir_size(index_dir.path());
    println!(
        "bench-search: on-disk index size = {:.2} MiB ({:.1} bytes/commit)",
        index_bytes as f64 / (1024.0 * 1024.0),
        index_bytes as f64 / commits.len().max(1) as f64
    );

    // The corpus's own real text is low-cardinality by construction
    // (`generate_corpus.py`: every message is literally "commit {i}",
    // one fixed author) -- rather than picking arbitrary terms, this
    // benchmark measures the corpus's own two real extremes: a term
    // every single commit matches (`"commit"` — literally all 50000,
    // the worst-case broad scan this corpus can produce) and a term
    // exactly one commit matches (a specific commit number). A generic
    // author-name query lands in between (same fixed author on all
    // commits, so it's really the same broad case as "commit" — reported
    // anyway since a real commit corpus's author field is exactly this
    // kind of low-cardinality, high-hit-count query in practice).
    let last_commit_number = commits.len().saturating_sub(1).to_string();
    let queries: [(&str, &str); 3] =
        [("broad (every commit)", "commit"), ("narrow (one commit)", &last_commit_number), ("author (every commit)", "Bench")];

    println!();
    println!("{:<28} {:>10} {:>12} {:>10}", "query", "wall_us", "hits", "term");
    for (label, term) in queries {
        let start = Instant::now();
        let hits = index.search(term, None, 10_000).unwrap_or_else(|e| panic!("query {term:?} failed: {e}"));
        let wall = start.elapsed();
        println!("{label:<28} {:>10} {:>12} {:>10}", wall.as_micros(), hits.len(), term);
    }

    println!();
    println!("bench-search: DONE (no pass/fail gate -- P3-5's own DoD asks for numbers documented, same as PFIX-5's own storage bench separates the RSS gate from the reported-only comparisons).");
    ExitCode::SUCCESS
}

fn parse_corpus_arg(args: &[String]) -> Option<PathBuf> {
    let idx = args.iter().position(|a| a == "--corpus")?;
    args.get(idx + 1).map(PathBuf::from)
}

/// Reads every commit reachable from HEAD, oldest first — same field
/// extraction `crates/git::git_binary::GitBinaryBackend::commit_log`
/// already established (reused here rather than re-derived, since this
/// corpus is a raw bare repo outside the platform's own storage layer,
/// so that trait method itself isn't reachable without registering it
/// as a real repository first).
fn read_all_commits(corpus: &Path) -> Result<Vec<search::IndexedCommit>, String> {
    let repo = gix::open(corpus).map_err(|e| format!("gix failed to open {}: {e}", corpus.display()))?;
    let head_id = repo.head_id().map_err(|e| format!("failed to resolve HEAD: {e}"))?;

    let mut commits = Vec::new();
    for info in head_id.ancestors().all().map_err(|e| format!("failed to start the commit walk: {e}"))? {
        let info = info.map_err(|e| format!("commit walk failed: {e}"))?;
        let commit = info.object().map_err(|e| format!("failed to load commit {}: {e}", info.id))?;
        let author = commit.author().map_err(|e| format!("commit {} has a malformed author: {e}", info.id))?;
        let author_time = author.time().map_err(|e| format!("commit {} has a malformed author timestamp: {e}", info.id))?;
        let message = commit.message_raw_sloppy().to_string();

        commits.push(search::IndexedCommit {
            // A placeholder id -- this corpus was never registered as a
            // real repository (no `RepoId` exists for it), and the
            // benchmark only cares about indexing/query performance, not
            // per-repo scoping (already proven correct by the crate's own
            // fixture-query suite).
            repo_id: common::RepoId::generate(),
            sha: info.id.to_string(),
            message,
            author_name: author.name.to_string(),
            author_email: author.email.to_string(),
            author_time: chrono::DateTime::from_timestamp(author_time.seconds, 0)
                .ok_or_else(|| format!("commit {} has an out-of-range author timestamp", info.id))?,
        });
    }
    // Oldest first -- matches how commits actually arrive in production
    // (one push's worth at a time, chronologically), not required for
    // correctness but keeps the batching above realistic.
    commits.reverse();
    Ok(commits)
}

fn dir_size(dir: &Path) -> u64 {
    fn walk(dir: &Path, total: &mut u64) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.filter_map(Result::ok) {
            let Ok(metadata) = entry.metadata() else { continue };
            if metadata.is_dir() {
                walk(&entry.path(), total);
            } else {
                *total += metadata.len();
            }
        }
    }
    let mut total = 0;
    walk(dir, &mut total);
    total
}
