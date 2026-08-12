#!/bin/sh
# P2-11: provisions a real, running Jenkins instance (security disabled --
# dev-mode only, see demo/jenkins/disable-security.groovy) with:
#   - a "platform-pat" Secret Text credential (a real jenkins-bot PAT)
#   - a "platform-webhook-secret" Secret Text credential (the HMAC key
#     apps/server::webhooks signs deliveries with)
#   - a Pipeline job with a Generic Webhook Trigger, whose script verifies
#     that HMAC signature for real (openssl, over the exact raw POST
#     body -- see the Jenkinsfile template below for why "$" as the
#     JSONPath expression matters: the generic-webhook-trigger plugin's
#     own source special-cases it to hand back the untouched raw body,
#     not a JSON-library re-serialization that could byte-diverge from
#     what was actually signed), clones the pushed commit with the PAT,
#     runs the repo's own build.sh if present, and reports a real check
#     run back to the platform.
#
# Prints exactly one line to stdout on success: the webhook URL the
# caller should register via POST /repos/{id}/webhooks. Everything else
# goes to stderr, so `WEBHOOK_URL=$(./setup-jenkins-demo.sh ...)` works.
#
# Usage:
#   setup-jenkins-demo.sh <jenkins-base> <platform-base-from-jenkins> \
#     <platform-pat> <webhook-secret> <repo-address> <job-name> <job-token>
#
# <platform-base-from-jenkins> is the URL the *Jenkins container* uses to
# reach the platform server -- not the same as what the demo script uses
# from the host, since apps/server runs as a host process while Jenkins
# runs inside demo/docker-compose.yml's network.

set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
JENKINSFILE_EXAMPLE="$SCRIPT_DIR/../demo/jenkins/Jenkinsfile.example"

JENKINS_BASE="$1"
PLATFORM_BASE_FROM_JENKINS="$2"
PLATFORM_PAT="$3"
WEBHOOK_SECRET="$4"
REPO_ADDRESS="$5"
JOB_NAME="$6"
JOB_TOKEN="$7"
PLATFORM_HOST_FROM_JENKINS="${PLATFORM_BASE_FROM_JENKINS#http://}"

log() { echo "$1" >&2; }

log "== waiting for Jenkins to accept connections on $JENKINS_BASE =="
deadline=$(($(date +%s) + 180))
while ! curl -sf -o /dev/null "$JENKINS_BASE/login"; do
  if [ "$(date +%s)" -ge "$deadline" ]; then
    log "Jenkins never came up at $JENKINS_BASE"
    exit 1
  fi
  sleep 2
done
log "Jenkins is up."

# Idempotent: credential ids are fixed ("platform-pat",
# "platform-webhook-secret"), referenced by name from
# Jenkinsfile.example's own `credentialsId:` -- a rerun of this script
# (a second demo run against the same Jenkins instance) must not fail on
# "credential already exists", so any existing one is deleted first
# (errors ignored: there may be nothing to delete on a first run).
create_string_credential() {
  id="$1"
  secret="$2"
  curl -s -o /dev/null -X POST "$JENKINS_BASE/credentials/store/system/domain/_/credential/${id}/doDelete" || true
  curl -sf -X POST "$JENKINS_BASE/credentials/store/system/domain/_/createCredentials" \
    -H 'Content-Type: application/xml' \
    --data-binary "<org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl>
  <scope>GLOBAL</scope>
  <id>${id}</id>
  <description>P2-11 demo: ${id}</description>
  <secret>${secret}</secret>
</org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl>"
}

log "== provisioning credentials (platform-pat, platform-webhook-secret) =="
create_string_credential "platform-pat" "$PLATFORM_PAT"
create_string_credential "platform-webhook-secret" "$WEBHOOK_SECRET"
log "credentials created."

# The committed example *is* what gets installed -- substituting only
# the three setup-time placeholders it documents, so the demo job and
# the docs deliverable can never drift apart.
JENKINSFILE=$(sed \
  -e "s|__JOB_TOKEN__|${JOB_TOKEN}|g" \
  -e "s|__PLATFORM_BASE_FROM_JENKINS__|${PLATFORM_BASE_FROM_JENKINS}|g" \
  -e "s|__PLATFORM_HOST_FROM_JENKINS__|${PLATFORM_HOST_FROM_JENKINS}|g" \
  "$JENKINSFILE_EXAMPLE")

CONFIG_XML=$(cat <<XML
<?xml version='1.1' encoding='UTF-8'?>
<flow-definition plugin="workflow-job">
  <actions/>
  <description>P2-11 reference integration -- provisioned by scripts/setup-jenkins-demo.sh</description>
  <keepDependencies>false</keepDependencies>
  <properties/>
  <definition class="org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition" plugin="workflow-cps">
    <script>$(printf '%s' "$JENKINSFILE" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g')</script>
    <sandbox>true</sandbox>
  </definition>
  <triggers/>
  <disabled>false</disabled>
</flow-definition>
XML
)

log "== creating the Jenkins pipeline job ($JOB_NAME) =="
curl -sf -X POST "$JENKINS_BASE/createItem?name=$JOB_NAME" \
  -H 'Content-Type: application/xml' \
  --data-binary "$CONFIG_XML"
log "job created."

log "== triggering one manual build to register the declarative GenericTrigger (a well-known Jenkins requirement -- a Jenkinsfile-defined trigger only takes effect after the pipeline has been parsed once) =="
curl -sf -X POST "$JENKINS_BASE/job/$JOB_NAME/build"
# Poll until the manual build has left the queue and started/finished --
# its own outcome doesn't matter (there's no real webhook payload on a
# manual trigger, so "Verify signature" intentionally no-ops and exits
# 0), only that Jenkins has parsed the Jenkinsfile at least once.
deadline=$(($(date +%s) + 60))
while [ "$(curl -sf "$JENKINS_BASE/job/$JOB_NAME/lastBuild/api/json" 2>/dev/null | grep -o '"building":[a-z]*' | head -n1)" != '"building":false' ]; do
  if [ "$(date +%s)" -ge "$deadline" ]; then
    log "the registration build never finished in time"
    exit 1
  fi
  sleep 1
done
log "trigger registered."

echo "$JENKINS_BASE/generic-webhook-trigger/invoke?token=${JOB_TOKEN}&repoAddress=${REPO_ADDRESS}"
