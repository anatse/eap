//! Waiting for a sandbox command (`agent-coding-iteration`, change `context-fabric` ops task `cae11f2f`).
//!
//! A command is not killed because a fixed time passed. A cold `cargo test` of a package with a C dependency works for
//! many minutes without a line of output, and a worker that kills it at the deadline can never prove anything about
//! that package. The command is waited for while it makes progress, and killed when it stops making it:
//!
//! * progress is a byte on stdout or stderr, or CPU time spent by the command or any process below it (read from `/proc`);
//! * the command is killed after `idle` without either, and after `cap` whatever it does, so a loop cannot hold a Job forever;
//! * a kill takes the whole tree: the command runs in a process group of its own, the group gets the signal, and so does every process still below
//!   the command that left the group (`setsid`), so a `cargo test` killed at the deadline does not leave its compiler or test binary running;
//! * a command that runs for a minute says what it is waiting for, in a [`Waiting`] note, so a log shows a live build and not a silent Job.

use anyhow::{anyhow, bail, Context, Result};
use std::{
    collections::HashMap,
    process::{ExitStatus, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{sleep, Duration},
};

/// The longest a command may run, however busy it is, when the deployment of the worker does not say otherwise.
pub(super) const COMMAND_HARD_CAP_DEFAULT_SECONDS: u64 = 60 * 60;
/// How often the command is looked at.
pub(super) const COMMAND_POLL: Duration = Duration::from_secs(1);
/// How often a running command says what it is waiting for.
pub(super) const COMMAND_NOTE_EVERY: Duration = Duration::from_secs(60);

/// What a command that is still running says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Waiting {
    pub(super) waited_seconds: u64,
    /// What moved last: `output`, `cpu` or `nothing yet`.
    pub(super) last_progress: &'static str,
    pub(super) quiet_seconds: u64,
}

pub(super) struct Finished {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Every process in `/proc` with its parent and its CPU ticks (user and system, own and of waited children), or `None` where `/proc` is not there.
fn proc_table() -> Option<HashMap<u32, (u32, u64)>> {
    let mut parent_and_ticks: HashMap<u32, (u32, u64)> = HashMap::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        // `pid (comm) state ppid ...`: comm may hold spaces and brackets, so the fields start after the last `)`.
        let Some(rest) = stat.rsplit_once(')').map(|(_, rest)| rest) else { continue };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let field = |index: usize| fields.get(index).and_then(|value| value.parse::<u64>().ok());
        let (Some(parent), Some(utime), Some(stime), Some(cutime), Some(cstime)) = (field(1), field(11), field(12), field(13), field(14)) else { continue };
        parent_and_ticks.insert(pid, (parent as u32, utime + stime + cutime + cstime));
    }
    Some(parent_and_ticks)
}

/// The processes of `table` that are `root` or below it. A process is below `root` when walking its parents reaches `root`; the walk is bounded
/// against a cycle.
fn tree_of(table: &HashMap<u32, (u32, u64)>, root: u32) -> Vec<u32> {
    let below = |mut pid: u32| {
        for _ in 0..64 {
            if pid == root {
                return true;
            }
            match table.get(&pid) {
                Some((parent, _)) if *parent != 0 => pid = *parent,
                _ => return false,
            }
        }
        false
    };
    table.keys().copied().filter(|pid| below(*pid)).collect()
}

/// CPU ticks (user and system, own and of waited children) of `root` and every process below it, or `None` where `/proc` is not there.
fn tree_cpu_ticks(root: u32) -> Option<u64> {
    let table = proc_table()?;
    table.get(&root)?;
    Some(tree_of(&table, root).iter().filter_map(|pid| table.get(pid)).map(|(_, ticks)| *ticks).sum())
}

/// Kills the command and everything it started. The command leads a process group of its own (`process_group(0)`), so the group id is its pid and
/// one signal reaches the processes that stayed in it; the ones that left it (`setsid`) are found below the command in `/proc` before anything dies,
/// and named in the same signal. The signal is sent by `sh`'s `kill`, which the sandbox has because the commands it runs go through the same image.
async fn kill_tree(child: &mut tokio::process::Child) {
    if let Some(root) = child.id() {
        let below = proc_table().map(|table| tree_of(&table, root)).unwrap_or_default();
        let mut targets = vec![format!("-{root}")];
        targets.extend(below.into_iter().filter(|pid| *pid != root).map(|pid| pid.to_string()));
        let _ = Command::new("sh").args(["-c", "kill -KILL \"$@\" 2>/dev/null", "sh", "--"]).args(&targets).stdin(Stdio::null()).status().await;
    }
    let _ = child.kill().await;
}

/// Reads a pipe to its end into `into`, and records when the last byte came.
fn collect(mut pipe: impl AsyncReadExt + Unpin + Send + 'static, into: Arc<Mutex<Vec<u8>>>, last_byte_ms: Arc<AtomicU64>, started: Instant) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if let Ok(mut buffer) = into.lock() {
                        buffer.extend_from_slice(&chunk[..read]);
                    }
                    last_byte_ms.store(started.elapsed().as_millis() as u64 + 1, Ordering::SeqCst);
                }
            }
        }
    })
}

