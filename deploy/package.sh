#!/bin/sh
# Package builder. Run on Linux (GNU tar --transform).
#
# Usage:
#   deploy/package.sh src
#   deploy/package.sh release [release-dir]
#
# Archives are written to dist/.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"
. "$ROOT/deploy/files.manifest"

VERSION=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')
DIST="$ROOT/dist"
mkdir -p "$DIST"

fail() { echo "package FAILED: $1" >&2; exit 1; }

usage() {
    echo "usage: $0 src | release [release-dir]" >&2
    exit 2
}

package_src() {
    OUT="$DIST/capsulad-$VERSION.tar.gz"

    # The example config must never be a hand-edited snapshot: regenerate it from
    # the daemon's current defaults before every source package.
    ./deploy/generate-example-config.sh

    # Stock fixtures pulled from a device are local-only and must never ship in
    # the public source archive. They are refreshed with deploy/pull-fixtures.sh.
    tar -czf "$OUT" \
        --exclude='target' \
        --exclude='dist' \
        --exclude='.git' \
        --exclude='.direnv' \
        --exclude='*.tar.gz' \
        --exclude='*.zip' \
        --exclude='tests/fixtures/device-data' \
        --transform "s,^,capsulad-$VERSION/," \
        Cargo.toml Cargo.lock rust-toolchain.toml \
        Justfile flake.nix flake.lock \
        src tests deploy docs \
        *.md LICENSE

    echo "== package contents =="
    tar -tzf "$OUT" | sort
    echo "== src files in archive: $(tar -tzf "$OUT" | grep -c "^capsulad-$VERSION/src/") =="

    missing=0
    for f in $(find src -type f); do
        tar -tzf "$OUT" | grep -qx "capsulad-$VERSION/$f" || { echo "MISSING: $f"; missing=1; }
    done
    [ "$missing" -eq 0 ] && echo "src/ complete" || fail "src/ INCOMPLETE"
    if tar -tzf "$OUT" | grep -q 'tests/fixtures/device-data/'; then
        fail "stock fixture leaked into source archive"
    fi
    echo "stock fixtures excluded"
    echo "created $OUT"
}

package_release() {
    PREFIX="capsulad-$VERSION-aarch64-release"
    OUT="$DIST/$PREFIX.tar.gz"

    if [ $# -gt 1 ]; then
        usage
    fi
    if [ $# -eq 1 ]; then
        RELEASE_DIR=$1
    else
        RELEASE_DIR=
        for d in \
            "$ROOT/target/aarch64-unknown-linux-gnu.2.33/release" \
            "$ROOT/target/aarch64-unknown-linux-gnu/release"
        do
            if [ -d "$d" ]; then
                RELEASE_DIR=$d
                break
            fi
        done
    fi
    [ -n "$RELEASE_DIR" ] && [ -d "$RELEASE_DIR" ] || fail \
        "no cross-compiled release dir; run 'cargo-zigbuild build --release --target aarch64-unknown-linux-gnu.2.33' or pass the path"

    for b in $BINARIES; do
        [ -f "$RELEASE_DIR/$b" ] || fail "missing $RELEASE_DIR/$b"
    done
    for _nt in ${NEVER_TOUCH:-}; do
        if [ -n "$(find "$RELEASE_DIR" -name "*$_nt*" -print | head -n 1)" ]; then
            fail "protected file ($_nt) found in release dir — refusing to package"
        fi
    done

    # Keep the staged reference config in sync with the same daemon build.
    "$ROOT/deploy/generate-example-config.sh"

    TMP=$(mktemp -d)
    trap 'rm -rf "$TMP"' EXIT HUP INT TERM
    DEST="$TMP/$PREFIX"
    mkdir -p "$DEST/aarch64-unknown-linux-gnu/release"
    cp -R "$ROOT/deploy/." "$DEST/"
    for b in $BINARIES; do
        cp -f "$RELEASE_DIR/$b" "$DEST/aarch64-unknown-linux-gnu/release/$b"
    done

    tar -czf "$OUT" -C "$TMP" "$PREFIX"

    echo "== archive top level =="
    tar -tzf "$OUT" | sed -n "s|^$PREFIX/||p" | cut -d/ -f1 | grep -v '^$' | sort -u

    echo "== verifying =="
    for b in $BINARIES; do
        tar -tzf "$OUT" | grep -qx "$PREFIX/aarch64-unknown-linux-gnu/release/$b" \
            || fail "binary missing in archive: $b"
    done
    for f in install.sh uninstall.sh files.manifest \
             "etc/$EXAMPLE_CONFIG" etc/init.d/S97capsulad.sh etc/dnsmasq.conf \
             etc/pulse/system.pa
    do
        tar -tzf "$OUT" | grep -qx "$PREFIX/$f" || fail "deploy file missing in archive: $f"
    done
    EXTRA=$(tar -tzf "$OUT" | sed -n "s|^$PREFIX/aarch64-unknown-linux-gnu/release/||p" | grep -v '/$' | grep -v '^$' || true)
    if [ -n "$EXTRA" ]; then
        for f in $EXTRA; do
            ok=
            for b in $BINARIES; do
                [ "$f" = "$b" ] && ok=1 && break
            done
            [ -n "$ok" ] || fail "unexpected file in release archive: $f"
        done
    fi
    echo "deploy/ + release binaries complete"
    echo "created $OUT"
}

MODE=${1:-src}
case "$MODE" in
    src)
        [ $# -le 1 ] || usage
        package_src
        ;;
    release)
        shift
        package_release "$@"
        ;;
    -h|--help|help)
        usage
        ;;
    *)
        usage
        ;;
esac
