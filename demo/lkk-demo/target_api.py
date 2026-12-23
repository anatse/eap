#!/usr/bin/env python3
"""Target API for the isolated LKK demo stand (ai-pslc-demo-mvp task 1.2).

A conditional write is bound atomically to the object version, idempotency
key, canonical request hash and durable receipt in SQLite. Repeating the same
key and body returns the stored receipt; another body with the same key is a
conflict; receipts survive a restart. Admission stays closed until a test for
the exact target id and adapter version confirmed these properties.
"""
import argparse
import hashlib
import json
import sqlite3
import uuid
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote, urlparse


def now():
    return datetime.now(timezone.utc).isoformat()


def connect(db_path):
    conn = sqlite3.connect(str(db_path), timeout=10, isolation_level=None)
    conn.execute("PRAGMA busy_timeout = 10000")
    conn.execute("PRAGMA journal_mode = WAL")
    conn.execute("PRAGMA synchronous = FULL")
    return conn


def init_schema(db_path):
    conn = connect(db_path)
    conn.executescript(
        """
        CREATE TABLE IF NOT EXISTS target_object (
            target_id TEXT NOT NULL,
            object_id TEXT NOT NULL,
            version INTEGER NOT NULL,
            value_json TEXT NOT NULL,
            PRIMARY KEY (target_id, object_id)
        );
        CREATE TABLE IF NOT EXISTS target_operation (
            target_id TEXT NOT NULL,
            idempotency_key TEXT NOT NULL,
            object_id TEXT NOT NULL,
            request_hash TEXT NOT NULL,
            receipt_json TEXT NOT NULL,
            PRIMARY KEY (target_id, idempotency_key)
        );
        CREATE TABLE IF NOT EXISTS target_api_admission (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            target_id TEXT NOT NULL,
            adapter_version TEXT NOT NULL,
            outcome TEXT NOT NULL CHECK (outcome IN ('confirmed', 'unknown', 'failed')),
            evidence_json TEXT NOT NULL,
            recorded_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS target_api_admission_lookup
            ON target_api_admission (target_id, adapter_version, seq);
        """
    )
    conn.close()


