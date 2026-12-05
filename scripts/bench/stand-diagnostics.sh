#!/bin/sh
# P0.3a / G6 — read-only stand diagnostics for the owner.
#
# Purpose: collect the infrastructure measurements EAP cannot reach through its
# own MCP surface (Kubernetes events, Pod lifecycle, CPU/memory, requests/limits,
# CFS throttling, image pull/unpack, controller/worker logs, storage/network).
#
# SAFETY (per owner decision):
#   * read-only only: get / describe / logs / top / metrics
#   * no apply/patch/delete/scale/exec; no RBAC changes; no Secrets; no credentials
#   * no cluster-admin required; no new production Jobs; no cache deletion
#   * every command is a plain read; if a command is unavailable, it is skipped.
#
# Usage (owner, with their own kubeconfig):
#   sh scripts/bench/stand-diagnostics.sh > stand-diag-$(date +%F).txt 2>&1
#
# Namespaces/selectors are placeholders — adjust to the stand's managed-agent
# namespace (default NAMESPACE=managed-agents) before running.
set -u

NAMESPACE="${NAMESPACE:-managed-agents}"
LABEL="${LABEL:-app.kubernetes.io/part-of=agent-platform}"
OUT="stand-diag-$(date +%Y%m%dT%H%M%S).txt"

say() { printf '\n### %s\n' "$*"; }
run() { say "$*"; sh -c "$*" 2>&1 || printf '(unavailable: %s)\n' "$1"; }

echo "# EAP stand diagnostics (read-only) — generated $(date -u +%FT%TZ)"
echo "# namespace=$NAMESPACE label=$LABEL"
echo "# NOTE: read-only. No writes, no secrets, no RBAC changes, no new Jobs."

say "1. Cluster / node inventory (no identifiers beyond names/roles)"
run "kubectl version --client=true 2>/dev/null | head -5"
run "kubectl get nodes -o wide --no-headers 2>/dev/null | awk '{print \$1, \$2, \$5, \$6}'"
run "kubectl get nodes -o custom-columns=NAME:.metadata.name,CPU:.status.allocatable.cpu,MEM:.status.allocatable.memory --no-headers 2>/dev/null"

say "2. Agent Jobs/Pods lifecycle (namespace $NAMESPACE)"
run "kubectl -n $NAMESPACE get jobs -l $LABEL -o custom-columns=NAME:.metadata.name,START:.status.startTime,COMPLETIONS:.status.succeeded,ACTIVE:.status.active --no-headers 2>/dev/null | tail -50"
run "kubectl -n $NAMESPACE get pods -l $LABEL -o custom-columns=NAME:.metadata.name,PHASE:.status.phase,NODE:.spec.nodeName,START:.status.startTime --no-headers 2>/dev/null | tail -50"
run "kubectl -n $NAMESPACE get events --sort-by=.lastTimestamp 2>/dev/null | tail -60"

say "3. Requests/limits (what the Job asked for)"
run "kubectl -n $NAMESPACE get pods -l $LABEL -o jsonpath='{range .items[*]}{.metadata.name}{\"\\t\"}{.spec.containers[0].resources.requests.cpu}{\"\\t\"}{.spec.containers[0].resources.limits.cpu}{\"\\t\"}{.spec.containers[0].resources.requests.memory}{\"\\t\"}{.spec.containers[0].resources.limits.memory}{\"\\n\"}{end}' 2>/dev/null"

say "4. Actual CPU/memory usage (Metrics Server / cAdvisor; may be unavailable)"
run "kubectl -n $NAMESPACE top pods -l $LABEL --containers 2>/dev/null | tail -50"

say "5. CFS throttling via cAdvisor metrics (if a metrics/Prometheus endpoint is reachable)"
run "kubectl -n $NAMESPACE get --raw '/api/v1/nodes/$(kubectl get nodes -o name 2>/dev/null | head -1 | cut -d/ -f2)/proxy/metrics/cadvisor' 2>/dev/null | grep -E 'container_cpu_cfs_(periods|throttled_periods|throttled_seconds)_total' | head -40"

say "6. Image pull / unpack evidence (events; timing is derived, not a single counter)"
run "kubectl -n $NAMESPACE get events --field-selector reason=Pulled,reason=Created,reason=Started 2>/dev/null | tail -40"
run "kubectl -n $NAMESPACE get events --field-selector reason=Failed,reason=FailedMount,reason=FailedScheduling 2>/dev/null | tail -40"

say "7. Controller/worker logs (read-only; last 200 lines each; no secret values expected)"
run "kubectl -n $NAMESPACE logs -l $LABEL --tail=200 --all-containers=true 2>/dev/null | tail -200"

say "8. Storage/network (optional, only if present)"
run "kubectl -n $NAMESPACE get pvc 2>/dev/null | tail -20"
run "kubectl -n $NAMESPACE get svc 2>/dev/null | tail -20"

say "9. Notes"
echo "- Commands above are read-only. Any command that is unavailable prints '(unavailable: ...)' and does not stop the script."
echo "- Image pull/unpack duration is derived from event timestamps (Pulled/Created/Started), not from a single metric."
echo "- CFS throttling comes from cAdvisor counters; if the endpoint is not reachable, this remains BLOCKED."
echo "- No Secrets are read. No credentials are extracted. No workloads are changed."

echo
echo "# done"
