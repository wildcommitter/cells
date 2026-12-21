#!/usr/bin/env bash
# foot -> [wayland-proxy-virtwl] -> cells-wlproxy -> headless Sway, all in a private runtime directory.
# Needs sway, swaymsg, wtype, wl-copy, wl-paste, python3, foot, jq, wayland-info, wayland-proxy-virtwl and cells-wlproxy in PATH. Takes seconds.
set -u
X=$(mktemp -d /tmp/wl.XXXXXX); export XDG_RUNTIME_DIR=$X; unset DISPLAY WAYLAND_DISPLAY
trap 'kill $(jobs -p) 2>/dev/null; wait; rm -rf "$X"' EXIT
fail=0; check() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fail=1; fi; }
echo 'xwayland disable' > "$X/conf"
WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway -c "$X/conf" > "$X/sway.log" 2>&1 &
wait_for() { for _ in $(seq 50); do [ -S "$1" ] && return; sleep 0.1; done; echo "FAIL no socket $1"; exit 1; }
wait_for "$X/wayland-1"
cells-wlproxy "$X/work" "$X/wayland-1" work "$X/clip" 2> "$X/proxy.log" &
wait_for "$X/work"
window() { # first window's title and app_id
  for _ in $(seq 40); do
    w=$(swaymsg -s "$X"/sway-ipc.*.sock -t get_tree | jq -r 'first(.. | objects | select(.app_id? != null) | "\(.name)|\(.app_id)") // empty')
    [ -n "$w" ] && break; sleep 0.1
  done; echo "$w"
}
term=(foot --app-id=foot --title='[personal] bank' sh -c 'sleep 1.5')
WAYLAND_DISPLAY=$X/work "${term[@]}" 2>/dev/null & t=$!
check "direct client is labelled" "$(window)" "[work] [personal] bank|cells.work.foot"; wait $t
WAYLAND_DISPLAY=$X/work wayland-proxy-virtwl --wayland-display="$X/guest" -- env WAYLAND_DISPLAY="$X/guest" "${term[@]}" 2>/dev/null & t=$!
check "client behind the guest proxy is labelled" "$(window)" "[work] [personal] bank|cells.work.foot"; kill $t; wait $t
globals=$(WAYLAND_DISPLAY=$X/work wayland-info | grep -oE "interface: '[^']+'" | cut -d"'" -f2 | sort)
check "only allowed globals" "$(grep -vxE 'wl_(compositor|subcompositor|shm|output|seat|data_device_manager)|xdg_wm_base|wp_viewporter|wp_fractional_scale_manager_v1|wp_cursor_shape_manager_v1|zxdg_decoration_manager_v1' <<< "$globals")" ""
check "globals are present" "$(grep -cxE 'wl_compositor|wl_shm|xdg_wm_base' <<< "$globals")" 3
# Clipboard. A virtual keyboard gives the headless seat a focus.
WAYLAND_DISPLAY=$X/wayland-1 wtype -s 20000 & sleep 0.3
w() { WAYLAND_DISPLAY=$X/work timeout 5 "$@"; }
host() { WAYLAND_DISPLAY=$X/wayland-1 timeout 5 "$@"; }
clip() { python3 -Ic 'import socket,sys
s=socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(sys.argv[1]); s.sendall(sys.argv[2].encode()); s.shutdown(1)
d=b""
while (b:=s.recv(4096)): d+=b
print(d.decode().strip())' "$X/clip" "$1"; }
# As in a real qube: all programs behind one guest proxy.
WAYLAND_DISPLAY=$X/work wayland-proxy-virtwl --wayland-display="$X/guest2" -- sleep 60 2> "$X/guest.log" & guest=$!
wait_for "$X/guest2"
g() { WAYLAND_DISPLAY=$X/guest2 timeout 5 "$@"; }
WAYLAND_DISPLAY=$X/guest2 foot sh -c 'sleep 60' 2>/dev/null & sleep 0.7
printf 'via the guest proxy' | g wl-copy --foreground & sleep 0.7
check "copy and paste behind the guest proxy" "$(g wl-paste -n 2>&1)" "via the guest proxy"
check "secure copy from behind it" "$(clip g)" "via the guest proxy"
check "secure paste to behind it" "$(clip "pnew text") $(g wl-paste -n 2>&1)" "ok new text"
check "no errors in the guest proxy" "$(kill -0 $guest && grep ERROR "$X/guest.log")" ""
clip p > /dev/null; kill $guest # empty again for the checks below
printf 'from the host' | host wl-copy
check "the host's clipboard is invisible" "$(w wl-paste -n 2>&1 | grep -c 'from the host')" 0
printf 'inside' | w wl-copy --foreground & sleep 0.7
check "copy and paste inside the qube" "$(w wl-paste -n 2>&1)" inside
check "the host's clipboard is untouched" "$(host wl-paste -n)" "from the host"
check "secure copy takes the text out" "$(clip g)" inside
check "secure paste is accepted" "$(clip "pfrom another qube")" ok
check "and programs can paste it" "$(w wl-paste -n 2>&1)" "from another qube"
head -c 700000 /dev/zero | tr '\0' x > "$X/big"; w wl-copy --foreground < "$X/big" & sleep 1
check "long texts arrive whole" "$(clip g | wc -c)" 700001
for i in $(seq 40); do printf "$i" | host wl-copy; done
check "many host copies do no harm" "$(w wl-paste -n 2>&1 | wc -c)" 700000
check "no protocol errors" "$(grep -vE 'Broken pipe|reset by peer' "$X/proxy.log")" ""
exit $fail
