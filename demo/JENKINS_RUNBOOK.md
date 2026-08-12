# Jenkins integration runbook

How to wire a real Jenkins instance into this platform as a CI system
(P2-11, `ARCHITECTURE.md` §4.2a). Written for an ops engineer setting
this up on **their own** Jenkins — the demo stand automates every step
below via `scripts/setup-jenkins-demo.sh`, but a real deployment's
Jenkins won't be provisioned by that script, so this doc spells out what
it actually does.

## What you need on the Jenkins side

- The **Generic Webhook Trigger** plugin (`generic-webhook-trigger`) —
  this is what lets a Jenkins job react to the platform's own webhook
  delivery and see its signed body.
- The **Pipeline** plugin suite (`workflow-aggregator`) — the job is a
  Pipeline (Jenkinsfile-based), not a Freestyle project.
- **Credentials Binding** (`credentials-binding`) and **Plain
  Credentials** (`plain-credentials`) — for `withCredentials`/Secret
  Text.
- `git`, `curl`, and `openssl` on the Jenkins agent that runs the job
  (the demo's `demo/jenkins/Dockerfile` installs these into the
  controller itself, since the demo uses the built-in node).

## Step 1 — mint a platform PAT for Jenkins

Jenkins needs its own identity to clone (needs `read` on the repo) and
to report check runs (needs `write`, per `ARCHITECTURE.md` §4.2a: "access
for CI/CD is just another identity-path credential" — there is no
special CI-user concept). Mint one the normal way (`POST /pats` as an
authenticated user, or `cargo run -p xtask -- seed-pat` for an identity
with no real Keycloak user, matching how the demo stand's own
`jenkins-bot` is seeded).

## Step 2 — two Jenkins credentials

Jenkins → **Manage Jenkins → Credentials → System → Global credentials**
→ **Add Credentials**, twice, both kind **Secret text**:

| ID | Secret |
|---|---|
| `platform-pat` | the PAT from step 1 |
| `platform-webhook-secret` | a secret you choose — the same value you'll register the webhook with in step 4 |

## Step 3 — the Pipeline job

New Item → **Pipeline**. Paste `demo/jenkins/Jenkinsfile.example`
(committed in this repo) into the job's own Pipeline script field,
replacing its three placeholders:

| Placeholder | Replace with |
|---|---|
| `__JOB_TOKEN__` | a token you choose — identifies *this job* to the webhook trigger URL |
| `__PLATFORM_BASE_FROM_JENKINS__` | the platform API's base URL, **as reached from Jenkins** (e.g. `http://platform.internal:8080`) |
| `__PLATFORM_HOST_FROM_JENKINS__` | the same, without the `http://` scheme — used for the `git clone` URL |

Save, then **run the job once manually** (Build Now). This isn't
optional: a Jenkinsfile-defined trigger (the `triggers { GenericTrigger(...) }`
block) only takes effect once Jenkins has parsed the script at least
once — a well-known Jenkins limitation, not specific to this plugin. The
first run won't have a real webhook payload, so its "Verify signature"
stage intentionally no-ops (see the script's own comments) — that's
expected, not a failure to chase.

## Step 4 — register the webhook

```sh
curl -X POST "$PLATFORM_BASE/repos/$REPO_ID/webhooks" \
  -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{
    "url": "'"$JENKINS_BASE"'/generic-webhook-trigger/invoke?token='"$JOB_TOKEN"'&repoAddress='"$ORG_QUALIFIED_REPO_PATH"'",
    "secret": "'"$WEBHOOK_SECRET"'"
  }'
```

`$JENKINS_BASE` is Jenkins' URL as reached **from the platform server**
(may differ from `__PLATFORM_BASE_FROM_JENKINS__` above, which is the
platform's URL as reached *from Jenkins* — the two directions aren't
necessarily symmetric). `$WEBHOOK_SECRET` must be the exact same value
as the `platform-webhook-secret` credential from step 2 — the platform
signs every delivery with it (`X-Hub-Signature-256: sha256=<hex>`,
GitHub/GitLab's own convention), and the pipeline's "Verify signature"
stage recomputes that same digest over the real, unmodified request body
and rejects a mismatch. `repoAddress` is the org-qualified path a `git
clone` URL for this repo would use (`<org path with / instead of .>/<repo
path>`, or just `<repo path>` for an org-less repo).

## What happens on a real push

1. A push lands; `apps/server::hooks::post_receive` → outbox → Kafka →
   `webhooks::deliver` signs and POSTs the `RepositoryUpdated` payload to
   the URL from step 4.
2. Generic Webhook Trigger fires the job, exposing the raw body
   (`$postContent`), the signature header (`$x_hub_signature_256`), and
   the JSON fields (`$repoId`, `$refName`, `$newSha`) as pipeline
   variables.
3. **Verify signature**: recomputes the HMAC over `$postContent` and
   compares against `$x_hub_signature_256` — a mismatch fails the build
   immediately, before anything is cloned.
4. **Clone + build + report**: clones with the `platform-pat` credential,
   checks out the exact pushed `$newSha` (not just whatever `HEAD`
   happens to resolve to), runs the checked-out commit's own `build.sh`
   if it has one, and reports a real check run
   (`POST /repos/{id}/commits/{sha}/check-runs`) with the real exit
   code's conclusion and Jenkins' own `$BUILD_URL`.
5. A `conclusion=failure` report auto-posts a summary comment (P2-10) —
   nothing Jenkins-specific needed for that; it rides the Check Run API.

## Troubleshooting

- **Webhook delivered but nothing happened in Jenkins**: check
  `GET /repos/{id}/webhooks/{webhook_id}/deliveries` on the platform side
  first — if delivery itself failed (wrong URL, Jenkins unreachable),
  the job never even saw the request. If delivery succeeded but no build
  started, confirm the job's trigger is actually registered (step 3's
  "run once manually" requirement) and that `token`/`repoAddress` in the
  webhook URL match the job's own configured `token` and the
  `genericRequestVariables` key.
- **"signature mismatch"**: the `platform-webhook-secret` credential and
  the secret used to register the webhook (step 4) have drifted apart —
  they must be byte-identical.
- **Clone fails with 401**: the `platform-pat` credential is stale,
  revoked, or lacks `read` on the repo.
- **Clone (or the check-run report) fails with a real `403`/`401` even
  though the credential is fresh**: an org-scoped repo has no policy
  attached until someone grants Jenkins' own identity a real role
  binding (`POST /orgs/{id}/role-bindings`, role `developer` is enough
  for clone + report) — unlike an org-less repo, which is open to any
  authenticated caller.
- **If you edit `Jenkinsfile.example`'s shell steps**: never put a
  backslash immediately before a double quote (`\"`) inside a
  `sh '''...'''` block, including inside `#` shell comments — Jenkins'
  CPS Groovy sandbox mangles that exact sequence (strips both
  characters, or throws an outright compile error if it's in a
  comment). Build any JSON body that needs embedded quotes via
  single-quote/double-quote shell string concatenation instead — see the
  `Clone + build + report` stage's own `body=` line for the pattern.
- **`$BUILD_URL` (or other Jenkins-provided URLs) come back empty**:
  Jenkins only populates those once its own root URL is configured
  (**Manage Jenkins → System → Jenkins URL**) — a real, common
  prerequisite easy to forget when provisioning a fresh instance from
  scratch (`demo/jenkins/configure-url.groovy` sets it for the demo
  stand automatically).
