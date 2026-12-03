#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source_dir="$repo_root/k8s/kata/dbus-initrd"
module_dir=/usr/lib/dracut/modules.d/98kata-dbus
dracut_conf=/usr/libexec/kata-containers/osbuilder/dracut/dracut.conf.d/25-kata-dbus.conf
if [[ "$EUID" -ne 0 ]]; then
  echo "Run as root: sudo bash scripts/rebuild-local-kata-initrd-with-dbus.sh" >&2
  exit 2
fi
if [[ "$(. /etc/os-release; echo "$ID")" != fedora ]] || [[ ! -x /usr/libexec/kata-containers/osbuilder/kata-osbuilder.sh ]]; then
  echo "This script targets the local Fedora Kata osbuilder installation only." >&2
  exit 2
fi
if [[ ! -L /var/cache/kata-containers/kata-containers-initrd.img ]]; then
  echo "Expected Kata's generated initrd symlink is missing; refusing to rebuild." >&2
  exit 2
fi

active_initrd="$(readlink -f /var/cache/kata-containers/kata-containers-initrd.img)"
previous_sha="$(sha256sum "$active_initrd" | awk '{print $1}')"
timestamp="$(date +%Y%m%d-%H%M%S)"
backup="/var/cache/kata-containers/fedora-kata-initrd-before-dbus-service-$timestamp.initrd"
install -m 0600 "$active_initrd" "$backup"
echo "Saved active initrd: $backup"

install -d -m 0755 "$module_dir" "$(dirname "$dracut_conf")"
install -m 0755 "$source_dir/module-setup.sh" "$module_dir/module-setup.sh"
install -m 0644 "$source_dir/dbus.service" "$module_dir/dbus.service"
install -m 0644 "$source_dir/kata-agent-dbus.conf" "$module_dir/kata-agent-dbus.conf"
install -m 0644 "$source_dir/25-kata-dbus.conf" "$dracut_conf"

/usr/libexec/kata-containers/osbuilder/kata-osbuilder.sh

new_initrd="$(readlink -f /var/cache/kata-containers/kata-containers-initrd.img)"
new_sha="$(sha256sum "$new_initrd" | awk '{print $1}')"
if [[ "$new_sha" == "$previous_sha" ]]; then
  echo "Kata osbuilder did not replace the active initrd; backup: $backup" >&2
  exit 1
fi
initrd_listing="$(lsinitrd "$new_initrd")"
if ! grep -Fq 'usr/lib/systemd/system/dbus.service' <<<"$initrd_listing" \
  || ! grep -Fq 'etc/systemd/system/kata-agent.service.d/20-dbus.conf' <<<"$initrd_listing"; then
  echo "Generated initrd is missing the D-Bus service or ordering drop-in; backup: $backup" >&2
  install -m 0644 "$backup" "$new_initrd"
  exit 1
fi
initrd_passwd="$(lsinitrd -f /etc/passwd "$new_initrd")"
if ! grep -q '^root:[^:]*:0:0:' <<<"$initrd_passwd" \
  || ! grep -q '^dbus:[^:]*:81:81:' <<<"$initrd_passwd"; then
  echo "Generated initrd is missing the root or dbus user; backup: $backup" >&2
  install -m 0644 "$backup" "$new_initrd"
  exit 1
fi
initrd_dbus_service="$(lsinitrd -f /usr/lib/systemd/system/dbus.service "$new_initrd")"
initrd_agent_dropin="$(lsinitrd -f /etc/systemd/system/kata-agent.service.d/20-dbus.conf "$new_initrd")"
if ! grep -q '^Type=exec$' <<<"$initrd_dbus_service" \
  || ! grep -q '^ExecStartPre=/usr/bin/modprobe virtio_net$' <<<"$initrd_agent_dropin" \
  || ! grep -Fq 'usr/bin/modprobe' <<<"$initrd_listing" \
  || ! grep -q '/virtio_net\.ko' <<<"$initrd_listing"; then
  echo "Generated initrd is missing the working D-Bus unit or virtio-net autoload; backup: $backup" >&2
  install -m 0644 "$backup" "$new_initrd"
  exit 1
fi
echo "Generated initrd contains the D-Bus service and agent ordering drop-in: $new_initrd"
echo "Next: create one Kubernetes Pod with runtimeClassName kata-qemu and verify it reaches Running."
