#!/usr/bin/env python3
"""Reference HMAC-verifying webhook receiver (P1-14, ARCHITECTURE.md
§4.2a). Not part of the platform -- this is the *other* end of a webhook
delivery, the shape a real Jenkins/ArgoCD integration (or your own
receiver) should follow: verify the signature before trusting the body.

The platform signs every delivery the same way GitHub/GitLab do:
  X-Hub-Signature-256: sha256=<hex HMAC-SHA256 of the raw request body,
                                keyed by the webhook's registered secret>

Verification must run over the *raw* bytes, before any JSON parsing --
signing and verifying two different re-serializations of "the same" JSON
is a classic way to make signature checking silently pass on tampered
data (whitespace/key-order differences change the bytes, not the
meaning). This script deliberately reads the raw body first and only
parses JSON after the signature has already passed.

Usage:
    python3 scripts/webhook-receiver-example.py <secret> [port]

Then register it as a webhook:
    curl -X POST http://127.0.0.1:8080/repos/<repo-id>/webhooks \
      -H "Authorization: Bearer <token>" -H "content-type: application/json" \
      -d '{"url": "http://127.0.0.1:9000/webhook", "secret": "<secret>"}'
"""

import hashlib
import hmac
import http.server
import json
import sys


class Handler(http.server.BaseHTTPRequestHandler):
    secret: bytes = b""

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw_body = self.rfile.read(length)

        signature_header = self.headers.get("X-Hub-Signature-256", "")
        expected = "sha256=" + hmac.new(self.secret, raw_body, hashlib.sha256).hexdigest()

        # constant-time comparison -- a naive `==` leaks timing
        # information about how many leading bytes matched, which is
        # exactly the side channel HMAC verification exists to avoid.
        if not hmac.compare_digest(signature_header, expected):
            print(f"REJECTED: signature mismatch (got {signature_header!r})")
            self.send_response(401)
            self.end_headers()
            return

        event = json.loads(raw_body)
        print(f"verified delivery: {event}")
        self.send_response(200)
        self.end_headers()

    def log_message(self, format, *args):
        pass  # quiet by default; the do_POST prints are enough


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(1)
    secret = sys.argv[1]
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 9000

    # Redirected to a log file (as a live-demo scenario does) and killed
    # rather than shut down cleanly, stdout's default block-buffering can
    # lose a print() that hasn't been flushed yet -- line-buffer it so a
    # log grep run while this process is still alive sees output
    # promptly (found for real running demo/scenario_orgs_and_webhooks.sh).
    sys.stdout.reconfigure(line_buffering=True)

    Handler.secret = secret.encode("utf-8")
    server = http.server.HTTPServer(("127.0.0.1", port), Handler)
    print(f"listening on http://127.0.0.1:{port}/ (Ctrl+C to stop)")
    server.serve_forever()


if __name__ == "__main__":
    main()
