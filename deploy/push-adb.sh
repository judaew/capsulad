#!/bin/sh
# Stage the release binaries + repo-owned configs, push to the device, run installer.
# Usage: deploy/push-adb.sh [path-to-release-dir-or-archive]
#
# A directory means "use the current checkout": the example config is
# regenerated from capsulad first. An archive is self-contained: both binaries
# and deploy/ files are taken from it as built by deploy/package.sh release.
set -e

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$ROOT/files.manifest"

SRC="${1:-../target/aarch64-unknown-linux-gnu.2.33/release}"
[ -d "$SRC" ] || SRC="${1:-../target/aarch64-unknown-linux-gnu/release}"
STAGE=/tmp/capsula-install

fail() { echo "push FAILED: $1" >&2; exit 1; }

echo "== preparing stage: $STAGE =="
rm -rf "$STAGE"
mkdir -p "$STAGE/init.d"

if [ -d "$SRC" ]; then
    DEPLOY="$ROOT"
    "$ROOT/generate-example-config.sh"
    for b in $BINARIES; do
        for _nt in ${NEVER_TOUCH:-}; do
            case "$b" in *$_nt*) fail "refusing to stage protected binary: $b ($_nt)" ;; esac
        done
        [ -f "$SRC/$b" ] || fail "missing $SRC/$b"
        cp "$SRC/$b" "$STAGE/$b"
    done
else
    [ -f "$SRC" ] || fail "no such release dir or archive: $SRC"
    TMP=$(mktemp -d)
    trap 'rm -rf "$TMP"' EXIT HUP INT TERM
    tar -xzf "$SRC" -C "$TMP" || fail "cannot extract $SRC"

    # package.sh release puts deploy/'s contents at the archive root; the
    # source archive keeps them under <prefix>/deploy/.
    INSTALL_SH=
    for candidate in "$TMP"/*/install.sh "$TMP"/*/deploy/install.sh; do
        if [ -f "$candidate" ]; then
            INSTALL_SH=$candidate
            break
        fi
    done
    [ -n "$INSTALL_SH" ] || fail "no install.sh in archive $SRC"
    DEPLOY=$(dirname "$INSTALL_SH")

    for b in $BINARIES; do
        for _nt in ${NEVER_TOUCH:-}; do
            case "$b" in *$_nt*) fail "refusing to stage protected binary: $b ($_nt)" ;; esac
        done
        candidate="$DEPLOY/aarch64-unknown-linux-gnu/release/$b"
        if [ -f "$candidate" ]; then
            found=$candidate
        else
            found=$(find "$TMP" -type f -name "$b" | head -n 1)
        fi
        [ -n "$found" ] || fail "no $b in archive $SRC"
        cp "$found" "$STAGE/$b"
    done
fi

# Only the manifest-owned deploy files go to the device; the cross-compiled
# release directory stays on the host.
cp -R "$DEPLOY/etc/init.d/." "$STAGE/init.d/"
cp "$DEPLOY/etc/dnsmasq.conf" "$STAGE/"
cp "$DEPLOY/etc/pulse/system.pa" "$STAGE/"
cp "$DEPLOY/etc/$EXAMPLE_CONFIG" "$STAGE/$EXAMPLE_CONFIG"
for f in install.sh uninstall.sh files.manifest; do
    cp "$DEPLOY/$f" "$STAGE/$f"
done

# Final guard: nothing protected may ever reach the device stage.
for _nt in ${NEVER_TOUCH:-}; do
    if [ -n "$(find "$STAGE" -type f -name "*$_nt*" -print | head -n 1)" ]; then
        fail "protected file ($_nt) found in stage — aborting"
    fi
done

echo "== pushing to device =="
# `adb push DIR EXISTING_DIR` nests DIR inside EXISTING_DIR instead of
# replacing its contents. The installer would then run the previous deploy's
# stale binaries from the top level. Clear the device stage first so one push
# always means one exact release.
adb shell "rm -rf /tmp/capsula-install"
adb push "$STAGE" /tmp/capsula-install
echo "== running installer =="
adb shell "sh /tmp/capsula-install/install.sh /tmp/capsula-install"
echo "== verifying =="
adb shell "capsulad --version && capsulad ledctl status || true"
