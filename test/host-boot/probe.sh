#!/usr/bin/bash
# Session side: same checks as the display spike, on the real image.
mkdir -p /tmp/out; exec >/tmp/out/probe.log 2>&1
T=/usr/share/cells-test/guest
id; ls -lZ /usr/bin/crosvm /dev/kvm /dev/dri/*; ls -ldZ /run/cells-empty
unshare -U true && echo "UNCONFINED-USERNS: ALLOWED" || echo "UNCONFINED-USERNS: DENIED"
# Compositor <- restricted socket <- cells-wlproxy <- crosvm <- guest
run_qube() {
  local dir=$XDG_RUNTIME_DIR
  /usr/bin/cells-wlproxy "$dir/cells-$1" "$dir/cells-$1.up" "$1" 2> /tmp/out/wlproxy-$1.log &
  for _ in $(seq 50); do [ -S "$dir/cells-$1" ] && break; sleep 0.1; done
  local base="console=ttyS0 root=/dev/vda1 rw panic=-1 net.ifnames=0" b64="base64 -w0" cred=systemd.set_credential_binary
  case $1 in
    work | personal)
      cp --reflink=auto --sparse=always /var/lib/cells/templates/fedora-minimal.raw /var/lib/cells/test/$1.img
      if [ $1 = work ]; then
        base+=" ip=10.137.1.10::10.137.1.1:255.255.255.0:work:eth0:off systemd.wants=probe.service"
        base+=" $cred=systemd.extra-unit.probe.service:$(printf '[Service]\nExecStart=/bin/bash /run/credentials/@system/probe\n' | $b64)"
        base+=" $cred=probe:$(grep -v '^#' $T/../work-probe.sh | $b64)"
      else # listens, so that work failing to connect means something
        base+=" ip=10.137.1.11::10.137.1.1:255.255.255.0:personal:eth0:off systemd.wants=listen.socket"
        base+=" $cred=systemd.extra-unit.listen.socket:$(printf '[Socket]\nListenStream=7777\nAccept=yes\n' | $b64)"
        base+=" $cred=systemd.extra-unit.listen@.service:$(printf '[Service]\nExecStart=/bin/true\n' | $b64)"
      fi
      guest=(--net tap-name=ct-$1,mac=02:ce:11:01:00:0$([ $1 = work ] && echo a || echo b) --block path=/var/lib/cells/test/$1.img -p "$base" /usr/lib/cells/kernels/app) ;;
    liar) # the spike guest, which calls itself [work]
      guest=(--block path=$T/store.img,ro=true --initrd $T/initrd -p "console=ttyS0 rdinit=/init panic=-1" $T/bzImage) ;;
  esac
  exec /usr/bin/crosvm run $(cat /usr/share/cells-test/crosvm-args) --pivot-root /run/cells-empty \
    --nested mode=$2 --cpus 2 --mem 1024 --gpu=backend=virglrenderer,context-types=cross-domain \
    --wayland-sock "$dir/cells-$1" \
    --serial type=file,path=/tmp/out/l2-$1.log,hardware=serial,num=1,console=true "${guest[@]}"
}
export -f run_qube; export T
start() { /usr/bin/cells-wlctx "$XDG_RUNTIME_DIR/cells-$1.up" "$1" bash -c 'run_qube "$@"' _ "$1" "$2" > /tmp/out/crosvm-$1.log 2>&1 & }
windows() { niri msg --json windows | tee /tmp/out/windows.json | grep -oE '"app_id":"cells\.(work|personal|liar)\.foot"' | sort -u | wc -l; }
start work off; start personal off; start liar on
for i in $(seq 25); do [ "$(windows)" = 3 ] && break; [ $i -lt 5 ] || pgrep -x crosvm >/dev/null || break; sleep 1; done
echo "WINDOWS: $(windows)/3 after $i s"
ps -eo label,pid,ppid,comm | grep -E 'crosvm|pcivirtio|xhci'
for p in $(pgrep -x crosvm); do for c in $(pgrep -P $p); do grep -h Seccomp: /proc/$c/status; done; done | sort | uniq -c
jq -r '.[] | "WINDOW: \(.title) | \(.app_id)"' /tmp/out/windows.json
net() { grep -a "$1" /tmp/out/l2-work.log | tail -1 | tr -d '\r'; }
for i in $(seq 25); do [ -n "$(net 'NET up=')" ] && break; sleep 1; done
echo "WORK $(net 'NET dns=')"; echo "WORK $(net 'NET up=')"
echo "POLICY: $(printf 'ip saddr 10.137.1.10 ip daddr 1.1.1.1 drop\n' | python3 -Ic 'import socket,sys
s=socket.socket(socket.AF_VSOCK); s.settimeout(5); s.connect((1001,5000)); s.sendall(sys.stdin.buffer.read()); s.shutdown(1); print(s.recv(99).decode().strip())' 2>&1 | tail -1)"
sleep 5; echo "WORK blocked $(net 'NET up=')"
niri msg action screenshot-screen --path /tmp/out/screen.png -d false; sleep 2
touch /tmp/out/done
