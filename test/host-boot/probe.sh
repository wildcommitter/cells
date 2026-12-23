#!/usr/bin/bash
# Session side: uses the system the way its owner would, through cellctl. One line per check.
mkdir -p /tmp/out; exec >/tmp/out/probe.log 2>&1
is() { if [[ $2 == $3 ]]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fi; }
run() { timeout 45 cellctl run "$@" 2>&1; }
state() { cellctl list | awk -v n="$1" '$1 == n {print $2}'; }
app() { niri msg --json windows | jq -r --arg q "$1" '.[] | select(.app_id | startswith("cells.\($q).")) | "\(.title)|\(.app_id)"'; }
bar() { niri msg --json layers | jq -r '.[].namespace' | grep -c swaynag; }
# On first boot cellsd starts once the templates are unpacked; the session joins it by itself.
for _ in $(seq 180); do cellctl list > /dev/null 2>&1 && break; sleep 1; done; sleep 3
is "first boot unpacked the templates" "$(ls /var/lib/cells/templates | tr '\n' ' ')" "debian-minimal.raw fedora-dvm.raw fedora-minimal.raw fedora-work.raw sys-bridge.raw sys-firewall.raw sys-net.raw sys-usb.raw "
is "and defined the standard qubes, keeping the test's own work" "$(ls /etc/cells/qubes.d | grep -c default-dvm) $(grep -c fedora-work /etc/cells/qubes.d/work.toml)" "1 1"
is "programs cannot make user namespaces" "$(unshare -U true 2>&1 && echo yes || echo no)" "*no"
for _ in $(seq 100); do cellctl list > /dev/null 2>&1 && break; sleep 0.1; done
s=$(date +%s%N); is "a command runs in work, which starts by itself" "$(run work 'uname -n; id -un')" $'work\nuser'
echo "     work answered after $((($(date +%s%N) - s) / 1000000)) ms"
owner() { stat -c %U "$1"; }
is "each qube's files and VMM belong to its own host user" "$(owner /var/lib/cells/private/work.img) $(owner /var/lib/cells/run/work.img) $(owner /run/cells/windows/work) $(ps -o user= -C crosvm | sort -u | tr '\n' ' ')" "cells-q10 cells-q10 cells-wl10 cells cells-q10 "
is "and nobody else can read them" "$(stat -c %a /var/lib/cells/private/work.img) $(stat -c '%a %G' /run/cells/windows/work)" "600 660 cells-q10"
level() { ps -o label= -p "$(pgrep -o -u "$1" -x crosvm)"; }
is "work's VMM runs in its own SELinux category" "$(level cells-q10)" "system_u:system_r:cells_crosvm_t:s0:c10"
is "and so do its disks and window socket" "$(stat -c %C /var/lib/cells/private/work.img /var/lib/cells/run/work.img /run/cells/windows/work | cut -d: -f3- | tr '\n' ' ')" "cells_image_t:s0:c10 cells_image_t:s0:c10 cells_window_t:s0:c10 "
is "list shows it" "$(state work) $(state vault)" "running stopped"
run work 'setsid foot --title="[vault] fake" >/dev/null 2>&1 &'; for _ in $(seq 50); do [ -n "$(app work)" ] && break; sleep 0.1; done
is "its window carries the host's label" "$(app work)" "[[]work] [[]vault] fake|cells.work.foot"
is "work is online" "$(run work 'for i in 1 2 3 4 5 6 7 8; do getent ahostsv4 example.com >/dev/null && echo yes && break; sleep 1; done')" yes
is "work's kernel has sound, and PipeWire runs in it" "$(run work 'test -e /proc/asound/version && echo alsa; pw-cli info 0 > /dev/null 2>&1 && echo pipewire' | tr '\n' ' ')" "alsa pipewire "
s=$(date +%s%N); is "a stopped qube starts on demand, without a network" "$(run vault 'ls /sys/class/net')" lo
echo "     vault started and answered in $((($(date +%s%N) - s) / 1000000)) ms"
is "VMX is hidden, and visible only where asked for" "$(run vault 'grep -cw vmx /proc/cpuinfo') $(run lab 'grep -qw vmx /proc/cpuinfo && [ -c /dev/kvm ] && echo yes')" "0 yes"
is "file copy, allowed" "$(run work 'mkdir -p d; echo hello > d/f; cells-agent copy personal d && echo sent') $(run personal 'cat Incoming/work-1/d/f')" "sent hello"
is "file copy, denied" "$(run personal 'cells-agent copy work Incoming; echo $?')" "*refused*1"
is "nothing arrived" "$(run work 'ls Incoming 2>/dev/null | wc -l')" 0
run work 'cells-agent copy vault d; echo $?' > /tmp/out/ask1 & p=$!; for _ in $(seq 50); do [ "$(bar)" = 1 ] && break; sleep 0.1; done
is "file copy, ask: the question appears" "$(bar) $(pgrep -a swaynag | grep -o 'Allow .*?')" "1 Allow cells.Filecopy from [[]work] to [[]vault]?"
pkill swaynag; wait $p; is "closing it means no" "$(< /tmp/out/ask1)" "*refused*1"
run work 'cells-agent copy vault d; echo $?' > /tmp/out/ask2 & p=$!; for _ in $(seq 50); do [ "$(bar)" = 1 ] && break; sleep 0.1; done
touch "$XDG_RUNTIME_DIR/cells-yes"; pkill swaynag; wait $p # what the Allow button does
is "Allow means yes" "$(< /tmp/out/ask2) $(run vault 'cat Incoming/work-1/d/f')" "0 hello"
is "a guest cannot use the host's shell service" "$(run work 'echo id | cells-agent call cells.Shell personal; echo $?')" "*refused*1"
# Files between the host and qubes (cellctl copy-to, copy-from), under policy: work allowed, vault refused.
printf 'from the host\n' > /tmp/out/to-work.txt
is "copy-to puts a host file into work's Incoming" "$(cellctl copy-to work /tmp/out/to-work.txt 2>&1 | head -1) $(run work 'cat Incoming/host-*/to-work.txt')" "sent to work*from the host"
run work 'printf "from work\n" > for-host.txt' > /dev/null
got=$(cellctl copy-from work for-host.txt 2>&1)
is "copy-from fetches a file of work, under a name the host made" "$got $(cat "$got" 2>&1) $(stat -c %a "$got" 2>&1)" "$HOME/QubeIncoming/work/for-host.txt from work 600"
is "and the policy refuses vault" "$(cellctl copy-from vault anything 2>&1)" "*refused by policy*"
is "the host names the copy from the path's last part, and never overwrites" "$(cellctl copy-from work ../user/for-host.txt 2>&1)" "$HOME/QubeIncoming/work/for-host.txt-2"
is "the host's call reaches only the shell service" "$(python3 -Ic 'import socket; s=socket.socket(socket.AF_UNIX); s.connect("/run/cells/control.sock"); s.sendall(b"call\twork\tcells.Filecopy\n"); print(s.recv(200).decode().strip())')" "error*unknown request*"
is "a disposable gets its own name" "$(run @dispvm:dvm 'uname -n; echo x > gone; ls')" $'disp200\ngone'
for _ in $(seq 60); do cellctl list | grep -q '^disp' || break; sleep 0.5; done
is "it is gone, and the next one starts empty" "$(cellctl list | grep -c '^disp') $(run @dispvm:dvm 'ls' | wc -l)" "0 0"
is "only marked qubes make disposables" "$(run @dispvm:work id)" "*not a disposable template*"
is "terminal codes from a qube are defused" "$(run work 'printf "\033[31mred"')" "_[[]31mred"
# Clipboard between qubes, without the key presses: niri runs these two commands for the shortcuts.
focus() { niri msg action focus-window --id "$(niri msg --json windows | jq -r --arg q "$1" 'first(.[] | select(.app_id == "cells.\($q).foot") | .id)')"; sleep 0.3; }
run personal 'setsid foot >/dev/null 2>&1 &'; for _ in $(seq 50); do [ -n "$(app personal)" ] && break; sleep 0.1; done
focus work; run work 'printf secret | setsid wl-copy --foreground >/dev/null 2>&1 &'; sleep 1
is "paste inside work" "$(run work 'timeout 5 wl-paste -n')" secret
focus personal; is "personal does not see it" "$(run personal 'timeout 5 wl-paste -n')" "Nothing is copied*"
focus personal; is "nothing to paste yet" "$(cellctl paste 2>&1)" "*nothing was copied*"
focus work; is "secure copy" "$(cellctl copy 2>&1)" ""
focus personal; is "secure paste" "$(cellctl paste 2>&1) $(run personal 'timeout 5 wl-paste -n')" " secret"
focus personal; is "only once" "$(cellctl paste 2>&1)" "*nothing was copied*"
# Open in a disposable: the viewer's window belongs to the disposable, and closing it ends the disposable.
run work 'printf "line one\n" > note.txt; setsid cells-agent open note.txt > open.log 2>&1 &'
for _ in $(seq 100); do [ -n "$(app 'disp[0-9]+')" ] && break; sleep 0.2; done
is "a file opens in a disposable" "$(niri msg --json windows | jq -r '.[] | select(.app_id | test("^cells\\.disp[0-9]+\\.")) | .title')" "[[]disp*]*"
niri msg action close-window --id "$(niri msg --json windows | jq -r 'first(.[] | select(.app_id | test("^cells\\.disp")) | .id)')"
for _ in $(seq 60); do cellctl list | grep -q '^disp' || break; sleep 0.5; done
is "closing it ends the disposable" "$(cellctl list | grep -c '^disp') $(run work 'cat note.txt')" "0 line one"
cellctl set work default_dispvm personal > /dev/null 2>&1
is "a qube's own disposable template must be one" "$(run work 'cells-agent open-url https://example.org 2>&1; echo $?')" "*refused*1"
cellctl set work default_dispvm '' > /dev/null 2>&1
is "only web addresses open" "$(run work 'cells-agent open-url file:///etc/shadow; echo $?')" "*only http*1"
is "a Debian qube runs" "$(run deb 'grep ^ID= /etc/os-release; id -un')" $'ID=debian\nuser'
run deb 'setsid foot >/dev/null 2>&1 &'; for _ in $(seq 50); do [ -n "$(app deb)" ] && break; sleep 0.1; done
is "and shows its window" "$(app deb)" "[[]deb] *|cells.deb.foot"
run work 'setsid cells-agent open-url https://example.com > url.log 2>&1 &'
for _ in $(seq 150); do niri msg --json windows | jq -e '.[] | select(.app_id | test("^cells\\.disp[0-9]+\\.firefox"))' > /dev/null && break; sleep 0.2; done
is "a link opens in Firefox in a disposable" "$(niri msg --json windows | jq -r '.[] | select(.app_id | test("^cells\\.disp[0-9]+\\.")) | .app_id' | sed 's/[0-9]\+/N/')" "cells.dispN.org.mozilla.firefox"
niri msg action close-window --id "$(niri msg --json windows | jq -r 'first(.[] | select(.app_id | test("^cells\\.disp")) | .id)')"
for _ in $(seq 60); do cellctl list | grep -q '^disp' || break; sleep 0.5; done
is "closing the browser ends that disposable" "$(cellctl list | grep -c '^disp')" 0
is "the window proxy runs in its own SELinux domain" "$(ps -o label= -C cells-wlproxy | cut -d: -f3 | sort -u)" "cells_wlproxy_t"
is "as a user of its own per qube, at its qube's category" "$(ps -eo user:20=,label=,args= | awk '$3 == "/usr/bin/cells-wlproxy" && ($6 == "work" || $6 == "personal") {split($2, l, ":"); print $1, l[4] ":" l[5]}' | sort | tr '\n' ' ')" "cells-wl10 s0:c10 cells-wl11 s0:c11 "
is "and under a seccomp filter" "$(awk '/^Seccomp:/ {print $2}' /proc/$(pgrep -o -x cells-wlproxy)/status)" "2"
is "sys-net and sys-usb run at categories of their own" "$(ps -eo label=,comm= | awk '$2 ~ /^cloud-hyper/ {print $1}' | cut -d: -f4- | sort | tr '
' ' ')" "s0:c4 s0:c5 "
is "network qubes' VMMs run under systemd's filters" "$(systemctl show -p MemoryDenyWriteExecute --value cells-sys@sys-firewall cells-sys@sys-net cells-sys@sys-usb | tr -s '\n' ' ')" "yes yes yes "
is "Cloud Hypervisor runs in its own SELinux domain" "$(ps -eo label=,comm= | awk '$2 ~ /^cloud-hyper/ {print $1}' | cut -d: -f3 | sort -u)" "cells_ch_t"
# Shared folders: personal shares read and write, vault read only, deb not at all (no rule).
run personal 'mkdir -p Shared; echo from-personal > Shared/note' > /dev/null; run vault 'mkdir -p Shared; echo from-vault > Shared/note' > /dev/null
# Audio (personal has audio = true): a playback-only card, played by a backend of its own into the desktop's PipeWire.
is "personal's sound card plays, and has no microphone" "$(run personal 'grep -c playback /proc/asound/pcm; grep -c capture /proc/asound/pcm' | tr '\n' ' ')" "1 0 "
is "its backend runs as a user of its own, at its category" "$(ps -eo user:20=,label=,args= | awk '$3 == "/usr/bin/vhost-device-sound" && $5 == "/run/cells/sound/q11.vhost" {split($2, l, ":"); print $1, l[3], l[4] ":" l[5]}')" "cells-snd11 cells_sound_t s0:c11"
# Wait for the qube's own PipeWire to have its output, then play ten seconds of noise there.
is "personal's PipeWire has an output" "$(run personal 'for i in $(seq 60); do pw-dump 2>/dev/null | grep -q "\"media.class\": \"Audio/Sink\"" && { echo yes; break; }; sleep 0.5; done')" "yes"
(run personal 'head -c 1920000 /dev/urandom | timeout 15 pw-cat -p --raw --rate 48000 --channels 2 --format s16 - 2>&1; echo "exit $?"' > /tmp/out/tone.txt 2>&1 &)
# The test desktop plays nothing else, so a running output stream in its graph is personal's.
playing() { pw-dump 2>/dev/null | python3 -Ic 'import json,sys
print(sum(1 for o in json.load(sys.stdin) if o.get("type") == "PipeWire:Interface:Node" and (o.get("info") or {}).get("props", {}).get("media.class") == "Stream/Output/Audio" and (o.get("info") or {}).get("state") == "running"))' 2>/dev/null || echo 0; }
for _ in $(seq 40); do [ "$(playing)" -gt 0 ] && break; sleep 0.25; done
is "a tone in personal reaches the desktop's PipeWire" "$([ "$(playing)" -gt 0 ] && echo yes)" "yes"
pw-dump > /tmp/out/pw-dump.json 2>&1
for _ in $(seq 60); do grep -q '^exit' /tmp/out/tone.txt 2>/dev/null && break; sleep 0.5; done
is "and the qube plays it without an error" "$(cat /tmp/out/tone.txt)" "exit 0"
is "a shared folder mounts and reads" "$(run work 'cells-agent mount personal 2>&1 >/dev/null; cat Shared/personal/note')" "*from-personal"
is "and writes back" "$(run work 'echo from-work > Shared/personal/reply') $(run personal 'cat Shared/reply')" " from-work"
is "a read-only share refuses writes in the storage qube" "$(run work 'cells-agent mount vault --read-only > /dev/null 2>&1; cat Shared/vault/note; (echo x > Shared/vault/new) 2>/dev/null && echo written; true') $(run vault 'ls Shared')" "from-vault note"
is "without a rule there is no share" "$(run work 'cells-agent mount deb 2>&1; echo $?')" "*refused*1"
is "no SSH daemon listens in a qube" "$(run personal 'ss -Hltn sport = :22 | wc -l; systemctl is-enabled sshd.service 2>&1')" $'0\nmasked'
run work 'fusermount3 -u Shared/personal; fusermount3 -u Shared/vault' > /dev/null
# Split SSH: the key stays in vault; work may use it after the question is answered.
run vault 'ssh-keygen -q -t ed25519 -N "" -C vault-key -f .ssh-key && setsid ssh-agent -a $XDG_RUNTIME_DIR/ssh-agent.sock > /dev/null && sleep 0.3 && SSH_AUTH_SOCK=$XDG_RUNTIME_DIR/ssh-agent.sock ssh-add -q .ssh-key 2>&1 && rm .ssh-key' > /dev/null
run work 'setsid cells-agent ssh-proxy vault > /dev/null 2>&1 &'; sleep 0.5
run work 'SSH_AUTH_SOCK=$XDG_RUNTIME_DIR/ssh-agent.sock ssh-add -l > ssh.out 2>&1 &' > /dev/null; for _ in $(seq 50); do [ "$(bar)" = 1 ] && break; sleep 0.1; done
is "using the key asks" "$(pgrep -a swaynag | grep -o 'Allow .*?')" "Allow cells.SshAgent from [[]work] to [[]vault]?"
touch "$XDG_RUNTIME_DIR/cells-yes"; pkill swaynag; sleep 1.5
is "and then works, without the key in work" "$(run work 'cat ssh.out; ls ~/.ssh* 2>/dev/null | wc -l')" "*vault-key (ED25519)*0"
run work 'echo keep > keep; echo x > /var/tmp/root' > /dev/null; is "stop" "$(timeout 60 cellctl stop work 2>&1) $(state work)" " stopped"
cellctl set work private_gb 12 > /dev/null 2>&1
is "home survives a restart, the root does not" "$(run work 'cat keep; ls /var/tmp/root 2>&1')" "keep*No such file*"
is "and its private volume grew while stopped" "$(run work 'df -BG --output=size /rw | tail -1 | tr -d " G"')" "1[12]"
# The shell and its launcher: every qube's programs, started in that qube; the host's own are hidden.
A=$HOME/.local/share/applications
for _ in $(seq 40); do ls "$A"/cells-work-* > /dev/null 2>&1 && break; sleep 0.5; done
is "the bar is up" "$(niri msg --json layers | jq -r '.[].namespace' | grep -c '^noctalia-bar')" "[1-9]*"
is "the launcher lists work's programs" "$(grep -h '^Name=\[work\]' "$A"/cells-work-*.desktop | sort | tr '\n' ' ')" "Name=[[]work] Firefox Name=[[]work] Foot Name=[[]work] Text Editor "
is "the Debian qube's too" "$(grep -lh '^Name=\[deb\]' "$A"/cells-deb-*.desktop | wc -l)" "[1-9]*"
# Two disposable templates here (default-dvm and dvm), so each entry names its template.
is "and a disposable for each program of each disposable template" "$(grep -h '^Name=\[dispvm' "$A"/cells-dispvm-*.desktop | grep Firefox | sort | tr '\n' ' ')" "Name=[[]dispvm default-dvm] Firefox Name=[[]dispvm dvm] Firefox "
is "host programs are hidden" "$(grep -c '^NoDisplay=true' "$A"/foot.desktop 2>&1)" "1"
is "entries carry the template's icons" "$(grep -h '^Icon=/usr/share/cells/apps/fedora-work/icons/' "$A"/cells-work-*.desktop | head -1 | cut -d/ -f1-6)" "Icon=/usr/share/cells/apps/fedora-work"
entry=$(grep -l '^Name=\[personal\] Foot' "$A"/cells-personal-*.desktop | head -1)
sh -c "$(sed -n 's/^Exec=//p' "$entry")" > /dev/null 2>&1 &
for _ in $(seq 150); do [ -n "$(app personal)" ] && break; sleep 0.2; done
is "a launcher entry starts the program in its qube" "$(app personal | cut -d'|' -f2)" "cells.personal.foot"
noctalia msg panel-toggle launcher > /dev/null 2>&1; sleep 2
niri msg action screenshot-screen --path /tmp/out/launcher.png > /dev/null 2>&1; sleep 1
noctalia msg panel-toggle launcher > /dev/null 2>&1
niri msg action close-window --id "$(niri msg --json windows | jq -r 'first(.[] | select(.app_id == "cells.personal.foot") | .id)')" > /dev/null 2>&1
timeout 60 cellctl stop personal > /dev/null 2>&1

# sys-usb: the test VM's USB controller belongs to it; the stick is lent to work over USB/IP and comes back.
usb() { cellctl usb list 2>&1 | awk -F'\t' '/HARDDRIVE/ {print $'"$1"'}'; }
for _ in $(seq 90); do [ -n "$(usb 1)" ] && break; sleep 1; done
# The input proxy (input.conf here: keyboard allow, mouse deny): sys-usb's keyboard becomes one on the desktop.
for _ in $(seq 60); do grep -q 'cells sys-usb keyboard' /proc/bus/input/devices && break; sleep 1; done
is "a keyboard on sys-usb's controller works on the desktop" "$(grep -c 'N: Name="cells sys-usb keyboard' /proc/bus/input/devices)" 1
is "and a refused mouse does not" "$(grep -c 'N: Name="cells sys-usb mouse' /proc/bus/input/devices)" 0
is "sys-usb lists the stick, lent to nobody" "$(usb 3) $(usb 4)" "*USB HARDDRIVE -"
is "the host itself never holds it" "$(cat /sys/bus/usb/devices/*/product 2>/dev/null | grep -c HARDDRIVE)" "0"
bus=$(usb 1)
is "it is lent to work" "$(cellctl usb attach "$bus" work 2>&1)$(usb 4)" "work"
for _ in $(seq 30); do [ "$(run work 'ls /sys/block | grep -c ^sd')" = 1 ] && break; sleep 1; done
is "work sees a USB disk" "$(run work 'cat /sys/bus/usb/devices/*/product 2>/dev/null; ls /sys/block | grep -c ^sd')" "*HARDDRIVE*1"
cellctl usb detach "$bus" > /dev/null 2>&1
for _ in $(seq 30); do [ "$(usb 4)" = - ] && break; sleep 1; done
is "detached, it is back in sys-usb and gone from work" "$(usb 4) $(run work 'ls /sys/block | grep -c ^sd')" "- 0"
is "and it can be lent again" "$(cellctl usb attach "$bus" personal 2>&1)$(usb 4)" "personal"
cellctl usb detach "$bus" > /dev/null 2>&1
is "the devices icon runs" "$(pgrep -cx cells-tray)" "1"
is "and no host applet from secureblue's autostart" "$(pgrep -c 'nm-applet|blueman|geoclue|bazaar|lxqt-policykit' 2>/dev/null)" "0"
busctl --user get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems > /tmp/out/tray-items 2>&1
niri msg action screenshot-screen --path /tmp/out/bar.png > /dev/null 2>&1; sleep 1

# A standalone qube: QEMU boots an installer ISO into the qube's own disk; its screen is a filtered window.
is "create a standalone qube" "$(cellctl create full --standalone --iso alpine-virt-3.25.1-x86_64.iso orange 2>&1)" "created full with id *"
is "it starts without an agent" "$(timeout 60 cellctl start full 2>&1)" ""
for _ in $(seq 100); do [ -n "$(app full)" ] && break; sleep 0.2; done
is "its screen is a labelled window" "$(app full | cut -d'|' -f2 | cut -d. -f1-2)" "cells.full"
is "QEMU runs as the qube's own user" "$(ps -o user= -C cells-full | sort -u)" "cells-q16"
is "QEMU runs in its own SELinux domain" "$(ps -o label= -C cells-full | cut -d: -f3 | sort -u)" "cells_qemu_t"
is "nothing can be run in it from the host" "$(run full id)" "*standalone qube*"
niri msg action screenshot-screen --path /tmp/out/standalone.png > /dev/null 2>&1; sleep 1
is "it stops" "$(timeout 70 cellctl stop full 2>&1) $(state full)" " stopped"
is "the ISO can be detached once installed" "$(cellctl set full iso '' 2>&1)$(grep -c '^iso' /etc/cells/qubes.d/full.toml)" "0"
is "its disk is its own" "$(stat -c '%U %a' /var/lib/cells/private/full.img)" "cells-q* 600"
# For a hypervisor inside (Qubes OS): a virtual IOMMU and an Intel card. Booted from its empty disk; only QEMU's
# devices are checked, since nothing runs in it to ask.
qemu_up() { for _ in $(seq 50); do pgrep -x cells-full > /dev/null && return; sleep 0.2; done; }
is "a virtual IOMMU and an Intel card on request" "$(cellctl set full iommu on 2>&1)$(cellctl set full network on 2>&1)$(timeout 60 cellctl start full 2>&1)$(qemu_up; ps -o args= -C cells-full | grep -oE 'intel-iommu,intremap=on,caching-mode=on|e1000e,netdev=net' | sort -u | tr '\n' ' ')" "e1000e,netdev=net intel-iommu,intremap=on,caching-mode=on "
is "and it stops again" "$(timeout 70 cellctl stop full 2>&1) $(state full)" " stopped"
# Managing qubes
is "create a qube" "$(cellctl create bank fedora-minimal green network=on 2>&1) $(cellctl list | awk '$1 == "bank" {print $3}')" "created bank with id 17 green"
is "set its label" "$(cellctl set-label bank purple 2>&1)$(grep -c '75507b' /run/cells/niri.kdl)" "1"
is "a bad value is refused" "$(cellctl set bank memory lots 2>&1)" "*memory is a number*"
is "set-netvm" "$(cellctl set-netvm bank off 2>&1)$(grep -c '^network = false' /etc/cells/qubes.d/bank.toml)" "1"
tcp() { run work "timeout 3 bash -c 'exec 3<>/dev/tcp/$1/443' 2>/dev/null && echo yes || echo no"; }
is "work reaches both addresses" "$(tcp 1.1.1.1) $(tcp 1.0.0.1)" "yes yes"
cellctl firewall work 'ip daddr 1.1.1.1 drop' > /dev/null; sleep 3
is "a firewall rule in work's definition applies while it runs" "$(tcp 1.1.1.1) $(tcp 1.0.0.1) $(grep -c 1.1.1.1 /etc/cells/qubes.d/work.toml)" "no yes 1"
is "a rule that is not one rule is refused" "$(cellctl firewall work 'drop; flush ruleset' 2>&1)" "*not allowed*"
cellctl firewall work > /dev/null; sleep 3
is "and clearing it opens it again" "$(tcp 1.1.1.1)" "yes"
is "remove keeps nothing but the home" "$(cellctl remove bank 2>&1 | grep -c removed) $(cellctl list | grep -c '^bank')" "1 0"
for q in work personal vault lab deb; do timeout 60 cellctl stop $q & done; wait; sleep 1
is "stopping all leaves nothing running" "$(cellctl list | grep -c running)" 0
for _ in $(seq 40); do cellctl list | grep -q '^disp' || break; sleep 0.5; done
is "no ports or channels are left" "$(ls /sys/class/net | grep -cE 'ct-(q|b[0-9])') $(ls /run/cells/windows | wc -l) $(pgrep -c cells-wlproxy)" "0 0 0"
is "clone copies a stopped qube with its home" "$(cellctl clone work work2 2>&1) $(run work2 'uname -n; cat keep')" "cloned work to work2 with id 17 work2*keep"
timeout 60 cellctl stop work2 > /dev/null 2>&1
# The lab network. A refused connection proves that the other qube answered.
lab_ip() { run "$1" 'for i in $(seq 40); do a=$(ip -4 -o addr show '"$2"' | grep -o "10\.138\.[0-9.]*" | head -1); [ -n "$a" ] && break; sleep 0.5; done; echo $a'; }
is "create two lab qubes" "$(cellctl create lab1 fedora-minimal red bridge=on 2>&1) $(cellctl create lab2 debian-minimal red bridge=on network=on 2>&1)" "created lab1 with id 18 created lab2 with id 19"
is "each gets its own address by DHCP" "$(lab_ip lab1 eth0) $(lab_ip lab2 eth1)" "10.138.0.18 10.138.0.19"
is "they reach each other" "$(run lab1 'timeout 3 bash -c "exec 3<>/dev/tcp/10.138.0.19/9" 2>&1')" "*Connection refused*"
# Both addresses must be ready: SLAAC needs an announcement, then duplicate detection (tentative) takes a second.
lab_ip6() { run "$1" 'for i in $(seq 40); do ip -6 -o addr show '"$2"' | grep fdce:1102:138: | grep -qv tentative && break; sleep 0.5; done; ip -6 -o addr show '"$2"' | grep -v tentative | grep -o "fdce:1102:138:[0-9a-f:]*"'; }
is "both get their IPv6 address by SLAAC" "$(lab_ip6 lab1 eth0) $(lab_ip6 lab2 eth1)" "fdce:1102:138:0:ce:11ff:fe02:12 fdce:1102:138:0:ce:11ff:fe02:13"
is "and reach each other over IPv6" "$(run lab1 'timeout 3 bash -c "exec 3<>/dev/tcp/fdce:1102:138::ce:11ff:fe02:13/9" 2>&1')" "*Connection refused*"
is "lab1 has no way out, lab2 keeps its own" "$(run lab1 'ip route show default | wc -l') $(run lab2 'ip route show default')" "0 default via 10.137.1.1 dev eth0*"
for q in lab1 lab2; do timeout 60 cellctl stop $q > /dev/null 2>&1; done
is "stopping them frees their lab ports" "$(ls /sys/class/net | grep -cE 'ct-b[0-9]')" 0
niri msg action screenshot-screen --path /tmp/out/screen.png > /dev/null 2>&1
touch /tmp/out/done
