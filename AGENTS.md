# Notes for coding agents

Read `README.md` for what this is, and `docs/DECISIONS.md` before changing how a piece works: most choices there were
forced by something that failed first.

## Safety rules
- **Test only in QEMU.** Never write to a physical disk, never touch the build machine's real file systems or Btrfs
  subvolumes, and never change its bootloader or firmware settings. Every build and test here runs rootless or inside a
  throwaway VM; keep it that way.
- Ask before running any command that reaches outside the test environment.
- **Never commit a signing key.** `out/keys/` is ignored; keep it so. Nothing else secret belongs in the repository.
- Push only when asked.

## Commits
- Author and committer: `cshoverflow <cshoverflow@proton.me>`. No other identity.
- One change per commit, with a message that says what changed and why.

## Before you say something works
- Run the test that covers it, and read its output. A build that "should" pass hasn't passed.
- `nix run .#test` is the full check: Rust unit tests, the window-proxy test, the network test, and a full host boot
  in QEMU with SELinux enforcing. Every line must be `ok`, and the denials list must be empty.
- Changes to updates or installs: `iso/test/update.sh out` and `iso/test/install.sh`.
- When a check fails, find out why from the logs before changing anything. Report failures as they are.

## Where things are
- Qube definitions: TOML in `/etc/cells/qubes.d` (parsed and checked in `cellsd/src/qube.rs`).
- Policy: `/etc/cells/policy.d` (`cellsd/src/policy.rs`); first match wins, the default is deny.
- How a qube's VM is launched: `cellsd/src/launch.rs`. The systemd units are in `host/rootfs/usr/lib/systemd/system`.
- SELinux: `host/selinux/cells_crosvm.cil`. secureblue limits user namespaces, so crosvm runs in its own domain.
- Tests that run inside the booted host image: `test/host-boot/probe.sh` (as the desktop user) and
  `test/host-boot/export.sh` (as root).

## Conventions
- Pin every input: image digests, nixpkgs commits, source hashes.
- Keep the host free of network access and the guest's data out of the host's parsers. When a choice weakens
  isolation, write down why in `docs/DECISIONS.md` and add the gap to `docs/THREAT_MODEL.md`.
- Write docs in short, plain sentences.
