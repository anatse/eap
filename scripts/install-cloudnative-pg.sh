#!/bin/sh
set -eu

CNPG_VERSION=${CNPG_VERSION:-1.30.0}
CNPG_SHA256=${CNPG_SHA256:-f8bede43fe4ee0d478c2355b204a36876b2ae4faac60f2a9452280b293da3b88}
CNPG_MANIFEST_URL=${CNPG_MANIFEST_URL:-https://github.com/cloudnative-pg/cloudnative-pg/releases/download/v${CNPG_VERSION}/cnpg-${CNPG_VERSION}.yaml}

tmpdir=$(mktemp -d)
trap 'rm -rf "$tmpdir"' EXIT HUP INT TERM
manifest="$tmpdir/cnpg-${CNPG_VERSION}.yaml"

curl --fail --location --retry 3 --retry-delay 2 "$CNPG_MANIFEST_URL" --output "$manifest"
printf '%s  %s\n' "$CNPG_SHA256" "$manifest" | sha256sum --check --status

kubectl apply --server-side --filename "$manifest"
kubectl --namespace cnpg-system rollout status deployment/cnpg-controller-manager --timeout=180s
