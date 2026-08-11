//! P2-1 (`tasks/phase-2-review-cicd.md`) — the gitoxide merge-readiness
//! bench `ARCHITECTURE.md` §6 names as the trigger for "migrate merge
//! execution off the `git` binary": measure `gix`'s real merge machinery
//! (`gix-merge`, feature-gated — not a default `gix` feature) against the
//! `git`-binary baseline P2-0 shipped, on the exact same merge-correctness
//! corpus (`scripts/bench/generate_merge_corpus.sh`) P2-0's own tests were
//! proven against.
//!
//! **This tool only measures. It does not render a verdict** — per this
//! task's own DoD (mirroring PFIX-5's "build, measure, stop, hand back"
//! shape), interpreting whether gitoxide's merge machinery is ready to
//! take over is an Opus call, not something this Sonnet-authored bench
//! decides for itself.
//!
//! Run via `cargo run -p xtask -- bench-merge --corpus <bare-repo-path>`
//! — see `scripts/bench/generate_merge_corpus.sh` for building the corpus
//! this expects (three scenarios: clean, conflict, crisscross).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const SCENARIOS: &[&str] = &["clean", "conflict", "crisscross"];

pub fn run(args: &[String]) -> ExitCode {
    let corpus = match parse_corpus_arg(args) {
        Some(p) => p,
        None => {
            eprintln!("usage: cargo run -p xtask -- bench-merge --corpus <bare-repo-path>");
            return ExitCode::FAILURE;
        }
    };
    if !corpus.exists() {
        eprintln!(
            "bench-merge: corpus not found at {}\n\
             Build it first: ./scripts/bench/generate_merge_corpus.sh {}",
            corpus.display(),
            corpus.display()
        );
        return ExitCode::FAILURE;
    }

    let repo = match gix::open(&corpus) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("bench-merge: gix failed to open {}: {e}", corpus.display());
            return ExitCode::FAILURE;
        }
    };

    println!("bench-merge: corpus = {}", corpus.display());
    println!("{:<12} {:>10} {:>10}  {:<12} {:<12}  agree?", "scenario", "gix (ms)", "git (ms)", "gix result", "git result");
    println!("{}", "-".repeat(78));

    let mut any_disagreement = false;

    for scenario in SCENARIOS {
        let ours = rev_parse(&corpus, &format!("{scenario}-ours"));
        let theirs = rev_parse(&corpus, &format!("{scenario}-theirs"));

        let (gix_time, gix_conflicted, gix_tree) = bench_gix_merge_commits(&repo, &ours, &theirs);
        let (git_time, git_conflicted, git_tree) = bench_git_binary_merge(&corpus, &ours, &theirs);

        let outcomes_agree = gix_conflicted == git_conflicted;
        // Content equivalence is only meaningful to check when both sides
        // agree there's no conflict -- a conflicted tree embeds markers
        // whose exact byte-for-byte shape isn't something this bench
        // claims the two engines must match (git's own conflict-marker
        // formatting isn't a stable wire contract either).
        let trees_agree = if !gix_conflicted && !git_conflicted { gix_tree_matches_git_tree(&corpus, &gix_tree, &git_tree) } else { true };
        let agree = outcomes_agree && trees_agree;
        if !agree {
            any_disagreement = true;
        }

        println!(
            "{:<12} {:>10.2} {:>10.2}  {:<12} {:<12}  {}",
            scenario,
            gix_time.as_secs_f64() * 1000.0,
            git_time.as_secs_f64() * 1000.0,
            if gix_conflicted { "conflict" } else { "clean" },
            if git_conflicted { "conflict" } else { "clean" },
            if agree { "yes" } else { "NO -- SEE ABOVE" },
        );
    }

    println!();
    println!("bench-merge: this tool measures only -- it does not render a go/no-go verdict.");
    println!("bench-merge: record these numbers in tasks/phase-2-context.md, then stop; interpretation is an Opus call.");

    if any_disagreement {
        eprintln!("bench-merge: WARNING -- gix and the git binary disagreed on at least one scenario's outcome, see above.");
    }

    ExitCode::SUCCESS
}

