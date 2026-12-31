#!/bin/sh

set -eu

printf '/* Disabled on 64-bit FreeBSD */\n' > libfakeroot_time64_entry.c
sed -i.bak 's/SOL_TCP/IPPROTO_TCP/g' communicate.c faked.c

if ! grep -q 'magnum_fakeroot_preconnect' libfakeroot.c; then
    cat >> libfakeroot.c <<'EOF'

static void __attribute__((constructor)) magnum_fakeroot_preconnect(void) {
  if (!fakeroot_disabled && getenv("FAKEROOTKEY") != NULL) {
    struct stat st;
    lstat("/", &st);
  }
}
EOF
fi
