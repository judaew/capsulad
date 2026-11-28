#!/bin/sh
# Regenerate deploy/etc/capsulad-example.conf from capsulad defaults.
# Environment is sanitized so local config/env cannot leak into the example.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
OUT="$ROOT/deploy/etc/capsulad-example.conf"
TMP=$(mktemp "${TMPDIR:-/tmp}/capsulad-example.XXXXXX")
trap 'rm -f "$TMP"' EXIT HUP INT TERM

{
    cat <<'EOF'
# Example capsulad config with default values.
# Generated from `capsulad --dump-config`; edit a copy, not this file.
# On device: /data/capsula/config/capsulad-example.conf -> copy to capsulad.conf.

EOF
    (
        unset CAPSULA_CONFIG_FILE CAPSULA_LOG CAPSULA_GAMMA \
            CAPSULA_BT_AUTO_POWER CAPSULA_LED_DRY
        CAPSULA_CONFIG_FILE=/dev/null
        export CAPSULA_CONFIG_FILE
        cd "$ROOT"
        cargo run -q --bin capsulad -- --dump-config
    )
} >"$TMP"

mv "$TMP" "$OUT"
trap - EXIT HUP INT TERM
echo "regenerated $OUT"
