#!/usr/bin/env python3
# Presses and releases Shift every two seconds through QEMU's QMP socket, until QEMU goes away. QEMU gives keys to
# the keyboard registered last: the USB one on sys-usb's controller (run.sh). export.sh checks that the presses reach
# the host's virtual keyboard. QEMU's answers go to stderr (run.sh keeps them in inject.log).
import json, socket, sys, time
path = sys.argv[1]
for _ in range(120):
    try:
        s = socket.socket(socket.AF_UNIX); s.connect(path); break
    except OSError:
        time.sleep(1)
else:
    sys.exit(0)
f = s.makefile("rw")
f.readline()
def qmp(cmd, args=None):
    f.write(json.dumps({"execute": cmd, **({"arguments": args} if args else {})}) + "\n"); f.flush()
    while "return" not in (line := json.loads(f.readline() or '{"return": 0}')) and "error" not in line:
        pass
    if "error" in line:
        print(cmd, line["error"], file=sys.stderr, flush=True)
qmp("qmp_capabilities")
key = lambda down: {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": "shift"}}}
try:
    while True:
        for down in (True, False):
            qmp("input-send-event", {"events": [key(down)]})
        time.sleep(2)
except (OSError, ValueError):
    pass
