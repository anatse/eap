#!/usr/bin/env python3
"""Isolated LKK demo stand: pinned builds A/B from Git, real process failure, reset.

Task 1.1 of ai-pslc-demo-mvp. No AEP write commands are used: the stand works
only with its own state file, pinned artifacts and local processes.
"""
import argparse
import hashlib
import io
import json
import os
import signal
import socket
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timezone
from pathlib import Path

_PROCESSES = {}


def now():
    return datetime.now(timezone.utc).isoformat()


def load_state(state_path):
    path = Path(state_path)
    if not path.exists():
        return {"builds": {}, "config": None, "configured_at": None, "shows": [], "current_show_id": None}
    return json.loads(path.read_text(encoding="utf-8"))


def save_state(state_path, state):
    path = Path(state_path)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(state, ensure_ascii=False, indent=2, sort_keys=True), encoding="utf-8")
    tmp.replace(path)


def run_git(repo, *args, binary=False):
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        capture_output=True,
    )
    return result.stdout if binary else result.stdout.decode("utf-8").strip()


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def probe_json(port, path, timeout=0.5):
    url = f"http://127.0.0.1:{port}{path}"
    try:
        with urllib.request.urlopen(url, timeout=timeout) as response:
            return {"ok": True, "status": response.status, "body": json.loads(response.read().decode("utf-8"))}
    except urllib.error.HTTPError as error:
        return {"ok": False, "status": error.code, "error": str(error)}
    except Exception as error:  # connection refused, timeout, bad json
        return {"ok": False, "status": None, "error": str(error)}


def stop_pid(pid):
    if not pid:
        return
    tracked = _PROCESSES.pop(pid, None)
    if tracked is not None:
        if tracked.poll() is None:
            tracked.terminate()
            try:
                tracked.wait(timeout=3)
            except subprocess.TimeoutExpired:
                tracked.kill()
                tracked.wait()
        return
    try:
        os.kill(pid, 0)
    except OSError:
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        return
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except OSError:
            return
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass


def build_pinned(state, state_dir, repo, ref):
    """Create a pinned build artifact from one exact Git commit of a separate repository."""
    repo = Path(repo).resolve()
    commit_sha = run_git(repo, "rev-parse", f"{ref}^{{commit}}")
    archive = run_git(repo, "archive", "--format=tar", commit_sha, binary=True)
    digest = hashlib.sha256(archive).hexdigest()
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:") as tar:
        release = json.load(tar.extractfile("release.json"))
        build_id = str(uuid.uuid4())
        extract_dir = Path(state_dir) / "builds" / release["version"] / build_id / "src"
        extract_dir.mkdir(parents=True, exist_ok=False)
        tar.extractall(extract_dir)
    manifest = {
        "build_id": build_id,
        "version": release["version"],
        "repository": str(repo),
        "ref": ref,
        "commit_sha": commit_sha,
        "artifact_digest": digest,
        "built_at": now(),
        "source_dir": str(extract_dir),
    }
    state.setdefault("builds", {})[release["version"]] = manifest
    return manifest


def configure(state, config_path, config):
    path = Path(config_path)
    path.write_text(json.dumps(config, ensure_ascii=False, sort_keys=True, indent=2), encoding="utf-8")
    state["config"] = config
    state["configured_at"] = now()
    state["config_path"] = str(path)


def start_app(manifest, config_path, port, uid, log_path):
    env = os.environ.copy()
    env.update(
        {
            "LKK_CONFIG": str(config_path),
            "LKK_PORT": str(port),
            "LKK_UID": uid,
            "LKK_BUILD_DIGEST": manifest["artifact_digest"],
        }
    )
    with Path(log_path).open("wb") as log_file:
        process = subprocess.Popen(
            [sys.executable, str(Path(manifest["source_dir"]) / "app.py")],
            env=env,
            stdout=log_file,
            stderr=subprocess.STDOUT,
        )
    _PROCESSES[process.pid] = process
    return process


def expected_identity(manifest, uid):
    return {"version": manifest["version"], "uid": uid, "build_digest": manifest["artifact_digest"]}


def wait_ready(process, port, identity, timeout=10):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        if process.poll() is not None:
            return False, last or {"ok": False, "error": f"process exited with {process.returncode}"}
        last = probe_json(port, "/health")
        if last.get("ok"):
            body = last.get("body", {})
            if all(body.get(key) == value for key, value in identity.items()):
                return True, last
        time.sleep(0.05)
    return False, last or {"ok": False, "error": "readiness timeout"}


def find_show(state, show_id):
    for show in state.get("shows", []):
        if show["show_id"] == show_id:
            return show
    raise ValueError(f"show {show_id} not found")


