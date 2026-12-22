#!/usr/bin/env python3
"""LKK demo application, release B: reads the newly required accounts_banner field with no default."""
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

VERSION = "b"


def load_config():
    path = os.environ.get("LKK_CONFIG")
    if not path:
        raise RuntimeError("LKK_CONFIG is required")
    with Path(path).open(encoding="utf-8") as handle:
        config = json.load(handle)
    # Release B introduced a mandatory non-secret configuration field. A missing
    # value is fatal before the listener starts; there is deliberately no default.
    banner = config["accounts_banner"]
    return {"accounts_owner": config["accounts_owner"], "accounts_banner": banner}


class Handler(BaseHTTPRequestHandler):
    config = None
    uid = None
    build_digest = None

    def log_message(self, fmt, *args):
        return

    def respond(self, status, payload):
        body = json.dumps(payload, sort_keys=True).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def identity(self):
        return {"version": VERSION, "uid": self.uid, "build_digest": self.build_digest}

    def do_GET(self):
        if self.path == "/health":
            return self.respond(200, {"status": "ok", **self.identity()})
        if self.path == "/accounts/demo":
            return self.respond(
                200,
                {
                    "account": "demo",
                    "owner": self.config["accounts_owner"],
                    "banner": self.config["accounts_banner"],
                    **self.identity(),
                },
            )
        return self.respond(404, {"error": "not found"})


def main():
    Handler.config = load_config()
    Handler.uid = os.environ["LKK_UID"]
    Handler.build_digest = os.environ["LKK_BUILD_DIGEST"]
    port = int(os.environ["LKK_PORT"])
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    print(f"STARTED version={VERSION} uid={Handler.uid} port={port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
