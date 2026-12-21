#!/usr/bin/bash
# Session side: same checks as the display spike, on the real image.
mkdir -p /tmp/out; exec >/tmp/out/probe.log 2>&1
T=/usr/share/cells-test/guest
id; ls -lZ /usr/bin/crosvm /dev/kvm /dev/dri/*; ls -ldZ /run/cells-empty
unshare -U true && echo "UNCONFINED-USERNS: ALLOWED" || echo "UNCONFINED-USERNS: DENIED"
start() {
  /usr/bin/cells-wlctx "$XDG_RUNTIME_DIR/cells-$1" "$1" /usr/bin/crosvm run $(cat /usr/share/cells-test/crosvm-args) --pivot-root /run/cells-empty \
    --nested mode=$2 --cpus 2 --mem 1024 --gpu=backend=virglrenderer,context-types=cross-domain \
    --wayland-sock "$XDG_RUNTIME_DIR/cells-$1" --block path=$T/store.img,ro=true \
    --serial type=file,path=/tmp/out/l2-$1.log,hardware=serial,num=1,console=true \
    --initrd $T/initrd -p "console=ttyS0 rdinit=/init panic=-1" $T/bzImage > /tmp/out/crosvm-$1.log 2>&1 &
}
windows() { niri msg --json windows | tee /tmp/out/windows.json | grep -o '"title":"\[work\] terminal"' | wc -l; }
start off off; start on on
for i in $(seq 25); do [ "$(windows)" = 2 ] && break; pgrep -x crosvm >/dev/null || break; sleep 1; done
echo "WINDOWS: $(windows)/2 after $i s"
ps -eo label,pid,ppid,comm | grep -E 'crosvm|pcivirtio|xhci'
for p in $(pgrep -x crosvm); do for c in $(pgrep -P $p); do grep -h Seccomp: /proc/$c/status; done; done | sort | uniq -c
niri msg action screenshot-screen --path /tmp/out/screen.png -d false; sleep 2
touch /tmp/out/done
