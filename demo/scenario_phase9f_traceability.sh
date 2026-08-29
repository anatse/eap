#!/bin/sh
# Phase 9f: run the real Phase 9e agent flow, then prove that the automatic
# spec/traceability check is green for a reachable artifact and reports a
# structural finding after the artifact branch is rewritten.

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-https://127.0.0.1:8080}"
EVIDENCE_ROOT="${AGENT_ARTIFACT_DIR:-$DEMO_DIR/evidence/phase9f-live-$(date +%Y%m%d-%H%M%S)}"
PHASE9E_EVIDENCE="$EVIDENCE_ROOT/phase9e"
mkdir -p "$EVIDENCE_ROOT"

case "$BASE" in https://*) CURL_INSECURE="-k" ;; *) CURL_INSECURE="" ;; esac
curl_api() { command curl ${CURL_INSECURE:+'-k'} "$@"; }
pass() { echo "PASS: $1"; }
fail() { echo "FAIL: $1" >&2; exit 1; }

echo "== Phase 9f structural traceability scenario against $BASE =="
APP_BASE_URL="$BASE" AGENT_ARTIFACT_DIR="$PHASE9E_EVIDENCE" "$DEMO_DIR/scenario_phase9e_traceability.sh" || fail "the prerequisite agent traceability flow failed"

MANIFEST="$PHASE9E_EVIDENCE/manifest.json"
TOKEN="$(curl_api -sS -X POST http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret | jq -r '.access_token')"
IMPL_ID="$(jq -r '.implementation_repo_id' "$MANIFEST")"
SYSTEM_ID="$(jq -r '.system_id' "$MANIFEST")"
ARTIFACT_SHA="$(jq -r '.commit_sha' "$MANIFEST")"
ORG_PATH="$(curl_api -sS "$BASE/orgs/$SYSTEM_ID" -H "Authorization: Bearer $TOKEN" | jq -r '.path')"
REPO_PATH="$(curl_api -sS "$BASE/repos?org_id=$SYSTEM_ID" -H "Authorization: Bearer $TOKEN" | jq -r --arg id "$IMPL_ID" '.[] | select(.id == $id) | .path')"
URL="$BASE/$(echo "$ORG_PATH" | tr . /)/$REPO_PATH.git"

WORKDIR="$(mktemp -d)"
BRANCH=""
for candidate in $(GIT_SSL_NO_VERIFY=true git -c http.extraHeader="Authorization: Bearer $TOKEN" ls-remote --heads "$URL" | awk '{print $2}' | sed 's#refs/heads/##'); do
  if [ "$(GIT_SSL_NO_VERIFY=true git -c http.extraHeader="Authorization: Bearer $TOKEN" ls-remote "$URL" "refs/heads/$candidate" | awk '{print $1}')" = "$ARTIFACT_SHA" ]; then
    BRANCH="$candidate"
    break
  fi
done
[ -n "$BRANCH" ] || fail "could not locate the artifact branch"

GIT_SSL_NO_VERIFY=true git -c http.extraHeader="Authorization: Bearer $TOKEN" clone -q -b "$BRANCH" "$URL" "$WORKDIR/repo"
git -C "$WORKDIR/repo" config user.email phase9f@example.com
git -C "$WORKDIR/repo" config user.name 'Phase 9f Fixture'
git -C "$WORKDIR/repo" commit --allow-empty -q -m 'test: trigger specification traceability check'
GOOD_SHA="$(git -C "$WORKDIR/repo" rev-parse HEAD)"
GIT_SSL_NO_VERIFY=true git -C "$WORKDIR/repo" -c http.extraHeader="Authorization: Bearer $TOKEN" push -q origin "HEAD:$BRANCH"

GOOD_CHECKS="$EVIDENCE_ROOT/01-check-reachable.json"
for _ in $(seq 1 30); do
  curl_api -sS "$BASE/repos/$IMPL_ID/commits/$GOOD_SHA/check-runs" -H "Authorization: Bearer $TOKEN" >"$GOOD_CHECKS"
  if jq -e 'any(.[]; .context == "spec/traceability")' "$GOOD_CHECKS" >/dev/null 2>&1; then break; fi
  sleep 1
done
jq -e 'any(.[]; .context == "spec/traceability" and .conclusion == "success" and (.details_json.findings | length == 0))' "$GOOD_CHECKS" >/dev/null \
  || fail "reachable artifact did not produce a clean traceability check"
pass "reachable artifact produced a successful spec/traceability check"

# Rewrite the review branch from main. The new commit has a valid parent (so
# the UI can display its diff), but the old artifact commit is no longer an
# ancestor of the checked branch tip — exactly the structural drift the
# checker must report.
git -C "$WORKDIR/repo" switch --detach "origin/main" >/dev/null
git -C "$WORKDIR/repo" switch -c phase9f-drift >/dev/null
git -C "$WORKDIR/repo" commit --allow-empty -q -m 'test: rewrite branch and orphan old artifact'
DRIFT_SHA="$(git -C "$WORKDIR/repo" rev-parse HEAD)"
GIT_SSL_NO_VERIFY=true git -C "$WORKDIR/repo" -c http.extraHeader="Authorization: Bearer $TOKEN" push -q --force origin "HEAD:$BRANCH"

DRIFT_CHECKS="$EVIDENCE_ROOT/02-check-drift.json"
for _ in $(seq 1 30); do
  curl_api -sS "$BASE/repos/$IMPL_ID/commits/$DRIFT_SHA/check-runs" -H "Authorization: Bearer $TOKEN" >"$DRIFT_CHECKS"
  if jq -e 'any(.[]; .context == "spec/traceability")' "$DRIFT_CHECKS" >/dev/null 2>&1; then break; fi
  sleep 1
done
jq -e 'any(.[]; .context == "spec/traceability" and .conclusion == "success" and (.details_json.findings | any(.[]; .kind == "artifact_commit_not_reachable" or .kind == "artifact_commit_unresolvable")))' "$DRIFT_CHECKS" >/dev/null \
  || fail "rewritten branch did not produce an unreachable artifact finding"
pass "rewritten branch produced a visible structural drift finding"

jq -n --arg system "$SYSTEM_ID" --arg repo "$IMPL_ID" --arg branch "$BRANCH" --arg old_sha "$ARTIFACT_SHA" --arg good_sha "$GOOD_SHA" --arg drift_sha "$DRIFT_SHA" \
  '{scenario:"phase9f-traceability",status:"passed",system_id:$system,implementation_repo_id:$repo,branch:$branch,artifact_sha:$old_sha,reachable_check_sha:$good_sha,drift_check_sha:$drift_sha,check_context:"spec/traceability",merge_gate:"existing check-run aggregation",advisory_default:true}' \
  >"$EVIDENCE_ROOT/manifest.json"
echo "Scenario complete: Phase 9f passed"
echo "Evidence: $EVIDENCE_ROOT"
