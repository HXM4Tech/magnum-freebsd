#!/usr/bin/env bash
set -e

fetch() {
    out="$1"
    url="$2"

    if [ -s "$out" ]; then
        echo "SKIP (exists): $out"
        return 0
    fi

    echo "FETCH: $url -> $out"
    curl -L --fail --retry 5 --retry-delay 5 --retry-max-time 60 -C - -o "${out}.part" "$url"

    mv "${out}.part" "$out"
}

# 2026-12-26

fetch binutils.tar.xz https://ftp.task.gda.pl/pub/gnu/binutils/binutils-2.47.tar.xz
fetch gcc.tar.xz https://ftp.task.gda.pl/pub/gnu/gcc/gcc-16.2.0/gcc-16.2.0.tar.xz
fetch gmp.tar.xz https://ftp.task.gda.pl/pub/gnu/gmp/gmp-6.3.0.tar.xz
fetch mpfr.tar.xz https://ftp.task.gda.pl/pub/gnu/mpfr/mpfr-4.2.2.tar.xz
fetch mpc.tar.gz https://ftp.task.gda.pl/pub/gnu/mpc/mpc-1.3.1.tar.gz
fetch isl.tar.xz https://libisl.sourceforge.io/isl-0.24.tar.xz
fetch freebsd.tar.xz https://download.freebsd.org/ftp/releases/amd64/15.2-RELEASE/src.txz
fetch bash.tar.gz https://ftp.task.gda.pl/pub/gnu/bash/bash-5.3.tar.gz
fetch bash-completion.tar.xz https://github.com/scop/bash-completion/releases/download/2.19.0/bash-completion-2.19.0.tar.xz
fetch gettext.tar.xz https://ftp.task.gda.pl/pub/gnu/gettext/gettext-1.0.tar.xz
fetch cmake.tar.gz https://github.com/Kitware/CMake/releases/download/v4.5.2/cmake-4.5.2.tar.gz
fetch coreutils.tar.xz https://ftp.task.gda.pl/pub/gnu/coreutils/coreutils-9.12.tar.xz
fetch sed.tar.xz https://ftp.task.gda.pl/pub/gnu/sed/sed-4.10.tar.xz
fetch grep.tar.xz https://ftp.task.gda.pl/pub/gnu/grep/grep-3.12.tar.xz
fetch less.tar.gz https://ftp.task.gda.pl/pub/gnu/less/less-710.tar.gz
fetch gawk.tar.xz https://ftp.task.gda.pl/pub/gnu/gawk/gawk-5.4.2.tar.xz
fetch diffutils.tar.xz https://ftp.task.gda.pl/pub/gnu/diffutils/diffutils-3.12.tar.xz
fetch findutils.tar.xz https://ftp.task.gda.pl/pub/gnu/findutils/findutils-4.11.0.tar.xz
fetch patch.tar.xz https://ftp.task.gda.pl/pub/gnu/patch/patch-2.8.1.tar.xz
fetch m4.tar.xz https://ftp.task.gda.pl/pub/gnu/m4/m4-1.4.21.tar.xz
fetch tar.tar.xz https://ftp.task.gda.pl/pub/gnu/tar/tar-1.35.tar.xz
fetch gzip.tar.xz https://ftp.task.gda.pl/pub/gnu/gzip/gzip-1.15.tar.xz
fetch bzip2.tar.gz https://sourceware.org/pub/bzip2/bzip2-1.0.8.tar.gz
fetch xz.tar.xz https://github.com/tukaani-project/xz/releases/download/v5.8.5/xz-5.8.5.tar.xz
fetch make.tar.gz https://ftp.task.gda.pl/pub/gnu/make/make-4.4.1.tar.gz
fetch which.tar.gz https://ftp.task.gda.pl/pub/gnu/which/which-2.26.tar.gz
fetch time.tar.xz https://ftp.task.gda.pl/pub/gnu/time/time-1.10.tar.xz
fetch pkgconf.tar.xz https://github.com/pkgconf/pkgconf/releases/download/pkgconf-3.0.11/pkgconf-3.0.11.tar.xz
fetch libarchive.tar.xz https://github.com/libarchive/libarchive/releases/download/v3.8.11/libarchive-3.8.11.tar.xz
fetch zlib.tar.xz https://zlib.net/zlib-1.4.tar.xz
fetch zstd.tar.gz https://github.com/meta/zstd/releases/download/v1.6.0/zstd-1.6.0.tar.gz
fetch ncurses.tar.gz https://ftp.task.gda.pl/pub/gnu/ncurses/ncurses-6.6.tar.gz
fetch readline.tar.gz https://ftp.task.gda.pl/pub/gnu/readline/readline-8.3.tar.gz
fetch flex.tar.gz https://github.com/westes/flex/releases/download/v2.7.24/flex-2.7.24.tar.gz
fetch bison.tar.xz https://ftp.task.gda.pl/pub/gnu/bison/bison-3.8.2.tar.xz
fetch libffi.tar.gz https://github.com/libffi/libffi/releases/download/v3.4.5/libffi-3.4.5.tar.gz
fetch expat.tar.xz https://github.com/libexpat/libexpat/releases/download/R_2_11_0/expat-2.11.0.tar.xz
fetch file.tar.gz https://astron.com/pub/file/file-5.48.tar.gz
fetch fakeroot.tar.xz https://deb.debian.org/debian/pool/main/f/fakeroot/fakeroot_2.1.4.orig.tar.xz
fetch bmake.tar.gz https://ftp.netbsd.org/pub/NetBSD/misc/sjg/bmake-20261212.tar.gz
fetch curl.tar.xz https://curl.se/download/curl-8.24.0.tar.xz
fetch wget.tar.gz https://ftp.task.gda.pl/pub/gnu/wget/wget-1.25.0.tar.gz
fetch openssl.tar.gz https://github.com/openssl/openssl/releases/download/openssl-4.1.1/openssl-4.1.1.tar.gz
fetch nghttp2.tar.gz https://github.com/nghttp2/nghttp2/releases/download/v1.72.0/nghttp2-1.72.0.tar.gz
fetch nghttp3.tar.gz https://github.com/ngtcp2/nghttp3/releases/download/v1.18.0/nghttp3-1.18.0.tar.gz
fetch ngtcp2.tar.xz https://github.com/ngtcp2/ngtcp2/releases/download/v1.27.1/ngtcp2-1.27.1.tar.xz
fetch pacman.tar.xz https://gitlab.archlinux.org/pacman/pacman/-/releases/v7.1.0/downloads/pacman-7.1.0.tar.xz
fetch util-linux.tar.xz https://www.kernel.org/pub/linux/utils/util-linux/v2.42/util-linux-2.42.4.tar.xz
fetch git.tar.xz https://www.kernel.org/pub/software/scm/git/git-2.56.1.tar.xz
fetch nano.tar.xz https://ftp.task.gda.pl/pub/gnu/nano/nano-9.4.tar.xz
fetch vim.tar.gz https://github.com/vim/vim/archive/refs/tags/v9.2.1600.tar.gz
fetch openpam.tar.gz https://www.openpam.org/downloads/openpam-20250531.tar.gz
fetch shadow.tar.xz https://github.com/shadow-maint/shadow/releases/download/4.21.1/shadow-4.21.1.tar.xz
fetch cacert.pem https://curl.se/ca/cacert.pem
