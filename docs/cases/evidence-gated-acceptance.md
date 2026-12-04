# Don't trust the agent. Verify the result.

**A real engineering experiment with EAP, December 3–4, 2026.**

English · [Русский](evidence-gated-acceptance.ru.md)

What happens when a candidate revision looks acceptable but does not implement its requirement? We tested this on EAP, a self-hosted software engineering platform built around Proof-Driven Delivery.

The result: a real behavioral test failed, and the platform refused to merge the candidate.

## 1. Start with a requirement, not an agent's report

The small Rust [fixture](../../demo/fixtures/agent-showcase/) contains an OpenSpec requirement, [REQ-AUTH-001](../../demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md): reject expired sessions and accept current sessions.

Its deliberately incorrect baseline accepts every session. The original demonstration validator searched for strings in source code; an incorrect implementation could satisfy it with a comment. A matching string is not evidence that the program behaves correctly.

## 2. Make verification independent of the proposed change

We replaced that check in the isolated demonstration repository with a trusted behavioral oracle. The candidate function was compiled as an ordinary library, separately from the tests, to avoid a demonstrated false positive caused by compiling the candidate with `cfg(test)`.

The four-case [acceptance test](../../demo/acceptance/session_authentication.rs) was packaged into a digest-pinned validation image, outside the agent's candidate branch. The target branch specified the validation configuration and required check. The platform rejected an image outside its configured allowlist.

The oracle was tested on a bad baseline and a temporary correct control. It also rejected the tested comment-only, test-configuration and premature-exit cases. These are bounded checks, not a proof of arbitrary program correctness or resistance to every malicious candidate.

## 3. Verify the exact candidate

On the isolated EAP stand, the real Kubernetes validation Job compiled candidate `7fe6487b43f4ebca8be0a221fe64e442de233ff7` and ran four cases.

| Scenario | Observed result |
| --- | --- |
| Accept current session | PASS |
| Accept far-future session | PASS |
| Reject expired session | FAIL |
| Reject long-expired session | FAIL |

Compilation succeeded. The result was a behavioral failure, not a missing image, infrastructure error or build failure.

[Real validation screenshot](../evidence/public-agent-showcase/screenshots/validation-red.png) · [Candidate revision](../evidence/public-agent-showcase/screenshots/negative-mr-commits.png)

## 4. Enforce the result

The required check `agent/validate` recorded failure for the candidate. EAP returned:

```text
GATE_BLOCKED: required check(s) failing: agent/validate
```

[Real merge-request screenshot](../evidence/public-agent-showcase/screenshots/negative-mr.png) · [Recorded check](../evidence/public-agent-showcase/screenshots/negative-mr-checks.png)

This demonstrates evidence-based merge protection in the tested configuration. The negative candidate was deliberately prepared for the experiment; it was not produced by a successful autonomous agent workflow.

## 5. What did not work?

A separate managed-worker probe reached a real Kubernetes Job and requested human approval for a scoped write. The approval was recorded, but the subsequent continuation run did not receive a Job within the observation period. The managed task did not finish. The full multi-agent experiment was stopped with Engineering NO GO; neither successful agent-produced GREEN nor end-to-end autonomous delivery was established.

[Human risk escalation](../evidence/public-agent-showcase/screenshots/managed-run-human-gate.png) · [Continuation run](../evidence/public-agent-showcase/screenshots/continuation-run.png)

We published the [blocker record](../evidence/public-agent-showcase/blocker-managed-approval-resume.md) rather than hide this limitation. The root cause of the missing continuation Job remains under investigation. No claim about cost savings is supported by this experiment.

## 6. Try EAP and challenge the approach

- [Download the evaluation installer](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4) — Linux Docker Compose, downloads prebuilt images.
- [Installation guide](../../DEMO.md) — a separate sample repository and merge-request walkthrough; managed execution and Kubernetes validation require additional setup.
- [Engineering report](../evidence/public-agent-showcase/final-engineering-review.md) and [evidence index](../evidence/public-agent-showcase/evidence-index.md) — public experiment records, captured screenshots and identifiers from the private test stand, not an independently hosted live replay.
- [Project repository](https://github.com/anatse/eap) · [Report feedback](https://github.com/anatse/eap/issues).

What evidence would your engineering team require before accepting an agent's change? Which checks should be trusted, and which actions should require a person?

EAP is source-available under [BSL 1.1](../../LICENSE). Evaluation and other permitted non-production uses are covered by the license; production use requires separate licensing.
