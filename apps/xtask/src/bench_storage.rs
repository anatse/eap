//! PFIX-5 (`tasks/phase-fix-architecture-alignment.md`) — the storage/
//! plumbing bench `ARCHITECTURE.md` §9's **#1-ranked risk** has never had:
//! "bridging gitoxide's object database onto `RepositoryStorage` cleanly"
//! and "no full-object-into-memory loads", exercised on a realistically
//! large repo rather than P0-7's one-commit spike repo.
//!
//! Compares `gix` (in-process) against the real `git` binary (subprocess)
//! on three shapes of read `RepositoryStorage`/`GitBackend` actually need:
//! full ref listing, a full graph walk from HEAD, and a tree diff between
//! two commits far apart in history. Samples peak RSS for each so a
//! memory-ceiling assertion has real numbers behind it, not a guess.
//!
//! Run via `cargo run -p xtask -- bench-storage --corpus <bare-repo-path>`
//! — see `scripts/bench/generate_corpus.sh` for building the corpus this
//! expects (>=50000 commits, >=1GB, per the DoD).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Ceiling for operations that should touch only a small slice of the
/// repo (ref listing, a two-commit tree diff) — neither needs to fault in
/// most of the pack, so a low absolute number is a meaningful check here.
const SMALL_OP_CEILING_BYTES: u64 = 100 * 1024 * 1024;

/// For the full graph walk, an *absolute* RSS ceiling is the wrong check:
/// both `gix` and the real `git` binary mmap the same packfile, and a
/// full-history walk legitimately touches nearly every object in it — the
/// OS pages that in as resident, shared, evictable memory regardless of
/// which engine asked for it. High RSS here is expected, not a red flag.
/// The real question §9 cares about — is `gix` materializing *extra*
/// owned copies beyond what a working implementation needs — is answered
/// by comparing `gix`'s RSS to `git`'s own RSS for the identical walk:
/// meaningfully higher would be the actual problem signal.
const GRAPH_WALK_RSS_RATIO_CEILING: f64 = 1.5;

pub fn run(args: &[String]) -> ExitCode {
    let corpus = match parse_corpus_arg(args) {
        Some(p) => p,
        None => {
            eprintln!("usage: cargo run -p xtask -- bench-storage --corpus <bare-repo-path>");
            return ExitCode::FAILURE;
        }
    };
    if !corpus.exists() {
        eprintln!(
            "bench-storage: corpus not found at {}\n\
             Build it first: ./scripts/bench/generate_corpus.sh",
            corpus.display()
        );
        return ExitCode::FAILURE;
    }

    println!("bench-storage: corpus = {}", corpus.display());
    let pack_bytes = dir_size(&corpus.join("objects").join("pack"));
    println!("bench-storage: on-disk pack size = {:.2} GiB", pack_bytes as f64 / (1024.0 * 1024.0 * 1024.0));

    let ref_listing_gix = bench_gix_ref_listing(&corpus);
    let ref_listing_git = bench_git_binary(&corpus, "ref listing", &["for-each-ref"]);

    let graph_walk_gix = bench_gix_graph_walk(&corpus);
    let graph_walk_git = bench_git_binary(&corpus, "graph walk", &["rev-list", "HEAD"]);

    let (old_sha, new_sha) = match resolve_diff_endpoints(&corpus) {
        Some(pair) => pair,
        None => {
            eprintln!("bench-storage: could not resolve two commits far apart for the diff bench");
            return ExitCode::FAILURE;
        }
    };
    let diff_gix = bench_gix_tree_diff(&corpus, &old_sha, &new_sha);
    let diff_git = bench_git_binary(&corpus, "diff (tree, --stat)", &["diff", "--stat", &old_sha, &new_sha]);

    let rows = [&ref_listing_gix, &ref_listing_git, &graph_walk_gix, &graph_walk_git, &diff_gix, &diff_git];
    println!();
    println!("{:<28} {:<8} {:>12} {:>14} {:>10}", "operation", "engine", "wall_ms", "peak_rss_mb", "result");
    for row in rows {
        println!(
            "{:<28} {:<8} {:>12} {:>14.1} {:>10}",
            row.operation,
            row.engine,
            row.wall.as_millis(),
            row.peak_rss_bytes as f64 / (1024.0 * 1024.0),
            row.result_summary
        );
    }

    println!();
    let mut ok = true;
    for row in [&ref_listing_gix, &diff_gix] {
        let within = row.peak_rss_bytes <= SMALL_OP_CEILING_BYTES;
        println!(
            "{}: gix peak RSS {:.1} MiB {} the {:.0} MiB small-op ceiling",
            row.operation,
            row.peak_rss_bytes as f64 / (1024.0 * 1024.0),
            if within { "is within" } else { "EXCEEDS" },
            SMALL_OP_CEILING_BYTES as f64 / (1024.0 * 1024.0)
        );
        ok &= within;
    }
    let ratio = graph_walk_gix.peak_rss_bytes as f64 / graph_walk_git.peak_rss_bytes.max(1) as f64;
    let ratio_ok = ratio <= GRAPH_WALK_RSS_RATIO_CEILING;
    println!(
        "graph walk: gix peak RSS is {ratio:.2}x git's own peak RSS for the identical walk \
         ({} the {GRAPH_WALK_RSS_RATIO_CEILING:.1}x ceiling) — both mmap the same pack, \
         so high absolute RSS here is expected, not gated",
        if ratio_ok { "within" } else { "EXCEEDS" }
    );
    ok &= ratio_ok;

    if ok {
        println!("bench-storage: PASS.");
        ExitCode::SUCCESS
    } else {
        eprintln!("bench-storage: FAIL — see the exceeded check(s) above.");
        ExitCode::FAILURE
    }
}

