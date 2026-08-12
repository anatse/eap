#!/usr/bin/env python3
"""Reference TaskTrackerConnector double (P2-7, ARCHITECTURE.md §4.8).

Not a Jira clone -- this sandbox has no reachable Jira instance (recorded
in tasks/phase-2-context.md's P2-7 dev-target entry), so
apps/server::task_tracker::HttpTaskTrackerConnector targets this instead:
a minimal, honestly-documented reference implementation of the shape it
actually speaks. Mirrors scripts/webhook-receiver-example.py's own
"the other end of a real integration, standing in for one this sandbox
can't reach" role.

Routes:
  GET  /issue/{key}             -> 200 {"key","title","state"}, or 404 if unseeded
  POST /issue/{key}/transition  -> body {"state": "..."}; 200 on success,
                                    404 if the issue was never seeded

In-memory only -- state resets every restart, which is the point: each
live-demo run seeds exactly the issues its own scenario references.

Usage:
    python3 scripts/task-tracker-reference-server.py [port] [ISSUE=TITLE ...]

Example:
    python3 scripts/task-tracker-reference-server.py 9300 ACME-123="Fix the thing"

Then point the server at it (APP_TASK_TRACKER_URL, or the config default
http://127.0.0.1:9300 already matches):
    APP_TASK_TRACKER_URL=http://127.0.0.1:9300 ./target/release/server
"""

import http.server
import json
import re
import sys

ISSUE_PATH = re.compile(r"^/issue/([^/]+)$")
TRANSITION_PATH = re.compile(r"^/issue/([^/]+)/transition$")


class Handler(http.server.BaseHTTPRequestHandler):
    issues: dict = {}

    def _send_json(self, status: int, body: dict):
        payload = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        m = ISSUE_PATH.match(self.path)
        if not m:
            self.send_response(404)
            self.end_headers()
            return
        key = m.group(1)
        issue = self.issues.get(key)
        if issue is None:
            print(f"GET /issue/{key} -> 404 (not seeded)")
            self.send_response(404)
            self.end_headers()
            return
        print(f"GET /issue/{key} -> {issue}")
        self._send_json(200, {"key": key, **issue})

    def do_POST(self):
        m = TRANSITION_PATH.match(self.path)
        if not m:
            self.send_response(404)
            self.end_headers()
            return
        key = m.group(1)
        length = int(self.headers.get("Content-Length", "0"))
        raw_body = self.rfile.read(length)
        issue = self.issues.get(key)
        if issue is None:
            print(f"POST /issue/{key}/transition -> 404 (not seeded)")
            self.send_response(404)
            self.end_headers()
            return
        new_state = json.loads(raw_body).get("state") if raw_body else None
        if not new_state:
            self.send_response(400)
            self.end_headers()
            return
        issue["state"] = new_state
        print(f"POST /issue/{key}/transition -> state={new_state!r}")
        self.send_response(200)
        self.end_headers()

    def log_message(self, format, *args):
        pass  # quiet by default; the do_GET/do_POST prints are enough


def main():
    args = sys.argv[1:]
    port = 9300
    if args and args[0].isdigit():
        port = int(args[0])
        args = args[1:]

    issues = {}
    for pair in args:
        key, _, title = pair.partition("=")
        issues[key] = {"title": title or key, "state": "Open"}

    Handler.issues = issues
    server = http.server.HTTPServer(("127.0.0.1", port), Handler)
    print(f"task-tracker reference double listening on http://127.0.0.1:{port}/ (Ctrl+C to stop)")
    if issues:
        print(f"seeded issues: {issues}")
    server.serve_forever()


if __name__ == "__main__":
    main()