/// Runs `command` and waits for it as described in the module: `idle` without progress or `cap` in all ends it.
pub(super) async fn run_waiting_for_progress(
    mut command: Command,
    program: &str,
    idle: Duration,
    cap: Duration,
    poll: Duration,
    note_every: Duration,
    mut note: impl FnMut(Waiting),
) -> Result<Finished> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .with_context(|| format!("start sandbox command {program}"))?;
    let started = Instant::now();
    let (stdout, stderr) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    // 0 means no byte yet; the stored value is the milliseconds since the start plus one.
    let last_byte_ms = Arc::new(AtomicU64::new(0));
    let readers = [
        collect(child.stdout.take().ok_or_else(|| anyhow!("no stdout pipe"))?, stdout.clone(), last_byte_ms.clone(), started),
        collect(child.stderr.take().ok_or_else(|| anyhow!("no stderr pipe"))?, stderr.clone(), last_byte_ms.clone(), started),
    ];
    let root = child.id();
    let mut best_ticks = root.and_then(tree_cpu_ticks).unwrap_or(0);
    let (mut last_progress, mut last_kind) = (started, "nothing yet");
    let (mut seen_byte_ms, mut next_note) = (0u64, note_every);
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.with_context(|| format!("wait for sandbox command {program}"))?,
            () = sleep(poll) => {}
        }
        let now = Instant::now();
        let byte_ms = last_byte_ms.load(Ordering::SeqCst);
        if byte_ms > seen_byte_ms {
            seen_byte_ms = byte_ms;
            (last_progress, last_kind) = (now, "output");
        }
        if let Some(ticks) = root.and_then(tree_cpu_ticks).filter(|ticks| *ticks > best_ticks) {
            best_ticks = ticks;
            (last_progress, last_kind) = (now, "cpu");
        }
        let waited = now.duration_since(started);
        let quiet = now.duration_since(last_progress);
        if waited >= cap {
            kill_tree(&mut child).await;
            bail!("command {program} exceeded its policy deadline: it ran for {}s, the longest a command may run", waited.as_secs());
        }
        if quiet >= idle {
            kill_tree(&mut child).await;
            bail!("command {program} exceeded its policy deadline: no output and no CPU time for {}s (it ran for {}s)", quiet.as_secs(), waited.as_secs());
        }
        if waited >= next_note {
            next_note += note_every;
            note(Waiting { waited_seconds: waited.as_secs(), last_progress: last_kind, quiet_seconds: quiet.as_secs() });
        }
    };
    for reader in readers {
        // The pipes close with the process; a grandchild that keeps one open does not hold the worker for longer than a poll.
        let _ = tokio::time::timeout(poll.max(Duration::from_secs(1)), reader).await;
    }
    let take = |buffer: &Arc<Mutex<Vec<u8>>>| buffer.lock().map(|bytes| bytes.clone()).unwrap_or_default();
    Ok(Finished { status, stdout: take(&stdout), stderr: take(&stderr) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    async fn run(script: &str, idle_ms: u64, cap_ms: u64) -> (Result<Finished>, Vec<Waiting>) {
        let notes = Arc::new(Mutex::new(Vec::new()));
        let sink = notes.clone();
        let finished = run_waiting_for_progress(
            sh(script),
            "sh",
            Duration::from_millis(idle_ms),
            Duration::from_millis(cap_ms),
            Duration::from_millis(100),
            Duration::from_millis(500),
            move |waiting| sink.lock().unwrap().push(waiting),
        )
        .await;
        let notes = notes.lock().unwrap().clone();
        (finished, notes)
    }

    /// The case of the Job that failed: the command works for longer than the idle limit, and says so by writing.
    #[tokio::test]
    async fn a_command_that_keeps_writing_outlives_the_idle_limit() {
        let (finished, _) = run("for i in 1 2 3 4 5 6; do echo line$i; sleep 0.4; done", 1_000, 60_000).await;
        let finished = finished.expect("a command that writes is waited for");
        assert!(finished.status.success());
        assert!(String::from_utf8_lossy(&finished.stdout).contains("line6"));
    }

    /// A build script prints nothing for minutes while `make` works: CPU time is progress as well.
    #[tokio::test]
    async fn a_silent_command_that_spends_cpu_time_outlives_the_idle_limit() {
        let (finished, _) = run("end=$(( $(date +%s) + 3 )); while [ $(date +%s) -lt $end ]; do :; done", 1_000, 60_000).await;
        assert!(finished.expect("a command that computes is waited for").status.success());
    }

    #[tokio::test]
    async fn a_command_that_neither_writes_nor_computes_is_killed_after_the_idle_limit() {
        let started = Instant::now();
        let (finished, _) = run("sleep 30", 700, 60_000).await;
        let error = finished.err().expect("a stuck command is killed").to_string();
        assert!(error.contains("exceeded its policy deadline") && error.contains("no output and no CPU time"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10), "it was killed when idle, not at the end of its sleep");
    }

    #[tokio::test]
    async fn a_busy_command_is_killed_at_the_hard_cap() {
        let (finished, _) = run("while true; do echo busy; sleep 0.05; done", 1_000, 1_500).await;
        let error = finished.err().expect("a loop is stopped").to_string();
        assert!(error.contains("the longest a command may run"), "{error}");
    }

    #[tokio::test]
    async fn a_running_command_says_what_it_waits_for() {
        let (finished, notes) = run("for i in 1 2 3 4 5 6 7 8; do echo x; sleep 0.25; done", 1_000, 60_000).await;
        assert!(finished.is_ok());
        assert!(!notes.is_empty(), "a note every half second of waiting");
        assert!(notes.iter().all(|note| note.last_progress == "output"), "{notes:?}");
    }

    #[tokio::test]
    async fn the_output_of_a_failed_command_and_its_exit_code_are_returned() {
        let (finished, _) = run("echo out; echo err >&2; exit 3", 1_000, 60_000).await;
        let finished = finished.unwrap();
        assert_eq!(finished.status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&finished.stdout).trim(), "out");
        assert_eq!(String::from_utf8_lossy(&finished.stderr).trim(), "err");
    }

    /// Whether `pid` is a live process: gone from `/proc`, or a zombie nobody has reaped yet, is dead.
    fn alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(')').is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z')))
    }

    async fn pid_of_background_children(script: &str, idle_ms: u64, cap_ms: u64, label: &str) -> (Result<Finished>, Vec<u32>) {
        let dir = std::env::temp_dir().join(format!("kill-tree-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = script.replace("DIR", dir.to_str().unwrap());
        let (finished, _) = run(&script, idle_ms, cap_ms).await;
        let mut pids = Vec::new();
        for name in ["same-group", "own-session"] {
            if let Some(pid) = std::fs::read_to_string(dir.join(name)).ok().and_then(|raw| raw.trim().parse::<u32>().ok()) {
                pids.push(pid);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        (finished, pids)
    }

    /// Ops task `2372487a`: the command is killed, and so is what it started, in its group and out of it (`setsid`). With the old `child.kill()` the
    /// `sleep`s outlive the shell that started them.
    #[tokio::test]
    async fn killing_a_stuck_command_kills_what_it_started() {
        let script = "sleep 300 & echo $! > DIR/same-group; setsid sleep 300 & echo $! > DIR/own-session; wait";
        let (finished, pids) = pid_of_background_children(script, 700, 60_000, "idle").await;
        assert!(finished.err().expect("a stuck command is killed").to_string().contains("no output and no CPU time"));
        assert_eq!(pids.len(), 2, "the script recorded the pids of both children: {pids:?}");
        std::thread::sleep(Duration::from_millis(300));
        let alive_after: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
        for pid in &alive_after {
            let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
        }
        assert!(alive_after.is_empty(), "children left alive after the kill: {alive_after:?}");
    }

    #[tokio::test]
    async fn killing_a_command_at_the_hard_cap_kills_what_it_started() {
        let script = "sleep 300 & echo $! > DIR/same-group; setsid sleep 300 & echo $! > DIR/own-session; while true; do echo busy; sleep 0.05; done";
        let (finished, pids) = pid_of_background_children(script, 1_000, 1_500, "cap").await;
        assert!(finished.err().expect("a loop is stopped").to_string().contains("the longest a command may run"));
        assert_eq!(pids.len(), 2, "the script recorded the pids of both children: {pids:?}");
        std::thread::sleep(Duration::from_millis(300));
        let alive_after: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
        for pid in &alive_after {
            let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
        }
        assert!(alive_after.is_empty(), "children left alive after the kill: {alive_after:?}");
    }

    /// A command that ends by itself is not touched by the kill path: its exit and output are returned as before.
    #[tokio::test]
    async fn a_command_that_ends_by_itself_is_returned_and_not_killed() {
        let (finished, _) = run("echo done", 1_000, 60_000).await;
        let finished = finished.unwrap();
        assert!(finished.status.success());
        assert_eq!(String::from_utf8_lossy(&finished.stdout).trim(), "done");
    }

    #[test]
    fn the_processes_below_a_command_are_found_by_their_parents() {
        let table: HashMap<u32, (u32, u64)> = [(10, (1, 0)), (11, (10, 0)), (12, (11, 0)), (20, (1, 0)), (30, (12, 0))].into();
        let mut below = tree_of(&table, 10);
        below.sort_unstable();
        assert_eq!(below, vec![10, 11, 12, 30]);
    }

    #[test]
    fn the_cpu_time_of_a_process_tree_is_read_from_proc() {
        assert!(tree_cpu_ticks(std::process::id()).is_some());
        assert!(tree_cpu_ticks(u32::MAX).is_none());
    }
}
