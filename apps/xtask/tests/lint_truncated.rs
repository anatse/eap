#![allow(clippy::unwrap_used)] // Test fixture setup must fail immediately on an I/O or process error.
use std::process::Command;

/// Execute the shipped CLI in a real temporary git workspace, not a second copy of its detector.
#[test]
fn tracked_truncation_is_red_but_evidence_and_untracked_files_are_allowed() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let git = |args: &[&str]| {
        let output = Command::new("git").current_dir(root).args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    let lint = || Command::new(env!("CARGO_BIN_EXE_xtask")).current_dir(root).arg("lint-truncated").output().unwrap();
    git(&["init", "--quiet"]);
    let markers = [concat!("Warning: truncated output ", "(original token count"), concat!("tokens ", "truncated…")];
    std::fs::create_dir_all(root.join("nested/evidence")).unwrap();
    std::fs::create_dir_all(root.join("evidence")).unwrap();
    std::fs::write(root.join("clean.txt"), "an intact file\n").unwrap();
    std::fs::write(root.join("evidence/log.txt"), markers.join("\n")).unwrap();
    std::fs::write(root.join("nested/evidence/log.txt"), markers.join("\n")).unwrap();
    std::fs::write(root.join("untracked.txt"), markers[0]).unwrap();
    git(&["add", "clean.txt", "evidence", "nested"]);
    let clean = lint();
    assert!(clean.status.success(), "{}", String::from_utf8_lossy(&clean.stderr));
    for marker in markers {
        std::fs::write(root.join("ru.json"), marker).unwrap();
        git(&["add", "ru.json"]);
        let red = lint();
        assert_eq!(red.status.code(), Some(1), "tracked marker must reject the workspace");
        assert!(String::from_utf8_lossy(&red.stderr).contains("ru.json"));
        std::fs::write(root.join("ru.json"), "{}\n").unwrap();
        assert!(lint().status.success(), "fixed working-tree content must be accepted even before staging");
    }
}

/// `make lint` runs the check; CI must run it too, or a truncated tool output in a tracked file passes the pipeline.
#[test]
fn ci_runs_the_same_check_as_make_lint() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let makefile = std::fs::read_to_string(root.join("Makefile")).unwrap();
    assert!(makefile.lines().find(|line| line.starts_with("lint:")).unwrap().contains("lint-truncated"), "`make lint` runs lint-truncated");
    let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    assert!(ci.contains("xtask -- lint-truncated"), "CI runs lint-truncated");
}
