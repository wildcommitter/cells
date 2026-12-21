#!/usr/bin/env bash
# foot -> [wayland-proxy-virtwl] -> cells-wlproxy -> headless Sway, all in a private runtime directory.
# Needs sway, swaymsg, foot, jq, wayland-info, wayland-proxy-virtwl and cells-wlproxy in PATH. Takes seconds.
set -u
X=$(mktemp -d /tmp/wl.XXXXXX); export XDG_RUNTIME_DIR=$X; unset DISPLAY WAYLAND_DISPLAY
trap 'kill $(jobs -p) 2>/dev/null; wait; rm -rf "$X"' EXIT
fail=0; check() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fail=1; fi; }
echo 'xwayland disable' > "$X/conf"
WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway -c "$X/conf" > "$X/sway.log" 2>&1 &
wait_for() { for _ in $(seq 50); do [ -S "$1" ] && return; sleep 0.1; done; echo "FAIL no socket $1"; exit 1; }
wait_for "$X/wayland-1"
cells-wlproxy "$X/work" "$X/wayland-1" work 2> "$X/proxy.log" &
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
check "no protocol errors" "$(grep -vE 'Broken pipe|reset by peer' "$X/proxy.log")" ""
exit $fail
