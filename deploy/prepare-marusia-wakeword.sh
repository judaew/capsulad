#!/bin/sh
# One-time helper: convert the factory Marusia wake model from a connected
# Capsula speaker into kws.onnx and kws_state.npz for capsulad.
#
# The model is proprietary vendor data. This script pulls it only from your own
# device and writes converted files locally; it does not upload or commit them.
#
# Usage:
#   CONVERTER_DIR=/path/to/converter deploy/prepare-marusia-wakeword.sh [output-dir]
#   ADB_SERIAL=<serial> CONVERTER_DIR=... deploy/prepare-marusia-wakeword.sh [output-dir]
#
# Converter scripts default to deploy/wakeword/ (vendored in this repo).
# Override with CONVERTER_DIR if needed.
# Requirements: adb, python3, numpy, tflite, onnx.
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
OUT=${1:-"$ROOT/dist/wakeword"}
fail() { echo "prepare-marusia-wakeword: $*" >&2; exit 1; }

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
DEFAULT_CONVERTER_DIR="$SCRIPT_DIR/wakeword"
CONVERTER_DIR=${CONVERTER_DIR:-$DEFAULT_CONVERTER_DIR}

adb_cmd() {
  if [ -n "${ADB_SERIAL:-}" ]; then
    adb -s "$ADB_SERIAL" "$@"
  else
    adb "$@"
  fi
}

command -v adb >/dev/null 2>&1 || fail "adb not found"
command -v python3 >/dev/null 2>&1 || fail "python3 not found"
[ -d "$CONVERTER_DIR" ] || fail "converter dir not found: $CONVERTER_DIR"

TMP=$(mktemp -d)
cleanup() { rm -rf "$TMP"; }
trap cleanup EXIT HUP INT TERM

mkdir -p "$OUT"
MODEL_BIN="$TMP/model.bin"

echo "== pulling factory model from device =="
adb_cmd get-state >/dev/null 2>&1 || fail "no adb device connected"
adb_cmd pull /usr/share/voice-agent/model.bin "$MODEL_BIN" >/dev/null \
  || fail "cannot pull /usr/share/voice-agent/model.bin"

EXPORT="$CONVERTER_DIR/tflite_export.py"
TO_ONNX="$CONVERTER_DIR/tflite_to_onnx.py"
[ -f "$EXPORT" ] || fail "missing $EXPORT"
[ -f "$TO_ONNX" ] || fail "missing $TO_ONNX"

echo "== converting model =="
python3 "$EXPORT" "$MODEL_BIN" "$TMP/marusia" \
  || fail "tflite_export.py failed; check converter dependencies"
python3 "$TO_ONNX" "$TMP/marusia" "$TMP/marusia/kws.onnx" \
  || fail "tflite_to_onnx.py failed; check converter dependencies"

[ -f "$TMP/marusia/kws.onnx" ] || fail "conversion did not produce kws.onnx"
[ -f "$TMP/marusia/kws_state.npz" ] || fail "conversion did not produce kws_state.npz"

cp "$TMP/marusia/kws.onnx" "$OUT/kws.onnx"
cp "$TMP/marusia/kws_state.npz" "$OUT/kws_state.npz"

echo "== done =="
echo "Created:"
echo "  $OUT/kws.onnx"
echo "  $OUT/kws_state.npz"
echo
echo "Push to device:"
echo "  adb shell 'mkdir -p /data/capsula/wakeword'"
echo "  adb push '$OUT/kws.onnx' /data/capsula/wakeword/"
echo "  adb push '$OUT/kws_state.npz' /data/capsula/wakeword/"
