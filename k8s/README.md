# Kubernetes manifests — Kata Containers `runtimeClass` readiness (P4-4)

**What this directory is:** the real design artifact `DELIVERY_PLAN.md`'s
Phase 4 asks for — a `runtimeClassName`-bearing Kubernetes `Job` manifest
matching `ARCHITECTURE.md` §2.4's own framing ("still an ordinary
Kubernetes Job from the controller's point of view, no bespoke
VM-executor code required"). It is the shape a Phase 6 CI Controller's
Kubernetes Job Executor would emit per pipeline job triggered from an
untrusted source (a public fork's MR, §2.4's own example).

**Update, 2026-08-16 — no longer design-only.** The user granted
passwordless sudo specifically to revisit this, superseding the
2026-08-15 choice below (kept for its own historical record). A real
`containerd` + `kata-containers` (QEMU/KVM) install now exists on this
dev machine, and a real bare-metal Kubernetes cluster
(`minikube --driver=none --container-runtime=containerd`) is running.
`kata-runtimeclass.yaml` has been `kubectl apply`'d for real against it
— not a dry run. See `tasks/phase-4-context.md`'s own
"P4-4 revisited" entry for the full story, including a real incident
(an SELinux/systemd restart-loop flood, found and fixed) and the one
thing still genuinely unproven (a Pod scheduled *through* Kubernetes
with this `RuntimeClass`, blocked on this specific machine's own memory
pressure — unrelated desktop load, not the Kata wiring itself). The
original 2026-08-15 framing below is preserved for context, not because
it's still current.

## Files

- `ci-jobs-validation-cache.yaml` — optional local persistent volume claim for validation build caches; setup and dynamic build-profile configuration are documented in [ci-jobs-validation-cache.md](ci-jobs-validation-cache.md).

- `kata-runtimeclass.yaml` — the `RuntimeClass` object a Pod opts into
  via `spec.runtimeClassName`. Advertises that a node carrying the Kata
  containerd shim (`io.containerd.kata.v2`) may run Pods requesting
  `kata-qemu`; does not install Kata itself.
- `ci-job-template.yaml` — a per-job `Job` manifest for an *untrusted*
  pipeline run. The only field distinguishing it from a normal-isolation
  job is `spec.template.spec.runtimeClassName` — a trusted, first-party
  job's manifest would be identical minus that one line, same controller
  code path either way.

## What's real here versus what's still open (updated 2026-08-16)

**Real, proven on a live cluster, not just statically checked:**

1. **A real `containerd` + Kata Containers (QEMU/KVM) install exists on
   this dev machine** and genuinely runs workloads under Kata isolation
   — proven directly via `ctr run --runtime io.containerd.kata.v2`, a
   real container executing inside a real, separate VM. Found and fixed
   a real Fedora packaging gap along the way (the RPM's own
   osbuilder-generated initrd was missing `libseccomp.so.2`, crashing
   `kata-agent` on boot) — see `tasks/phase-4-context.md`'s "P4-4
   revisited" entry for the full story.
2. **A real bare-metal Kubernetes cluster is running**
   (`minikube --driver=none --container-runtime=containerd`, kubeadm,
   flannel CNI, kube-proxy — the latter two needed real, manual fixes
   this kubeadm invocation didn't handle on its own, also recorded in
   that same context entry).
3. **`kata-runtimeclass.yaml` has been applied for real** (`kubectl
   apply`, live against the running cluster) — this is no longer a
   static-parse-only check.

**Still genuinely open — the literal DELIVERY_PLAN exit criterion, not
yet fully met:**

1. **A Pod scheduled *through Kubernetes itself* (kubelet → CRI → the
   Kata shim) reaching `Running`.** Attempted for real; blocked by this
   specific desktop's own pre-existing memory load (two independent
   `rust-analyzer` instances plus a heavily-tabbed browser — unrelated
   to this task's own additions, confirmed via `ps aux --sort=-%mem`
   rather than assumed), which exhausted available swap before the
   sandbox could finish creating. This is a real, environment-specific
   resource limit on *this attempt*, not evidence the `RuntimeClass`
   wiring is broken — item 1 above already proves the same underlying
   mechanism (containerd → Kata shim → QEMU) works on this host.
2. **Measured isolation overhead** (the exit criterion's own second
   half) — needs (1) to actually complete first; still entirely
   unmeasured.

Both close once memory pressure on this specific machine eases (closing
some unrelated editor windows/browser tabs would likely be enough) —
`containerd`, Kata, and the cluster are all left running for a future
session to finish this without re-doing today's setup work.
