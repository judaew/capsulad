#!/bin/sh
# BusyBox SysV init for capsulad (spec 18.1).
# Runs AFTER S30dbus / S50pulseaudio / S60bluetooth (verified in rootfs audit).
# It is upper-only, so the overlay shadow of S97voice-agent.sh starts it
# explicitly after rcS pivots into the overlay root.
# Never restarts dbus-daemon / pulseaudio / bluetoothd. Since 2026-11-23 the
# daemon itself owns the A2DP AAC transport; there is no loopback helper.

DAEMON=/usr/bin/capsulad
PIDFILE=/var/run/capsulad.pid
LOGFILE=/tmp/capsulad.log

pid_is_running() {
    check_pid="$1"
    [ -n "$check_pid" ] && kill -0 "$check_pid" 2>/dev/null
}

start() {
    if [ ! -x "$DAEMON" ]; then
        echo "capsulad: $DAEMON not present"
        return 1
    fi
    if [ -f "$PIDFILE" ] && pid_is_running "$(cat "$PIDFILE")"; then
        echo "capsulad already running (pid $(cat "$PIDFILE"))"
        return 0
    fi

    printf "Starting capsulad: "
    # BusyBox start-stop-daemon exists, but plain sh + pidfile keeps this
    # script free of applet assumptions (flock is NOT in this busybox).
    nohup "$DAEMON" >>"$LOGFILE" 2>&1 </dev/null &
    echo $! > "$PIDFILE"
    sleep 1
    if pid_is_running "$(cat "$PIDFILE")"; then
        echo "OK (pid $(cat "$PIDFILE"), log $LOGFILE)"
        return 0
    fi
    rm -f "$PIDFILE"
    echo "FAILED (see $LOGFILE)"
    return 1
}

stop() {
    printf "Stopping capsulad: "
    if [ ! -f "$PIDFILE" ]; then
        # Fall back to pgrep (multi-call busybox binary present in rootfs).
        pids=$(pgrep -x capsulad 2>/dev/null)
        if [ -z "$pids" ]; then
            echo "not running"
            return 0
        fi
    else
        pids=$(cat "$PIDFILE")
    fi
    # SIGTERM, wait for graceful shutdown, then SIGKILL as last resort.
    for pid in $pids; do
        [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null
    done
    waited=0
    while [ $waited -lt 10 ]; do
        alive=0
        for pid in $pids; do
            kill -0 "$pid" 2>/dev/null && alive=1
        done
        [ $alive -eq 0 ] && break
        sleep 1
        waited=$((waited + 1))
    done
    for pid in $pids; do
        kill -0 "$pid" 2>/dev/null && kill -KILL "$pid" 2>/dev/null
    done
    rm -f "$PIDFILE"
    echo "OK"
}

status() {
    if [ -f "$PIDFILE" ] && pid_is_running "$(cat "$PIDFILE")"; then
        echo "capsulad: running (pid $(cat "$PIDFILE"))"
        return 0
    fi
    pid=$(pgrep -x capsulad 2>/dev/null | head -n 1)
    if [ -n "$pid" ]; then
        echo "capsulad: running without pidfile (pid $pid)"
        return 0
    fi
    echo "capsulad: stopped"
    return 3
}

case "$1" in
    start)   start ;;
    stop)    stop ;;
    restart) stop; start ;;
    status)  status ;;
    *) echo "Usage: $0 {start|stop|restart|status}"; exit 1 ;;
esac
