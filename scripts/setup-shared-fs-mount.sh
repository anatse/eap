#!/bin/sh
# P1-10: a real, network-transported shared filesystem for
# `RepositoryStorage`'s contract suite and the multi-node concurrency
# tests to run against.
#
# ARCHITECTURE.md §4.9/§4.3 call for CephFS or NFS specifically. Neither is
# reachable in this sandbox without root (`mount -t nfs` needs
# CAP_SYS_ADMIN + a loaded `nfsd`/`nfs` kernel module at the *host* level;
# there is no passwordless sudo here) -- confirmed by hand before reaching
# for a substitute, not assumed. User's call (2026-07-29): use `sshfs`
# instead. It is not NFS and does not claim to replicate NFS's exact
# close-to-open protocol semantics -- but unlike a plain local directory
# (which would prove nothing: no network hop, no client-side caching, no
# real read-after-write timing window), it is a genuinely real,
# FUSE-mediated, network-transported filesystem with real latency and real
# caching behavior, entirely unprivileged (`/dev/fuse` is world-writable
# on this box; `sshd` runs fine as a normal user given its own config,
# host key, and port).
#
# Idempotent: safe to re-run (skips sshd start / mount if already up).
# Usage:
#   ./scripts/setup-shared-fs-mount.sh          # sets up, prints the mount path
#   ./scripts/setup-shared-fs-mount.sh --stop   # tears down (unmount + kill sshd)

set -eu

WORK_DIR="${TMPDIR:-/tmp}/platform-shared-fs"
BACKING_DIR="$WORK_DIR/backing"
MOUNT_DIR="$WORK_DIR/mount"
SSHD_CONFIG="$WORK_DIR/sshd_config"
HOST_KEY="$WORK_DIR/host_key"
CLIENT_KEY="$WORK_DIR/client_key"
AUTHORIZED_KEYS="$WORK_DIR/authorized_keys"
PID_FILE="$WORK_DIR/sshd.pid"
PORT=2222

if [ "${1:-}" = "--stop" ]; then
  if mountpoint -q "$MOUNT_DIR" 2>/dev/null; then
    fusermount3 -u "$MOUNT_DIR" || fusermount -u "$MOUNT_DIR"
  fi
  if [ -f "$PID_FILE" ]; then
    kill "$(cat "$PID_FILE")" 2>/dev/null || true
    rm -f "$PID_FILE"
  fi
  echo "stopped"
  exit 0
fi

mkdir -p "$BACKING_DIR" "$MOUNT_DIR"

[ -f "$HOST_KEY" ] || ssh-keygen -t ed25519 -f "$HOST_KEY" -N "" -q
if [ ! -f "$CLIENT_KEY" ]; then
  ssh-keygen -t ed25519 -f "$CLIENT_KEY" -N "" -q
  cp "$CLIENT_KEY.pub" "$AUTHORIZED_KEYS"
  chmod 600 "$AUTHORIZED_KEYS"
fi

cat > "$SSHD_CONFIG" <<EOF
Port $PORT
ListenAddress 127.0.0.1
HostKey $HOST_KEY
PidFile $PID_FILE
AuthorizedKeysFile $AUTHORIZED_KEYS
PasswordAuthentication no
PubkeyAuthentication yes
UsePAM no
StrictModes no
Subsystem sftp internal-sftp
LogLevel ERROR
EOF

if [ ! -f "$PID_FILE" ] || ! kill -0 "$(cat "$PID_FILE")" 2>/dev/null; then
  /usr/sbin/sshd -f "$SSHD_CONFIG"
  # sshd daemonizes and writes its own pid file per the config above; give
  # it a moment before the mount attempt below tries to connect.
  for _ in 1 2 3 4 5; do
    [ -f "$PID_FILE" ] && break
    sleep 0.2
  done
fi

if ! mountpoint -q "$MOUNT_DIR" 2>/dev/null; then
  sshfs -o IdentityFile="$CLIENT_KEY",StrictHostKeyChecking=no,UserKnownHostsFile=/dev/null,port="$PORT",reconnect \
    "$(whoami)@127.0.0.1:$BACKING_DIR" "$MOUNT_DIR"
fi

echo "$MOUNT_DIR"
