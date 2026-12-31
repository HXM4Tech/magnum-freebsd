#!/bin/sh

set -e

file=src/detection/bluetooth/bluetooth_bsd.c

if ! grep -qF 'Magnum: Bluetooth detection disabled' "$file"; then
    grep -qF '#include <bluetooth.h>' "$file" || {
        echo "ERROR: Fastfetch BSD Bluetooth source changed; refusing to replace $file" >&2
        exit 1
    }
    grep -q 'ffDetectBluetooth[[:space:]]*(' "$file" || {
        echo "ERROR: ffDetectBluetooth was not found in $file" >&2
        exit 1
    }

    cat > "$file" <<'EOF'
#include "bluetooth.h"

/* Magnum does not provide FreeBSD's libbluetooth API. */
/* Magnum: Bluetooth detection disabled. */
const char* ffDetectBluetooth(FFBluetoothOptions* options, FFlist* devices) {
    (void) options;
    (void) devices;
    return 0;
}
EOF
fi

# Disk usage from getfsstat() works without libgeom; only volume labels use it.
disk_file=src/detection/disk/disk_bsd.c
if ! grep -qF 'Magnum: omit libgeom volume labels' "$disk_file"; then
    grep -qF '#if __has_include(<libgeom.h>)' "$disk_file" || {
        echo "ERROR: Fastfetch BSD disk source changed; cannot disable optional libgeom labels" >&2
        exit 1
    }
    sed -i 's|#if __has_include(<libgeom.h>)|#if 0 /* Magnum: omit libgeom volume labels */|' "$disk_file"
fi

# Fastfetch's upstream FreeBSD package backend knows pkg and mport, but not
# pacman. Count Magnum's pacman local database directories directly.
packages_file=src/detection/packages/packages_bsd.c
if ! grep -qF 'Magnum: pacman package count' "$packages_file"; then
    grep -q 'void ffDetectPackagesImpl(FFPackagesResult\* result, FFPackagesOptions\* options)' "$packages_file" || {
        echo "ERROR: Fastfetch BSD package detector changed; cannot add pacman detection" >&2
        exit 1
    }
    tmp_file="${packages_file}.magnum-tmp"
    awk '
        { lines[NR] = $0 }
        END {
            if (NR < 2 || lines[NR] !~ /^[[:space:]]*}[[:space:]]*$/)
                exit 1
            for (i = 1; i < NR; i++)
                print lines[i]
            print "    /* Magnum: pacman package count */"
            print "    if (FF_PACKAGES_IS_ENABLED(options, PACMAN))"
            print "        result->pacman = ffPackagesGetNumElements(FASTFETCH_TARGET_DIR_ROOT \"/var/lib/pacman/local\", true);"
            print lines[NR]
        }
    ' "$packages_file" > "$tmp_file" || {
        rm -f "$tmp_file"
        echo "ERROR: could not append pacman detection to $packages_file" >&2
        exit 1
    }
    mv "$tmp_file" "$packages_file"
fi

# These optional detectors are not part of Magnum's bootstrap userland.
# Keep mounted-filesystem usage detection, but use upstream no-support stubs
# for physical disk, disk I/O, gamepad, keyboard, and mouse modules.
sed -i \
    -e 's/PRIVATE "bluetooth"//g' \
    -e 's/PRIVATE "usbhid"//g' \
    -e 's/PRIVATE "geom"//g' \
    -e '/elseif(FreeBSD)/,/elseif(OpenBSD)/s/PRIVATE "m"/PRIVATE "\/usr\/lib\/libm.a"/g' \
    -e 's@src/detection/gamepad/gamepad_bsd.c@src/detection/gamepad/gamepad_nosupport.c@g' \
    -e 's@src/detection/keyboard/keyboard_bsd.c@src/detection/keyboard/keyboard_nosupport.c@g' \
    -e 's@src/detection/mouse/mouse_bsd.c@src/detection/mouse/mouse_nosupport.c@g' \
    -e 's@src/detection/diskio/diskio_bsd.c@src/detection/diskio/diskio_nosupport.c@g' \
    -e 's@src/detection/physicaldisk/physicaldisk_bsd.c@src/detection/physicaldisk/physicaldisk_nosupport.c@g' \
    CMakeLists.txt

if grep -Eq 'PRIVATE "(bluetooth|usbhid|geom)"' CMakeLists.txt; then
    echo 'ERROR: failed to remove optional FreeBSD library links from CMakeLists.txt' >&2
    exit 1
fi

if ! grep -qF 'Magnum: omit libgeom volume labels' "$disk_file"; then
    echo "ERROR: failed to disable libgeom use in $disk_file" >&2
    exit 1
fi
