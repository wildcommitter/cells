# Runs inside the work qube. One line per second, so rule changes show up as they happen.
# Reopen the console every time: the login prompt hangs up whoever holds it open.
say() { echo "NET $*" > /dev/ttyS0; }
t() { timeout 2 bash -c "exec 3<>/dev/tcp/$1/$2" 2>/dev/null && echo yes || echo no; }
until [ "$(t 1.1.1.1 443)" = yes ] || [ $((n++)) -gt 12 ]; do sleep 0.5; done
say "dns=$(getent ahostsv4 example.com >/dev/null && echo yes || echo no) sysnet53=$(t 10.137.0.1 53) firewall22=$(t 10.137.1.1 22) personal=$(t 10.137.1.11 7777) self=$(t 127.0.0.1 7777)"
while :; do say "up=$(cut -d. -f1 /proc/uptime) a=$(t 1.1.1.1 443) b=$(t 1.0.0.1 443)"; sleep 1; done
