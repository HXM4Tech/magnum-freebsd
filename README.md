# Magnum FreeBSD

<p align="center">
  <img src="pkgbuilds/core/filesystem/magnum-logo.svg" alt="Magnum FreeBSD logo" width="250">
</p>

**Magnum FreeBSD** is an operating system combining the FreeBSD kernel and C standard library with a GNU userland, shadow authentication, and the pacman package manager.

This repository contains:
- [the distribution's package building scripts (PKGBUILDs)](pkgbuilds/), and
- [a guide for bootstrapping the package-build VM](build-bootstrap/README.md) from a GNU/Linux host.

The [`automated-build.py`](build-bootstrap/automated-build.py) script runs the guide's build steps through creation of the bootstrap image.
`pkgbuilds/build-all.sh` prints the dependency order with `--print-order` (`-p`) and builds recipes in that order as root by default (running `makepkg` via `su builder -c` and installing required built dependencies with `pacman -Udd`). Use `--repo` (`-r`) to select `core` or `extra`. Package archives are written under `packages/core/` and `packages/extra/`.

## Host requirements for building the package-building environment (build bootstrap)

Use a GNU/Linux host with:
- `base-devel` (Arch Linux) or `build-essential` (Debian/Ubuntu) or equivalent,
- `git`,
- `python3`,
- `clang` and `bmake` for compiling form the FreeBSD source tree,
- `curl` for source downloads,
- `rustup` (either system-wide or for the build user),
- `sfdisk` and `grub-mkimage` (plus its `i386-pc` modules) for creating the disk image,
- `qemu-system-x86_64` is needed to boot the image
