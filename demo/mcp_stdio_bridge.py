#!/usr/bin/env python3
"""Generic stdio-to-Streamable-HTTP MCP bridge for external harnesses."""

from __future__ import annotations

import json
import os
import ssl
import sys
import urllib.error
import urllib.request


MCP_URL = os.environ.get("EGP_MCP_URL", "")
BEARER_TOKEN = os.environ.get("EGP_MCP_BEARER_TOKEN", "")
INSECURE_TLS = os.environ.get("EGP_MCP_INSECURE_TLS", "false").lower() == "true"
SESSION_ID: str | None = None
INITIALIZE_MESSAGE: dict | None = None


def write_message(message: dict) -> None:
    sys.stdout.write(json.dumps(message, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def error_response(message: dict, code: int, text: str) -> dict:
    return {"jsonrpc": "2.0", "id": message.get("id"), "error": {"code": code, "message": text}}


def remote_call_once(message: dict) -> dict:
    global SESSION_ID
    headers = {
        "Host": "127.0.0.1",
        "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream",
        "Authorization": f"Bearer {BEARER_TOKEN}",
    }
    if SESSION_ID:
        headers["mcp-session-id"] = SESSION_ID
    request = urllib.request.Request(
        MCP_URL,
        data=json.dumps(message, separators=(",", ":")).encode(),
        headers=headers,
        method="POST",
    )
    tls_context = ssl._create_unverified_context() if INSECURE_TLS else None
    try:
        with urllib.request.urlopen(request, context=tls_context, timeout=120) as response:
            SESSION_ID = response.headers.get("mcp-session-id") or SESSION_ID
            raw = response.read().decode("utf-8")
    except urllib.error.HTTPError:
        raise
    except (urllib.error.URLError, TimeoutError) as exc:
        raise RuntimeError(f"remote MCP request failed: {exc}") from exc
    data_events = [line[6:] for line in raw.splitlines() if line.startswith("data: ") and line[6:]]
    payload = data_events[-1] if data_events else raw.strip()
    if not payload:
        if "id" not in message:
            return {}
        raise RuntimeError("remote MCP returned an empty response")
    result = json.loads(payload)
    if not isinstance(result, dict):
        raise RuntimeError("remote MCP returned a non-object JSON response")
    return result


def remote_call(message: dict) -> dict:
    global INITIALIZE_MESSAGE, SESSION_ID
    if not MCP_URL or not BEARER_TOKEN:
        raise RuntimeError("EGP_MCP_URL and EGP_MCP_BEARER_TOKEN are required")
    if message.get("method") == "initialize":
        INITIALIZE_MESSAGE = message.copy()
    try:
        return remote_call_once(message)
    except urllib.error.HTTPError as exc:
        can_recover = (
            exc.code == 404
            and SESSION_ID is not None
            and INITIALIZE_MESSAGE is not None
            and message.get("method") != "initialize"
        )
        if not can_recover:
            raise RuntimeError(f"remote MCP request failed: {exc}") from exc

        # Streamable HTTP sessions are server-local. A backend restart or
        # session eviction invalidates the id retained by this long-lived
        # stdio bridge. Recreate the upstream session transparently and retry
        # the interrupted request exactly once.
        SESSION_ID = None
        remote_call_once(INITIALIZE_MESSAGE)
        remote_call_once({"jsonrpc": "2.0", "method": "notifications/initialized"})
        try:
            return remote_call_once(message)
        except urllib.error.HTTPError as retry_exc:
            raise RuntimeError(f"remote MCP request failed after session recovery: {retry_exc}") from retry_exc


def main() -> int:
    for line in sys.stdin:
        if not line.strip():
            continue
        message = {}
        try:
            message = json.loads(line)
            if not isinstance(message, dict):
                raise ValueError("MCP message must be an object")
            if "id" not in message:
                try:
                    remote_call(message)
                except Exception as exc:
                    print(f"MCP bridge notification failed: {exc}", file=sys.stderr)
                continue
            write_message(remote_call(message))
        except Exception as exc:
            write_message(error_response(message, -32603, str(exc)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
