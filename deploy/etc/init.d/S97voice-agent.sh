#!/bin/sh

# voice-agent disabled;
# reused as boot hook for capsulad (overlay shadow)

BASE=/etc/init.d/S97capsulad.sh

sleep 5

case "$1" in
  start)
    # rcS already runs this after S30dbus / S50pulseaudio / S60bluetooth
    if [ -x "$BASE" ]; then
        "$BASE" start
    fi
    ;;
  stop)
    [ -x "$BASE" ] && "$BASE" stop
    ;;
esac

exit 0
