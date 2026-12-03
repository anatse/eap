//! Reject tool truncation markers in tracked working-tree files; evidence directories may retain logs.

use std::path::Path;
use std::process::{Command, ExitCode};

pub(crate) fn run() -> ExitCode {
    match check() {
        Ok(files) if files.is_empty() => {
            println!("xtask lint-truncated: OK");
            ExitCode::SUCCESS
        }
        Ok(files) => {
            eprintln!("xtask lint-truncated: tool output markers found in tracked files:");
            for file in files { eprintln!("  {file}"); }
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("xtask lint-truncated: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check() -> Result<Vec<String>, String> {
    let root = Command::new("git").args(["rev-parse", "--show-toplevel"]).output().map_err(|error| error.to_string())?;
    if !root.status.success() { return Err(String::from_utf8_lossy(&root.stderr).trim().to_owned()) }
    let root = String::from_utf8(root.stdout).map_err(|error| error.to_string())?;
    // Assemble the patterns so the checker does not flag its own source as damaged.
    let markers = [concat!("Warning: truncated output ", "(original token count"), concat!("tokens ", "truncated…")];
    let output = Command::new("git").current_dir(Path::new(root.trim_end()))
        .args(["grep", "--files-with-matches", "--null", "--fixed-strings", "-e", markers[0], "-e", markers[1], "--", ".", ":(glob,exclude)**/evidence/**"])
        .output().map_err(|error| error.to_string())?;
    match output.status.code() {
        Some(0) => Ok(output.stdout.split(|byte| *byte == 0).filter(|path| !path.is_empty()).map(|path| String::from_utf8_lossy(path).into_owned()).collect()),
        Some(1) => Ok(Vec::new()),
        _ => Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
    }
}
