#!/bin/sh
# Run only in an isolated validation checkout; exercise the real parser/policy artifacts.
set -eu

cargo test --locked -p spec --lib validation_service_profiles
cargo test --locked -p spec --lib repository_native_build_tasks_tests
cargo test --locked -p agentgw --lib validation_service_profiles

source=crates/agentgw/src/validation_services.rs
scratch=$(mktemp -d)
cp "$source" "$scratch/original"
trap 'cp "$scratch/original" "$source"; rm -rf "$scratch"' EXIT HUP INT TERM

# Removing the resolved fixtures must make unsupported-runner admission tests red.
sed 's/let resolved = profiles.resolve(commands)?;/let resolved = profiles.resolve(commands)?.into_iter().filter(|_| false).collect::<Vec<_>>();/' "$scratch/original" > "$source"
if cargo test --locked -p agentgw --lib validation_services::validation_service_profiles_tests::unsupported_jenkins_and_local_runtimes_are_rejected > "$scratch/red.log" 2>&1; then
    cat "$scratch/red.log"
    echo "validation service policy mutation survived" >&2
    exit 1
fi
cat "$scratch/red.log"
grep -q 'unsupported_jenkins_and_local_runtimes_are_rejected ... FAILED' "$scratch/red.log"
echo 'VALIDATION_SERVICE_POLICY_RED_CONFIRMED'
cp "$scratch/original" "$source"
cargo test --locked -p agentgw --lib validation_service_profiles
cargo test --locked -p agentgw --lib required_acceptance_runner_tests
cargo test --locked -p agentgw --lib jenkins_runner::tests
cargo clippy --locked -p spec -p agentgw --lib --tests -- -D warnings
echo 'VALIDATION_SERVICE_PROFILES_GREEN_CONFIRMED'
