import io
import importlib.util
import json
from pathlib import Path
import urllib.error
import unittest
from unittest import mock

MODULE_PATH = Path(__file__).with_name("mcp_stdio_bridge.py")
SPEC = importlib.util.spec_from_file_location("mcp_stdio_bridge", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
bridge = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bridge)


class FakeResponse:
    def __init__(self, payload: dict | None, session_id: str | None = None):
        self.headers = {"mcp-session-id": session_id} if session_id else {}
        self._body = b"" if payload is None else f"data: {json.dumps(payload)}\n".encode()

    def __enter__(self):
        return self

    def __exit__(self, *_args):
        return False

    def read(self):
        return self._body


class SessionRecoveryTests(unittest.TestCase):
    def setUp(self):
        bridge.MCP_URL = "https://localhost:5173/api/mcp"
        bridge.BEARER_TOKEN = "test-token"
        bridge.SESSION_ID = "stale-session"
        bridge.INITIALIZE_MESSAGE = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            },
        }

    def test_stale_upstream_session_is_reinitialized_and_call_is_retried(self):
        stale = urllib.error.HTTPError(bridge.MCP_URL, 404, "Not Found", {}, io.BytesIO())
        initialized = FakeResponse(
            {"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-06-18"}},
            "fresh-session",
        )
        notification = FakeResponse(None)
        result = FakeResponse({"jsonrpc": "2.0", "id": 2, "result": {"tools": []}})

        with mock.patch.object(
            bridge.urllib.request,
            "urlopen",
            side_effect=[stale, initialized, notification, result],
        ) as urlopen:
            response = bridge.remote_call({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})

        self.assertEqual(response["result"], {"tools": []})
        self.assertEqual(bridge.SESSION_ID, "fresh-session")
        self.assertEqual(len(urlopen.call_args_list), 4)
        requests = [call.args[0] for call in urlopen.call_args_list]
        self.assertEqual(requests[0].headers["Mcp-session-id"], "stale-session")
        self.assertNotIn("Mcp-session-id", requests[1].headers)
        self.assertEqual(requests[2].headers["Mcp-session-id"], "fresh-session")
        self.assertEqual(requests[3].headers["Mcp-session-id"], "fresh-session")


if __name__ == "__main__":
    unittest.main()
