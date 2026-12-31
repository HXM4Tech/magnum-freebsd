#!/bin/sh

set -eu

file=src/openssl.c
patched='#if !defined OPENSSL_NO_SSL3_METHOD && OPENSSL_VERSION_NUMBER < 0x40000000L'
if grep -Fq "$patched" "$file"; then
    exit 0
fi
grep -qE '^[[:space:]]*#ifndef OPENSSL_NO_SSL3_METHOD[[:space:]]*$' "$file" || {
    echo "ERROR: SSLv3_client_method pattern not found in $file" >&2
    exit 1
}
sed -i.bak -E \
    's/^[[:space:]]*#ifndef OPENSSL_NO_SSL3_METHOD[[:space:]]*$/#if !defined OPENSSL_NO_SSL3_METHOD \&\& OPENSSL_VERSION_NUMBER < 0x40000000L/' \
    "$file"
