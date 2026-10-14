#!/bin/sh
set -eu

IMAGE="mcr.microsoft.com/playwright:v1.62.1-noble"
MARKER="# PLAYWRIGHT_VALIDATION_IMAGE_ALLOWLIST"
ANCHOR='export APP_VALIDATION_IMAGE_ALLOWLIST="${APP_VALIDATION_IMAGE_ALLOWLIST:-$DEFAULT_ALLOWLIST}"'

if [ "$#" -ne 1 ]; then
  echo "usage: $0 /path/to/runtime/enterprise-git-platform" >&2
  exit 2
fi

RUNTIME_CHECKOUT=$1
TARGET="$RUNTIME_CHECKOUT/run-platform.sh"

if [ ! -d "$RUNTIME_CHECKOUT" ] || [ ! -f "$TARGET" ]; then
  echo "runtime checkout or run-platform.sh not found: $RUNTIME_CHECKOUT" >&2
  exit 1
fi

if grep -Fq "$MARKER" "$TARGET"; then
  if grep -Fq "$IMAGE" "$TARGET"; then
    echo "Playwright validation image already configured in $TARGET"
    exit 0
  fi
  echo "incomplete Playwright allowlist block found in $TARGET; inspect it manually" >&2
  exit 1
fi

if ! grep -Fqx "$ANCHOR" "$TARGET"; then
  echo "expected APP_VALIDATION_IMAGE_ALLOWLIST export not found in $TARGET" >&2
  echo "no file changed; inspect this runtime launcher's allowlist setup" >&2
  exit 1
fi

BACKUP="${TARGET}.bak.$(date +%Y%m%d%H%M%S).$$"
cp -p "$TARGET" "$BACKUP"
TEMP=$(mktemp "${TARGET}.tmp.XXXXXX")
cleanup() {
  rm -f "$TEMP"
}
trap cleanup EXIT HUP INT TERM

awk -v anchor="$ANCHOR" -v marker="$MARKER" -v image="$IMAGE" '
{
  print
  if ($0 == anchor) {
    printf "\n%s\n", marker
    printf "APP_PLAYWRIGHT_VALIDATION_IMAGE=\"%s\"\n", image
    print "case \",\$APP_VALIDATION_IMAGE_ALLOWLIST,\" in"
    print "  *\",\$APP_PLAYWRIGHT_VALIDATION_IMAGE,\"*) ;;"
    print "  *) APP_VALIDATION_IMAGE_ALLOWLIST=\"\${APP_VALIDATION_IMAGE_ALLOWLIST:+\$APP_VALIDATION_IMAGE_ALLOWLIST,}\$APP_PLAYWRIGHT_VALIDATION_IMAGE\" ;;"
    print "esac"
    print "export APP_VALIDATION_IMAGE_ALLOWLIST"
    inserted = 1
  }
}
END {
  if (!inserted) {
    exit 1
  }
}
' "$TARGET" > "$TEMP"

chmod --reference="$TARGET" "$TEMP"
mv "$TEMP" "$TARGET"
trap - EXIT HUP INT TERM

echo "Added $IMAGE to $TARGET"
echo "Backup: $BACKUP"
echo "Restart the runtime manually when ready."
