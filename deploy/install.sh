#!/bin/sh
# Idempotent installer. Runs ON THE DEVICE as root via adb shell.
# Writes land in /data/overlay/upper through the overlayfs mounted at /.
# The lower rootfs and /rom are never modified; there are no backups.
set -e

SELF_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
STAGE="${1:-/tmp/capsula-install}"
. "$SELF_DIR/files.manifest"

BINDIR=/usr/bin
INITDIR=/etc/init.d
SERVICE="$INITDIR/S97capsulad.sh"
RUST_BINARIES="capsulad"

fail() { echo "install FAILED: $1" >&2; exit 1; }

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

restart_pulseaudio() {
    # S50pulseaudio's stop/start pair can race: wait for the old server to
    # release its pidfile, then verify the new one instead of trusting "OK".
    "$INITDIR/S50pulseaudio" stop || true
    waited=0
    while pactl info >/dev/null 2>&1; do
        [ "$waited" -lt 10 ] || fail "PulseAudio did not stop"
        sleep 1
        waited=$((waited + 1))
    done

    attempt=1
    while [ "$attempt" -le 2 ]; do
        "$INITDIR/S50pulseaudio" start || true
        waited=0
        while ! pactl info >/dev/null 2>&1; do
            [ "$waited" -lt 10 ] || break
            sleep 1
            waited=$((waited + 1))
        done
        pactl info >/dev/null 2>&1 && return 0
        attempt=$((attempt + 1))
    done
    fail "PulseAudio failed to start"
}

echo "== capsula install =="

# 1. Preflight: staged files and target architecture.
for b in $RUST_BINARIES; do
    guard_name "$b"
    [ -f "$STAGE/$b" ] || fail "missing $STAGE/$b"
done
if command -v readelf >/dev/null 2>&1; then
    for b in $RUST_BINARIES; do
        machine=$(readelf -h "$STAGE/$b" 2>/dev/null | grep -i "Machine:" | grep -i "AArch64" || true)
        [ -n "$machine" ] || fail "$b is not AArch64"
    done
else
    echo "  readelf not present; skipping architecture preflight"
fi
for b in system.pa dnsmasq.conf install.sh uninstall.sh files.manifest; do
    [ -f "$STAGE/$b" ] || fail "missing $STAGE/$b"
done
for name in $INITD_REMOVABLE $INITD_PERSISTENT; do
    guard_name "$name"
    [ -f "$STAGE/init.d/$name" ] || fail "missing $STAGE/init.d/$name"
done

# 2. Stop anything from a previous install.
if [ -x "$SERVICE" ]; then
    "$SERVICE" stop || true
fi
if pgrep -x capsulad >/dev/null 2>&1; then
    killall capsulad 2>/dev/null || true
    sleep 1
fi

# 3. Data dirs (not removed by uninstall).
for d in $DATA_DIRS; do
    case "$d" in
        /data/capsula/*) mkdir -p "$d" ;;
        *) fail "refusing unsafe data dir: $d" ;;
    esac
done

# System-sounds volume: seed once, never overwrite operator edits. capsulad
# re-reads this file for every UI sound; music volume stays in memory only.
SYS_VOLUME_FILE=/data/capsula/config/sys_volume
if [ ! -e "$SYS_VOLUME_FILE" ]; then
    printf '40\n' > "$SYS_VOLUME_FILE"
    chmod 644 "$SYS_VOLUME_FILE"
fi

# 4. Binaries.
for b in $BINARIES; do
    guard_name "$b"
    cp -f "$STAGE/$b" "$BINDIR/$b"
    chmod 755 "$BINDIR/$b"
done

# 5. Init scripts: our service plus the device-policy stubs kept in the repo.
for name in $INITD_REMOVABLE $INITD_PERSISTENT; do
    guard_name "$name"
    cp -f "$STAGE/init.d/$name" "$INITDIR/$name"
    if [ "$name" = ".usb_config" ]; then
        chmod 644 "$INITDIR/$name"
    else
        chmod 755 "$INITDIR/$name"
    fi
done


# 6. Configs. system.pa is removed on uninstall; dnsmasq.conf is not.
for rel in $CONFIG_REMOVABLE $CONFIG_PERSISTENT; do
    guard_rel "$rel"
    case "$rel" in
        etc/pulse/system.pa) src=system.pa ;;
        etc/dnsmasq.conf) src=dnsmasq.conf ;;
        *) fail "unknown config in manifest: $rel" ;;
    esac
    mkdir -p "/$(dirname "$rel")"
    cp -f "$STAGE/$src" "/$rel"
    chmod 644 "/$rel"
done

# 6a. Reference config with every default value. The active config file is
# operator-owned and is never created/overwritten by the installer.
[ -f "$STAGE/$EXAMPLE_CONFIG" ] || fail "missing $EXAMPLE_CONFIG in stage"
cp -f "$STAGE/$EXAMPLE_CONFIG" /data/capsula/config/capsulad-example.conf
chmod 644 /data/capsula/config/capsulad-example.conf

# 6b. Bluetooth adapter alias: use "Capsula" instead of stock vendor naming.
for bt_settings in /var/lib/bluetooth/*/settings /data/overlay/upper/var/lib/bluetooth/*/settings; do
    [ -f "$bt_settings" ] || continue
    grep -q '^Alias=Capsula$' "$bt_settings" 2>/dev/null && continue
    grep -q '^Alias=' "$bt_settings" 2>/dev/null || continue
    tmp="$bt_settings.tmp.$$"
    : > "$tmp"
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            Alias=*) printf '%s\n' 'Alias=Capsula' ;;
            *) printf '%s\n' "$line" ;;
        esac
    done < "$bt_settings" > "$tmp"
    if ! mv "$tmp" "$bt_settings"; then
        # Overlayfs can return ESTALE when Bluez has the settings file open.
        cat "$tmp" > "$bt_settings" || fail "cannot update Bluetooth alias: $bt_settings"
    fi
    rm -f "$tmp" 2>/dev/null || true
done

# 7. Apply the PulseAudio config now (a reboot would also work).
if [ -x "$INITDIR/S50pulseaudio" ]; then
    echo "Restarting PulseAudio to apply /etc/pulse/system.pa"
    restart_pulseaudio
else
    fail "$INITDIR/S50pulseaudio not present; cannot apply system.pa"
fi

# 8. Preflight and start.
"$BINDIR/capsulad" --check || fail "--check reported an unusable subsystem; install aborted"
"$SERVICE" start

echo "== install summary =="
echo "  binaries: $BINDIR/{$BINARIES}"
echo "  service:  $SERVICE"
echo "  boot hook + device-policy init scripts: $INITDIR/"
echo "  configs:  /etc/pulse/system.pa, /etc/dnsmasq.conf"
echo "  example:  /data/capsula/config/capsulad-example.conf (all defaults)"
echo "  data:     /data/capsula/{music,config,state} (kept on uninstall)"
echo "  sys vol:  /data/capsula/config/sys_volume (40 if absent; operator-owned)"
echo "  log:      /tmp/capsulad.log"
echo "  note:     no backups; rootfs and /rom untouched"
echo "== done =="
