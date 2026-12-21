# fragments: extra config files for a qube with more needs than an app qube.
{ pkgs, name ? "app", fragments ? [ ] }:
let
  # "${p}" copies each file into the store; toString would not.
  parts = pkgs.lib.concatMapStringsSep " " (p: "${p}") ([ ./config ] ++ fragments);
  base = pkgs.linuxPackages_latest.kernel;
  configfile = pkgs.stdenv.mkDerivation {
    name = "cells-guest-kernel-config-${name}-${base.version}";
    inherit (base) src;
    nativeBuildInputs = with pkgs; [ flex bison bc perl python3 ];
    buildPhase = ''
      patchShebangs scripts
      make ARCH=x86_64 allnoconfig
      ./scripts/kconfig/merge_config.sh -m .config ${parts}
      make ARCH=x86_64 olddefconfig
      bad=0
      while read -r line; do
        case "$line" in
          CONFIG_*) grep -qxF -- "$line" .config || { echo "did not stick: $line"; bad=1; } ;;
          "# CONFIG_"*" is not set") o=''${line#\# }; ! grep -q "^''${o%% *}=" .config || { echo "still set: $line"; bad=1; } ;;
        esac
      done < <(cat ${parts})
      [ $bad = 0 ]
    '';
    installPhase = "cp .config $out";
  };
in
pkgs.linuxManualConfig {
  inherit (base) src version modDirVersion;
  inherit configfile;
  config = { CONFIG_MODULES = "n"; CONFIG_FW_LOADER = "n"; };
}
