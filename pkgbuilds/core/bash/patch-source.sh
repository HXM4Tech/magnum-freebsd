#!/bin/sh

set -eu

insert_once() {
    file=$1
    pattern=$2
    if ! grep -Fxq '#undef strchrnul' "$file"; then
        grep -Eq "$pattern" "$file" || {
            echo "ERROR: strchrnul patch point not found in $file" >&2
            exit 1
        }
        sed -i.bak "/$pattern/i #undef strchrnul" "$file"
    fi
}

insert_once externs.h '^extern char \*strchrnul'
insert_once lib/glob/xmbsrtowcs.c '^extern char \*strchrnul'
insert_once lib/sh/strchrnul.c '^strchrnul '
