# Spike: does crosvm cross-domain + wayland-proxy-virtwl put a guest window on niri?
# L1 = QEMU guest running niri. L2 = crosvm guest running foot. Real templates use mkosi, not this.
{ nixpkgs, pkgs, system, wlproxy, crosvm }:
let
  inherit (pkgs) lib;
  kernel = pkgs.linuxPackages_latest.kernel;

  fonts = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };

  session = pkgs.writeShellScript "l2-session" ''
    export PATH=${lib.makeBinPath [ pkgs.coreutils pkgs.bash pkgs.foot pkgs.grim pkgs.wayland-utils ]}
    export FONTCONFIG_FILE=${fonts} XDG_RUNTIME_DIR=/run/user HOME=/tmp LANG=C.UTF-8
    echo "L2: globals offered to guest clients"; wayland-info | grep interface: | cut -d, -f1
    if grim /tmp/x.png; then echo "L2-SCREENCOPY: ALLOWED"; else echo "L2-SCREENCOPY: DENIED"; fi
    exec foot --app-id=foot --title=terminal sh -c 'echo; echo "  hello from an L2 microVM"; uname -a; sleep 1000'
  '';

  init = pkgs.writeScript "init" ''
    #!${pkgs.pkgsStatic.busybox}/bin/sh
    export PATH=${pkgs.pkgsStatic.busybox}/bin
    mkdir -p /proc /sys /dev /tmp /run/user /nix/store
    mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
    mkdir -p /dev/pts /dev/shm; mount -t devpts pts /dev/pts; mount -t tmpfs shm /dev/shm
    chmod 700 /run/user
    for m in virtio_pci virtio_blk virtio_gpu squashfs; do ${pkgs.kmod}/bin/modprobe -d ${modules} $m || echo "modprobe $m failed"; done
    sleep 1
    # Bind over the store last: everything needed before this lives in the initrd.
    mount -t squashfs -o ro /dev/vda /nix/store || echo "L2: store mount failed"
    export XDG_RUNTIME_DIR=/run/user
    if grep -qwE 'vmx|svm' /proc/cpuinfo; then echo 'L2-VMX: VISIBLE'; else echo 'L2-VMX: HIDDEN'; fi
    ${pkgs.wayland-proxy-virtwl}/bin/wayland-proxy-virtwl --virtio-gpu --tag="[work] " \
      --wayland-display=wayland-1 -- ${pkgs.coreutils}/bin/env WAYLAND_DISPLAY=wayland-1 ${session}
    echo "L2: proxy exited $?"
    sleep 5; poweroff -f
  '';

  modules = pkgs.makeModulesClosure {
    kernel = lib.getOutput "modules" kernel;
    firmware = pkgs.emptyDirectory;
    rootModules = [ "virtio_pci" "virtio_blk" "virtio_gpu" "squashfs" ];
    allowMissing = true;
  };

  initrd = pkgs.makeInitrd { contents = [ { object = init; symlink = "/init"; } ]; };
  store = pkgs.callPackage "${nixpkgs}/nixos/lib/make-squashfs.nix" {
    storeContents = [ session init pkgs.wayland-proxy-virtwl ];
    comp = "zstd -Xcompression-level 3";
  };

  probe = pkgs.writeShellScript "l1-probe" ''
    mkdir -p /tmp/out; exec >/tmp/out/l1.log 2>&1
    sock=$XDG_RUNTIME_DIR/cells-off
    windows() { niri msg --json windows | tee /tmp/out/windows.json | grep -o '"title":"\[work\] terminal"' | wc -l; }
    start() { # start NAME NESTED_MODE [CROSVM_OPTION]...
      local name=$1 mode=$2; shift 2
      ${wlproxy}/bin/cells-wlctx "$XDG_RUNTIME_DIR/cells-$name" "$name" \
        ${crosvm}/bin/crosvm run "$@" --nested mode=$mode --cpus 2 --mem 1024 \
        --gpu=backend=virglrenderer,context-types=cross-domain \
        --wayland-sock "$XDG_RUNTIME_DIR/cells-$name" --block path=${store},ro=true \
        --serial type=file,path=/tmp/out/l2-$name.log,hardware=serial,num=1,console=true \
        --initrd ${initrd}/initrd -p "console=ttyS0 rdinit=/init panic=-1" \
        ${kernel}/bzImage >/tmp/out/crosvm-$name.log 2>&1 &
    }
    grep -qw vmx /proc/cpuinfo && echo "L1-VMX: VISIBLE"
    start off off; start on on
    for i in $(seq 15); do [ "$(windows)" = 2 ] && break; sleep 1; done
    echo "SANDBOXED WINDOWS: $(windows)/2 after $i s"
    # crosvm renames its device processes, so walk the children instead of matching names.
    # Seccomp 2 = filtered. A user namespace other than ours means the device is jailed.
    echo "own userns: $(readlink /proc/self/ns/user)"
    for main in $(pgrep -x crosvm); do
      for p in $main $(pgrep -P $main); do
        echo "PROC parent=$main $(tr '\n\t' '  ' < /proc/$p/status | grep -oE '^Name: +[^ ]+|NoNewPrivs: [0-9]|Seccomp: [0-9]|CapEff: [0-9a-f]+' | tr '\n' ' ') userns=$(readlink /proc/$p/ns/user || echo unreadable)"
      done
    done
    if [ "$(windows)" = 0 ]; then
      start plain off --disable-sandbox; sock=$XDG_RUNTIME_DIR/cells-plain
      for i in $(seq 12); do [ "$(windows)" -ge 1 ] && break; sleep 1; done
      echo "UNSANDBOXED CONTROL: $(windows)/1"
    fi
    sleep 2
    grim /tmp/out/screen.png
    # Same tool on both sockets, so a denial means the restriction and not a broken socket.
    for d in "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" "$sock"; do
      echo "== $d"; WAYLAND_DISPLAY=$d ${pkgs.wayland-utils}/bin/wayland-info | grep -o "interface: '[^']*'" | sort
    done
    WAYLAND_DISPLAY=$sock grim /tmp/out/restricted.png && echo "RESTRICTED SCREENCOPY: ALLOWED" || echo "RESTRICTED SCREENCOPY: DENIED"
    touch /tmp/out/done
  '';

  l1 = nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      "${nixpkgs}/nixos/modules/virtualisation/qemu-vm.nix"
      {
        system.stateVersion = "26.05";
        boot.kernelPackages = pkgs.linuxPackages_latest;
        hardware.graphics.enable = true;
        users.users.user = { isNormalUser = true; uid = 1000; extraGroups = [ "kvm" "video" "render" ]; };
        programs.niri.enable = true;
        environment.systemPackages = [ pkgs.grim ];
        environment.etc."niri/config.kdl".text = ''
          hotkey-overlay { skip-at-startup; }
          window-rule {
            match title="^\\[work\\]"
            border { on; width 6; active-color "#3465a4"; inactive-color "#3465a4"; }
          }
          spawn-at-startup "${probe}"
        '';
        boot.consoleLogLevel = 7;
        services.journald.settings.Journal = { ForwardToConsole = true; TTYPath = "/dev/ttyS0"; };
        # Unprivileged virtiofsd maps only guest root, so root exports the results.
        systemd.paths.export = { wantedBy = [ "multi-user.target" ]; pathConfig.PathExists = "/tmp/out/done"; };
        systemd.services.export.script = "cp /tmp/out/* /out/; sync; systemctl poweroff";
        services.greetd = {
          enable = true;
          settings.default_session = { user = "user"; command = "niri --session --config /etc/niri/config.kdl"; };
        };
        virtualisation = {
          cores = 8;
          memorySize = 8192;
          diskImage = null;
          sharedDirectories.out = { source = "$SPIKE_OUT"; target = "/out"; writable = true; };
          qemu.options = [ "-cpu host" "-vga none" "-device virtio-vga-gl" "-display egl-headless" "-serial stdio" ];
          qemu.consoles = [ "ttyS0,115200n8" ];
        };
      }
    ];
  };

  vm = l1.config.system.build.vm;
in
{
  inherit vm;
  # Guest files for test/host-boot.
  guest = pkgs.linkFarm "spike-guest" [
    { name = "bzImage"; path = "${kernel}/bzImage"; }
    { name = "initrd"; path = "${initrd}/initrd"; }
    { name = "store.img"; path = store; }
  ];
  run = pkgs.writeShellScriptBin "spike-display" ''
    set -eu
    export SPIKE_OUT="''${1:?usage: spike-display OUTPUT_DIR}"
    mkdir -p "$SPIKE_OUT"; SPIKE_OUT=$(realpath "$SPIKE_OUT")
    # The build machine is not NixOS: give Nix's QEMU its own Mesa.
    export GBM_BACKENDS_PATH=${pkgs.mesa}/lib/gbm LIBGL_DRIVERS_PATH=${pkgs.mesa}/lib/dri
    export __EGL_VENDOR_LIBRARY_FILENAMES=${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json
    timeout 75 ${vm}/bin/run-nixos-vm < /dev/null > "$SPIKE_OUT/console.log" 2>&1 || echo "vm exit $?"
    ls -l "$SPIKE_OUT"
  '';
}
