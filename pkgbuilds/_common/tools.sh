_freebsd_release=$(uname -r | sed 's/-.*//')
_native_triplet=${_native_triplet:-x86_64-unknown-freebsd${_freebsd_release}}

configure_native() {
    CC=gcc CXX=g++ CONFIG_SITE= ./configure \
        --build="$_native_triplet" \
        --host="$_native_triplet" \
        --prefix=/usr \
        --libdir=/usr/lib \
        "$@"
}

install_native() {
    make DESTDIR="$pkgdir" install
}
