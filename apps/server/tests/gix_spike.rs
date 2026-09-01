#![allow(clippy::unwrap_used, clippy::panic)] // Files under tests/ are their own integration-test binary, entirely test code by Cargo's own convention -- see main.rs's own test-module comment for why this project's test setup panics loudly on its own precondition failures by design.
//! P0-7 — the gitoxide (`gix`) read spike. Seeds the `ARCHITECTURE.md`
//! §6 decision gate: how much of the git plumbing can `gix` take over
//! in-process, versus the `git` binary (the launch-time primary for
//! transport/merge). This is deliberately isolated from our own server
//! code — it evaluates `gix` against the real `git` CLI on a real repo,
//! nothing about our app.

use std::process::Command;

fn run_git(args: &[&str], cwd: &std::path::Path) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn gix_reads_refs_and_head_commit_matching_git() {
    let repo_dir = tempfile::tempdir().unwrap();
    let path = repo_dir.path();

    run_git(&["init", "--initial-branch=main"], path);
    run_git(&["config", "user.email", "test@example.com"], path);
    run_git(&["config", "user.name", "Test"], path);
    std::fs::write(path.join("a.txt"), b"first\n").unwrap();
    run_git(&["add", "a.txt"], path);
    run_git(&["commit", "-m", "first commit"], path);
    std::fs::write(path.join("a.txt"), b"second\n").unwrap();
    run_git(&["add", "a.txt"], path);
    run_git(&["commit", "-m", "second commit"], path);

    let repo = gix::open(path).expect("gix should open a repo git itself just created");

    let head_id = repo.head_id().expect("HEAD should resolve to a commit");
    let git_head_sha = run_git(&["rev-parse", "HEAD"], path);
    assert_eq!(head_id.to_string(), git_head_sha, "gix HEAD oid should match `git rev-parse HEAD`");
    println!("gix HEAD oid:  {head_id}");
    println!("git HEAD oid:  {git_head_sha}");

    // Commit metadata: message, author, tree, parent.
    let commit = repo.head_commit().expect("HEAD should be a commit object");
    let message = commit.message().expect("commit should have a message");

    let git_subject = run_git(&["log", "-1", "--format=%s"], path);
    // NOTE (real, minor gap found by this spike): gix's raw `message.title`
    // includes the trailing newline that separates it from the body (it's
    // a raw split, not git's normalized "subject" convention) — `git log
    // --format=%s` trims it. A consumer needs `.trim()`; not a functional
    // gap, just a normalization difference worth knowing about up front.
    assert_eq!(
        message.title.to_string().trim(),
        git_subject,
        "gix commit title (trimmed) should match `git log --format=%s`"
    );
    println!("gix title:     {:?}", message.title.to_string());

    let author = commit.author().expect("commit should have an author");
    let git_author_name = run_git(&["log", "-1", "--format=%an"], path);
    let git_author_email = run_git(&["log", "-1", "--format=%ae"], path);
    assert_eq!(author.name.to_string(), git_author_name, "gix author name should match git");
    assert_eq!(author.email.to_string(), git_author_email, "gix author email should match git");
    println!("gix author:    {} <{}>", author.name, author.email);

    let tree_id = commit.tree_id().expect("commit should have a tree");
    let git_tree_sha = run_git(&["log", "-1", "--format=%T"], path);
    assert_eq!(tree_id.to_string(), git_tree_sha, "gix tree oid should match `git log --format=%T`");
    println!("gix tree:      {tree_id}");

    let parent_ids: Vec<String> = commit.parent_ids().map(|id| id.to_string()).collect();
    let git_parent_sha = run_git(&["log", "-1", "--format=%P"], path);
    assert_eq!(parent_ids.join(" "), git_parent_sha, "gix parent oid(s) should match `git log --format=%P`");
    println!("gix parent(s): {}", parent_ids.join(" "));

    // Ref listing: gix's full ref set vs `git for-each-ref`.
    let mut gix_refs: Vec<String> = repo
        .references()
        .expect("should be able to iterate references")
        .all()
        .expect("should be able to list all references")
        .filter_map(Result::ok)
        .map(|r| r.name().as_bstr().to_string())
        .collect();
    gix_refs.sort();

    let mut git_refs: Vec<String> = run_git(&["for-each-ref", "--format=%(refname)"], path)
        .lines()
        .map(str::to_string)
        .collect();
    git_refs.sort();

    assert_eq!(gix_refs, git_refs, "gix's ref listing should match `git for-each-ref`");
    println!("gix refs:      {gix_refs:?}");
}

/// The more relevant scenario for this platform: our server only ever
/// manages *bare* repos (`RepositoryStorage`, `ARCHITECTURE.md` §4.9),
/// not working-tree repos like the test above. Confirms `gix` opens and
/// reads a bare repo identically to the working-tree case.
#[test]
fn gix_reads_a_bare_repo_matching_git() {
    let root = tempfile::tempdir().unwrap();
    let bare_path = root.path().join("bare.git");
    run_git(&["init", "--bare", "--initial-branch=main", "bare.git"], root.path());

    let work = tempfile::tempdir().unwrap();
    run_git(&["init", "--initial-branch=main"], work.path());
    run_git(&["config", "user.email", "test@example.com"], work.path());
    run_git(&["config", "user.name", "Test"], work.path());
    std::fs::write(work.path().join("f.txt"), b"bare repo check\n").unwrap();
    run_git(&["add", "f.txt"], work.path());
    run_git(&["commit", "-m", "bare repo commit"], work.path());
    run_git(&["push", bare_path.to_str().unwrap(), "main"], work.path());

    let repo = gix::open(&bare_path).expect("gix should open a bare repo git itself just created");
    assert!(repo.is_bare(), "gix should recognize this as a bare repo");

    let head_id = repo.head_id().expect("HEAD should resolve to a commit");
    let git_head_sha = run_git(&["rev-parse", "HEAD"], &bare_path);
    assert_eq!(head_id.to_string(), git_head_sha, "gix HEAD oid should match git, for a bare repo");

    let commit = repo.head_commit().expect("HEAD should be a commit object");
    let tree_id = commit.tree_id().expect("commit should have a tree");
    let git_tree_sha = run_git(&["log", "-1", "--format=%T"], &bare_path);
    assert_eq!(tree_id.to_string(), git_tree_sha, "gix tree oid should match git, for a bare repo");

    println!("bare repo — gix HEAD: {head_id}, tree: {tree_id} (both match git)");
}
