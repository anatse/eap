#!/usr/bin/env bash
set -euo pipefail

# Exercise the actual Kubernetes -> CRI -> Kata path, including a guest NIC.
namespace="${1:-platform-dev}"
pod="egp-kata-smoke-$(date +%s)-$$"

cleanup() {
    kubectl -n "$namespace" delete pod "$pod" --ignore-not-found --wait=false >/dev/null 2>&1 || true
}
trap cleanup EXIT

kubectl -n "$namespace" run "$pod" \
    --image=docker.io/library/busybox:1.36 \
    --restart=Never \
    --overrides='{"spec":{"runtimeClassName":"kata-qemu","containers":[{"name":"probe","image":"docker.io/library/busybox:1.36","command":["sh","-c","uname -a; ip addr show eth0; sleep 60"],"resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"cpu":"1","memory":"512Mi"}}}]}}' \
    --command -- sh -c 'uname -a; ip addr show eth0; sleep 60'

if ! kubectl -n "$namespace" wait "pod/$pod" --for=condition=Ready --timeout=60s; then
    kubectl -n "$namespace" describe pod "$pod" >&2
    echo "Kata Pod failed to reach Ready" >&2
    exit 1
fi

runtime_class="$(kubectl -n "$namespace" get pod "$pod" -o jsonpath='{.spec.runtimeClassName}')"
pod_ip="$(kubectl -n "$namespace" get pod "$pod" -o jsonpath='{.status.podIP}')"
guest_log="$(kubectl -n "$namespace" logs "$pod")"

if [[ "$runtime_class" != kata-qemu || -z "$pod_ip" ]] \
    || ! grep -q '^Linux ' <<<"$guest_log" \
    || ! grep -q 'eth0: <BROADCAST,MULTICAST,UP,LOWER_UP>' <<<"$guest_log" \
    || ! grep -Fq "$pod_ip/" <<<"$guest_log"; then
    printf '%s\n' "$guest_log" >&2
    echo "Kata guest kernel or network proof is missing" >&2
    exit 1
fi

printf 'Kata Pod Ready: namespace=%s pod=%s IP=%s\n%s\n' "$namespace" "$pod" "$pod_ip" "$guest_log"
