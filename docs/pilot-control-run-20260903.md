# Pilot control run — 2026-09-03

## Decision

**Conditional GO for the next pilot gate.** The selected platform scenario and
an ordinary-Git control both passed using the same canonical OpenSpec input.
This is not a production go-live decision: the external harness, the complete
adversarial release gate, and deployment/index/backup/recovery evidence remain
explicit conditions of the pilot release.

## What was compared

The control uses the exact `change.json` captured by the platform run for the
`coordinate-three-services` change. Its canonical SHA-256 is
`423438fc12ab570ce988e5f159581bb4c6da1619c11e9ed4051a0e6b636c0d48` in both
the platform scorecard and the control result.

| Evidence | Result |
| --- | --- |
| Platform scenario | 42 checks passed, 0 failed |
| Standard-Git control | 4 checks passed, 0 failed |
| Repositories | 3 in each run |
| Platform Agent Runs / Context Packs | 2 / 2 |
| Platform commits / Merge Requests | 2 / 2 |
| Standard-Git commits / Merge Requests | 3 / 0 |
| Platform trace completeness | true |
| Out-of-scope denials / explicit revocations | 1 / 1 |
| Control human effort, CI/review iterations, cost | unavailable |

The platform's 2154 ms value is the overlapping execution window of two runs;
the control's 79 ms value is a local sequential Git operation. They are not a
productivity claim because active human effort, network, review and CI timing
were not measured symmetrically.

## Why this matters

The control proves the scenario itself is reproducible without platform
features. The platform run adds the evidence plane around the change: scoped
Agent Runs, immutable Context Packs, denied access, grant revocation,
correction feedback, checks, commits and Merge Requests. The standard Git
control intentionally has none of those platform-native facts.

## Machine-readable evidence

- `demo/evidence/phase9-multirepo-feedback-20260903-v2/scorecard-control-v2.json`
- `demo/evidence/phase9-multirepo-feedback-20260903-v2/scorecard-control-v2.md`
- `demo/evidence/phase9-multirepo-feedback-20260903-v2/control-standard-git-20260903-v2/result.json`
- `demo/evidence/phase9-multirepo-feedback-20260903-v2/control-standard-git-20260903-v2/manifest.json`
- `demo/scenario_standard_git_control.sh`

## Agent trace

The coordinator recorded this work as Agent Run
`c7bbd549-5daf-454f-8a91-04109affcee5`, using model attribution
`gpt-5.6-sol`, linked to OpenSpec task 6.7 and the adopted repository change.
The run was started through the run-scoped MCP grant; the final decision and
the resulting Merge Request are recorded through the same provenance path.
