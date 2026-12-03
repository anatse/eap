//! `xtask build-report` (2026-08-17): `build.sh` runs `make pr`'s four
//! steps (`check`/`lint`/`web-lint`/`web-build`) one at a time instead of
//! as one opaque `exec make pr`, timing each and capturing its own
//! output on failure, then hands the result to this subcommand as
//! repeated `--step name:status:seconds` args (`status` one of `pass`/
//! `fail`/`skip`).
//!
//! Found live, asked directly: a *passing* build's own check-run summary
//! was just the canned "build.sh passed" -- real, but not "what was
//! actually verified." This always writes a real `build-summary.txt`
//! (never just on failure, unlike `clippy-report`/`weblint-report`,
//! whose own summaries this incorporates rather than replaces): the four
//! steps, their real pass/fail/skip status, and their real duration --
//! GitHub Actions' own job-summary shape, in Markdown, for
//! `web/src/components/Markdown.tsx` to render next to the check-run
//! status.
//!
//! A failed step's own detail comes from whichever source already has
//! it: `lint`/`web-lint` already ran `clippy-report`/`weblint-report`,
//! which wrote a real diagnostic list to `build-summary.txt` *before*
//! this subcommand runs -- that content is read first and nested under
//! the failing step's own bullet, not discarded. `check`/`web-build`
//! have no such structured writer, so their own captured
//! `build-step-<name>.log` (written by `build.sh`) is tailed instead.

use std::process::ExitCode;

const SUMMARY_PATH: &str = "build-summary.txt";
const LOG_TAIL_LINES: usize = 25;

struct Step {
    name: String,
    status: String,
    seconds: u64,
}

fn description(step: &str) -> &'static str {
    match step {
        "check" => "cargo check --workspace --all-targets",
        "lint" => "cargo clippy -D warnings + lint-deps",
        "web-lint" => "oxlint --deny-warnings",
        "web-build" => "tsc + vite build",
        _ => "",
    }
}

fn format_duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m{}s", seconds / 60, seconds % 60)
    }
}

