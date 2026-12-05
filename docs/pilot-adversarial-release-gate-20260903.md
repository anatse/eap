# Pilot adversarial release gate — 2026-09-03

## Result

The required security and review-control probes passed. This closes the
evidence set for OpenSpec task 6.5; it does not claim that every future
provider or deployment profile has been tested.

| Probe | Live evidence | Result |
| --- | --- | --- |
| ACL leak prevention | `demo/evidence/pt6-release-gate-live-20260903-v2/result.json` | 34/34 regression checks passed; unreadable repository omitted without content leakage |
| Immutable/stale Context Pack | same regression run | original source SHA and manifest remain pinned; `is_stale=true` is explicit |
| Repository policy tampering | same regression run | repository policy-like file did not alter the platform risk decision |
| Grant revocation | same regression run | active run was revoked, next MCP call denied, revocation appeared in activity |
| Compare-and-swap conflict | same regression run | stale `expected_old_sha` was rejected before mutation |
| Required check | `demo/evidence/pt6-required-check-gate-live-20260903/result.json` | 14/14 checks passed; merge blocked on failed `ci/build` and allowed only after success |
| Human-only approval | `demo/evidence/pt6-human-gate-live-20260831/result.json` | agent self-approval rejected; human approval accepted and run resumed |

## Interpretation

The platform now demonstrates the core release boundary for the pilot:

1. repository access and context freshness are enforced before an agent can
   rely on the data;
2. a repository cannot redefine the platform policy for its own run;
3. a stale writer, failed check, or missing human approval cannot advance the
   change;
4. revocation is effective during an active run and is visible in Agent
   Activity.

The probes are intentionally expressed as recorded facts. No productivity,
security coverage percentage, or production readiness claim is inferred from
the check count.

## Implementation artifacts

- `demo/scenario_phase9e_traceability.sh` — ACL, stale context, tampering,
  revocation and CAS regression scenario;
- `demo/scenario_merge_gate.sh` — required approval and required-check gate,
  HTTPS-aware and optionally emits `result.json`;
- `demo/evidence/pt6-release-gate-live-20260903-v2/result.json` — 34/34;
- `demo/evidence/pt6-required-check-gate-live-20260903/result.json` — 14/14.

The corresponding Agent Run is
`c3f68e99-cacc-45ae-819e-268db06f1154`, attributed to `gpt-5.6-sol` and linked
to OpenSpec task 6.5.
