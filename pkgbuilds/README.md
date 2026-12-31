# Package recipes

- `core/` contains the recipes needed by the `base` and `base-devel` metapackages.
- `extra/` contains optional packages built on top of the core system.
- `../packages/core/` and `../packages/extra/` are output directories for built packages.

Run `./pkgbuilds/build-all.sh --print-order` (or `-p`) to print the dependency
order, optionally filtered with `--repo`/`-r` (`core` or `extra`), or run it
as root without `-p` to build every recipe in dependency order. When building,
`makepkg` runs via `su builder -c` and required built dependencies are installed
with `pacman -Udd`. The builder is implemented in Bash so it can run inside the
bootstrap VM before Python is installed. It reads `bootstrap-provided.txt` for
dependencies already present in the bootstrap image and installs newly built
packages (only the required package for split recipes) only when a later recipe
needs them and they are not already available in the bootstrap or pacman
database.
