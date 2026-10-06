#!/usr/bin/env python3
"""Scripted OpenAI-compatible model that hits a rate limit at the `edit` stage.

Task 6.1 of model-limit-continuation: the live run must show the wait-for-limit mechanism
(429 with a reset time, retry without spending an attempt, deployment pause, continuation
from a stage boundary) independently of how well a real model solves the task. So the model
here is a script:

  * the `plan` stage gets the plan given on the command line;
  * `GET /models` lists `--model-id` and the catalog's tool probe (one `echo` tool) is answered
    with an `echo` call, so the deployment's "check the model" passes;
  * the first `edit` request after the plan starts the limit: from then on EVERY request answers 429 until
    `--reset-seconds` have passed, whoever sends it (a second task on the same deployment
    included);
  * after the reset, `edit` gets an answer (a tool call from `--edit-call`, or plain text).

Standard library only. Run it on the stand host; the cluster reaches it by the host address.

    python3 demo/mock-limit-provider.py --port 18080 \\
        --plan-file src/lib.rs --plan-symbol answer --plan-change "return 42" \\
        --variant header --reset-seconds 90

The deployment's base URL is then http://<host>:18080 (the worker appends /chat/completions).
`GET /state` shows what the script has seen; every request is also one JSON line on stdout.
"""
import argparse
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# The first words of the stage instructions the worker appends (apps/agent-controller/src/worker.rs).
PLAN_MARK = "Before any edit, write the plan of this task"
WRITE_TEST_MARK = "Before any change to product code, write the automated test"


def classify(body):
    """`probe`, `plan`, `write_test` or `edit` (everything else, the advisor included, counts as edit)."""
    # The catalog's "check the model" probe offers one toy tool, `echo`; it must not start the limit.
    names = [(tool.get("function") or {}).get("name") for tool in body.get("tools") or []]
    if names == ["echo"]:
        return "probe"
    messages = body.get("messages") or []
    for message in reversed(messages):
        if message.get("role") != "user":
            continue
        text = message.get("content")
        text = text if isinstance(text, str) else json.dumps(text)
        if PLAN_MARK in text:
            return "plan"
        if WRITE_TEST_MARK in text:
            return "write_test"
        break
    return "edit"


class Script:
    def __init__(self, args):
        self.args = args
        self.lock = threading.Lock()
        self.reset_at = None  # epoch seconds, set by the first edit request after the plan
        self.plan_served = False
        self.served_after_reset = 0
        self.log = []

    def decide(self, stage):
        """('limit', reset_at) or ('ok', None); first edit request starts the limit."""
        with self.lock:
            now = time.time()
            if stage == "plan" and self.reset_at is None:
                self.plan_served = True
            # Only an edit request after the plan starts the limit: probes and early calls leave it alone.
            if self.reset_at is None and stage == "edit" and self.plan_served:
                self.reset_at = now + self.args.reset_seconds
            if self.reset_at is not None and now < self.reset_at:
                return "limit", self.reset_at
            if self.reset_at is not None:
                self.served_after_reset += 1
            return "ok", None

    def record(self, entry):
        with self.lock:
            self.log.append(entry)
        print(json.dumps(entry), flush=True)


def limit_response(args, reset_at):
    """Status, headers and body of the 429, in the shape(s) the worker reads (design.md section 4)."""
    remaining = max(1, int(round(reset_at - time.time())))
    headers = {}
    body = {"error": {"message": "Rate limit exceeded: scripted limit (mock-limit-provider)", "code": 429}}
    if args.variant in ("header", "both"):
        headers["X-RateLimit-Reset"] = str(int(reset_at * 1000))  # ms since epoch; the worker also accepts seconds
    if args.variant in ("body", "both"):
        body["error"]["metadata"] = {"headers": {
            "X-RateLimit-Limit": "50", "X-RateLimit-Remaining": "0",
            "X-RateLimit-Reset": str(int(reset_at * 1000))}}
    if args.variant == "retry-after":
        headers["Retry-After"] = str(remaining)
    return 429, headers, body


def sse(delta, usage=None):
    out = "data: " + json.dumps({"choices": [{"delta": delta}]}) + "\n\n"
    if usage:
        out += "data: " + json.dumps({"choices": [], "usage": usage}) + "\n\n"
    return out + "data: [DONE]\n\n"


