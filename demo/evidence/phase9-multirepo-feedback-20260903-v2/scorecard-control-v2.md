# Pilot Scorecard

- Scenario: phase9-multirepo-pilot
- Same OpenSpec input: 423438fc12ab570ce988e5f159581bb4c6da1619c11e9ed4051a0e6b636c0d48
- Platform status: passed
- Checks: 42 passed, 0 failed
- Repositories: 3
- Agent Runs: 2
- Context Packs: 2
- Commits / MRs: 2 / 2
- Trace completeness: true
- Denied operations: 1
- Explicit grant-revocation assertions: 1

## Control run

- Standard Git: passed — control evidence was supplied by scenario_standard_git_control.sh
- Same input: true
- Control repositories / commits / MRs: 3 / 3 / 0
- Control elapsed time: 79 ms
- Human effort, clarifications, CI/review iterations, usage and cost: unavailable

## Decision

- Go/no-go: conditional_go — platform and standard-Git control passed on the same input; external harness, adversarial release gate, and deployment/recovery evidence remain pilot conditions