def prepare(state, state_dir):
    if state.get("config") is None:
        raise RuntimeError("stand is not configured")
    builds = state.get("builds", {})
    if "a" not in builds or "b" not in builds:
        raise RuntimeError("both builds a and b must be pinned before preparation")
    current_id = state.get("current_show_id")
    if current_id:
        current = find_show(state, current_id)
        if current["status"] == "ready":
            raise RuntimeError("previous show is not completed; preparation is refused")
        stop_pid(current.get("pid"))

    manifest = builds["a"]
    started = time.monotonic()
    show_id = str(uuid.uuid4())
    uid = str(uuid.uuid4())
    port = free_port()
    run_dir = Path(state_dir) / "runs"
    run_dir.mkdir(parents=True, exist_ok=True)
    log_path = run_dir / f"{show_id}-a.log"
    process = start_app(manifest, state["config_path"], port, uid, log_path)
    identity = expected_identity(manifest, uid)
    ready, health = wait_ready(process, port, identity)
    if not ready:
        stop_pid(process.pid)
        log_text = Path(log_path).read_text(encoding="utf-8", errors="replace") if log_path.exists() else ""
        raise RuntimeError(f"release a did not become ready: {health}; log={log_text!r}")

    account = probe_json(port, "/accounts/demo")
    expected_account = {"account": "demo", "owner": state["config"]["accounts_owner"], **identity}
    if not account.get("ok") or account.get("body") != expected_account:
        stop_pid(process.pid)
        raise RuntimeError(f"application operation failed on release a: {account}")

    duration_ms = int((time.monotonic() - started) * 1000)
    show = {
        "show_id": show_id,
        "prepared_at": now(),
        "preparation_duration_ms": duration_ms,
        "status": "ready",
        "version": manifest["version"],
        "uid": uid,
        "port": port,
        "pid": process.pid,
        "build_id": manifest["build_id"],
        "commit_sha": manifest["commit_sha"],
        "artifact_digest": manifest["artifact_digest"],
        "log": str(log_path),
        "health": health,
        "account_probe": account,
        "failure": None,
    }
    state.setdefault("shows", []).append(show)
    state["current_show_id"] = show_id
    return show


def run_failure(state, state_dir):
    current_id = state.get("current_show_id")
    if not current_id:
        raise RuntimeError("no prepared show")
    show = find_show(state, current_id)
    if show["status"] != "ready":
        raise RuntimeError("current show is not ready")
    manifest = state["builds"]["b"]
    started_at = now()
    delivery_id = str(uuid.uuid4())
    b_uid = str(uuid.uuid4())
    b_port = free_port()
    run_dir = Path(state_dir) / "runs"
    run_dir.mkdir(parents=True, exist_ok=True)
    log_path = run_dir / f"{show['show_id']}-b.log"
    process = start_app(manifest, state["config_path"], b_port, b_uid, log_path)
    try:
        exit_code = process.wait(timeout=10)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        raise RuntimeError("release b did not terminate on incomplete configuration")
    _PROCESSES.pop(process.pid, None)
    failure_at = now()
    log_text = log_path.read_text(encoding="utf-8", errors="replace")
    identity_b = expected_identity(manifest, b_uid)
    b_probe = probe_json(b_port, "/health")
    b_ready = bool(
        b_probe.get("ok") and all(b_probe.get("body", {}).get(key) == value for key, value in identity_b.items())
    )

    stale_probe = probe_json(show["port"], "/health")
    stale_body = stale_probe.get("body") if stale_probe.get("ok") else None
    stale_confirms_b = bool(
        isinstance(stale_body, dict) and all(stale_body.get(key) == value for key, value in identity_b.items())
    )
    failure = {
        "delivery_id": delivery_id,
        "build_id": manifest["build_id"],
        "commit_sha": manifest["commit_sha"],
        "artifact_digest": manifest["artifact_digest"],
        "version": manifest["version"],
        "started_at": started_at,
        "failure_at": failure_at,
        "exit_code": exit_code,
        "process_log": log_text,
        "readiness": {"port": b_port, "probe": b_probe, "ready": b_ready},
        "remaining_replica": {
            "port": show["port"],
            "response": stale_body,
            "confirms_b_readiness": stale_confirms_b,
        },
    }
    show["status"] = "failed"
    show["failure"] = failure
    return failure


def stop_current(state):
    current_id = state.get("current_show_id")
    if not current_id:
        return
    show = find_show(state, current_id)
    stop_pid(show.get("pid"))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state", required=True)
    sub = parser.add_subparsers(dest="command", required=True)

    build = sub.add_parser("build")
    build.add_argument("--repo", required=True)
    build.add_argument("--a-ref", default="a")
    build.add_argument("--b-ref", default="b")

    conf = sub.add_parser("configure")
    conf.add_argument("--config-json", required=True)

    sub.add_parser("prepare")
    sub.add_parser("run-failure")
    sub.add_parser("status")
    sub.add_parser("stop")

    args = parser.parse_args(argv)
    state_path = Path(args.state)
    state_dir = state_path.parent
    state = load_state(state_path)

    if args.command == "build":
        a = build_pinned(state, state_dir, args.repo, args.a_ref)
        b = build_pinned(state, state_dir, args.repo, args.b_ref)
        save_state(state_path, state)
        output = {"a": a, "b": b}
    elif args.command == "configure":
        configure(state, state_dir / "config.json", json.loads(args.config_json))
        save_state(state_path, state)
        output = {"configured_at": state["configured_at"], "config": state["config"]}
    elif args.command == "prepare":
        output = prepare(state, state_dir)
        save_state(state_path, state)
    elif args.command == "run-failure":
        output = run_failure(state, state_dir)
        save_state(state_path, state)
    elif args.command == "stop":
        stop_current(state)
        output = {"stopped": True}
    else:
        output = state
    print(json.dumps(output, ensure_ascii=False, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
