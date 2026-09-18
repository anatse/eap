#!/usr/bin/env python3
"""HTTP reference adapter for deployment fault injection; not Jenkins evidence."""
import json, os, sys, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlparse

OPERATIONS = {}
POLL_COUNTS = {}
FAULT = os.environ.get("REFERENCE_ADAPTER_FAULT", "")
CANCEL_SUPPORTED = os.environ.get("REFERENCE_ADAPTER_CANCEL", "supported") != "unsupported"

def respond(handler, status, payload):
    body = json.dumps(payload, sort_keys=True).encode()
    handler.send_response(status)
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(body)))
    handler.end_headers()
    handler.wfile.write(body)

def view(op):
    return {key: op[key] for key in ("external_id", "idempotency_key", "state", "status_url", "logs_url", "deployed_versions", "message")}

class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args): print(fmt % args, file=sys.stderr)
    def body(self):
        length = int(self.headers.get("Content-Length", "0"))
        return json.loads(self.rfile.read(length) or b"{}")
    def do_POST(self):
        path = urlparse(self.path).path
        if path == "/v1/deployments":
            payload = self.body()
            key, scope = str(payload.get("idempotency_key", "")).strip(), str(payload.get("scope", "")).strip()
            try: epoch = int(payload.get("fencing_epoch", 0))
            except (TypeError, ValueError): epoch = 0
            if not key or not scope or epoch <= 0: return respond(self, 400, {"error": "invalid deployment request"})
            if key in OPERATIONS: return respond(self, 200, view(OPERATIONS[key]))
            external_id = str(uuid.uuid4())
            op = {"external_id": external_id, "idempotency_key": key, "state": "unknown" if FAULT == "unknown" else ("failed" if FAULT == "fail" else "queued"), "status_url": "/v1/deployments/" + external_id, "logs_url": "/v1/deployments/" + external_id + "/logs", "deployed_versions": payload.get("parameters", {}), "message": None}
            OPERATIONS[key] = op
            if FAULT == "drop-response": return respond(self, 502, {"error": "response lost after acceptance"})
            return respond(self, 202, view(op))
        if path.endswith("/cancel"):
            if not CANCEL_SUPPORTED: return respond(self, 409, {"error": "cancel capability is unsupported"})
            external_id = path.split("/")[-2]
            op = next((item for item in OPERATIONS.values() if item["external_id"] == external_id), None)
            if op is None: return respond(self, 404, {"error": "deployment not found"})
            op["state"] = "cancelled"
            return respond(self, 200, view(op))
        return respond(self, 404, {"error": "not found"})
    def do_GET(self):
        path = urlparse(self.path).path
        if path.startswith("/v1/deployments/by-key/"): op = OPERATIONS.get(unquote(path.rsplit("/", 1)[-1]))
        elif path.startswith("/v1/deployments/"):
            external_id = path.rsplit("/", 1)[-1]
            op = next((item for item in OPERATIONS.values() if item["external_id"] == external_id), None)
        else: return respond(self, 404, {"error": "not found"})
        if op is None: return respond(self, 404, {"error": "deployment not found"})
        count = POLL_COUNTS.get(op["external_id"], 0) + 1
        POLL_COUNTS[op["external_id"]] = count
        if FAULT == "unknown": op["state"] = "unknown"
        elif op["state"] == "queued": op["state"] = "running"
        elif op["state"] == "running" and count >= 2: op["state"] = "succeeded"
        return respond(self, 200, view(op))

if __name__ == "__main__": ThreadingHTTPServer(("0.0.0.0", int(os.environ.get("REFERENCE_ADAPTER_PORT", "8095"))), Handler).serve_forever()
