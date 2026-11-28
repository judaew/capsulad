#!/bin/sh
# capsulad uninstall. Removes ONLY files listed in the manifest's REMOVE lists.
# No backups: rootfs is unchanged and is restored after reboot.
# Device policy (init stubs, dnsmasq.conf) and data are left untouched.
set -e

SELF_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$SELF_DIR/files.manifest"

BINDIR=/usr/bin
INITDIR=/etc/init.d

fail() { echo "uninstall FAILED: $1" >&2; exit 1; }

# Guard: refuse protected names/paths and basic traversal mistakes.
guard_name() {
    case "$1" in ''|.|..|*/*) fail "refusing unsafe name: $1" ;; esac
    for _nt in ${NEVER_TOUCH:-}; do
        case "$1" in *$_nt*) fail "refusing protected name: $1 ($_nt)" ;; esac
    done
}
guard_rel() {
    case "$1" in ''|/*|..|../*|*/../*|*/*..*) fail "refusing unsafe path: $1" ;; esac
    for _nt in ${NEVER_TOUCH:-}; do
        case "$1" in *$_nt*) fail "refusing protected path: $1 ($_nt)" ;; esac
    done
}

# 1. Stop only our own processes (exact names, no wildcards).
if [ -x "$INITDIR/S97capsulad.sh" ]; then
    "$INITDIR/S97capsulad.sh" stop || true
fi

if pgrep -x capsulad >/dev/null 2>&1; then
    killall capsulad 2>/dev/null || true
fi
# Legacy cleanup: the loopback helper is no longer installed, but older
# builds may have left it running (or its PIDFILE behind).
if [ -f /var/run/capsulad-bt-loopback.pid ]; then
    pid=$(cat /var/run/capsulad-bt-loopback.pid 2>/dev/null || true)
    [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null || true
fi
if pgrep -f '/usr/bin/capsulad-bt-loopback' >/dev/null 2>&1; then
    killall capsulad-bt-loopback 2>/dev/null || true
fi
rm -f /var/run/capsulad.pid /var/run/capsulad-bt-loopback.pid

# 2. Remove binaries from the manifest.
for b in $BINARIES; do
    guard_name "$b"
    rm -f "$BINDIR/$b"
done
# Remove legacy standalone diagnostic binaries from older installs.
for b in ${LEGACY_BINARIES:-}; do
    guard_name "$b"
    rm -f "$BINDIR/$b"
done

# 3. Remove our init scripts. Keep init-policy stubs in place.
for name in $INITD_REMOVABLE; do
    guard_name "$name"
    rm -f "$INITDIR/$name"
done

# 4. Keep S97voice-agent.sh as a shadow so the stock voice-agent never starts.
# Instead of deleting it, replace it with a clean no-op (the old hook called the
# already removed S97capsulad.sh and caused a 5-second boot delay).
guard_name S97voice-agent.sh
cat > "$INITDIR/S97voice-agent.sh" <<'EOF'
#!/bin/sh
# Device policy: stock voice-agent intentionally disabled.
exit 0
EOF
chmod 755 "$INITDIR/S97voice-agent.sh"

# 5. Simply remove the PulseAudio config; never touch /rom.
for rel in $CONFIG_REMOVABLE; do
    guard_rel "$rel"
    rm -f "/$rel"
done

echo "== uninstall done =="
echo "  removed: binaries, S97capsulad.sh, /etc/pulse/system.pa"
echo "  kept:    init-policy stubs, dnsmasq.conf, /data/capsula"
echo "  reboot to restore the stock PulseAudio config from rootfs"