def make_handler(script):
    args = script.args

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):  # request lines go to the JSON log instead
            pass

        def _send(self, status, headers, payload, content_type):
            data = payload.encode()
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Connection", "close")
            for key, value in headers.items():
                self.send_header(key, value)
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            if self.path.split("?")[0].rstrip("/").endswith("/models"):
                listing = {"object": "list", "data": [{"id": args.model_id, "object": "model", "owned_by": "mock"}]}
                self._send(200, {}, json.dumps(listing), "application/json")
            elif self.path.startswith("/state"):
                with script.lock:
                    state = {"reset_at": script.reset_at, "served_after_reset": script.served_after_reset,
                             "requests": len(script.log), "log": script.log[-50:]}
                self._send(200, {}, json.dumps(state), "application/json")
            else:
                self._send(404, {}, "not found", "text/plain")

        def do_POST(self):
            length = int(self.headers.get("Content-Length") or 0)
            try:
                body = json.loads(self.rfile.read(length) or b"{}")
            except ValueError:
                self._send(400, {}, "bad json", "text/plain")
                return
            stage = classify(body)
            verdict, reset_at = script.decide(stage)
            entry = {"t": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "stage": stage,
                     "model": body.get("model"), "messages": len(body.get("messages") or []),
                     "tools": len(body.get("tools") or []), "answer": "429" if verdict == "limit" else "200"}
            script.record(entry)
            if verdict == "limit":
                status, headers, payload = limit_response(args, reset_at)
                self._send(status, headers, json.dumps(payload), "application/json")
                return
            usage = {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120}
            if stage == "probe":
                delta = {"tool_calls": [{"index": 0, "id": "call_probe_1", "type": "function", "function": {
                    "name": "echo", "arguments": json.dumps({"text": "probe"})}}]}
            elif stage == "plan":
                plan = [{"file": args.plan_file, "symbol": args.plan_symbol, "change": args.plan_change}]
                delta = {"content": json.dumps(plan)}
            elif stage == "write_test":
                delta = {"content": json.dumps({"test": {"package": args.test_package, "name": args.test_name}})
                         if args.test_name else json.dumps({"test": None, "reason": "scripted provider names no test"})}
            elif args.edit_call and not any(m.get("role") == "tool" for m in body.get("messages") or []):
                call = json.load(open(args.edit_call))  # {"name": "...", "arguments": {...}}
                delta = {"tool_calls": [{"index": 0, "id": "call_scripted_1", "type": "function", "function": {
                    "name": call["name"], "arguments": json.dumps(call["arguments"])}}]}
            else:
                delta = {"content": "Edit stage finished (scripted)."}
            self._send(200, {}, sse(delta, usage), "text/event-stream")

    return Handler


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host", default="0.0.0.0")
    parser.add_argument("--port", type=int, default=18080)
    parser.add_argument("--model-id", default="mock-model", help="the id GET /models lists; the deployment's model must be this")
    parser.add_argument("--reset-seconds", type=int, default=90, help="how long the limit lasts after the first edit request")
    parser.add_argument("--variant", choices=["header", "body", "both", "retry-after"], default="header",
                        help="where the 429 names the reset: X-RateLimit-Reset header, OpenRouter-style body, both, or Retry-After")
    parser.add_argument("--plan-file", required=True, help="a file that exists in the task's repository")
    parser.add_argument("--plan-symbol", required=True, help="a symbol that exists in that file")
    parser.add_argument("--plan-change", default="make the change the task asks for")
    parser.add_argument("--test-package", default="")
    parser.add_argument("--test-name", default="", help="name a test in write_test; leave empty when the task declares its own check")
    parser.add_argument("--edit-call", help="JSON file {name, arguments}: the one tool call the edit stage makes after the reset")
    args = parser.parse_args()
    script = Script(args)
    server = ThreadingHTTPServer((args.host, args.port), make_handler(script))
    print(json.dumps({"listening": f"{args.host}:{args.port}", "variant": args.variant, "reset_seconds": args.reset_seconds}), flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        sys.exit(0)


if __name__ == "__main__":
    main()
