#!/bin/bash

check() {
    return 0
}

depends() {
    echo systemd dbus
    return 0
}

install() {
    # Kata's reduced dracut image omits the base module, which normally adds
    # root to passwd. Without root, dbus-daemon rejects the system bus policy.
    if ! grep -q '^root:' "$initdir/etc/passwd"; then
        grep '^root:' "${dracutsysrootdir-}/etc/passwd" >> "$initdir/etc/passwd"
    fi
    if ! grep -q '^root:' "$initdir/etc/group"; then
        grep '^root:' "${dracutsysrootdir-}/etc/group" >> "$initdir/etc/group"
    fi
    inst_multiple dbus-daemon
    inst_simple /usr/libexec/dbus-1/dbus-daemon-launch-helper
    inst_simple /usr/share/dbus-1/system.conf
    inst_simple /usr/share/dbus-1/system.d/org.freedesktop.systemd1.conf
    inst_simple /usr/share/dbus-1/system-services/org.freedesktop.systemd1.service
    inst_simple "$moddir/dbus.service" "$systemdsystemunitdir/dbus.service"
    inst_simple "$moddir/kata-agent-dbus.conf" /etc/systemd/system/kata-agent.service.d/20-dbus.conf
}
