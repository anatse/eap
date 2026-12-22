"""Acceptance check for ai-pslc-demo-mvp task 1.2 (REQ-PSDM-011).

Exercises the selected stand target API on a separate test object through
real HTTP and a real SQLite file: concurrent commands for one version, replay
and body conflict, receipt lookup after a service restart, and the admission
gate linked to the exact target id and adapter version.
"""
import json
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from target_api import AdmissionLedger  # noqa: E402


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def request(method, url, body=None):
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(url, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=5) as response:
            return response.status, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        try:
            return error.code, json.loads(error.read().decode("utf-8"))
        finally:
            error.close()


class TargetApiTest(unittest.TestCase):
    def setUp(self):
        self.tempdir = Path(tempfile.mkdtemp(prefix="lkk-target-api-test-"))
        self.db = self.tempdir / "target.sqlite3"
        self.port = free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        self.target_id = "lkk-stand-test-target"
        self.adapter_version = "lkk-demo-adapter/1"
        self.process = None
        self.log = self.tempdir / "target.log"

    def tearDown(self):
        self.stop_server()
        shutil.rmtree(self.tempdir, ignore_errors=True)

    def start_server(self):
        with self.log.open("ab") as log_file:
            self.process = subprocess.Popen(
                [
                    sys.executable,
                    str(HERE / "target_api.py"),
                    "--db",
                    str(self.db),
                    "--port",
                    str(self.port),
                    "--target-id",
                    self.target_id,
                    "--adapter-version",
                    self.adapter_version,
                ],
                stdout=log_file,
                stderr=subprocess.STDOUT,
            )
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            try:
                status, info = request("GET", self.url + "/info")
                if status == 200 and info["target_id"] == self.target_id and info["adapter_version"] == self.adapter_version:
                    return
            except Exception:
                pass
            if self.process.poll() is not None:
                break
            time.sleep(0.05)
        log_text = self.log.read_text(encoding="utf-8", errors="replace") if self.log.exists() else ""
        raise AssertionError(f"target API did not start: {log_text}")

    def stop_server(self):
        if self.process is None:
            return
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.process = None

    def test_conditional_write_receipt_restart_and_admission_gate(self):
        self.start_server()
        object_id = "separate-test-object"
        status, created = request("POST", self.url + "/objects", {"id": object_id, "value": "initial"})
        self.assertEqual(status, 201, created)
        self.assertEqual(created["version"], 1)

        left_key, right_key = "key-left", "key-right"
        left_body = {"idempotency_key": left_key, "expected_version": 1, "value": "left"}
        right_body = {"idempotency_key": right_key, "expected_version": 1, "value": "right"}
        with ThreadPoolExecutor(max_workers=2) as pool:
            left = pool.submit(request, "POST", f"{self.url}/objects/{object_id}/commands", left_body)
            right = pool.submit(request, "POST", f"{self.url}/objects/{object_id}/commands", right_body)
            left_result, right_result = left.result(), right.result()
        results = [left_result, right_result]
        self.assertEqual(sorted(status for status, _ in results), [200, 409], results)
        winner_body, winner_receipt = next((body, receipt) for (status, receipt), body in zip(results, [left_body, right_body]) if status == 200)
        winner_key = winner_body["idempotency_key"]
        self.assertEqual(winner_receipt["target_id"], self.target_id)
        self.assertEqual(winner_receipt["adapter_version"], self.adapter_version)
        self.assertEqual(winner_receipt["new_version"], 2)

        status, replay = request("POST", f"{self.url}/objects/{object_id}/commands", winner_body)
        self.assertEqual(status, 200)
        self.assertEqual(replay, winner_receipt, "same key and body must return the original receipt")
        status, conflict = request(
            "POST",
            f"{self.url}/objects/{object_id}/commands",
            {**winner_body, "value": "different"},
        )
        self.assertEqual(status, 409, conflict)
        self.assertIn("another command", conflict["error"])

        status, current = request("GET", f"{self.url}/objects/{object_id}")
        self.assertEqual(status, 200)
        self.assertEqual((current["version"], current["value"]), (2, winner_body["value"]))

        # Simulate losing the client's response: restart the target and read the receipt by key.
        self.stop_server()
        self.start_server()
        status, recovered = request("GET", f"{self.url}/operations/{winner_key}")
        self.assertEqual(status, 200, recovered)
        self.assertEqual(recovered, winner_receipt, "the receipt must survive a target restart")
        status, after_restart = request("GET", f"{self.url}/objects/{object_id}")
        self.assertEqual(status, 200)
        self.assertEqual((after_restart["version"], after_restart["value"]), (2, winner_body["value"]))
        status, replay_after_restart = request("POST", f"{self.url}/objects/{object_id}/commands", winner_body)
        self.assertEqual(status, 200)
        self.assertEqual(replay_after_restart, winner_receipt)
        losing_key = right_key if winner_key == left_key else left_key
        status, _ = request("GET", f"{self.url}/operations/{losing_key}")
        self.assertEqual(status, 404, "the losing command must not leave a receipt")

        ledger = AdmissionLedger(self.tempdir / "admission.sqlite3")
        self.assertFalse(ledger.is_open(self.target_id, self.adapter_version), "no test result means no admission")
        ledger.record(self.target_id, self.adapter_version, "unknown", {"reason": "response lost"})
        self.assertFalse(ledger.is_open(self.target_id, self.adapter_version), "uncertain outcome must keep admission closed")
        ledger.record(self.target_id, self.adapter_version, "failed", {"reason": "race failed"})
        self.assertFalse(ledger.is_open(self.target_id, self.adapter_version))
        ledger.record("another-target", self.adapter_version, "confirmed", {"winner": winner_receipt})
        self.assertTrue(ledger.is_open("another-target", self.adapter_version))
        self.assertFalse(
            ledger.is_open(self.target_id, self.adapter_version),
            "a result for another target must not open admission for this target",
        )
        ledger.record(self.target_id, self.adapter_version, "confirmed", {"winner": winner_receipt})
        self.assertTrue(ledger.is_open(self.target_id, self.adapter_version))
        self.assertFalse(
            ledger.is_open(self.target_id, "lkk-demo-adapter/2"),
            "changing the adapter version requires a new test",
        )


if __name__ == "__main__":
    unittest.main()
