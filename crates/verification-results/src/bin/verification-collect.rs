//! Trusted producer entry point (platform-controlled side of the boundary).
//! Reads a recorded libtest run output and a platform-side `--list`
//! enumeration, emits the versioned manifest JSON. Exits non-zero when the
//! manifest is not sufficient for trusted evidence (REQ-UVE-001/002/009):
//! zero executed tests, missing identities, count disagreements or
//! fabricated identities. The candidate has no access to this step.

use std::path::PathBuf;
use verification_results::{build_manifest, parse_list_output, SCHEMA_VERSION};

fn arg(name: &str) -> String {
    std::env::args()
        .skip_while(|a| a != name)
        .nth(1)
        .unwrap_or_else(|| panic!("missing required argument {name}"))
}

fn read_file(name: &str) -> String {
    let p: PathBuf = arg(name).into();
    std::fs::read_to_string(p).expect("cannot read input file")
}

fn main() {
    if std::env::args().any(|a| a == "--schema-version") {
        println!("{SCHEMA_VERSION}");
        return;
    }
    let run_output = read_file("--run-output");
    let expected_list = read_file("--expected-list");
    let features = arg("--features").split(',').filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>();
    let filters = arg("--test-filters").split(',').filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>();
    let attempt: u32 = arg("--attempt").parse().expect("--attempt must be a number");

    let manifest = build_manifest(
        &arg("--execution-id"),
        &arg("--candidate-sha"),
        &arg("--toolchain"),
        &arg("--target"),
        &features,
        &filters,
        &arg("--package"),
        attempt,
        &run_output,
        &parse_list_output(&expected_list),
        Vec::new(),
    );
    let json = serde_json::to_string_pretty(&manifest).expect("manifest serialization");
    let output = arg("--output");
    std::fs::write(&output, json + "\n").expect("cannot write manifest");
    println!("manifest written to {output}: evidence_ok={} issues={}", manifest.evidence_ok, manifest.issues.len());
    if !manifest.evidence_ok {
        // Trusted producer refuses to bless an unusable manifest; the
        // ingestion side (1.2) must never see evidence_ok=true by default.
        std::process::exit(2);
    }
}