def request_hash(object_id, expected_version, value):
    canonical = json.dumps(
        {"object_id": object_id, "expected_version": expected_version, "value": value},
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


class AdmissionLedger:
    """Results of a target API test linked to the exact target id and adapter version."""

    def __init__(self, db_path):
        self.db_path = str(db_path)
        init_schema(self.db_path)

    def record(self, target_id, adapter_version, outcome, evidence):
        if outcome not in {"confirmed", "unknown", "failed"}:
            raise ValueError("outcome must be confirmed, unknown or failed")
        conn = connect(self.db_path)
        try:
            cursor = conn.execute(
                "INSERT INTO target_api_admission (target_id, adapter_version, outcome, evidence_json, recorded_at) VALUES (?, ?, ?, ?, ?)",
                (target_id, adapter_version, outcome, json.dumps(evidence, sort_keys=True), now()),
            )
            return cursor.lastrowid
        finally:
            conn.close()

    def is_open(self, target_id, adapter_version):
        conn = connect(self.db_path)
        try:
            row = conn.execute(
                "SELECT outcome FROM target_api_admission WHERE target_id = ? AND adapter_version = ? ORDER BY seq DESC LIMIT 1",
                (target_id, adapter_version),
            ).fetchone()
            return row is not None and row[0] == "confirmed"
        finally:
            conn.close()


class Server(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class Handler(BaseHTTPRequestHandler):
    db_path = None
    target_id = None
    adapter_version = None

    def log_message(self, fmt, *args):
        return

    def respond(self, status, payload):
        body = json.dumps(payload, sort_keys=True).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def read_body(self):
        length = int(self.headers.get("Content-Length", "0"))
        return json.loads(self.rfile.read(length) or b"{}")

    def do_GET(self):
        path = urlparse(self.path).path
        if path == "/info":
            return self.respond(200, {"target_id": self.target_id, "adapter_version": self.adapter_version})
        if path.startswith("/objects/"):
            object_id = unquote(path.rsplit("/", 1)[-1])
            conn = connect(self.db_path)
            try:
                row = conn.execute(
                    "SELECT version, value_json FROM target_object WHERE target_id = ? AND object_id = ?",
                    (self.target_id, object_id),
                ).fetchone()
            finally:
                conn.close()
            if row is None:
                return self.respond(404, {"error": "object not found"})
            return self.respond(200, {"id": object_id, "version": row[0], "value": json.loads(row[1])})
        if path.startswith("/operations/"):
            key = unquote(path.rsplit("/", 1)[-1])
            conn = connect(self.db_path)
            try:
                row = conn.execute(
                    "SELECT receipt_json FROM target_operation WHERE target_id = ? AND idempotency_key = ?",
                    (self.target_id, key),
                ).fetchone()
            finally:
                conn.close()
            if row is None:
                return self.respond(404, {"error": "operation not found"})
            return self.respond(200, json.loads(row[0]))
        return self.respond(404, {"error": "not found"})

    def do_POST(self):
        path = urlparse(self.path).path
        try:
            body = self.read_body()
        except Exception as error:
            return self.respond(400, {"error": f"invalid json: {error}"})
        if path == "/objects":
            return self.create_object(body)
        if path.startswith("/objects/") and path.endswith("/commands"):
            object_id = unquote(path[len("/objects/"):-len("/commands")].strip("/"))
            return self.apply_command(object_id, body)
        return self.respond(404, {"error": "not found"})

    def create_object(self, body):
        object_id = body.get("id")
        if not isinstance(object_id, str) or not object_id:
            return self.respond(400, {"error": "id is required"})
        value_json = json.dumps(body.get("value"), sort_keys=True, ensure_ascii=False)
        conn = connect(self.db_path)
        try:
            conn.execute("BEGIN IMMEDIATE")
            exists = conn.execute(
                "SELECT 1 FROM target_object WHERE target_id = ? AND object_id = ?",
                (self.target_id, object_id),
            ).fetchone()
            if exists:
                conn.execute("ROLLBACK")
                return self.respond(409, {"error": "object already exists"})
            conn.execute(
                "INSERT INTO target_object (target_id, object_id, version, value_json) VALUES (?, ?, 1, ?)",
                (self.target_id, object_id, value_json),
            )
            conn.execute("COMMIT")
            return self.respond(201, {"id": object_id, "version": 1, "value": body.get("value")})
        except Exception:
            conn.execute("ROLLBACK")
            raise
        finally:
            conn.close()

    def apply_command(self, object_id, body):
        key = body.get("idempotency_key")
        expected_version = body.get("expected_version")
        value = body.get("value")
        if not isinstance(key, str) or not key:
            return self.respond(400, {"error": "idempotency_key is required"})
        if not isinstance(expected_version, int) or isinstance(expected_version, bool):
            return self.respond(400, {"error": "expected_version must be an integer"})
        digest = request_hash(object_id, expected_version, value)
        value_json = json.dumps(value, sort_keys=True, ensure_ascii=False)
        conn = connect(self.db_path)
        try:
            conn.execute("BEGIN IMMEDIATE")
            existing = conn.execute(
                "SELECT request_hash, receipt_json FROM target_operation WHERE target_id = ? AND idempotency_key = ?",
                (self.target_id, key),
            ).fetchone()
            if existing is not None:
                conn.execute("ROLLBACK")
                if existing[0] != digest:
                    return self.respond(409, {"error": "idempotency key already used with another command"})
                return self.respond(200, json.loads(existing[1]))
            row = conn.execute(
                "SELECT version FROM target_object WHERE target_id = ? AND object_id = ?",
                (self.target_id, object_id),
            ).fetchone()
            if row is None:
                conn.execute("ROLLBACK")
                return self.respond(404, {"error": "object not found"})
            if row[0] != expected_version:
                conn.execute("ROLLBACK")
                return self.respond(409, {"error": "version conflict", "current_version": row[0]})
            new_version = expected_version + 1
            receipt = {
                "operation_id": str(uuid.uuid4()),
                "idempotency_key": key,
                "object_id": object_id,
                "target_id": self.target_id,
                "adapter_version": self.adapter_version,
                "request_hash": digest,
                "expected_version": expected_version,
                "new_version": new_version,
                "value": value,
                "accepted_at": now(),
            }
            receipt_json = json.dumps(receipt, sort_keys=True, ensure_ascii=False)
            conn.execute(
                "UPDATE target_object SET version = ?, value_json = ? WHERE target_id = ? AND object_id = ?",
                (new_version, value_json, self.target_id, object_id),
            )
            conn.execute(
                "INSERT INTO target_operation (target_id, idempotency_key, object_id, request_hash, receipt_json) VALUES (?, ?, ?, ?, ?)",
                (self.target_id, key, object_id, digest, receipt_json),
            )
            conn.execute("COMMIT")
            return self.respond(200, receipt)
        except Exception:
            conn.execute("ROLLBACK")
            raise
        finally:
            conn.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--target-id", required=True)
    parser.add_argument("--adapter-version", required=True)
    args = parser.parse_args()
    init_schema(args.db)
    Handler.db_path = str(Path(args.db).resolve())
    Handler.target_id = args.target_id
    Handler.adapter_version = args.adapter_version
    server = Server(("127.0.0.1", args.port), Handler)
    print(f"LISTENING port={args.port} target_id={args.target_id} adapter_version={args.adapter_version}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
