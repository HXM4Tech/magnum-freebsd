#!/bin/sh

set -eu

file=src/uname.c
if grep -Fq 'print_element ("Magnum", _("Operating system"));' "$file"; then
    exit 0
fi
grep -qE 'print_element[[:space:]]*\(HOST_OPERATING_SYSTEM,[[:space:]]*_\("Operating system"\)\);' "$file" || {
    echo "ERROR: HOST_OPERATING_SYSTEM print_element not found in $file" >&2
    exit 1
}
sed -i.bak -E 's|print_element[[:space:]]*\(HOST_OPERATING_SYSTEM,[[:space:]]*_\("Operating system"\)\);|print_element ("Magnum", _("Operating system"));|' "$file"