fn parse_corpus_arg(args: &[String]) -> Option<PathBuf> {
    let idx = args.iter().position(|a| a == "--corpus")?;
    args.get(idx + 1).map(PathBuf::from)
}

struct Row {
    operation: &'static str,
    engine: &'static str,
    wall: Duration,
    peak_rss_bytes: u64,
    result_summary: String,
}

// ---- gix operations, in-process, with a background RSS sampler ----

/// Samples this process's own VmRSS every 5ms on a background thread for
/// the duration of `f`, returning `(result, wall_time, peak_rss_bytes)`.
fn with_rss_sampling<T>(f: impl FnOnce() -> T) -> (T, Duration, u64) {
    let peak = Arc::new(AtomicU64::new(current_process_rss_bytes()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler_peak = Arc::clone(&peak);
    let sampler_stop = Arc::clone(&stop);
    let sampler = std::thread::spawn(move || {
        while !sampler_stop.load(Ordering::Relaxed) {
            let rss = current_process_rss_bytes();
            sampler_peak.fetch_max(rss, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let start = Instant::now();
    let result = f();
    let wall = start.elapsed();
    stop.store(true, Ordering::Relaxed);
    sampler.join().expect("RSS sampler thread panicked");

    (result, wall, peak.load(Ordering::Relaxed))
}

fn current_process_rss_bytes() -> u64 {
    read_rss_from_status_file("/proc/self/status")
}

fn read_rss_from_status_file(path: &str) -> u64 {
    let Ok(contents) = std::fs::read_to_string(path) else { return 0 };
    for line in contents.lines() {
        if let Some(kb_str) = line.strip_prefix("VmRSS:") {
            let kb: u64 = kb_str.trim().trim_end_matches(" kB").trim().parse().unwrap_or(0);
            return kb * 1024;
        }
    }
    0
}

fn bench_gix_ref_listing(corpus: &Path) -> Row {
    let (count, wall, peak) = with_rss_sampling(|| {
        let repo = gix::open(corpus).expect("gix failed to open corpus");
        let platform = repo.references().expect("failed to access references");
        let all = platform.all().expect("failed to iterate references");
        all.filter_map(Result::ok).count()
    });
    Row { operation: "ref listing", engine: "gix", wall, peak_rss_bytes: peak, result_summary: format!("{count} refs") }
}

fn bench_gix_graph_walk(corpus: &Path) -> Row {
    let (count, wall, peak) = with_rss_sampling(|| {
        let repo = gix::open(corpus).expect("gix failed to open corpus");
        let head_id = repo.head_id().expect("failed to resolve HEAD");
        head_id.ancestors().all().expect("failed to start ancestor walk").filter_map(Result::ok).count()
    });
    Row {
        operation: "graph walk (from HEAD)",
        engine: "gix",
        wall,
        peak_rss_bytes: peak,
        result_summary: format!("{count} commits"),
    }
}

fn bench_gix_tree_diff(corpus: &Path, old_sha: &str, new_sha: &str) -> Row {
    let old_sha = old_sha.to_string();
    let new_sha = new_sha.to_string();
    let (changed, wall, peak) = with_rss_sampling(move || {
        let repo = gix::open(corpus).expect("gix failed to open corpus");
        let old_tree = repo
            .rev_parse_single(old_sha.as_str())
            .expect("failed to resolve old commit")
            .object()
            .expect("failed to load old commit object")
            .peel_to_tree()
            .expect("failed to peel old commit to a tree");
        let new_tree = repo
            .rev_parse_single(new_sha.as_str())
            .expect("failed to resolve new commit")
            .object()
            .expect("failed to load new commit object")
            .peel_to_tree()
            .expect("failed to peel new commit to a tree");

        let mut changed = 0usize;
        old_tree
            .changes()
            .expect("failed to start tree diff")
            .for_each_to_obtain_tree(&new_tree, |_change| {
                changed += 1;
                Ok::<_, std::convert::Infallible>(std::ops::ControlFlow::Continue(()))
            })
            .expect("tree diff failed");
        changed
    });
    Row {
        operation: "diff (tree, gix)",
        engine: "gix",
        wall,
        peak_rss_bytes: peak,
        result_summary: format!("{changed} changed entries"),
    }
}

// ---- real `git` binary, subprocess, with RSS polled from /proc/<pid> ----

fn bench_git_binary(corpus: &Path, operation: &'static str, git_args: &[&str]) -> Row {
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(corpus)
        .args(git_args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("failed to spawn git");
    let pid = child.id();
    let start = Instant::now();

    let peak = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler_peak = Arc::clone(&peak);
    let sampler_stop = Arc::clone(&stop);
    let sampler = std::thread::spawn(move || {
        while !sampler_stop.load(Ordering::Relaxed) {
            let rss = read_rss_from_status_file(&format!("/proc/{pid}/status"));
            sampler_peak.fetch_max(rss, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let status = child.wait().expect("failed to wait on git subprocess");
    let wall = start.elapsed();
    stop.store(true, Ordering::Relaxed);
    sampler.join().expect("subprocess RSS sampler thread panicked");

    Row {
        operation,
        engine: "git",
        wall,
        peak_rss_bytes: peak.load(Ordering::Relaxed),
        result_summary: if status.success() { "ok".to_string() } else { format!("exit {status}") },
    }
}

/// Two commits far apart in a linear history: HEAD and the commit
/// ~1000 back, so the diff bench exercises a real multi-hundred-commit
/// span rather than two adjacent trees (which would trivially differ by
/// one entry).
fn resolve_diff_endpoints(corpus: &Path) -> Option<(String, String)> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(corpus)
        .args(["rev-list", "HEAD", "--skip=1000", "--max-count=1"])
        .output()
        .ok()?;
    let old_sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if old_sha.is_empty() {
        return None;
    }
    let head = std::process::Command::new("git").arg("-C").arg(corpus).args(["rev-parse", "HEAD"]).output().ok()?;
    let new_sha = String::from_utf8_lossy(&head.stdout).trim().to_string();
    Some((old_sha, new_sha))
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries.filter_map(Result::ok).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}
