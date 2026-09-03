# Pilot release gate — 2026-09-03

The bounded release gate is implemented by
`demo/pilot_release_gate.sh`. It stores one machine-readable `result.json`
and separate logs for preflight, targeted recovery/index checks, the
diagnostic parallel workspace run, and the serialized pilot command.

## Live evidence

Evidence directory: `demo/evidence/pt6-pilot-release-preflight-20260903/`.

| Check | Result |
|---|---|
| Deployment preflight on Minikube | **10/10**, 0 warnings, 0 failures; Liquibase 114 changesets, one Ready node, running CNI |
| Clean backup → restore | **1/1 passed** |
| Backup gap → quarantine dangling ref | **1/1 passed** |
| Commit index freshness | **1/1 passed**, measured **30.4 ms** from push to searchable commit |
| Parallel `cargo test --workspace` | **bounded at 600 s**, exit 124; one server test process reached about 1.2 GB RSS under contention |
| Serialized `cargo test --workspace -- --test-threads=1` | started with Podman socket and remains bounded at 900 s; final result is recorded in `workspace-test-serialized.log` |

The targeted checks are real tests against the Minikube-backed PostgreSQL,
Kafka and repository HTTP path. The recovery test verifies both the object
store and the `ref` read model: a ref whose object falls outside the backup
window is not restored as a live branch and is retained under
`refs/recovered/`.

The parallel workspace run is intentionally retained as a release finding,
not hidden by switching to a more convenient command. The first run also
showed that `testcontainers` needs `DOCKER_HOST=unix:///run/user/<uid>/podman/podman.sock`
on this Podman workstation; the second run used that setting and passed the
Keycloak container test before reaching later integration tests.

## Gate interpretation

This slice proves preflight, index freshness, backup/recovery behavior and a
hard wall-clock bound. It does **not** yet qualify the repository for an
unconditional pilot release: the complete workspace suite still has a
performance/runtime finding and the serialized run must finish successfully
on the current tree. The next corrective work is to isolate or bound the
long-running HTTP integration tests and to investigate the high RSS/CPU
profile under the complete suite.

The evidence is linked to OpenSpec task **6.6** through the coordinator
Agent Run and the merged change that adds the gate script. No local Git
commit was created by the coordinator.
