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
      spike = import ./test/spike-display { inherit nixpkgs pkgs system wlproxy crosvm; };
    in
    {
      packages.${system} = {
        inherit wlproxy crosvm;
        guest-kernel = import ./guest/kernel { inherit pkgs; };
        guest-kernel-nested = import ./guest/kernel {
          inherit pkgs;
          name = "nested";
          fragments = [ ./guest/kernel/config.nested ];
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

      apps.${system}.spike-display = {
        type = "app";
        program = "${spike.run}/bin/spike-display";
        meta.description = "Show a crosvm guest window on niri inside a headless QEMU VM";
      };

      checks.${system}.wlproxy = pkgs.runCommand "wlproxy-test" {
        nativeBuildInputs = with pkgs; [ sway-unwrapped foot jq wayland-utils wayland-proxy-virtwl wlproxy wtype wl-clipboard python3 ];
        FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
      } "mkdir -p /tmp; HOME=$TMPDIR bash ${./test/wlproxy/run.sh} && touch $out";

      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          cargo rustc clippy rustfmt
          cloud-hypervisor virtiofsd passt
          mkosi cosign skopeo just jq
        ] ++ [ crosvm ];
      };
    };
}
