# Kubernetes manifests — Kata Containers `runtimeClass` readiness (P4-4)

**What this directory is:** the real design artifact `DELIVERY_PLAN.md`'s
Phase 4 asks for — a `runtimeClassName`-bearing Kubernetes `Job` manifest
matching `ARCHITECTURE.md` §2.4's own framing ("still an ordinary
Kubernetes Job from the controller's point of view, no bespoke
VM-executor code required"). It is the shape a Phase 6 CI Controller's
Kubernetes Job Executor would emit per pipeline job triggered from an
untrusted source (a public fork's MR, §2.4's own example).

**What this directory is not:** applied anywhere. Nothing in this repo
runs a Kubernetes cluster — the CI Controller these manifests are for is
Phase 6 scope and doesn't exist yet — and this sandbox has no
`kubectl`/`kind`/`k3s`/`minikube`/Docker to stand one up in even for a
throwaway test (`podman` is the only container engine present, and there
is no passwordless `sudo` to install anything system-level). Asked
directly (2026-08-15) rather than assumed: design now, defer cluster
validation — the same choice, and the same reasoning, as P1-10's real
NFS/CephFS validation (real root/hardware needed, not present here,
carried forward explicitly rather than quietly marked satisfied by a
substitute).

## Files

- `kata-runtimeclass.yaml` — the `RuntimeClass` object a Pod opts into
  via `spec.runtimeClassName`. Advertises that a node carrying the Kata
  containerd shim (`io.containerd.kata.v2`) may run Pods requesting
  `kata-qemu`; does not install Kata itself.
- `ci-job-template.yaml` — a per-job `Job` manifest for an *untrusted*
  pipeline run. The only field distinguishing it from a normal-isolation
  job is `spec.template.spec.runtimeClassName` — a trusted, first-party
  job's manifest would be identical minus that one line, same controller
  code path either way.

## What's real here versus what's still open

**Real, and checkable without a cluster:** both files are syntactically
valid Kubernetes manifests (a real `kubectl apply --dry-run=client`
would parse them — the same class of static check
`scripts/argocd-reference-server.py`'s own reference check already
applies to a different resource), the field names and API versions are
current (`node.k8s.io/v1` `RuntimeClass`, `batch/v1` `Job`), and the
security posture (`runAsNonRoot`, dropped capabilities, no service
account token, bounded `activeDeadlineSeconds`/`ttlSecondsAfterFinished`,
`backoffLimit: 0`) matches `ARCHITECTURE.md` §4.10's own "no more
capability than a job needs" framing.

**Explicitly deferred, not silently skipped — the literal DELIVERY_PLAN
exit criterion this task cannot meet in this environment:**

1. **A real `containerd`+Kata install actually exists and schedules a Pod
   with `runtimeClassName: kata-qemu`.** Needs real hardware
   virtualization (`/dev/kvm` — present and group-writable on this box,
   confirmed during Phase 4's own entry check, so the *host* isn't the
   blocker) plus root to install `containerd`'s Kata shim and register
   the `RuntimeClass`, or a cluster where someone else already has.
   Neither is available here without the user granting sudo or handing
   over cluster access — declined at Phase 4's own P4-4 decision point in
   favor of this design-only pass.
2. **Measured isolation overhead** (the exit criterion's own second
   half) — a real `kata-qemu` Pod's cold-start latency and steady-state
   resource overhead versus the same image under the cluster's default
   `runc` handler, for a workload representative of a real CI job. Needs
   (1) to exist first; entirely unmeasured today, not estimated or
   guessed at here.

A future pass that gets either sudo-gated local install access or a
handed-over cluster is what would close both — the same "real numbers,
not vibes" bar this whole project holds itself to elsewhere (see, e.g.,
`tasks/phase-4-context.md`'s own partial-clone spike numbers).
