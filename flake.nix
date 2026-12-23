{
  description = "cells: a compartmentalised desktop on KVM microVMs";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/23bf3288d87fd6d46b0f2ef6e7050b770839f5d6";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      crosvm = pkgs.crosvm.overrideAttrs (old: {
        patches = (old.patches or [ ]) ++ [
          ./nix/crosvm-no-host-window.patch
          ./nix/crosvm-no-virtio-wl.patch
          ./nix/crosvm-seccomp.patch
        ];
      });
      wlproxy = pkgs.rustPlatform.buildRustPackage {
        pname = "wlproxy";
        version = "0.1.0";
        src = ./wlproxy;
        cargoLock.lockFile = ./wlproxy/Cargo.lock;
        meta.mainProgram = "cells-wlctx";
      };
      cells-tray = pkgs.rustPlatform.buildRustPackage {
        pname = "cells-tray";
        version = "0.1.0";
        src = ./.;
        cargoRoot = "tray";
        buildAndTestSubdir = "tray";
        cargoLock.lockFile = ./tray/Cargo.lock;
      };
      cells = pkgs.rustPlatform.buildRustPackage {
        pname = "cells";
        version = "0.1.0";
        src = ./cellsd;
        cargoLock.lockFile = ./cellsd/Cargo.lock;
      };
      # Steps that need podman, root in a VM or the network are apps, not sandboxed derivations.
      app = name: text: {
        type = "app";
        program = "${pkgs.writeShellScript name ''
          set -euo pipefail
          cd "$(git rev-parse --show-toplevel)"
          export PATH=${pkgs.lib.makeBinPath (with pkgs; [ mkosi-full dnf5 rpm e2fsprogs apt dpkg zstd qemu-utils dosfstools mtools ])}:$PATH
          ${text}
        ''}";
      };
      spike = import ./test/spike-display { inherit nixpkgs pkgs system wlproxy crosvm; };
    in
    {
      packages.${system} = {
        inherit wlproxy crosvm cells cells-tray;
        guest-kernel = import ./guest/kernel {
          inherit pkgs;
          fragments = [ ./guest/kernel/config.usbclient ./guest/kernel/config.sound ];
        };
        guest-kernel-nested = import ./guest/kernel {
          inherit pkgs;
          name = "nested";
          fragments = [ ./guest/kernel/config.nested ./guest/kernel/config.usbclient ./guest/kernel/config.sound ];
        };
        guest-kernel-usb = import ./guest/kernel {
          inherit pkgs;
          name = "usb";
          fragments = [ ./guest/kernel/config.usb ];
        };
        guest-kernel-firewall = import ./guest/kernel {
          inherit pkgs;
          name = "firewall";
          fragments = [ ./guest/kernel/config.router ];
        };
        guest-kernel-net = import ./guest/kernel {
          inherit pkgs;
          name = "net";
          fragments = [ ./guest/kernel/config.router ./guest/kernel/config.nic ];
        };
        # Throwaway phase-1 spike; not part of the product. See docs/DECISIONS.md.
        spike-display-vm = spike.vm;
        spike-guest = spike.guest;
      };

      apps.${system} = {
        build-templates = app "build-templates" ''
          for t in fedora-minimal fedora-work fedora-dvm debian-minimal sys-net sys-firewall sys-usb sys-bridge; do guest/build.sh "$t" "out/tpl-$t"; done
        '';
        build-host = app "build-host" ''SKIP_TEMPLATES=''${SKIP_TEMPLATES:-} host/build.sh out "''${1:-localhost/cells-host:dev}"'';
        build-iso = app "build-iso" ''
          podman build -t localhost/cells-installer:dev iso/installer
          iso/build-in-vm.sh "''${1:-localhost/cells-host:dev}" localhost/cells-installer:dev out
        '';
        test = app "test" ''
          nix build .#checks.x86_64-linux.wlproxy .#checks.x86_64-linux.cells --no-link -L
          test/net/run.sh
          test/host-boot/run.sh out/hb
          echo; grep -E '^(ok|FAIL)' out/hb/out/probe.log; ! grep -q '^FAIL' out/hb/out/probe.log
        '';
        spike-display = {
        type = "app";
        program = "${spike.run}/bin/spike-display";
        meta.description = "Show a crosvm guest window on niri inside a headless QEMU VM";
      };
      };

      checks.${system} = {
        inherit cells;
        wlproxy = pkgs.runCommand "wlproxy-test" {
        nativeBuildInputs = with pkgs; [ sway-unwrapped foot jq wayland-utils wayland-proxy-virtwl wlproxy wtype wl-clipboard python3 ];
        FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
      } "mkdir -p /tmp; HOME=$TMPDIR bash ${./test/wlproxy/run.sh} && touch $out";
      };

      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          cargo rustc clippy rustfmt
          cloud-hypervisor virtiofsd passt
          mkosi cosign skopeo just jq
        ] ++ [ crosvm ];
      };
    };
}
