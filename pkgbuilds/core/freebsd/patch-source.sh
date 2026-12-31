#!/bin/sh

set -eu

srcroot=${1:-.}

patch_format() {
    file=$1
    old=$2
    new=$3
    label=$4
    if grep -Fq "$new" "$file"; then
        return
    fi
    grep -Fq "$old" "$file" || {
        echo "ERROR: $label patch point not found in $file" >&2
        exit 1
    }
    sed -i.bak "s|$old|$new|" "$file"
}

patch_format "$srcroot/sbin/mount/mount.c" '"mount_%s"' '"mount.%s"' mount
patch_format "$srcroot/sbin/fsck/fsck.c" '"fsck_%s"' '"fsck.%s"' fsck
