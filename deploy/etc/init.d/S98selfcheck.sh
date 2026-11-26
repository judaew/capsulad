#!/bin/sh

logger -t devk-selfcheck "S98 override executed"

if [ -x /usr/bin/rkboot_control ]; then
    /usr/bin/rkboot_control now
elif command -v boot-control >/dev/null 2>&1; then
    boot-control set-bootable now
fi

exit 0
