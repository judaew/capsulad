#!/bin/sh
# Pull stock Capsula assets from a connected device over adb.
#
# Usage:
#   deploy/pull-fixtures.sh [adb-serial]
#
# Destination is tests/fixtures/device-data/, which is gitignored. Synthetic
# fixtures (generated.* and als*/) are tracked and are never touched here.
set -e

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DEST="$ROOT/tests/fixtures/device-data"
REMOTE=/usr/share/voice-agent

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

# Local names stay stable: tests refer to them directly. No chmod is needed
# because device-data/ is ignored and never compared by git.
pull() {
    local_path=$1
    remote_path=$2
    printf 'pull %-32s <- %s\n' "$local_path" "$remote_path"
    $ADB pull "$remote_path" "$DEST/$local_path" >/dev/null
}

pull 13_volume_touch.flac "$REMOTE/13_volume_touch.flac"
pull SPKR_27.opus "$REMOTE/SPKR_27.opus"
pull call_connected_070518_01.mp3 "$REMOTE/call_connected_070518_01.mp3"
pull volume.json "$REMOTE/led/volume.json"
pull BT_waiting.json "$REMOTE/led/BT_waiting.json"
pull pause_track.json "$REMOTE/led/pause_track.json"

echo "stock fixtures refreshed in $DEST"
