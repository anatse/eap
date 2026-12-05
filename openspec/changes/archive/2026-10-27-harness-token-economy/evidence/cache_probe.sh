#!/usr/bin/env bash
# Task 3.2: does the model endpoint cache a request prefix, and does it say so in the stream's `usage`?
#
# Four streaming chat requests, shaped like the worker's own (model, messages, stream, stream_options.include_usage; no tools):
#   A  long prefix P + question 1            (cold: the prefix has not been sent yet)
#   B  the same P + question 2               (after a pause: shares the whole prefix with A)
#   C  the same request as A again           (identical to A)
#   D  a different long prefix + question 1  (control: nothing shared with A, B, C)
# For each, the raw `usage` object of the final stream frame is printed as the endpoint sent it, with no field dropped.
# The worker's own `Usage` struct keeps only prompt_tokens, completion_tokens and total_tokens, so the run journal cannot show a
# cache field even if the endpoint sends one; this script is how that is checked.
#
#   APP_WORKER_MODEL_URL=<base url> APP_WORKER_MODEL_ID=<model> APP_WORKER_MODEL_API_KEY=<key> \
#     bash openspec/changes/archive/2026-10-27-harness-token-economy/evidence/cache_probe.sh > cache_probe.out
# MODE=delays and MODE=extend run the follow-up experiments (see below). APP_WORKER_TLS_INSECURE=true adds curl -k. The key is never printed.
set -Eeuo pipefail
: "${APP_WORKER_MODEL_URL:?}" "${APP_WORKER_MODEL_ID:?}" "${APP_WORKER_MODEL_API_KEY:?}"
PAUSE="${PAUSE_SECONDS:-8}"
INSECURE=()
[[ "${APP_WORKER_TLS_INSECURE:-}" == "true" ]] && INSECURE=(-k)
URL="${APP_WORKER_MODEL_URL%/}/chat/completions"
# Which endpoint is asked is part of the result. The model id and the host are printed (never the key): the controller's configmap
# default is not the deployment a run uses, and a first attempt measured the wrong endpoint without saying so.
printf '# model=%s host=%s\n' "$APP_WORKER_MODEL_ID" "$(printf '%s' "$APP_WORKER_MODEL_URL" | sed -E 's#^[a-z]+://([^/]+).*#\1#')"

prefix() { # $1 = tag: ~4000 tokens of fixed text
  local i
  printf 'Reference notes %s. Read them, then answer the question in one short sentence.\n' "$1"
  for i in $(seq 1 220); do
    printf 'Note %s-%03d: the harness keeps a request history, and each round resends it whole; item %d concerns file %d.\n' "$1" "$i" "$((i * 7 % 101))" "$((i * 13 % 89))"
  done
}

call() { # $1 = label, $2 = prefix tag, $3 = question, [$4 = assistant reply, $5 = second question: the request then extends the one with $3 alone]
  local body raw
  if [[ -n "${4:-}" ]]; then
    body="$(jq -n --arg model "$APP_WORKER_MODEL_ID" --arg system "$(prefix "$2")" --arg q "$3" --arg a "$4" --arg q2 "$5" \
      '{model:$model, messages:[{role:"system",content:$system},{role:"user",content:$q},{role:"assistant",content:$a},{role:"user",content:$q2}], max_tokens:16, stream:true, stream_options:{include_usage:true}}')"
  else
    body="$(jq -n --arg model "$APP_WORKER_MODEL_ID" --arg system "$(prefix "$2")" --arg q "$3" \
      '{model:$model, messages:[{role:"system",content:$system},{role:"user",content:$q}], max_tokens:16, stream:true, stream_options:{include_usage:true}}')"
  fi
  raw="$(curl -sS "${INSECURE[@]}" -N -w '\nHTTP %{http_code}\n' "$URL" -H "Authorization: Bearer $APP_WORKER_MODEL_API_KEY" -H 'Content-Type: application/json' --data-binary "$body")"
  printf '== %s  prefix=%s  question=%q  request_bytes=%s\n' "$1" "$2" "$3" "${#body}"
  printf '%s\n' "$raw" | grep -E '^HTTP ' || true
  printf '%s\n' "$raw" | sed -n 's/^data: //p' | grep -v '^\[DONE\]$' | jq -c 'select(.usage != null) | {usage}' | tail -n 1
  # A request that is longer than the one before it must be billed for more prompt tokens; if it is not, the endpoint cut the input.
  local tokens; tokens="$(printf '%s\n' "$raw" | sed -n 's/^data: //p' | grep -v '^\[DONE\]$' | jq -r 'select(.usage != null) | .usage.prompt_tokens' | tail -n 1)"
  if [[ -n "${LAST_BYTES:-}" && "${#body}" -gt "$LAST_BYTES" && "$tokens" == "${LAST_TOKENS:-}" ]]; then echo "# WARNING: $((${#body} - LAST_BYTES)) bytes longer, same prompt_tokens ($tokens): the input may be truncated"; fi
  LAST_BYTES="${#body}"; LAST_TOKENS="$tokens"
}

if [[ "${MODE:-basic}" == "all" ]]; then
  MODE=basic bash "$0"; MODE=delays bash "$0"; MODE=extend bash "$0"
  exit 0
fi
if [[ "${MODE:-basic}" == "extend" ]]; then
  # How an agent loop sends: round N+1 holds the whole of round N and appends turns after it. X1 is [system, user q]; X2 is
  # [system, user q, assistant a, user q2], so X1 is X2's exact beginning. Fresh prefix per delay.
  for pair in "P6 2" "P7 10"; do
    set -- $pair
    call "request-$1" "$1" 'How many notes are there?'
    sleep "$2"
    call "extended-after-$2s-$1" "$1" 'How many notes are there?' 'There are 220 notes.' 'What is the first note about?'
  done
elif [[ "${MODE:-basic}" == "delays" ]]; then
  # The first run showed B (same prefix as A, other question, 8 s later) with almost nothing cached while C (A repeated, about 10 s
  # after A) was cached whole. Either a prefix is usable only some seconds after it was sent, or only whole requests are cached.
  # Fresh prefix per delay, so one pair cannot warm another: a cold request, then the same prefix with another question after the pause.
  # An agent round follows the previous one in 2-3 s, so the short delay is the one that matters for the harness.
  for pair in "P3 2" "P4 10" "P5 30"; do
    set -- $pair
    call "cold-$1" "$1" 'How many notes are there?'
    sleep "$2"
    call "after-$2s-$1" "$1" 'What is the first note about?'
  done
else
  call A P1 'How many notes are there?'
  sleep "$PAUSE"
  call B P1 'What is the first note about?'
  call C P1 'How many notes are there?'
  call D P2 'How many notes are there?'
fi
