#!/usr/bin/env bash
# Move this single-node, host-network dev cluster off the current Wi-Fi IP.
# Run from the repository root as the desktop user; it intentionally requires
# root only for the host kubelet/manifests/cert-backed etcd configuration.
set -euo pipefail

# The installed systemd unit uses this same fixed host-only address. Keep the
# value fixed rather than accepting an override that would disappear at reboot.
STABLE_IP=10.254.254.1
NODE_NAME="${EGP_K8S_NODE_NAME:-fedora}"
OLD_IP="${EGP_K8S_OLD_IP:-192.168.1.89}"
KUBELET_DROPIN=/etc/systemd/system/kubelet.service.d/10-kubeadm.conf
APISERVER_MANIFEST=/etc/kubernetes/manifests/kube-apiserver.yaml
ETCD_MANIFEST=/etc/kubernetes/manifests/etcd.yaml
ETCD_POD=etcd-"$NODE_NAME"
ETCDCTL=(kubectl -n kube-system exec "$ETCD_POD" -- etcdctl
  --endpoints=https://127.0.0.1:2379
  --cacert=/var/lib/minikube/certs/etcd/ca.crt
  --cert=/var/lib/minikube/certs/etcd/healthcheck-client.crt
  --key=/var/lib/minikube/certs/etcd/healthcheck-client.key)

if [[ "${EUID}" -eq 0 ]]; then
  echo "Run this script as the desktop user, not with sudo; it invokes sudo for host changes." >&2
  exit 2
fi
for command in kubectl sudo ip systemctl install sed awk crictl; do
  command -v "$command" >/dev/null || { echo "Required command not found: $command" >&2; exit 2; }
done

