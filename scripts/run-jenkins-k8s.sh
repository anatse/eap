#!/bin/sh
# Build and run the dev Jenkins instance inside the host-networked Kubernetes
# node. The image is intentionally imported into containerd instead of being
# pulled by Kubernetes: the demo Jenkins image contains local plugins and the
# toolchain used by the real pipeline.
set -eu

ROOT_DIR="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
IMAGE="localhost/enterprise-git-platform/jenkins:dev"
ARCHIVE="$(mktemp --suffix=.tar)"
trap 'rm -f "$ARCHIVE"' EXIT

command -v podman >/dev/null 2>&1 || {
  echo "podman is required to build the Jenkins image" >&2
  exit 1
}
command -v ctr >/dev/null 2>&1 || {
  echo "ctr is required to import the image into containerd" >&2
  exit 1
}

echo "== building the local Jenkins image =="
podman build -t "$IMAGE" "$ROOT_DIR/demo/jenkins"

echo "== importing Jenkins into the Kubernetes containerd namespace =="
podman save -o "$ARCHIVE" "$IMAGE"
sudo ctr -n k8s.io images import "$ARCHIVE"

echo "== applying the Kubernetes Jenkins workload =="
kubectl apply -f "$ROOT_DIR/k8s/dev-stack/jenkins.yaml"
kubectl -n platform-dev rollout status deployment/jenkins --timeout=10m
kubectl -n platform-dev get pod -l app=jenkins -o wide
