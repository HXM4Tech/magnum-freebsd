#!/bin/sh

set -eu

header=include/libiberty.h
[ -f "$header" ] || { echo "ERROR: $header not found" >&2; exit 1; }
if ! grep -Fxq '#undef memrchr' "$header"; then
    grep -q '^extern void \*memrchr(' "$header" || {
        echo "ERROR: memrchr declaration not found in $header" >&2
        exit 1
    }
    sed -i.bak '/^extern void \*memrchr(/i #undef memrchr' "$header"
fi
