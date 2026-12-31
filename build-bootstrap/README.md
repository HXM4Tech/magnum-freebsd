# Bootstrapping Magnum FreeBSD build VM from Linux

## 1. PREPARATION

### 1.1. Prepare system user for building the bootstrap
Create a separate user account (e.g. `magnum`) for the build process.

Create/edit shell configuration files.

`.bashrc`:
```bash
#[AUTOMATED_DONTRUN]

set +h
umask 022

export MAGNUM_REPO="$HOME/repo" # clone into this directory by default
export MAGNUM_BOOTSTRAP="$MAGNUM_REPO/build-bootstrap" # build in-repo by default
export MAGNUM_TGT="x86_64-unknown-freebsd"
export LC_ALL=POSIX
export PATH="$HOME/.cargo/bin:$MAGNUM_BOOTSTRAP/tools/bin:/usr/bin:/bin:/usr/bin/core_perl"
export MAKEFLAGS="-j$(nproc)"
```

`.bash_profile`:
```bash
#[AUTOMATED_DONTRUN]

exec env -i HOME=$HOME TERM=$TERM PS1='\u:\w\$ ' /bin/bash
```

Login to the new user or, if already logged in, run:
```bash
#[AUTOMATED_DONTRUN]

source ~/.bash_profile
```

Clone this repo:
```bash
#[AUTOMATED_DONTRUN]

git clone https://github.com/HXM4Tech/magnum-freebsd.git "$MAGNUM_REPO"
```

