#!/bin/sh
# Copy the converted Marusia wake-word model and its initial state from a
# connected speaker into the local test fixture directory.
#
# Usage:
#   deploy/pull-wakeword.sh [adb-serial]
#
# kws.onnx/kws_state.npz are produced once by
# deploy/prepare-marusia-wakeword.sh, not by this script. They are derived from
# proprietary vendor data: never commit or package them. Destination is
# tests/fixtures/device-data/wakeword/, which is gitignored.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DEST="$ROOT/tests/fixtures/device-data/wakeword"
REMOTE=/data/capsula/wakeword

if [ $# -gt 1 ]; then
    echo "usage: $0 [adb-serial]" >&2
    exit 2
fi
if [ $# -eq 1 ] && [ -n "$1" ]; then
    ADB="adb -s $1"
else
    ADB=adb
fi

$ADB get-state >/dev/null || {
    echo "no adb device connected" >&2
    exit 1
}

mkdir -p "$DEST"
for f in kws.onnx kws_state.npz; do
    printf 'pull %-56s <- %s\n' "$DEST/$f" "$REMOTE/$f"
    $ADB pull "$REMOTE/$f" "$DEST/$f" >/dev/null
    [ -s "$DEST/$f" ] || {
        echo "empty file after pull: $DEST/$f" >&2
        exit 1
    }
done

sha256sum "$DEST/kws.onnx" "$DEST/kws_state.npz"
echo "wake-word model refreshed in $DEST"
