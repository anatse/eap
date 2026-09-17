#!/bin/sh
set -eu

: "${PLATFORM_BASE_URL:?PLATFORM_BASE_URL is required}"
: "${PLATFORM_REPOSITORY_ID:?PLATFORM_REPOSITORY_ID is required}"
: "${PLATFORM_AGENT_RUN_ID:?PLATFORM_AGENT_RUN_ID is required}"
: "${PLATFORM_AGENT_TOKEN:?PLATFORM_AGENT_TOKEN is required}"
: "${PLATFORM_CHECKPOINT_ID:?PLATFORM_CHECKPOINT_ID is required}"
: "${PLATFORM_WORKSPACE_REF:?PLATFORM_WORKSPACE_REF is required}"

case "${PLATFORM_BASE_URL}" in
    https://*) ;;
    *)
        echo "continuity worker requires an https PLATFORM_BASE_URL" >&2
        exit 2
        ;;
esac

authority=${PLATFORM_BASE_URL#https://}
authority=${authority%%/*}
host=${authority%%:*}
if [ "${host}" = "${authority}" ]; then
    port=443
else
    port=${authority##*:}
fi

path="/repos/${PLATFORM_REPOSITORY_ID}/agent-runs/${PLATFORM_AGENT_RUN_ID}/transition"
body='{"status":"completed","summary":"live recovery worker reported completion","outcome":"worker_reported_completion"}'
body_length=$(printf '%s' "${body}" | wc -c | tr -d ' ')
authorization=$(printf 'git:%s' "${PLATFORM_AGENT_TOKEN}" | base64 | tr -d '\n')

attempt=1
while [ "${attempt}" -le 10 ]; do
    set +e
    response=$(
        {
            printf 'POST %s HTTP/1.1\r\n' "${path}"
            printf 'Host: %s\r\n' "${authority}"
            printf 'Authorization: Basic %s\r\n' "${authorization}"
            printf 'Content-Type: application/json\r\n'
            printf 'Content-Length: %s\r\n' "${body_length}"
            printf 'Connection: close\r\n\r\n'
            printf '%s' "${body}"
        } | timeout 15 openssl s_client -quiet -connect "${host}:${port}" -servername "${host}" 2>/dev/null
    )
    set -e
    status_line=$(printf '%s\n' "${response}" | sed -n '1{s/\r$//;p;}')
    case "${status_line}" in
        *" 200 "*|*" 201 "*)
            echo "reported completion for run ${PLATFORM_AGENT_RUN_ID} from checkpoint ${PLATFORM_CHECKPOINT_ID}"
            exit 0
            ;;
        *" 409 "*)
            sleep 1
            attempt=$((attempt + 1))
            ;;
        *)
            echo "completion callback failed: ${status_line:-no HTTP response}" >&2
            exit 1
            ;;
    esac
done

echo "completion callback did not pass the run-state race after ${attempt} attempts" >&2
exit 1
