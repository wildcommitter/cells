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
  if [ "$1" = work ]; then # the real template on the cells guest kernel
    guest=(--block path=/var/lib/cells/work.img -p "console=ttyS0 root=/dev/vda1 rw panic=-1" $T/cells-kernel)
  else # the spike guest, which lies about its name
    guest=(--block path=$T/store.img,ro=true --initrd $T/initrd -p "console=ttyS0 rdinit=/init panic=-1" $T/bzImage)
  fi
  exec /usr/bin/crosvm run $(cat /usr/share/cells-test/crosvm-args) --pivot-root /run/cells-empty \
    --nested mode=$2 --cpus 2 --mem 1024 --gpu=backend=virglrenderer,context-types=cross-domain \
    --wayland-sock "$dir/cells-$1" \
    --serial type=file,path=/tmp/out/l2-$1.log,hardware=serial,num=1,console=true "${guest[@]}"
}
export -f run_qube; export T
start() { /usr/bin/cells-wlctx "$XDG_RUNTIME_DIR/cells-$1.up" "$1" bash -c 'run_qube "$@"' _ "$1" "$2" > /tmp/out/crosvm-$1.log 2>&1 & }
windows() { niri msg --json windows | tee /tmp/out/windows.json | grep -oE '"app_id":"cells\.(work|personal)\.foot"' | sort -u | wc -l; }
# Both guests call themselves [work]; only the host label counts.
start work off; start personal on
for i in $(seq 25); do [ "$(windows)" = 2 ] && break; [ $i -lt 5 ] || pgrep -x crosvm >/dev/null || break; sleep 1; done
echo "WINDOWS: $(windows)/2 after $i s"
ps -eo label,pid,ppid,comm | grep -E 'crosvm|pcivirtio|xhci'
for p in $(pgrep -x crosvm); do for c in $(pgrep -P $p); do grep -h Seccomp: /proc/$c/status; done; done | sort | uniq -c
jq -r '.[] | "WINDOW: \(.title) | \(.app_id)"' /tmp/out/windows.json
niri msg action screenshot-screen --path /tmp/out/screen.png -d false; sleep 2
touch /tmp/out/done