fn parse_steps(args: &[String]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--step" && i + 1 < args.len() {
            let parts: Vec<&str> = args[i + 1].splitn(3, ':').collect();
            if let [name, status, seconds] = parts[..] {
                steps.push(Step { name: name.to_string(), status: status.to_string(), seconds: seconds.parse().unwrap_or(0) });
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    steps
}

fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

pub fn run(args: &[String]) -> ExitCode {
    let steps = parse_steps(args);
    if steps.is_empty() {
        eprintln!("xtask build-report: no --step args given, nothing to report");
        return ExitCode::FAILURE;
    }

    // A lint/web-lint failure already wrote a real diagnostic summary --
    // read it before it gets overwritten below, so it can be nested
    // under that step's own bullet instead of lost.
    let existing_diagnostics = std::fs::read_to_string(SUMMARY_PATH).ok();

    let total: u64 = steps.iter().map(|s| s.seconds).sum();
    let passed = steps.iter().filter(|s| s.status == "pass").count();
    let failed_step = steps.iter().find(|s| s.status == "fail");

    let mut out = match failed_step {
        None => format!("**make pr — {passed}/{} steps passed** in {}\n\n", steps.len(), format_duration(total)),
        Some(f) => format!("**make pr — `{}` failed** ({passed}/{} steps passed) in {}\n\n", f.name, steps.len(), format_duration(total)),
    };

    for step in &steps {
        let icon = match step.status.as_str() {
            "pass" => "\u{2705}",
            "fail" => "\u{274c}",
            _ => "\u{23ed}\u{fe0f}",
        };
        let desc = description(&step.name);
        out.push_str(&format!("- {icon} `{}` ({desc}) — {}\n", step.name, format_duration(step.seconds)));

        if step.status == "skip" {
            out.pop();
            out.push_str(" — skipped, an earlier step failed\n");
            continue;
        }
        if step.status != "fail" {
            continue;
        }

        if (step.name == "lint" || step.name == "web-lint") && existing_diagnostics.is_some() {
            for line in existing_diagnostics.as_deref().unwrap_or("").lines() {
                out.push_str(&format!("  {line}\n"));
            }
        } else {
            let log_path = format!("build-step-{}.log", step.name);
            if let Ok(log) = std::fs::read_to_string(&log_path) {
                let tail = tail_lines(&log, LOG_TAIL_LINES);
                out.push_str("  ```\n");
                for line in tail.lines() {
                    out.push_str(&format!("  {line}\n"));
                }
                out.push_str("  ```\n");
            }
        }
    }

    if let Err(e) = std::fs::write(SUMMARY_PATH, &out) {
        eprintln!("xtask build-report: failed to write {SUMMARY_PATH}: {e}");
        return ExitCode::FAILURE;
    }
    println!("xtask build-report: wrote {SUMMARY_PATH} ({passed}/{} steps passed)", steps.len());
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_step_triples_in_order() {
        let steps = parse_steps(&args(&["--step", "check:pass:22", "--step", "lint:fail:19"]));
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].name, "check");
        assert_eq!(steps[0].status, "pass");
        assert_eq!(steps[0].seconds, 22);
        assert_eq!(steps[1].name, "lint");
        assert_eq!(steps[1].status, "fail");
    }

    #[test]
    fn format_duration_switches_to_minutes_past_sixty_seconds() {
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(60), "1m0s");
        assert_eq!(format_duration(125), "2m5s");
    }

    #[test]
    fn all_steps_passing_writes_a_clean_step_list_with_no_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let guard = ChdirGuard::enter(dir.path());
        let code = run(&args(&["--step", "check:pass:20", "--step", "lint:pass:30", "--step", "web-lint:pass:3", "--step", "web-build:pass:10"]));
        assert_eq!(code, ExitCode::SUCCESS);
        let content = std::fs::read_to_string(SUMMARY_PATH).unwrap();
        assert!(content.starts_with("**make pr — 4/4 steps passed** in 1m3s"));
        assert!(content.contains("✅ `check` (cargo check --workspace --all-targets) — 20s"));
        assert!(content.contains("✅ `lint`"));
        drop(guard);
    }

    #[test]
    fn a_failed_lint_step_nests_its_own_pre_existing_diagnostic_summary() {
        let dir = tempfile::tempdir().unwrap();
        let guard = ChdirGuard::enter(dir.path());
        std::fs::write(SUMMARY_PATH, "**2 clippy diagnostics** — the workspace must be warning-clean, any warning is a build error:\n\n- `src/lib.rs:10` — unused variable\n").unwrap();
        let code = run(&args(&["--step", "check:pass:20", "--step", "lint:fail:19", "--step", "web-lint:skip:0", "--step", "web-build:skip:0"]));
        assert_eq!(code, ExitCode::SUCCESS);
        let content = std::fs::read_to_string(SUMMARY_PATH).unwrap();
        assert!(content.contains("❌ `lint`"));
        assert!(content.contains("unused variable"), "expected the pre-existing diagnostic to be nested in, got:\n{content}");
        assert!(content.contains("skipped, an earlier step failed"));
        drop(guard);
    }

    #[test]
    fn a_failed_check_step_tails_its_own_captured_log() {
        let dir = tempfile::tempdir().unwrap();
        let guard = ChdirGuard::enter(dir.path());
        let long_log: String = (0..100).map(|i| format!("line {i}\n")).collect();
        std::fs::write("build-step-check.log", long_log).unwrap();
        let code = run(&args(&["--step", "check:fail:5", "--step", "lint:skip:0", "--step", "web-lint:skip:0", "--step", "web-build:skip:0"]));
        assert_eq!(code, ExitCode::SUCCESS);
        let content = std::fs::read_to_string(SUMMARY_PATH).unwrap();
        assert!(content.contains("line 99"), "expected the log's own tail, got:\n{content}");
        assert!(!content.contains("line 0\n"), "expected only the last {LOG_TAIL_LINES} lines, not the whole log");
        drop(guard);
    }

    /// Serializes tests that touch the process-wide CWD -- `cargo test`
    /// runs a crate's tests in parallel threads by default, and `std::
    /// env::set_current_dir` is real global process state, not per-thread.
    struct ChdirGuard {
        original: std::path::PathBuf,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl ChdirGuard {
        fn enter(path: &std::path::Path) -> Self {
            static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let lock = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let original = std::env::current_dir().unwrap();
            std::env::set_current_dir(path).unwrap();
            Self { original, _lock: lock }
        }
    }

    impl Drop for ChdirGuard {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.original).unwrap();
        }
    }
}