Prepare the Rust toolchain. If `rustup` is not already available, install it for this build user using the instructions at [rustup.rs](https://rustup.rs/); this does not require a system-wide installation. Then start a new shell or load its user environment with `source "$HOME/.cargo/env"`.
```bash
rustup default stable
rustup target add x86_64-unknown-freebsd
```

### 1.2. Prepare directory structure
```bash
mkdir -pv $MAGNUM_BOOTSTRAP/{sources,tools,sysroot,build}

# MOUNT OR SYMLINK $MAGNUM_BOOTSTRAP/sysroot HERE IF USING EXTERNAL TARGET LOCATION

mkdir -pv $MAGNUM_BOOTSTRAP/sysroot/{boot,dev,etc,home,mnt,root,run,tmp}
mkdir -pv $MAGNUM_BOOTSTRAP/sysroot/usr/{bin,include,lib,share}
mkdir -pv $MAGNUM_BOOTSTRAP/sysroot/var/{log,empty,cache,tmp}
mkdir -pv $MAGNUM_BOOTSTRAP/sysroot/var/spool/mail
chmod 1777 $MAGNUM_BOOTSTRAP/sysroot/tmp
chmod 1777 $MAGNUM_BOOTSTRAP/sysroot/var/tmp
chmod 0555 $MAGNUM_BOOTSTRAP/sysroot/var/empty
chmod 0750 $MAGNUM_BOOTSTRAP/sysroot/root
chmod 0755 $MAGNUM_BOOTSTRAP/sysroot/var/spool
chmod 1777 $MAGNUM_BOOTSTRAP/sysroot/var/spool/mail

# Merged-usr layout
ln -sfn usr/bin $MAGNUM_BOOTSTRAP/sysroot/bin
ln -sfn usr/bin $MAGNUM_BOOTSTRAP/sysroot/sbin
ln -sfn usr/lib $MAGNUM_BOOTSTRAP/sysroot/lib
ln -sfn lib $MAGNUM_BOOTSTRAP/sysroot/usr/libexec
ln -sfn usr/lib $MAGNUM_BOOTSTRAP/sysroot/libexec
ln -sfn bin $MAGNUM_BOOTSTRAP/sysroot/usr/sbin

ln -sfn ../run $MAGNUM_BOOTSTRAP/sysroot/var/run

# Configure default install paths for merged-usr layout
mkdir -pv $MAGNUM_BOOTSTRAP/sysroot/usr/share
cat > $MAGNUM_BOOTSTRAP/sysroot/usr/share/config.site << "EOF"
prefix=/usr
sysconfdir=/etc
localstatedir=/var
bindir=/usr/bin
sbindir=/usr/bin
libdir=/usr/lib
libexecdir=/usr/lib
EOF
```

### 1.3. Download sources

Run:
```bash
cd $MAGNUM_BOOTSTRAP/sources

"$MAGNUM_REPO"/build-bootstrap/download-sources.sh
```

## 2. FREEBSD LIBC, DYNAMIC LINKER, KERNEL AND ESSENTIAL UTILITIES

In the bootstrap stage we use the host's **Clang/LLD toolchain** to cross-compile FreeBSD's headers, `libc`, dynamic linker, and kernel for `$MAGNUM_TGT`.

This avoids rebuilding the cross-GCC toolchain in stages. Using GCC here would require an initial compiler before the target FreeBSD headers and runtime exist, then another build after those components are installed. Clang/LLD can build the FreeBSD base components directly, so section 3 can build the cross-GCC once with the target headers and runtime already available.

### 2.1. Unpack FreeBSD source 
```bash
cd $MAGNUM_BOOTSTRAP/sources
tar -xf freebsd.tar.xz -C $MAGNUM_BOOTSTRAP/build # Unpacks into $MAGNUM_BOOTSTRAP/build/usr/src

mv $MAGNUM_BOOTSTRAP/build/usr/src $MAGNUM_BOOTSTRAP/build/freebsd-src
rmdir $MAGNUM_BOOTSTRAP/build/usr
```

### 2.2. Create `src.conf` for FreeBSD build
```bash
# Minimal configuration only for bootstrap system
cat > $MAGNUM_BOOTSTRAP/build/src.conf << "EOF"
WITHOUT_TOOLCHAIN=yes
WITHOUT_CLANG=yes
WITHOUT_CLANG_BOOTSTRAP=yes
WITHOUT_LLD=yes
WITHOUT_LLD_BOOTSTRAP=yes
WITHOUT_LLDB=yes
WITHOUT_LLVM_TARGET_ALL=yes
WITHOUT_WERROR=yes
WITHOUT_NLS=yes
WITHOUT_OFED=yes

WITHOUT_OPENSSH=yes
WITHOUT_SENDMAIL=yes
WITHOUT_MAIL=yes
WITHOUT_KERBEROS=yes
WITHOUT_GSSAPI=yes
WITHOUT_UNBOUND=yes
WITHOUT_NTP=yes
WITHOUT_WIRELESS=yes
WITHOUT_WPA_SUPPLICANT_EAPOL=yes
WITHOUT_BLUETOOTH=yes
WITHOUT_BHYVE=yes
WITHOUT_LPR=yes
WITHOUT_NIS=yes
WITHOUT_GAMES=yes
WITHOUT_TCSH=yes
WITHOUT_VI=yes
WITHOUT_FREEBSD_UPDATE=yes
WITHOUT_PKG=yes
WITHOUT_PORTSNAP=yes
WITHOUT_INETD=yes
WITHOUT_TALK=yes
WITHOUT_TELNET=yes
WITHOUT_TFTP=yes
WITHOUT_FTP=yes
WITHOUT_PAM=yes
WITHOUT_RCMDS=yes
WITHOUT_ZFS=yes
WITHOUT_FLOPPY=yes
WITHOUT_HYPERV=yes
WITHOUT_TESTS=yes
WITHOUT_PROFILE=yes
WITHOUT_DEBUG_FILES=yes
WITHOUT_MANCOMPRESS=yes
WITHOUT_KERNEL_SYMBOLS=yes
WITHOUT_LIB32=yes
EOF
```

### 2.3. Build only headers, libraries, kernel, dynamic linker and essential utilities

Instead of `buildworld`, we invoke FreeBSD's internal targets to build the temporary bootstrap environment, `includes`, `libraries`, the runtime dynamic linker (`libexec/rtld-elf`), and the `GENERIC` kernel.
At this point, we use native host `clang` as a cross-compiler to avoid issues with unfull cross-`gcc` build.

#### 2.3.1. Patch FreeBSD sources and configure the build
```bash
export MAKEOBJDIRPREFIX=$MAGNUM_BOOTSTRAP/build/obj
mkdir -pv $MAKEOBJDIRPREFIX

cd $MAGNUM_BOOTSTRAP/build/freebsd-src

# 1. prevent a clash with glibc's st_mtimespec macro on Linux host
awk '
    /^[[:space:]]*#[[:space:]]*(if|ifdef|ifndef)([[:space:](]|$)/ {
        depth++
        has_inc[depth] = 0
    }
    /^[[:space:]]*#[[:space:]]*include[[:space:]]/ {
        if (depth == 0) { last = NR }
        else { has_inc[depth] = 1 }
    }
    /^[[:space:]]*#[[:space:]]*endif([[:space:]]|$)/ {
        if (depth > 0) {
            if (has_inc[depth]) {
                if (depth == 1) { last = NR }
                else { has_inc[depth - 1] = 1 }
            }
            depth--
        }
    }
    { lines[NR] = $0 }
    END {
        if (!last) {
            print "ERROR: no top-level #include found" > "/dev/stderr"
            exit 1
        }
        for (i = 1; i <= NR; i++) {
            print lines[i]
            if (i == last) {
                print "#ifdef st_mtimespec"
                print "#undef st_mtimespec"
                print "#endif"
            }
        }
    }
' contrib/mtree/specspec.c > contrib/mtree/specspec.c.new
mv contrib/mtree/specspec.c.new contrib/mtree/specspec.c

# 2. fix const-qualifier error with OpenSSL 4.0+ on Linux host
grep -qE '^[[:space:]]*X509_NAME \*name;' usr.sbin/certctl/certctl.c \
    || { echo "ERROR: X509_NAME pattern not found in certctl.c" >&2; false; } &&
    sed -i -E 's/^([[:space:]]*)X509_NAME \*name;/\1const X509_NAME *name;/' usr.sbin/certctl/certctl.c

# 3. fix const-preserving strchr() error with glibc C23 on Linux host
grep -qE "strchr\(msgs\.(yesstr|nostr), ':'\)" usr.bin/localedef/messages.c \
    || { echo "ERROR: strchr pattern not found in messages.c" >&2; false; } &&
    sed -i "s/strchr(msgs\.\(yesstr\|nostr\), ':')/(char *)strchr(msgs.\1, ':')/g" usr.bin/localedef/messages.c

# 4. keep FreeBSD mount/fsck source changes shared with the package build
"$MAGNUM_REPO/pkgbuilds/core/freebsd/patch-source.sh"

export CC=/usr/bin/clang
export CXX=/usr/bin/clang++
export CPP=/usr/bin/clang-cpp
export LD=/usr/bin/ld.lld

export XCC=/usr/bin/clang
export XCXX=/usr/bin/clang++
export XCPP=/usr/bin/clang-cpp
export XLD=/usr/bin/ld.lld

CLANG_ARGS="\
    --host-bindir=/usr/bin \
    TARGET=amd64 \
    TARGET_ARCH=amd64 \
    SRCCONF=$MAGNUM_BOOTSTRAP/build/src.conf \
    __MAKE_CONF=/dev/null \
    COMPILER_TYPE=clang \
    X_COMPILER_TYPE=clang \
    LINKER_TYPE=lld \
    X_LINKER_TYPE=lld \
    MK_WERROR=no"

```

#### 2.3.2. Build host tools
```bash
# host tools
MAKEFLAGS="-j1" python3 tools/build/make.py $CLANG_ARGS \
    -DWITH_DISK_IMAGE_TOOLS_BOOTSTRAP \
    _worldtmp _legacy _bootstrap-tools _build-tools _cross-tools

```

#### 2.3.3. Build headers and libraries
```bash
# headers and libraries
python3 tools/build/make.py $CLANG_ARGS -f Makefile.inc1 -j$(nproc) \
    _includes _libraries

```

#### 2.3.4. Build the kernel and dynamic linker
```bash
# kernel
python3 tools/build/make.py $CLANG_ARGS -j$(nproc) \
    KERNCONF=GENERIC buildkernel

# dynamic linker
MAKEFLAGS="" python3 tools/build/make.py $CLANG_ARGS buildenv \
    BUILDENV_SHELL="/bin/sh -c 'cd libexec/rtld-elf && if command -v bmake >/dev/null 2>&1; then bmake obj depend all; else make obj depend all; fi'"
```

#### 2.3.5. Build essential static utilities
```bash
# essential utilities
# built ahead of the loop because later utilities depend on it
MAKEFLAGS="" python3 tools/build/make.py $CLANG_ARGS buildenv \
    BUILDENV_SHELL="/bin/sh -c 'cd sbin/reroot_seed && bmake obj && bmake depend && bmake all'" \
    || { echo "FAILED: sbin/reroot_seed" >&2; false; }

failed=0
ESSENTIAL_UTILS=(
    # Core kernel, device & boot inspection
    sbin/dmesg sbin/sysctl bin/kenv sbin/devfs
    sbin/kldstat sbin/kldload sbin/kldunload
    # Storage & filesystems
    sbin/mount sbin/mount_msdosfs sbin/mount_nullfs sbin/umount
    sbin/fsck sbin/fsck_ffs sbin/fsck_msdosfs sbin/newfs sbin/newfs_msdos
    sbin/swapon sbin/mdconfig
    # Networking & runtime linker
    sbin/ifconfig sbin/ping sbin/route sbin/ldconfig
    # Process, resource & jail control
    bin/hostname bin/kill bin/pkill bin/ps usr.bin/w usr.bin/top
    usr.bin/procstat usr.bin/fstat
    bin/cpuset usr.bin/proccontrol usr.bin/rctl
    usr.sbin/jail usr.sbin/jexec usr.sbin/jls
)

for sub in "${ESSENTIAL_UTILS[@]}"; do
    MAKEFLAGS="" python3 tools/build/make.py $CLANG_ARGS buildenv \
        BUILDENV_SHELL="/bin/sh -c 'cd $sub && bmake obj && bmake depend && bmake all NO_SHARED=YES MK_DYNAMICROOT=no LDSTATIC=-static'" \
        || { echo "FAILED: $sub" >&2; failed=1; break; }
done
if [ "$failed" -ne 0 ]; then
    echo "ERROR: at least one essential utility failed; stopping before install." >&2
    false
fi
```

### 2.4. Install dynamic linker, kernel and libraries/headers to `$MAGNUM_BOOTSTRAP/sysroot`

```bash
OBJ="${MAKEOBJDIRPREFIX}$(realpath "$MAGNUM_BOOTSTRAP/build/freebsd-src")/amd64.amd64"
WORLDTMP="$OBJ/tmp"

# 1. Install dynamic linker
cp -f "$OBJ/libexec/rtld-elf/ld-elf.so.1" $MAGNUM_BOOTSTRAP/sysroot/usr/lib/ld-elf.so.1
chmod 555 $MAGNUM_BOOTSTRAP/sysroot/usr/lib/ld-elf.so.1

# 2. Install GENERIC kernel and modules to $MAGNUM_BOOTSTRAP/sysroot/boot
python3 tools/build/make.py $CLANG_ARGS \
    KERNCONF=GENERIC DESTDIR=$MAGNUM_BOOTSTRAP/sysroot NO_ROOT=yes installkernel

cp -f $MAGNUM_BOOTSTRAP/build/freebsd-src/sys/amd64/conf/GENERIC.hints $MAGNUM_BOOTSTRAP/sysroot/boot/device.hints

# 3. Copy headers (dereferencing symlinks), libraries, and i18n/locale data from WORLDTMP
cp -rL $WORLDTMP/usr/include/* $MAGNUM_BOOTSTRAP/sysroot/usr/include/
cp -a "$WORLDTMP/lib/." "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/"
for f in "$WORLDTMP/usr/lib/"*; do
    [ -e "$f" ] || [ -L "$f" ] || continue
    base="${f##*/}"
    if [ -L "$f" ] && [ "$(basename -- "$(readlink "$f")")" = "$base" ] && [ -e "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/$base" ]; then
        continue
    fi
    cp -a "$f" "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/"
done
[ -d "$WORLDTMP/usr/share/locale" ] && cp -a "$WORLDTMP/usr/share/locale" $MAGNUM_BOOTSTRAP/sysroot/usr/share/
[ -d "$WORLDTMP/usr/share/i18n" ] && cp -a "$WORLDTMP/usr/share/i18n" $MAGNUM_BOOTSTRAP/sysroot/usr/share/

# 4. Install static essential utilities built in 2.3
for sub in "${ESSENTIAL_UTILS[@]}"; do
    bin=${sub##*/}
    dst=$bin
    case "$bin" in
        mount_*) dst="mount.${bin#mount_}" ;;
        fsck_*) dst="fsck.${bin#fsck_}" ;;
    esac
    install -Dm755 "$OBJ/$sub/$bin" "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/$dst"
done

ln -sfv fsck.ffs $MAGNUM_BOOTSTRAP/sysroot/usr/bin/fsck.ufs
ln -sfv pkill  $MAGNUM_BOOTSTRAP/sysroot/usr/bin/pgrep
ln -sfv w      $MAGNUM_BOOTSTRAP/sysroot/usr/bin/uptime
ln -sfv swapon $MAGNUM_BOOTSTRAP/sysroot/usr/bin/swapoff
ln -sfv swapon $MAGNUM_BOOTSTRAP/sysroot/usr/bin/swapctl

unset OBJ WORLDTMP bin dst

rm -f $MAGNUM_BOOTSTRAP/sysroot/METALOG # this will not be needed

unset CC CXX CPP LD XCC XCXX XCPP XLD CLANG_ARGS
```

### 2.5. Prune unneeded FreeBSD libraries/headers and normalize merged-usr symlinks

Remove headers and libraries that will be replaced by standalone upstream packages, drop unused FreeBSD subsystems while retaining core static archives, and flatten `../../lib/*` symlinks so every shared library resolves cleanly inside the merged-usr layout. `libgcc_s` is intentionally omitted: §3 builds the target GCC runtime under `$MAGNUM_BOOTSTRAP/tools` before any upstream target programs are compiled, and §6 installs that runtime into the final sysroot.

```bash
cd $MAGNUM_BOOTSTRAP/sysroot/usr/lib
mkdir -p $MAGNUM_BOOTSTRAP/sysroot/usr/lib.keep

for item in \
    ld-elf.so.1 \
    crt1.o Scrt1.o crti.o crtn.o \
    crtbegin.o crtbeginS.o crtbeginT.o crtend.o crtendS.o \
    libc.so* libc.a libc_nonshared.a \
    libsys.so* libsys.a \
    libm.so* libm.a \
    libthr.so* libthr.a libpthread.a libpthread.so* \
    librt.so* librt.a \
    libdl.so* libdl.a \
    libcrypt.so* libcrypt.a libcrypt_real.a \
    libutil.so* libutil.a \
    libssp.so* libssp_nonshared.a \
    libelf.so* libexecinfo.so* libmd.so* \
    libkvm.so* libkvm.a \
    libmemstat.so* libmemstat.a \
    libprocstat.so* libprocstat.a \
    libdevstat.so* libdevstat.a \
    i18n; do
    [ -e "$item" ] || [ -L "$item" ] && mv "$item" $MAGNUM_BOOTSTRAP/sysroot/usr/lib.keep/
done

cd $MAGNUM_BOOTSTRAP/sysroot/usr
rm -rf $MAGNUM_BOOTSTRAP/sysroot/usr/lib
mv $MAGNUM_BOOTSTRAP/sysroot/usr/lib.keep $MAGNUM_BOOTSTRAP/sysroot/usr/lib
cd $MAGNUM_BOOTSTRAP/sysroot/usr/lib

# Flatten ../../lib/* symlinks to relative same-directory links for merged-usr
for link in *.so*; do
    if [ -L "$link" ]; then
        target=$(readlink "$link")
        case "$target" in
            ../../lib/*|/lib/*)
                base="${target##*/}"
                if [ "$base" = "$link" ]; then
                    echo "ERROR: refusing self-referential symlink $link -> $target" >&2
                    false
                else
                    ln -sfn "$base" "$link"
                fi
                ;;
        esac
    fi
done

INC=$MAGNUM_BOOTSTRAP/sysroot/usr/include

# Replaced by upstream packages (ncurses, readline, zlib, bzip2, xz, zstd, expat, openssl, libarchive, file)
rm -rf \
    "$INC"/{openssl,lzma,edit,readline} \
    "$INC"/{curses,ncurses,ncurses_dll,term,termcap,unctrl,panel,menu,form,eti}.h \
    "$INC"/{zlib,zconf,bzlib,lzma,zstd,zstd_errors,expat,expat_external,archive,archive_entry,magic}.h \
    "$INC"/{histedit,filecomplete,bsdxml,bsdxml_external,fetch}.h

rm -f "$INC"/security/{openpam,pam_}*.h

# Clang/LLVM/libc++ headers (Magnum uses GCC + libstdc++ by default)
rm -rf \
    "$INC"/c++ \
    "$INC"/{Block,Block_private,__libunwind_config,libunwind,unwind,unwind_arm_ehabi,unwind_itanium,omp}.h

unset INC
```

### 2.6. Install makefs tool to $MAGNUM_BOOTSTRAP/tools
```bash
MAKEFS_BIN=$(find "$MAKEOBJDIRPREFIX" -path '*/tmp/legacy/*' -name makefs -type f -executable 2>/dev/null | head -n 1)
if [ -n "$MAKEFS_BIN" ]; then
    install -Dm755 "$MAKEFS_BIN" "$MAGNUM_BOOTSTRAP/tools/bin/makefs"
else
    echo "ERROR: host makefs not found under $MAKEOBJDIRPREFIX/*/tmp/legacy" >&2
    false
fi

unset MAKEOBJDIRPREFIX MAKEFS_BIN
```

## 3. CROSS-TOOLCHAIN

### 3.1. Cross-binutils
```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/binutils.tar.xz
cd binutils-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/binutils/patch-source.sh"

mkdir -p build && cd build

CONFIG_SITE="" \
CC=gcc CXX=g++ AR=ar RANLIB=ranlib \
../configure \
    --target=$MAGNUM_TGT \
    --prefix=$MAGNUM_BOOTSTRAP/tools \
    --with-sysroot=$MAGNUM_BOOTSTRAP/sysroot \
    --disable-nls \
    --disable-werror \
    --enable-default-hash-style=gnu

make
make install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 3.2. Cross-GCC

```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/gcc.tar.xz
cd gcc-*
LOC_TEMP=$(pwd)

tar -xf "$MAGNUM_BOOTSTRAP/sources/gmp.tar.xz" -C "$LOC_TEMP"
tar -xf "$MAGNUM_BOOTSTRAP/sources/mpfr.tar.xz" -C "$LOC_TEMP"
tar -xf "$MAGNUM_BOOTSTRAP/sources/mpc.tar.gz" -C "$LOC_TEMP"
tar -xf "$MAGNUM_BOOTSTRAP/sources/isl.tar.xz" -C "$LOC_TEMP"
mv "$LOC_TEMP"/gmp-* "$LOC_TEMP/gmp"
mv "$LOC_TEMP"/mpfr-* "$LOC_TEMP/mpfr"
mv "$LOC_TEMP"/mpc-* "$LOC_TEMP/mpc"
mv "$LOC_TEMP"/isl-* "$LOC_TEMP/isl"
"$MAGNUM_REPO/pkgbuilds/core/gcc/patch-source.sh"

mkdir -p build && cd build

export GCC_FREEBSD_SYSROOT="$MAGNUM_BOOTSTRAP/sysroot"
CONFIG_SITE="" \
ac_cv_header_sys_sysctl_h=no \
CC=gcc CXX=g++ CPP=cpp AR=ar RANLIB=ranlib STRIP=strip NM=nm LD=ld \
../configure \
    --target=$MAGNUM_TGT \
    --prefix=$MAGNUM_BOOTSTRAP/tools \
    --with-sysroot=$MAGNUM_BOOTSTRAP/sysroot \
    --enable-languages=c,c++ \
    --disable-nls \
    --disable-multilib \
    --disable-bootstrap \
    --disable-libsanitizer \
    --disable-libssp \
    --disable-libquadmath \
    --disable-libgomp \
    --enable-shared \
    --enable-threads=posix

ac_cv_header_sys_sysctl_h=no make all-gcc
make
make install
unset GCC_FREEBSD_SYSROOT

# The cross compiler must have its target shared runtime before later
# packages are linked. It lives under $MAGNUM_BOOTSTRAP/tools until section 6 installs
# the target-native GCC runtime into the sysroot.
libgcc_s=$("$MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-gcc" -print-file-name=libgcc_s.so.1)
case "$libgcc_s" in
    */*) [ -f "$libgcc_s" ] || { echo "ERROR: cross GCC libgcc_s not found: $libgcc_s" >&2; false; } ;;
    *)   echo "ERROR: cross GCC could not resolve libgcc_s.so.1" >&2; false ;;
esac
unset libgcc_s

ln -sfv ${MAGNUM_TGT}-gcc $MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-cc
ln -sfv ${MAGNUM_TGT}-g++ $MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-c++

# Clean GCC include-fixed headers except limits.h/syslimits.h wrappers
for gcc_dir in "$MAGNUM_BOOTSTRAP/tools/lib/gcc/${MAGNUM_TGT}/"*; do
    [ -d "$gcc_dir/include-fixed" ] || continue
    find "$gcc_dir/include-fixed" -mindepth 1 -maxdepth 1 \
        ! -name 'limits.h' ! -name 'syslimits.h' -exec rm -rf {} +
done

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 3.3. pkg-config wrapper
```bash
cat > $MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-pkg-config << EOF
#!/bin/sh
export PKG_CONFIG_DIR=
export PKG_CONFIG_LIBDIR=$MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig:$MAGNUM_BOOTSTRAP/sysroot/usr/share/pkgconfig
export PKG_CONFIG_SYSROOT_DIR=$MAGNUM_BOOTSTRAP/sysroot
exec pkg-config "\$@"
EOF
chmod +x $MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-pkg-config
```

## 4. BASE LIBRARIES
Export the cross-compilation environment using the cross-GCC toolchain created in section 3.

```bash
export CONFIG_SITE=$MAGNUM_BOOTSTRAP/sysroot/usr/share/config.site
export PKG_CONFIG="${MAGNUM_TGT}-pkg-config"

export CC=${MAGNUM_TGT}-gcc
export CXX=${MAGNUM_TGT}-g++
export CPP=${MAGNUM_TGT}-cpp
export CXXCPP="${MAGNUM_TGT}-g++ -E"
export AR=${MAGNUM_TGT}-ar
export RANLIB=${MAGNUM_TGT}-ranlib
export STRIP=${MAGNUM_TGT}-strip
export NM=${MAGNUM_TGT}-nm
export LD=${MAGNUM_TGT}-ld

CROSS_ARGS="\
    --host=$MAGNUM_TGT \
    --build=$(gcc -dumpmachine) \
    --disable-nls"
```

### 4.1. Core libraries

#### 4.1.1. ncurses
```bash
# 1. ncurses
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/ncurses.tar.gz
cd ncurses-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS \
    --with-shared --without-debug --without-ada \
    --enable-widec --enable-overwrite --enable-pc-files \
    --with-termlib \
    --with-pkg-config-libdir=/usr/lib/pkgconfig

make ARFLAGS="-curv" && make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot TIC_PATH=tic install
ln -sfv libncursesw.so $MAGNUM_BOOTSTRAP/sysroot/usr/lib/libncurses.so
ln -sfv libtinfow.so   $MAGNUM_BOOTSTRAP/sysroot/usr/lib/libtinfo.so
ln -sfv ncursesw.pc    $MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig/ncurses.pc
ln -sfv tinfow.pc $MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig/tinfo.pc

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.2. readline
```bash
# 2. readline
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/readline.tar.gz
cd readline-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS --with-curses --disable-static
make SHLIB_LIBS="-lncursesw"
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.3. zlib
```bash
# 3. zlib
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/zlib.tar.xz
cd zlib-*
LOC_TEMP=$(pwd)

CHOST=$MAGNUM_TGT ./configure --prefix=/usr --libdir=/usr/lib
make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.4. bzip2
```bash
# 4. bzip2 (libbz2 + bzip2/bunzip2)
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/bzip2.tar.gz
cd bzip2-*
LOC_TEMP=$(pwd)

make -f Makefile-libbz2_so CC=$CC AR=$AR RANLIB=$RANLIB
make bzip2 CC=$CC AR=$AR RANLIB=$RANLIB
install -Dm755 bzip2 $MAGNUM_BOOTSTRAP/sysroot/usr/bin/bzip2
ln -sfv bzip2 $MAGNUM_BOOTSTRAP/sysroot/usr/bin/bunzip2
ln -sfv bzip2 $MAGNUM_BOOTSTRAP/sysroot/usr/bin/bzcat
install -Dm644 bzlib.h $MAGNUM_BOOTSTRAP/sysroot/usr/include/bzlib.h
cp -av libbz2.so* $MAGNUM_BOOTSTRAP/sysroot/usr/lib/

bz2_so=$(find . -maxdepth 1 -type f -name 'libbz2.so.*' -printf '%f\n')
if [ -n "$bz2_so" ] && [ "$(printf '%s\n' "$bz2_so" | wc -l)" -eq 1 ]; then
    ln -sfv "$bz2_so" $MAGNUM_BOOTSTRAP/sysroot/usr/lib/libbz2.so
else
    echo "ERROR: expected 1 real libbz2.so.* file, found: $bz2_so" >&2
    false
fi
unset bz2_so

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.5. xz
```bash
# 5. xz
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/xz.tar.xz
cd xz-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS --disable-static --disable-doc
make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.6. zstd
```bash
# 6. zstd
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/zstd.tar.gz
cd zstd-*
LOC_TEMP=$(pwd)

make CC=$CC AR=$AR PREFIX=/usr LIBDIR=/usr/lib
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot PREFIX=/usr LIBDIR=/usr/lib install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.7. expat
```bash
# 7. expat
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/expat.tar.xz
cd expat-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS --disable-static

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

#### 4.1.8. libffi
```bash
# 8. libffi
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/libffi.tar.gz
cd libffi-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS --disable-static

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

# Remove libtool .la files so downstream packages don't leak host /usr/lib paths
rm -f $MAGNUM_BOOTSTRAP/sysroot/usr/lib/*.la
```

### 4.2. OpenSSL
```bash
# 1. OpenSSL
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/openssl.tar.gz
cd openssl-*
LOC_TEMP=$(pwd)

env -u CC -u CXX -u CPP -u CXXCPP -u AR -u RANLIB -u STRIP -u NM -u LD \
    ./Configure BSD-x86_64 \
        --prefix=/usr \
        --openssldir=/etc/ssl \
        --libdir=lib \
        shared zlib-dynamic \
        --cross-compile-prefix=${MAGNUM_TGT}-

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install_sw install_ssldirs

install -Dm644 "$MAGNUM_BOOTSTRAP/sources/cacert.pem" "$MAGNUM_BOOTSTRAP/sysroot/etc/ssl/cert.pem"

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

### 4.3. libarchive
```bash
# 2. libarchive
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/libarchive.tar.xz
cd libarchive-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS \
    --disable-static \
    --with-zlib --with-bz2lib --with-lzma --with-zstd --with-openssl \
    --without-xml2 --with-expat

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install
sed -i 's|'"${MAGNUM_BOOTSTRAP}"'/sysroot/usr|/usr|g' "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig/libarchive.pc"

rm -f $MAGNUM_BOOTSTRAP/sysroot/usr/lib/*.la

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 4.4. HTTP/2 and HTTP/3 libraries
`curl` uses nghttp2 for HTTP/2. HTTP/3 uses nghttp3 together with ngtcp2's OpenSSL backend. Build these after OpenSSL and before curl.

```bash
# nghttp2 (HTTP/2)
cd "$MAGNUM_BOOTSTRAP/build"
tar -xf "$MAGNUM_BOOTSTRAP/sources/nghttp2.tar.gz"
cd nghttp2-*
LOC_TEMP=$(pwd)
./configure $CROSS_ARGS --disable-static --enable-lib-only
make
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install
cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"

# nghttp3 (HTTP/3 framing and QPACK)
tar -xf "$MAGNUM_BOOTSTRAP/sources/nghttp3.tar.gz"
cd nghttp3-*
LOC_TEMP=$(pwd)
autoreconf -fi
./configure $CROSS_ARGS --enable-lib-only
make
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install
cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"

# ngtcp2 (QUIC transport with OpenSSL backend)
tar -xf "$MAGNUM_BOOTSTRAP/sources/ngtcp2.tar.xz"
cd ngtcp2-*
LOC_TEMP=$(pwd)
autoreconf -fi
PKG_CONFIG_PATH="$MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig" \
CPPFLAGS="--sysroot=$MAGNUM_BOOTSTRAP/sysroot -I$MAGNUM_BOOTSTRAP/sysroot/usr/include" \
LDFLAGS="--sysroot=$MAGNUM_BOOTSTRAP/sysroot -L$MAGNUM_BOOTSTRAP/sysroot/usr/lib" \
./configure $CROSS_ARGS --enable-lib-only --with-openssl
make
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install
cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"

rm -f "$MAGNUM_BOOTSTRAP/sysroot/usr/lib"/*.la
```

## 5. GNU SHELL AND ESSENTIAL UTILITIES

### 5.1. bash
```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/bash.tar.gz
cd bash-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/bash/patch-source.sh"

ac_cv_func_strchrnul=yes ./configure $CROSS_ARGS \
    --without-bash-malloc \
    --with-installed-readline

sed -i \
    -e 's|^RL_LIBDIR = /usr/lib$|RL_LIBDIR = |' \
    -e 's|^HIST_LIBDIR = /usr/lib$|HIST_LIBDIR = |' \
    -e "s|^RL_INCLUDEDIR = /usr/include$|RL_INCLUDEDIR = $MAGNUM_BOOTSTRAP/sysroot/usr/include|" Makefile

make CC_FOR_BUILD="gcc -std=gnu17"
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install
ln -sfv bash $MAGNUM_BOOTSTRAP/sysroot/usr/bin/sh

install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/bash/bash.bashrc" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/bash.bashrc"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/bash/skel.bashrc" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/skel/.bashrc"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/bash/skel.bash_profile" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/skel/.bash_profile"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/bash/skel.bashrc" \
    "$MAGNUM_BOOTSTRAP/sysroot/root/.bashrc"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/bash/skel.bash_profile" \
    "$MAGNUM_BOOTSTRAP/sysroot/root/.bash_profile"

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 5.1.1. bash-completion
```bash
cd "$MAGNUM_BOOTSTRAP/build"
tar -xf "$MAGNUM_BOOTSTRAP/sources/bash-completion.tar.xz"
cd bash-completion-*
LOC_TEMP=$(pwd)

./configure --prefix=/usr --sysconfdir=/etc
make
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install

cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"

```

### 5.2. coreutils
```bash
# 2. coreutils
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/coreutils.tar.xz
cd coreutils-*
LOC_TEMP=$(pwd)

# uname -o = "Magnum"
"$MAGNUM_REPO/pkgbuilds/core/coreutils/patch-source.sh"

./configure $CROSS_ARGS --enable-no-install-program=kill,uptime
make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 5.3. Standard GNU & build utilities
```bash
failed=0
for name in sed grep gawk diffutils findutils patch tar gzip less \
            make m4 bison flex file time pkgconf which; do
    shopt -s nullglob
    tarballs=("$MAGNUM_BOOTSTRAP/sources/${name}".tar.*)
    shopt -u nullglob
    if (( ${#tarballs[@]} == 0 )); then
        echo "FAILED: no tarball found for $name" >&2
        failed=1
        break
    fi
    tarball="${tarballs[0]}"

    workdir="$MAGNUM_BOOTSTRAP/build/.build-$name"
    rm -rf "$workdir" && mkdir -p "$workdir"
    cd "$MAGNUM_BOOTSTRAP/build"
    tar -xf "$tarball" -C "$workdir" || { echo "FAILED: $name (extract)" >&2; failed=1; break; }
    cd "$workdir"/* || { echo "FAILED: $name (cd)" >&2; failed=1; break; }
    LOC_TEMP=$(pwd)

    if [ "$name" = "file" ]; then
        mkdir -p build-host && (
            cd build-host && \
                env -u CC -u CXX -u CPP -u CXXCPP -u AR -u RANLIB \
                    -u STRIP -u NM -u LD -u PKG_CONFIG \
                    CONFIG_SITE="" ../configure \
                    --disable-shared --disable-bzlib --disable-libseccomp \
                    --disable-xzlib --disable-zlib --disable-zstd --disable-lzlib && \
                make
        ) || { echo "FAILED: $name (host build)" >&2; failed=1; break; }
    fi

    extra_cfg=()
    case "$name" in
        flex)    extra_cfg=(ac_cv_func_malloc_0_nonnull=yes ac_cv_func_realloc_0_nonnull=yes) ;;
        pkgconf) extra_cfg=(--with-pkg-config-dir=/usr/lib/pkgconfig:/usr/share/pkgconfig) ;;
    esac

    ./configure $CROSS_ARGS gl_cv_func_strcasecmp_works=yes "${extra_cfg[@]}" \
        || { echo "FAILED: $name (configure)" >&2; failed=1; break; }

    if [ "$name" = "file" ]; then
        make FILE_COMPILE="$LOC_TEMP/build-host/src/file" \
            || { echo "FAILED: $name (make)" >&2; failed=1; break; }
    elif [ "$name" = "which" ] || [ "$name" = "make" ]; then
        make CFLAGS="-std=gnu17 -O2 -include stdbool.h" \
            || { echo "FAILED: $name (make)" >&2; failed=1; break; }
    else
        make || { echo "FAILED: $name (make)" >&2; failed=1; break; }
    fi

    if [ "$name" = "file" ]; then
        make FILE_COMPILE="$LOC_TEMP/build-host/src/file" DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install \
            || { echo "FAILED: $name (install)" >&2; failed=1; break; }
    else
        make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install \
            || { echo "FAILED: $name (install)" >&2; failed=1; break; }
    fi

    cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$workdir"
done

if [ "$failed" -eq 0 ]; then
    ln -sfv flex $MAGNUM_BOOTSTRAP/sysroot/usr/bin/lex
    ln -sfv pkgconf $MAGNUM_BOOTSTRAP/sysroot/usr/bin/pkg-config
    rm -f $MAGNUM_BOOTSTRAP/sysroot/usr/lib/*.la
else
    echo "ERROR: package build loop failed; skipping symlinks and cleanup." >&2
    false
fi
```

### 5.4. curl
```bash
# 1. curl
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/curl.tar.xz
cd curl-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS \
    --with-openssl \
    --with-zlib \
    --with-zstd \
    --with-nghttp2 \
    --with-ngtcp2 \
    --with-nghttp3 \
    --without-libpsl \
    --with-ca-bundle=/etc/ssl/cert.pem

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install
sed -i "s|${MAGNUM_BOOTSTRAP}/sysroot/usr|/usr|g" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig/libcurl.pc" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/curl-config"

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

### 5.5. wget
```bash
# 2. wget
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/wget.tar.gz
cd wget-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/wget/patch-source.sh"

./configure $CROSS_ARGS \
    --with-ssl=openssl \
    --with-openssl \
    --disable-pcre2 \
    --disable-iri
make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

### 5.6. bmake
```bash
# 3. bmake
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/bmake.tar.gz
cd bmake
LOC_TEMP=$(pwd)

mkdir -p obj && cd obj

../configure $CROSS_ARGS \
    --with-default-sys-path=/usr/share/mk \
    --with-machine=amd64 \
    --with-machine-arch=amd64

sh make-bootstrap.sh
install -Dm755 bmake $MAGNUM_BOOTSTRAP/sysroot/usr/bin/bmake

mkdir -p $MAGNUM_BOOTSTRAP/sysroot/usr/share/mk
cp -a ../mk/. $MAGNUM_BOOTSTRAP/sysroot/usr/share/mk/
rm -f $MAGNUM_BOOTSTRAP/sysroot/usr/share/mk/install-mk

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

### 5.7. util-linux
```bash
# 4. util-linux
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/util-linux.tar.xz
cd util-linux-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/util-linux/patch-source.sh"

./configure $CROSS_ARGS \
    --prefix=/usr \
    --libdir=/usr/lib \
    --disable-liblastlog2 \
    --disable-use-tty-group \
    --disable-makeinstall-chown \
    --without-python \
    --without-systemd \
    --disable-mount \
    --disable-losetup \
    --disable-zramctl \
    --disable-fsck \
    --disable-partx \
    --disable-uuidd \
    --disable-mountpoint \
    --disable-fallocate \
    --disable-unshare \
    --disable-nsenter \
    --disable-setpriv \
    --disable-eject \
    --disable-agetty \
    --disable-cramfs \
    --disable-bfs \
    --disable-minix \
    --disable-fdformat \
    --disable-ipcs \
    --disable-ipcrm \
    --disable-hwclock \
    --disable-wdctl \
    --disable-swapon \
    --disable-lslogins \
    --disable-lsmem \
    --disable-chmem \
    --disable-rfkill \
    --disable-more \
    --disable-login \
    --disable-su \
    --disable-nologin \
    --disable-chfn-chsh \
    --disable-newgrp \
    --disable-runuser \
    --disable-kill \
    --disable-dmesg

make CFLAGS="-O2 -D__BSD_VISIBLE=1 -include xlocale.h"
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

```

### 5.8. fakeroot
```bash
# 5. fakeroot
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/fakeroot.tar.xz
cd fakeroot-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/fakeroot/patch-source.sh"

./bootstrap
./configure $CROSS_ARGS --disable-static --with-ipc=tcp
make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"

rm -f $MAGNUM_BOOTSTRAP/sysroot/usr/lib/*.la
```

### 5.9. PAM (OpenPAM)
```bash
cd "$MAGNUM_BOOTSTRAP/build"
tar -xf "$MAGNUM_BOOTSTRAP/sources/openpam.tar."*
cd openpam-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS \
    --with-modules-dir=/usr/lib \
    --disable-static

make
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install
rm -f "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/"*.la

# Magnum native PAM modules
for mod in pam_shadow pam_rootok pam_nologin; do
    "$CC" -O2 -Wall -Wextra -fPIC -shared \
        -Wl,-soname,"${mod}.so" \
        -o "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/${mod}.so" \
        "$MAGNUM_REPO/pkgbuilds/core/pam/${mod}.c" \
        -lpam -lcrypt
    chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/${mod}.so"
done

cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"
```

### 5.10. shadow
```bash
# nss_shadow.so.1
"$CC" -O2 -Wall -Wextra -fPIC -shared \
    -Wl,-soname,nss_shadow.so.1 \
    -o "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/nss_shadow.so.1" \
    "$MAGNUM_REPO/pkgbuilds/core/shadow/nss_shadow.c"
chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/nss_shadow.so.1"

# Install shadow.h and libshadow_compat.a into sysroot
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/shadow/shadow.h" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/include/shadow.h"

"$CC" -O2 -Wall -Wextra -fPIC \
    -c "$MAGNUM_REPO/pkgbuilds/core/shadow/shadow_compat.c" \
    -o "$MAGNUM_BOOTSTRAP/build/shadow_compat.o"
"$AR" rcs "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/libshadow_compat.a" "$MAGNUM_BOOTSTRAP/build/shadow_compat.o"
rm -f "$MAGNUM_BOOTSTRAP/build/shadow_compat.o"

cd "$MAGNUM_BOOTSTRAP/build"
tar -xf "$MAGNUM_BOOTSTRAP/sources/shadow.tar."*
cd shadow-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO"/pkgbuilds/core/shadow/pre-configure.sh

./configure $CROSS_ARGS \
    --with-libpam \
    --without-selinux \
    --without-audit \
    --without-tcb \
    --without-libcrack \
    --without-nscd \
    --without-btrfs \
    --without-sssd \
    --without-libbsd \
    --disable-logind \
    --disable-subids \
    --disable-man \
    --enable-shadowgrp \
    --enable-utmpx \
    LIBS="-lshadow_compat -lcrypt -lpam"

"$MAGNUM_REPO"/pkgbuilds/core/shadow/post-configure.sh

make
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install

# Install Magnum's shadow configuration.
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/shadow/login.defs" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/login.defs"

# Shadow installs its own Linux-oriented PAM policy templates. Replace them
# last with Magnum's OpenPAM-compatible service policies.
rm -rf "$MAGNUM_BOOTSTRAP/sysroot/etc/pam.d"

install -d "$MAGNUM_BOOTSTRAP/sysroot/etc/pam.d"
install -m644 "$MAGNUM_REPO"/pkgbuilds/core/pam/etc-pam.d/* \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/pam.d/"

cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"

rm -f $MAGNUM_BOOTSTRAP/sysroot/usr/lib/*.la
```

## 6. NATIVE BINUTILS AND GCC

### 6.1. binutils
```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/binutils.tar.xz
cd binutils-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/binutils/patch-source.sh"

mkdir -p build && cd build

CONFIG_SITE="" ../configure \
    --host=$MAGNUM_TGT \
    --build=$(gcc -dumpmachine) \
    --target=$MAGNUM_TGT \
    --prefix=/usr \
    --libdir=/usr/lib \
    --with-sysroot=/ \
    --disable-nls \
    --disable-werror \
    --enable-default-hash-style=gnu

make configure-binutils configure-bfd
make -C binutils sysinfo.c
[ -f ../binutils/syslex.c ] || [ -f binutils/syslex.c ] || make -C binutils syslex.c

sysinfo_c=""
if [ -f binutils/sysinfo.c ]; then
    sysinfo_c=binutils/sysinfo.c
elif [ -f ../binutils/sysinfo.c ]; then
    sysinfo_c=../binutils/sysinfo.c
fi
if [ -n "$sysinfo_c" ]; then
    gcc -O2 -Ibinutils -I../binutils -Ibfd -I../include -c "$sysinfo_c" -o binutils/sysinfo.o
    gcc -O2 -Ibinutils -I../binutils -Ibfd -I../include -c ../binutils/syslex_wrap.c -o binutils/syslex_wrap.o
    gcc -O2 -o binutils/sysinfo binutils/sysinfo.o binutils/syslex_wrap.o
else
    echo "ERROR: sysinfo.c not found in binutils/ or ../binutils/" >&2
    false
fi
unset sysinfo_c

make tooldir=/usr
make tooldir=/usr DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 6.2. GCC
Run the same package `patch-source.sh` here. GCC reads the target sysroot headers while it is being configured, so the resulting compiler embeds the FreeBSD major version. Updating the kernel within the same FreeBSD major release does not require rebuilding GCC; rebuild it when moving to a new FreeBSD major release so its target defaults match the new headers.

```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/gcc.tar.xz
cd gcc-*
LOC_TEMP=$(pwd)

tar -xf "$MAGNUM_BOOTSTRAP/sources/gmp.tar.xz" -C "$LOC_TEMP"
tar -xf "$MAGNUM_BOOTSTRAP/sources/mpfr.tar.xz" -C "$LOC_TEMP"
tar -xf "$MAGNUM_BOOTSTRAP/sources/mpc.tar.gz" -C "$LOC_TEMP"
tar -xf "$MAGNUM_BOOTSTRAP/sources/isl.tar.xz" -C "$LOC_TEMP"
mv "$LOC_TEMP"/gmp-* "$LOC_TEMP/gmp"
mv "$LOC_TEMP"/mpfr-* "$LOC_TEMP/mpfr"
mv "$LOC_TEMP"/mpc-* "$LOC_TEMP/mpc"
mv "$LOC_TEMP"/isl-* "$LOC_TEMP/isl"
"$MAGNUM_REPO/pkgbuilds/core/gcc/patch-source.sh"

mkdir -p build && cd build

export GCC_FREEBSD_SYSROOT="$MAGNUM_BOOTSTRAP/sysroot"
CONFIG_SITE="" \
../configure \
    --host=$MAGNUM_TGT \
    --build=$(gcc -dumpmachine) \
    --target=$MAGNUM_TGT \
    --prefix=/usr \
    --libdir=/usr/lib \
    --with-sysroot=/ \
    --enable-languages=c,c++ \
    --disable-nls \
    --disable-multilib \
    --disable-bootstrap \
    --disable-libsanitizer \
    --disable-libssp \
    --disable-libquadmath \
    --disable-libgomp \
    --enable-shared \
    --enable-threads=posix

make \
    CC_FOR_BUILD="gcc" \
    CXX_FOR_BUILD="g++" \
    CFLAGS_FOR_BUILD="-O2" \
    CXXFLAGS_FOR_BUILD="-O2" \
    LDFLAGS_FOR_BUILD=""

make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install
unset GCC_FREEBSD_SYSROOT
ln -sfv gcc $MAGNUM_BOOTSTRAP/sysroot/usr/bin/cc
ln -sfv g++ $MAGNUM_BOOTSTRAP/sysroot/usr/bin/c++

# Clean GCC include-fixed headers except limits.h/syslimits.h wrappers
for gcc_dir in "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/gcc/${MAGNUM_TGT}/"*; do
    [ -d "$gcc_dir/include-fixed" ] || continue
    find "$gcc_dir/include-fixed" -mindepth 1 -maxdepth 1 \
        ! -name 'limits.h' ! -name 'syslimits.h' -exec rm -rf {} +
done

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

## 7. ADDITIONAL TOOLS
### 7.1. git
```bash
cat > $MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-curl-config << EOF
#!/bin/sh
out=\$("$MAGNUM_BOOTSTRAP/sysroot/usr/bin/curl-config" "\$@") || exit \$?
printf '%s\n' "\$out" | sed \
    -e "s|-I/usr/include|-I$MAGNUM_BOOTSTRAP/sysroot/usr/include|g" \
    -e "s|-L/usr/lib|-L$MAGNUM_BOOTSTRAP/sysroot/usr/lib|g"
EOF
chmod +x $MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-curl-config

cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/git.tar.xz
cd git-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS \
    --with-openssl \
    --with-curl \
    --with-expat \
    --with-zlib \
    --without-tcltk \
    ac_cv_fread_reads_directories=no \
    ac_cv_snprintf_returns_bogus=no \
    ac_cv_iconv_omits_bom=no

make \
    uname_S=FreeBSD \
    uname_R=15.2 \
    uname_M=amd64 \
    NO_GETTEXT=YesPlease \
    NO_TCLTK=YesPlease \
    NO_ICONV=YesPlease \
    NO_PERL=YesPlease \
    CURL_CONFIG=$MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-curl-config

make \
    uname_S=FreeBSD \
    uname_R=15.2 \
    uname_M=amd64 \
    NO_GETTEXT=YesPlease \
    NO_TCLTK=YesPlease \
    NO_ICONV=YesPlease \
    NO_PERL=YesPlease \
    CURL_CONFIG=$MAGNUM_BOOTSTRAP/tools/bin/${MAGNUM_TGT}-curl-config \
    DESTDIR=$MAGNUM_BOOTSTRAP/sysroot \
    install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 7.2. nano
```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/nano.tar.xz
cd nano-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS \
    --enable-utf8 \
    --disable-mouse \
    --disable-libmagic

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 7.3. vim
```bash
cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/vim.tar.gz
cd vim-*
LOC_TEMP=$(pwd)

ac_cv_prog_CC="${MAGNUM_TGT}-gcc" \
CPPFLAGS="--sysroot=$MAGNUM_BOOTSTRAP/sysroot -I$MAGNUM_BOOTSTRAP/sysroot/usr/include" \
LDFLAGS="--sysroot=$MAGNUM_BOOTSTRAP/sysroot -L$MAGNUM_BOOTSTRAP/sysroot/usr/lib -L$MAGNUM_BOOTSTRAP/sysroot/lib" \
./configure \
    --host="${MAGNUM_TGT}" \
    --build="$(./src/config.guess 2>/dev/null || echo x86_64-pc-linux-gnu)" \
    --prefix=/usr \
    --with-tlib=tinfo \
    --enable-gui=no \
    --disable-nls \
    vim_cv_toupper_broken=no \
    vim_cv_terminfo=yes \
    vim_cv_tgetent=zero \
    vim_cv_tty_group=world \
    vim_cv_getcwd_broken=no \
    vim_cv_stat_ignores_slash=no \
    vim_cv_memmove_handles_overlap=yes \
    vim_cv_bcopy_handles_overlap=yes \
    vim_cv_memcpy_handles_overlap=yes

make
make DESTDIR=$MAGNUM_BOOTSTRAP/sysroot install
ln -sfv vim $MAGNUM_BOOTSTRAP/sysroot/usr/bin/vi

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 7.4. pacman
```bash
cat > $MAGNUM_BOOTSTRAP/build/meson-cross.ini << EOF
[binaries]
c = '${MAGNUM_TGT}-gcc'
cpp = '${MAGNUM_TGT}-g++'
ar = '${MAGNUM_TGT}-ar'
strip = '${MAGNUM_TGT}-strip'
pkg-config = '${MAGNUM_TGT}-pkg-config'

[host_machine]
system = 'freebsd'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
EOF

cd $MAGNUM_BOOTSTRAP/build
tar -xf $MAGNUM_BOOTSTRAP/sources/pacman.tar.xz
cd pacman-*
LOC_TEMP=$(pwd)

"$MAGNUM_REPO/pkgbuilds/core/pacman/patch-source.sh"

meson setup build \
    --cross-file $MAGNUM_BOOTSTRAP/build/meson-cross.ini \
    --prefix=/usr \
    --libdir=lib \
    --sysconfdir=/etc \
    --localstatedir=/var \
    -Dcurl=enabled \
    -Ddoc=disabled \
    -Dgpgme=disabled \
    -Ddoxygen=disabled \
    -Duse-git-version=false \
    -Di18n=false \
    -Dscriptlet-shell=/usr/bin/bash \
    -Dldconfig=/usr/bin/true

ninja -C build
DESTDIR=$MAGNUM_BOOTSTRAP/sysroot ninja -C build install

# makepkg checks dependencies through pacman as the calling user. Seed the
# empty local database and its ALPM format marker for read-only checks.
install -d -m 0755 "$MAGNUM_BOOTSTRAP/sysroot/var/lib/pacman/local"
printf '9\n' > "$MAGNUM_BOOTSTRAP/sysroot/var/lib/pacman/local/ALPM_DB_VERSION"

sed -i "s|stat -f '%i %N'|stat -c '%i %n'|g" \
    $MAGNUM_BOOTSTRAP/sysroot/usr/share/makepkg/util/dirsize.sh \
    $MAGNUM_BOOTSTRAP/sysroot/usr/share/makepkg/tidy/50-strip.sh \
    $MAGNUM_BOOTSTRAP/sysroot/usr/share/makepkg/tidy/50-zipman.sh

if [ -d "$MAGNUM_BOOTSTRAP/sysroot/usr/libdata/pkgconfig" ]; then
    mv -f "$MAGNUM_BOOTSTRAP/sysroot/usr/libdata/pkgconfig/"*.pc "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/pkgconfig/"
    rmdir "$MAGNUM_BOOTSTRAP/sysroot/usr/libdata/pkgconfig" "$MAGNUM_BOOTSTRAP/sysroot/usr/libdata" 2>/dev/null || true
fi

sed -i -E \
    -e "s|^CHOST=.*|CHOST=\"${MAGNUM_TGT}\"|" \
    -e "s|^PKGEXT=.*|PKGEXT='.pkg.tar.zst'|" \
    -e "s|^SRCEXT=.*|SRCEXT='.src.tar.xz'|" \
    -e "s|^CFLAGS=.*|CFLAGS=\"-O2 -pipe\"|" \
    -e "s|^CXXFLAGS=.*|CXXFLAGS=\"-O2 -pipe\"|" \
    -e "s|^LDFLAGS=.*|LDFLAGS=\"\"|" \
    -e 's|([ (])debug([ )])|\1!debug\2|g' \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/makepkg.conf"

sed -i -E \
    -e "s|^SigLevel[[:space:]]*=.*|SigLevel = Never|" \
    -e "s|^LocalFileSigLevel[[:space:]]*=.*|LocalFileSigLevel = Never|" \
    -e "s|^([[:space:]]*DownloadUser[[:space:]]*=.*)|#\1|" \
    $MAGNUM_BOOTSTRAP/sysroot/etc/pacman.conf

mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/usr/share/libalpm/hooks"
cat > $MAGNUM_BOOTSTRAP/sysroot/usr/share/libalpm/hooks/10-ldconfig.hook << "EOF"
[Trigger]
Operation = Install
Operation = Upgrade
Operation = Remove
Type = Path
Target = usr/lib/*.so*

[Action]
Description = Updating FreeBSD runtime linker hints...
When = PostTransaction
Exec = /usr/bin/ldconfig /usr/lib
EOF

cd $MAGNUM_BOOTSTRAP/build && rm -rf "$LOC_TEMP"
```

### 7.5. magnum-initd
```bash
PKG_DIR="$MAGNUM_REPO/pkgbuilds/core/magnum-initd"
TARGET_DIR="$MAGNUM_BOOTSTRAP/build/magnum-initd"
rm -rf "$TARGET_DIR" && mkdir -p "$TARGET_DIR"

CC="$CC" \
AR="$AR" \
SYSROOT="$MAGNUM_BOOTSTRAP/sysroot" \
CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER="${MAGNUM_TGT}-gcc" \
CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_RUSTFLAGS="-C link-arg=--sysroot=${MAGNUM_BOOTSTRAP}/sysroot" \
CARGO_TARGET_DIR="$TARGET_DIR" \
cargo build --manifest-path "$PKG_DIR/Cargo.toml" \
    --release --target x86_64-unknown-freebsd

BIN_DIR="$TARGET_DIR/x86_64-unknown-freebsd/release"
install -Dm755 "$BIN_DIR/magnum-initd" "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/magnum-initd"
ln -sfv magnum-initd "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/init"
install -Dm755 "$BIN_DIR/systemctl"    "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/systemctl"
install -Dm644 "$PKG_DIR/completions/systemctl" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/share/bash-completion/completions/systemctl"
ln -sfv systemctl "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/reboot"
ln -sfv systemctl "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/poweroff"
ln -sfv systemctl "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/halt"
ln -sfv systemctl "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/shutdown"
install -Dm755 "$BIN_DIR/magnum-getty" "$MAGNUM_BOOTSTRAP/sysroot/usr/bin/magnum-getty"
install -Dm755 "$BIN_DIR/sulogin-shell" "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/magnum-initd/sulogin-shell"
install -Dm755 "$BIN_DIR/fstab-mount" "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/magnum-initd/fstab-mount"
install -d "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/systemd/system"
install -m644 "$PKG_DIR"/units/* "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/systemd/system/"

rm -rf "$TARGET_DIR"
unset PKG_DIR TARGET_DIR BIN_DIR
```

### 7.6. gettext

```bash
cd "$MAGNUM_BOOTSTRAP/build"
tar -xf "$MAGNUM_BOOTSTRAP/sources/gettext.tar.xz"
cd gettext-*
LOC_TEMP=$(pwd)

./configure $CROSS_ARGS --disable-java --disable-csharp
make -j"$(nproc)"
make DESTDIR="$MAGNUM_BOOTSTRAP/sysroot" install

cd "$MAGNUM_BOOTSTRAP/build" && rm -rf "$LOC_TEMP"
```

## 8. STRIP DEBUGGING SYMBOLS

Strip executables with `--strip-all`, shared libraries with `--strip-unneeded`, and static archives plus `ld-elf.so.1` with `--strip-debug` (followed by `ranlib` on archives). Skip `/boot` and `*.o` objects so `kldload` and linking continue to work, and track inodes to preserve hardlinks (such as `git` and `usr/lib/git-core/*`).

```bash
(
    set -euo pipefail
    cd "$MAGNUM_BOOTSTRAP/sysroot"
    du -sh .

    declare -A stripped=()

    while IFS= read -r -d '' f; do
        case "$f" in
            ./boot/*|*.o) continue ;;
        esac

        ino=$(stat -c '%i' -- "$f")
        if [ -n "${stripped[$ino]:-}" ]; then
            if [ "$(stat -c '%i' -- "${stripped[$ino]}")" != "$ino" ]; then
                ln -f -- "${stripped[$ino]}" "$f"
            fi
            continue
        fi

        ftype=$(file -b -- "$f")
        strip_args=()
        is_archive=0

        if [ "$f" = "./usr/lib/ld-elf.so.1" ]; then
            strip_args=(--strip-debug)
        else
            case "$ftype" in
                ELF\ *executable*|ELF\ *pie\ executable*)
                    strip_args=(--strip-all)
                    ;;
                ELF\ *shared\ object*)
                    strip_args=(--strip-unneeded)
                    ;;
                current\ ar\ archive*)
                    strip_args=(--strip-debug)
                    is_archive=1
                    ;;
                *)
                    continue
                    ;;
            esac
        fi

        links=$(stat -c '%h' -- "$f")
        mode=$(stat -c '%04a' -- "$f")
        chmod u+w -- "$f"
        if "${MAGNUM_TGT}-strip" "${strip_args[@]}" -- "$f"; then
            if [ "$is_archive" -eq 1 ]; then
                "${MAGNUM_TGT}-ranlib" -- "$f"
            fi
            chmod "$mode" -- "$f"
            if [ "$links" -gt 1 ]; then
                stripped[$ino]="$f"
            fi
        else
            echo "WARNING: strip failed on $f (kept unstripped)" >&2
            chmod "$mode" -- "$f"
        fi
    done < <(find . -type f -print0)

    du -sh .
)
```

## 9. MINIMAL SYSTEM CONFIGURATION

### 9.1. Users, groups, NSS, and shells

```bash
cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/passwd" "$MAGNUM_BOOTSTRAP/sysroot/etc/passwd"
chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/etc/passwd"

cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/shadow" "$MAGNUM_BOOTSTRAP/sysroot/etc/shadow"
chmod 600 "$MAGNUM_BOOTSTRAP/sysroot/etc/shadow"

# Add an unpassworded account for building packages inside the bootstrap VM.
printf '%s\n' 'builder:x:1000:1000:Bootstrap Builder:/home/builder:/bin/bash' \
    >> "$MAGNUM_BOOTSTRAP/sysroot/etc/passwd"
printf '%s\n' 'builder::20000::::::' >> "$MAGNUM_BOOTSTRAP/sysroot/etc/shadow"

cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/group" "$MAGNUM_BOOTSTRAP/sysroot/etc/group"
chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/etc/group"
printf '%s\n' 'builder:x:1000:' >> "$MAGNUM_BOOTSTRAP/sysroot/etc/group"

cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/gshadow" "$MAGNUM_BOOTSTRAP/sysroot/etc/gshadow"
chmod 600 "$MAGNUM_BOOTSTRAP/sysroot/etc/gshadow"
printf '%s\n' 'builder:!::' >> "$MAGNUM_BOOTSTRAP/sysroot/etc/gshadow"

install -d -m 0750 "$MAGNUM_BOOTSTRAP/sysroot/home/builder"
cp -a "$MAGNUM_BOOTSTRAP/sysroot/etc/skel/." "$MAGNUM_BOOTSTRAP/sysroot/home/builder/"

cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/nsswitch.conf" "$MAGNUM_BOOTSTRAP/sysroot/etc/nsswitch.conf"
chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/etc/nsswitch.conf"

cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/shells" "$MAGNUM_BOOTSTRAP/sysroot/etc/shells"
chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/etc/shells"

# Keep the package's factory defaults available for future config restoration.
mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/usr/share/factory/etc"
for file in fstab group hosts nsswitch.conf passwd profile shells; do
    install -m 644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/$file" \
        "$MAGNUM_BOOTSTRAP/sysroot/usr/share/factory/etc/$file"
done
install -m 600 "$MAGNUM_REPO/pkgbuilds/core/filesystem/shadow" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/share/factory/etc/shadow"
```

### 9.2. Boot, console, init, and network configuration
```bash
# 1. /etc/fstab (matches GPT partition 2 below; root mount options are applied by mount -a)
cp "$MAGNUM_REPO/pkgbuilds/core/filesystem/fstab" "$MAGNUM_BOOTSTRAP/sysroot/etc/fstab"
cat >> "$MAGNUM_BOOTSTRAP/sysroot/etc/fstab" << "EOF"
/dev/vtbd0p2    /       ufs     rw              1   1
tmpfs           /tmp    tmpfs   rw,mode=1777    0   0
EOF

# 2. Identity & QEMU SLIRP DNS
echo "magnum-build-bootstrap" > "$MAGNUM_BOOTSTRAP/sysroot/etc/hostname"

cat > "$MAGNUM_BOOTSTRAP/sysroot/etc/hosts" << "EOF"
# Static table lookup for hostnames.
# See hosts(5) for details.
127.0.0.1   localhost magnum-build-bootstrap
::1         localhost magnum-build-bootstrap
EOF

cat > "$MAGNUM_BOOTSTRAP/sysroot/etc/resolv.conf" << "EOF"
nameserver 10.0.2.3
EOF

# Filesystem package defaults used directly by the bootstrap.
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/issue" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/issue"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/profile" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/profile"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/locale.sh" \
    "$MAGNUM_BOOTSTRAP/sysroot/etc/profile.d/locale.sh"

# Bootstrap-specific os-release, exposed at /etc/os-release through the
# standard symlink to /usr/lib/os-release.
install -d "$MAGNUM_BOOTSTRAP/sysroot/usr/lib"
cat > "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/os-release" << EOF
NAME="Magnum FreeBSD Build Bootstrap"
PRETTY_NAME="Magnum FreeBSD Build Bootstrap"
ID=magnum-build-bootstrap
ID_LIKE=magnum
BUILD_ID=bootstrap-$(date +%F)
DEFAULT_HOSTNAME=magnum-build-bootstrap
HOME_URL="https://github.com/HXM4Tech/magnum-freebsd/tree/master/build-bootstrap"
ANSI_COLOR="0;34"
EOF
chmod 644 "$MAGNUM_BOOTSTRAP/sysroot/usr/lib/os-release"
ln -sfn ../usr/lib/os-release "$MAGNUM_BOOTSTRAP/sysroot/etc/os-release"

install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/magnum-logo.ansi.txt" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/share/pixmaps/magnum-logo.ansi.txt"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/magnum-logo.txt" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/share/pixmaps/magnum-logo.txt"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/magnum-logo.png" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/share/pixmaps/magnum-logo.png"
install -Dm644 "$MAGNUM_REPO/pkgbuilds/core/filesystem/magnum-logo.svg" \
    "$MAGNUM_BOOTSTRAP/sysroot/usr/share/pixmaps/magnum-logo.svg"

# 3. systemd-compatible unit enablement & bootstrap-only network unit
mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/sysinit.target.wants"
mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/multi-user.target.wants"
mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/getty.target.wants"
mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/network.target.wants"

ln -sfv /usr/lib/systemd/system/multi-user.target "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/default.target"

cat > "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/network.service" << "EOF"
[Unit]
Description=Magnum Build Bootstrap Network (QEMU SLIRP)
After=local-fs.target
Before=network.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/bash -c 'ifconfig lo0 127.0.0.1 up; if ifconfig vtnet0 >/dev/null 2>&1; then ifconfig vtnet0 10.0.2.15 netmask 255.255.255.0 up; route add default 10.0.2.2 2>/dev/null || true; fi'

[Install]
WantedBy=network.target
EOF

ln -sfv /usr/lib/systemd/system/ldconfig.service        "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/sysinit.target.wants/"
ln -sfv /usr/lib/systemd/system/network.target          "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/multi-user.target.wants/"
ln -sfv /usr/lib/systemd/system/remote-fs.target        "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/multi-user.target.wants/"
ln -sfv /usr/lib/systemd/system/getty@.service          "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/getty.target.wants/getty@ttyv0.service"
ln -sfv /usr/lib/systemd/system/getty@.service          "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/getty.target.wants/getty@ttyu0.service"

ln -sfv /etc/systemd/system/network.service             "$MAGNUM_BOOTSTRAP/sysroot/etc/systemd/system/network.target.wants/"
```

## 10. BUILD THE GRUB BOOTABLE DISK IMAGE

### 10.1. Create grub.cfg
```bash
mkdir -p "$MAGNUM_BOOTSTRAP/sysroot/boot/grub"
cat > "$MAGNUM_BOOTSTRAP/sysroot/boot/grub/grub.cfg" << "EOF"
set timeout=5
set default=0

serial --unit=0 --speed=115200

terminal_input serial console
terminal_output serial console

menuentry "Magnum FreeBSD Build Bootstrap" {
    insmod part_gpt
    insmod ufs2
    set root=(hd0,gpt2)
    kfreebsd /boot/kernel/kernel -D -h
    kfreebsd_loadenv /boot/device.hints
    set kFreeBSD.vfs.root.mountfrom="ufs:/dev/vtbd0p2"
    set kFreeBSD.boot_multicons="YES"
    set kFreeBSD.boot_serial="YES"
    set kFreeBSD.comconsole_speed="115200"
    set kFreeBSD.kern.vty="vt"
    set kFreeBSD.kern.vt.fb.default_mode="1920x1080"
}

menuentry "Magnum FreeBSD Build Bootstrap (Rescue Mode)" {
    insmod part_gpt
    insmod ufs2
    set root=(hd0,gpt2)
    kfreebsd /boot/kernel/kernel -D -h -s
    kfreebsd_loadenv /boot/device.hints
    set kFreeBSD.vfs.root.mountfrom="ufs:/dev/vtbd0p2"
    set kFreeBSD.boot_multicons="YES"
    set kFreeBSD.boot_serial="YES"
    set kFreeBSD.comconsole_speed="115200"
    set kFreeBSD.kern.vty="vt"
    set kFreeBSD.kern.vt.fb.default_mode="1920x1080"
}

EOF
```

### 10.2. Assemble GPT disk image and install GRUB
```bash
(
    set -euo pipefail

    STAGE=/tmp/magnum-stage
    GRUB_WORK="$MAGNUM_BOOTSTRAP/build/magnum-grub-build"
    IMG="$MAGNUM_BOOTSTRAP/build/magnum-freebsd.img"
    ROOT_UFS="$MAGNUM_BOOTSTRAP/build/root.ufs"

    trap 'rm -rf "$STAGE" "$GRUB_WORK"' EXIT

    # 0. Locate host tools before building root.ufs
    SFDISK=$(command -v sfdisk || command -v /usr/sbin/sfdisk || command -v /sbin/sfdisk || true)
    GRUB_MKIMAGE=$(command -v grub-mkimage || command -v grub2-mkimage || true)

    GRUB_MOD_DIR=""
    for d in /usr/lib/grub/i386-pc /usr/lib/grub2/i386-pc /usr/lib64/grub/i386-pc; do
        if [ -d "$d" ]; then
            GRUB_MOD_DIR="$d"
            break
        fi
    done

    [ -n "$SFDISK" ]                || { echo "ERROR: sfdisk not found on host" >&2; exit 1; }
    [ -n "$GRUB_MKIMAGE" ]          || { echo "ERROR: grub-mkimage not found on host" >&2; exit 1; }
    [ -n "$GRUB_MOD_DIR" ]          || { echo "ERROR: GRUB i386-pc module directory not found" >&2; exit 1; }
    [ -f "$GRUB_MOD_DIR/boot.img" ] || { echo "ERROR: boot.img not found in $GRUB_MOD_DIR" >&2; exit 1; }
    command -v python3 >/dev/null 2>&1 || { echo "ERROR: python3 not found on host" >&2; exit 1; }

    ROOT_GIB=20
    ROOT_MIB=$((ROOT_GIB * 1024))
    ROOT_SECTORS=$((ROOT_MIB * 2048))
    IMG_MIB=$((ROOT_MIB + 4))   # 1M gap + 2M BIOSBOOT + ROOT_MIB + 1M backup GPT

    # 1. Stage sysroot with 0:0 ownership, add GRUB modules, and build UFS2 image
    export STAGE ROOT_UFS GRUB_MOD_DIR ROOT_GIB
    fakeroot -- bash -euo pipefail -c '
        rm -rf "$STAGE"
        mkdir -p "$STAGE"
        tar --numeric-owner --owner=0 --group=0 -cf - -C "$MAGNUM_BOOTSTRAP/sysroot" . \
            | tar --numeric-owner --same-owner -xpf - -C "$STAGE"

        chown -R 1000:1000 "$STAGE/home/builder"
        chmod 0750 "$STAGE/home/builder"

        # Ship i386-pc modules inside the image so extra insmod calls work later
        mkdir -p "$STAGE/boot/grub/i386-pc"
        cp "$GRUB_MOD_DIR"/*.mod "$GRUB_MOD_DIR"/*.lst "$STAGE/boot/grub/i386-pc/"
        chmod 644 "$STAGE/boot/grub/i386-pc/"*

        if [ -f "$STAGE/etc/shadow" ];     then chmod 0600 "$STAGE/etc/shadow"; fi
        if [ -f "$STAGE/etc/gshadow" ];    then chmod 0600 "$STAGE/etc/gshadow"; fi

        for b in passwd su chsh chfn newgrp gpasswd chage expiry; do
            [ -f "$STAGE/usr/bin/$b" ] && chmod 4755 "$STAGE/usr/bin/$b"
        done

        rm -f "$ROOT_UFS"
        "$MAGNUM_BOOTSTRAP/tools/bin/makefs" -t ffs -B little -s "${ROOT_GIB}g" \
            -o version=2,bsize=32768,fsize=4096 \
            "$ROOT_UFS" "$STAGE"
    '

    # 2. Assemble GPT disk image (1M gap + 2M bios_grub + ROOT_MIB root + 1M backup GPT)
    rm -f "$IMG"
    truncate -s "${IMG_MIB}M" "$IMG"
    "$SFDISK" "$IMG" << EOF
label: gpt
start=2048, size=4096,            type=21686148-6449-6E6F-744E-656564454649, name="BIOSBOOT"
start=6144, size=${ROOT_SECTORS}, type=516E7CB6-6ECF-11D6-8FF8-00022D09712B, name="MAGNUMROOT"
EOF

    dd if="$ROOT_UFS" of="$IMG" bs=1M seek=3 conv=sparse,notrunc status=progress
    rm -f "$ROOT_UFS"

    # 3. Build core.img and install GRUB directly into BIOSBOOT + MBR (no grub-bios-setup / loop mount / sudo)
    rm -rf "$GRUB_WORK"
    mkdir -p "$GRUB_WORK"
    IMG_REAL=$(readlink -f "$IMG")

    "$GRUB_MKIMAGE" \
        -O i386-pc \
        -d "$GRUB_MOD_DIR" \
        -o "$GRUB_WORK/core.img" \
        -p "(hd0,gpt2)/boot/grub" \
        biosdisk part_gpt ufs2 bsd normal serial terminal gfxterm all_video font configfile echo test

    python3 - "$IMG_REAL" "$GRUB_MOD_DIR/boot.img" "$GRUB_WORK/core.img" << "EOF"
import struct, sys

img_path, boot_path, core_path = sys.argv[1:4]
BIOSBOOT_LBA = 2048
BIOSBOOT_SECTORS = 4096

with open(boot_path, "rb") as f:
    boot = bytearray(f.read())
with open(core_path, "rb") as f:
    core = bytearray(f.read())

assert len(boot) == 512, f"unexpected boot.img size: {len(boot)}"
assert boot[510:512] == b"\x55\xaa", "missing boot.img signature"
orig_ksec = struct.unpack_from("<Q", boot, 0x5C)[0]
assert orig_ksec == 1, f"unexpected kernel_sector in boot.img: {orig_ksec}"

if len(core) % 512:
    core.extend(b"\x00" * (512 - len(core) % 512))
core_sectors = len(core) // 512
assert 2 <= core_sectors <= BIOSBOOT_SECTORS, f"core.img sectors out of range: {core_sectors}"

orig_start, orig_len, orig_seg = struct.unpack_from("<QHH", core, 500)
assert orig_start == 2 and orig_len in (0, core_sectors - 1) and orig_seg == 0x0820, (
    f"unexpected diskboot blocklist header: {(orig_start, orig_len, orig_seg)}"
)

struct.pack_into("<Q", boot, 0x5C, BIOSBOOT_LBA)
struct.pack_into("<QH", core, 500, BIOSBOOT_LBA + 1, core_sectors - 1)

with open(img_path, "r+b") as f:
    f.seek(0)
    f.write(boot[:440])
    f.seek(BIOSBOOT_LBA * 512)
    f.write(core)
    rem = (BIOSBOOT_SECTORS - core_sectors) * 512
    if rem:
        f.write(b"\x00" * rem)

print(f"Installed GRUB: boot.img[:440] -> LBA 0, core.img ({core_sectors} sectors) -> LBA {BIOSBOOT_LBA}")
EOF
    printf "\n\n\033[92;1mThe bootstrap image can be found at: \033[4m%s\033[0m\n" "$IMG"
)
```

## 11. BOOT IN QEMU

Run:
```bash
#[AUTOMATED_DONTRUN]

$MAGNUM_REPO/build-bootstrap/run-vm.sh -e
```

or invoke QEMU directly:
```bash
#[AUTOMATED_DONTRUN]

qemu-system-x86_64 \
    -enable-kvm \
    -m 6144 -smp 8 \
    -drive file="$MAGNUM_BOOTSTRAP/build/magnum-freebsd.img",format=raw,if=virtio \
    -netdev user,id=net0 \
    -device virtio-net-pci,netdev=net0 \
    -nographic
```