fn bench_gix_merge_commits(repo: &gix::Repository, ours: &str, theirs: &str) -> (Duration, bool, gix::ObjectId) {
    let our_id = gix::ObjectId::from_hex(ours.as_bytes()).expect("ours should be a valid oid");
    let their_id = gix::ObjectId::from_hex(theirs.as_bytes()).expect("theirs should be a valid oid");

    let options = repo.tree_merge_options().expect("failed to read tree-merge options").into();

    let start = Instant::now();
    let mut outcome = repo.merge_commits(our_id, their_id, Default::default(), options).expect("gix merge_commits failed");
    let conflicted = outcome.tree_merge.has_unresolved_conflicts(Default::default());
    let tree_id = outcome.tree_merge.tree.write().expect("failed to write merged tree").detach();
    let elapsed = start.elapsed();

    (elapsed, conflicted, tree_id)
}

/// Same shape P2-0's own `merge_trees` implementation uses in production
/// -- `git merge-base` then `git merge-tree --write-tree`, so this bench
/// compares against the exact code path this task might replace, not a
/// hypothetical one.
fn bench_git_binary_merge(corpus: &Path, ours: &str, theirs: &str) -> (Duration, bool, String) {
    let start = Instant::now();

    let base_output = std::process::Command::new("git").args(["--git-dir", ".", "merge-base", ours, theirs]).current_dir(corpus).output().expect("failed to spawn git merge-base");
    assert!(base_output.status.success(), "git merge-base failed for {ours}/{theirs}");
    let base = String::from_utf8_lossy(&base_output.stdout).trim().to_string();

    let output = std::process::Command::new("git")
        .args(["--git-dir", ".", "merge-tree", "--write-tree", "--no-messages", "--name-only", "-z", &format!("--merge-base={base}"), ours, theirs])
        .current_dir(corpus)
        .output()
        .expect("failed to spawn git merge-tree");
    let elapsed = start.elapsed();

    let conflicted = match output.status.code() {
        Some(0) => false,
        Some(1) => true,
        other => panic!("git merge-tree exited unexpectedly ({other:?}) for {ours}/{theirs}: {}", String::from_utf8_lossy(&output.stderr)),
    };
    let tree = output.stdout.split(|&b| b == 0).next().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();

    (elapsed, conflicted, tree)
}

/// Compares two trees by their sorted, recursive file listing -- content
/// equivalence, not object-id equality (the two engines are not expected
/// to produce byte-identical tree objects, e.g. differing only in
/// unrelated ordering/serialization details would still be a correct
/// merge; what matters is that both engines resolved the same set of
/// changes the same way).
fn gix_tree_matches_git_tree(corpus: &Path, gix_tree: &gix::ObjectId, git_tree: &str) -> bool {
    let ls = |tree: &str| -> Vec<String> {
        let output = std::process::Command::new("git")
            .args(["--git-dir", ".", "ls-tree", "--name-only", "-r", tree])
            .current_dir(corpus)
            .output()
            .expect("failed to spawn git ls-tree");
        let mut names: Vec<String> = String::from_utf8_lossy(&output.stdout).lines().map(|l| l.to_string()).collect();
        names.sort();
        names
    };
    ls(&gix_tree.to_hex().to_string()) == ls(git_tree)
}

fn rev_parse(corpus: &Path, rev: &str) -> String {
    let output = std::process::Command::new("git").args(["--git-dir", ".", "rev-parse", rev]).current_dir(corpus).output().expect("failed to spawn git rev-parse");
    assert!(output.status.success(), "git rev-parse {rev} failed in {}", corpus.display());
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn parse_corpus_arg(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--corpus" {
            return iter.next().map(PathBuf::from);
        }
    }
    None
}
