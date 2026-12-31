#!/bin/sh

set -e

header=include/libiberty.h
if [ ! -f "$header" ]; then
    echo "ERROR: include/libiberty.h not found" >&2
    exit 1
fi

if ! grep -q '^#undef memrchr$' "$header"; then
    sed -i.bak '/^extern void \*memrchr(/i #undef memrchr' "$header"
fi

### unversioned freebsd target support
config=gcc/config.gcc
if [ ! -f "$config" ]; then
    echo "ERROR: GCC config.gcc not found; run this from the GCC source directory" >&2
    exit 1
fi

if grep -q 'Magnum: derive FBSD_MAJOR from target headers' "$config"; then
    exit 0
fi

awk '
    BEGIN {
        replacement = "  # Magnum: derive FBSD_MAJOR from target headers.\n"
        replacement = replacement "  if test \"$fbsd_major\" = \"\"; then\n"
        replacement = replacement "    fbsd_sysroot=${GCC_FREEBSD_SYSROOT-${with_sysroot-/}}\n"
        replacement = replacement "    fbsd_param_h=\"$fbsd_sysroot/usr/include/sys/param.h\"\n"
        replacement = replacement "    if test -r \"$fbsd_param_h\"; then\n"
        replacement = replacement "      fbsd_version=`awk '\''$1 == \"#define\" && $2 == \"__FreeBSD_version\" { print $3; exit }'\'' \"$fbsd_param_h\"`\n"
        replacement = replacement "      case $fbsd_version in\n"
        replacement = replacement "        \"\"|*[!0-9]*) ;;\n"
        replacement = replacement "        *) fbsd_major=`expr \"$fbsd_version\" / 100000` ;;\n"
        replacement = replacement "      esac\n"
        replacement = replacement "    fi\n"
        replacement = replacement "  fi"
    }
    index($0, "fbsd_major=") && index($0, "${target}") && index($0, "freebsd") {
        if (replaced++) {
            print "ERROR: multiple FreeBSD version selectors found" > "/dev/stderr"
            exit 1
        }
        print
        print replacement
        next
    }
    { print }
    END {
        if (!replaced || failed) {
            print "ERROR: unsupported FreeBSD target configuration" > "/dev/stderr"
            exit 1
        }
    }
' "$config" > "$config.new" && mv "$config.new" "$config"