if [[ "$(kubectl get node "$NODE_NAME" -o jsonpath='{.status.nodeInfo.containerRuntimeVersion}')" != containerd://* ]]; then
  echo "Expected the live containerd node '$NODE_NAME'; refusing an unknown cluster." >&2
  exit 2
fi
if ! sudo test -f "$APISERVER_MANIFEST" || ! sudo test -f "$ETCD_MANIFEST" || ! sudo test -f "$KUBELET_DROPIN"; then
  echo "Expected kubeadm static-pod manifests and kubelet drop-in are missing." >&2
  exit 2
fi
if ! sudo grep -Fq -- "--node-ip=$OLD_IP" "$KUBELET_DROPIN" || ! sudo grep -Fq -- "--advertise-address=$OLD_IP" "$APISERVER_MANIFEST"; then
  echo "Live config no longer matches expected old IP '$OLD_IP'; inspect it and set EGP_K8S_OLD_IP if appropriate." >&2
  exit 2
fi

timestamp="$(date +%Y%m%d-%H%M%S)"
backup="/var/lib/minikube/egp-network-migration-$timestamp"
sudo mkdir -m 0700 "$backup"
sudo cp -a /etc/kubernetes/manifests/kube-apiserver.yaml "$backup/"
sudo cp -a /etc/kubernetes/manifests/etcd.yaml "$backup/"
sudo cp -a /etc/systemd/system/kubelet.service.d/10-kubeadm.conf "$backup/"
sudo cp -a /etc/kubernetes/*.conf "$backup/"
sudo cp -a /var/lib/minikube/kubeconfig "$backup/" 2>/dev/null || true
user_home="$(getent passwd "${SUDO_USER:-$USER}" | cut -d: -f6)"
if [[ -n "$user_home" && -f "$user_home/.kube/config" ]]; then
  sudo cp -a "$user_home/.kube/config" "$backup/user-kubeconfig"
fi

"${ETCDCTL[@]}" endpoint health
snapshot="/var/lib/minikube/etcd/egp-before-network-migration-$timestamp.db"
"${ETCDCTL[@]}" snapshot save "$snapshot"
kubectl -n kube-system exec "$ETCD_POD" -- etcdutl snapshot status "$snapshot" --write-out=json

# Persist the address before kubelet starts at boot. This address is in a
# dedicated local-only subnet, not on Wi-Fi, VPN, Pod CIDR, or Service CIDR.
sudo install -m 0644 k8s/dev-stack/egp-k8s-stable-address.service \
  /etc/systemd/system/egp-k8s-stable-address.service
sudo install -d -m 0755 /etc/systemd/system/kubelet.service.d
sudo install -m 0644 k8s/dev-stack/20-egp-stable-address.conf \
  /etc/systemd/system/kubelet.service.d/20-egp-stable-address.conf
sudo systemctl daemon-reload
sudo systemctl enable --now egp-k8s-stable-address.service

# etcd already has 127.0.0.1 in its peer/server certificate SANs. Move its
# single-member peer URL before restarting the static Pod, then keep all etcd
# client traffic loopback-only.
member_id="$("${ETCDCTL[@]}" member list --write-out=table | awk -F '|' -v node="$NODE_NAME" '{id=$2; name=$4; gsub(/^[[:space:]]+|[[:space:]]+$/, "", id); gsub(/^[[:space:]]+|[[:space:]]+$/, "", name); if (name == node && id ~ /^[[:xdigit:]]+$/) print id}')"
if [[ -z "$member_id" ]]; then
  echo "Could not resolve the etcd member ID; backup is at $backup and snapshot at $snapshot." >&2
  exit 1
fi
"${ETCDCTL[@]}" member update "$member_id" --peer-urls=https://127.0.0.1:2380
sudo sed -i \
  -e "s#https://127.0.0.1:2379,https://$OLD_IP:2379#https://127.0.0.1:2379#g" \
  -e "s#https://$OLD_IP:2379#https://127.0.0.1:2379#g" \
  -e "s#https://$OLD_IP:2380#https://127.0.0.1:2380#g" \
  "$ETCD_MANIFEST"

# API Service endpoints are reconciled from --advertise-address. Keep that
# stable/reachable to Pods; local host clients and kubelet use loopback.
sudo sed -i \
  -e "s#--advertise-address=$OLD_IP#--advertise-address=$STABLE_IP#g" \
  -e "s#advertise-address.endpoint: $OLD_IP:8443#advertise-address.endpoint: $STABLE_IP:8443#g" \
  -e "s#host: $OLD_IP#host: 127.0.0.1#g" \
  "$APISERVER_MANIFEST"
sudo sed -i "s#--node-ip=$OLD_IP#--node-ip=$STABLE_IP#g" "$KUBELET_DROPIN"

# These kubeconfigs are only for host-local clients. A browser/API caller
# reaches the app on localhost; Pods reach the API through its ClusterIP.
for config in /etc/kubernetes/*.conf /var/lib/minikube/kubeconfig "$user_home/.kube/config"; do
  if sudo test -f "$config"; then
    sudo sed -i "s#https://$OLD_IP:8443#https://127.0.0.1:8443#g" "$config"
  fi
done

sudo systemctl daemon-reload
sudo systemctl restart kubelet
# Static Pod mirror deletion alone does not restart the underlying container.
# Stop the actual control-plane containers after their mounted kubeconfigs have
# been updated; kubelet will recreate them from the manifests.
for component in kube-scheduler kube-controller-manager; do
  container_ids="$(sudo crictl ps --name "$component" -q)"
  if [[ -n "$container_ids" ]]; then
    while IFS= read -r container_id; do
      [[ -n "$container_id" ]] && sudo crictl stop "$container_id"
    done <<<"$container_ids"
  fi
done
echo "Waiting for the node to return Ready at $STABLE_IP ..."
actual_ip=""
ready=""
deadline=$((SECONDS + 300))
while (( SECONDS < deadline )); do
  node_state="$(kubectl get node "$NODE_NAME" -o jsonpath='{.status.addresses[?(@.type=="InternalIP")].address} {.status.conditions[?(@.type=="Ready")].status}' 2>/dev/null || true)"
  read -r actual_ip ready <<<"$node_state"
  [[ "$actual_ip" == "$STABLE_IP" && "$ready" == True ]] && break
  sleep 2
done
[[ "$actual_ip" == "$STABLE_IP" && "$ready" == True ]] || {
  echo "Node InternalIP/Ready is '$actual_ip'/'$ready', expected '$STABLE_IP'/True. Backup: $backup; snapshot: $snapshot" >&2
  exit 1
}
kubectl -n kube-system exec "$ETCD_POD" -- etcdctl \
  --endpoints=https://127.0.0.1:2379 \
  --cacert=/var/lib/minikube/certs/etcd/ca.crt \
  --cert=/var/lib/minikube/certs/etcd/healthcheck-client.crt \
  --key=/var/lib/minikube/certs/etcd/healthcheck-client.key endpoint health
kubectl get endpoints kubernetes -n default -o wide
kubectl -n kube-system wait --for=condition=Ready pod/kube-scheduler-"$NODE_NAME" pod/kube-controller-manager-"$NODE_NAME" --timeout=180s
echo "Stable-address migration finished. Backup: $backup; etcd snapshot: $snapshot"
echo "Verify application workloads and Pod-to-host connectivity before considering the migration complete."
