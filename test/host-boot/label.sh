#!/usr/bin/bash
# Runs as init with selinux=0: give the disk its SELinux labels, then power off.
mount -o remount,rw /
setfiles -F /etc/selinux/targeted/contexts/files/file_contexts / > /dev/ttyS0 2>&1
echo "setfiles exit $?" > /dev/ttyS1
getfattr -h -n security.selinux --only-values /usr/bin/crosvm /usr/lib/systemd/systemd > /dev/ttyS1 2>&1
sync; mount -o remount,ro /; sleep 1
echo o > /proc/sysrq-trigger; sleep 10
