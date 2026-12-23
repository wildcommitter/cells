#!/bin/sh
# dracut pre-pivot hook (sourced: no exit). The root file system is mounted at /sysroot; see module-setup.sh.
# A failure here only leaves the controllers to usb-claim after boot, as before.
if [ -e /sysroot/etc/cells/sys-usb.conf ]; then
  /usr/libexec/cells/usb-claim --stub /sysroot 2>&1 | while read -r line; do echo "$line" > /dev/kmsg; done
fi
