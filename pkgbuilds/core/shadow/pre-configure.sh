#!/bin/sh

set -e

# Keep the controlling terminal for interactive shells started by `su`.
# Shadow's PTY protection detaches root's session whenever TIOCSTI is
# available, which leaves interactive shells without job control on FreeBSD.
# Non-interactive commands still detach from the caller's terminal.
awk '
    /^[[:space:]]*process_flags[[:space:]]*\(argc,[[:space:]]*argv\);[[:space:]]*$/ {
        print
        print "\tneed_pty_prot = need_pty_prot && !doshell;"
        found++
        next
    }
    { print }
    END {
        if (found != 1) {
            print "ERROR: su terminal-session patch mismatch (found=" found+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' src/su.c > src/su.c.new || { rm -f src/su.c.new; exit 1; }
mv src/su.c.new src/su.c

awk '
    /^#include[[:space:]]+<linux\/openat2\.h>[[:space:]]*$/ {
        print "#ifdef __linux__"
        print
        print "#else"
        print "#include <errno.h>"
        print "#include <stdint.h>"
        print "#include <sys/stat.h>"
        print "struct open_how { uint64_t flags; uint64_t mode; uint64_t resolve; };"
        print "#define RESOLVE_NO_XDEV       0x01"
        print "#define RESOLVE_NO_MAGICLINKS 0x02"
        print "#define RESOLVE_NO_SYMLINKS   0x04"
        print "#endif"
        inc++
        next
    }
    /^[[:space:]]*return[[:space:]]+syscall\(SYS_openat2,[[:space:]]*dirfd,[[:space:]]*path,[[:space:]]*how,[[:space:]]*size\);[[:space:]]*$/ {
        print "#ifdef __linux__"
        print
        print "#else"
        print "        (void)size;"
        print "        if (!path || !how) { errno = EFAULT; return -1; }"
        print "        int fl = (int)how->flags;"
        print "        if (how->resolve & RESOLVE_NO_SYMLINKS) fl |= O_NOFOLLOW;"
        print "        int defer_trunc = (fl & O_TRUNC) && (how->resolve & RESOLVE_NO_XDEV);"
        print "        int fd = openat(dirfd, path, defer_trunc ? (fl & ~O_TRUNC) : fl, (mode_t)how->mode);"
        print "        if (fd < 0) {"
        print "#ifdef EMLINK"
        print "                if ((fl & O_NOFOLLOW) && errno == EMLINK) errno = ELOOP;"
        print "#endif"
        print "                return -1;"
        print "        }"
        print "        if (how->resolve & RESOLVE_NO_XDEV) {"
        print "                struct stat base_st, st;"
        print "                int ok = (path[0] == '\''/'\'') ? stat(\"/\", &base_st)"
        print "                       : (dirfd == AT_FDCWD) ? stat(\".\", &base_st)"
        print "                       : fstat(dirfd, &base_st);"
        print "                if (ok < 0 || fstat(fd, &st) < 0) {"
        print "                        int e = errno; close(fd); errno = e; return -1;"
        print "                }"
        print "                if (st.st_dev != base_st.st_dev) {"
        print "                        close(fd); errno = EXDEV; return -1;"
        print "                }"
        print "                if (defer_trunc && S_ISREG(st.st_mode) && ftruncate(fd, 0) < 0) {"
        print "                        int e = errno; close(fd); errno = e; return -1;"
        print "                }"
        print "        }"
        print "        return fd;"
        print "#endif"
        call++
        next
    }
    { print }
    END {
        if (inc != 1 || call != 1) {
            print "ERROR: open.c patch mismatch (inc=" inc+0 ", call=" call+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' lib/fs/open/open.c > lib/fs/open/open.c.new && mv lib/fs/open/open.c.new lib/fs/open/open.c

if head -n 1 lib/idmapping.c | grep -qxF '#ifdef __linux__'; then
    awk 'NR == 1 { print "#if !defined(__FreeBSD__)"; next } { print }' \
        lib/idmapping.c > lib/idmapping.c.new
    mv lib/idmapping.c.new lib/idmapping.c
elif ! head -n 1 lib/idmapping.c | grep -qxF '#if !defined(__FreeBSD__)'; then
    awk '
        BEGIN { print "#if !defined(__FreeBSD__)" }
        { print }
        END {
            print "#else"
            print "typedef int magnum_idmapping_stub;"
            print "#endif"
        }
    ' lib/idmapping.c > lib/idmapping.c.new
    mv lib/idmapping.c.new lib/idmapping.c
fi

awk '
    /MIN\(maxof\(id_t\) \+ 1LL - range\.start, maxof\(id_t\)\)/ {
        sub(/MIN\(maxof\(id_t\) \+ 1LL - range\.start, maxof\(id_t\)\)/,
            "MIN((unsigned long long)maxof(id_t) + 1ULL - range.start, (unsigned long long)maxof(id_t))")
        min_fix++
    }
    /^find_free_range\(/ { in_ffr = 1 }
    in_ffr && /^\}/ { in_ffr = 0 }
    in_ffr && /^[[:space:]]*static_assert\(sizeof\(long long\) > sizeof\(id_t\), ""\);[[:space:]]*$/ {
        print "#ifdef __SIZEOF_INT128__"
        print "\t__extension__ typedef __int128 magnum_id_wide_t;"
        print "\tstatic_assert(sizeof(magnum_id_wide_t) > sizeof(id_t), \"\");"
        print "#else"
        print "\ttypedef intmax_t magnum_id_wide_t;"
        print "\tstatic_assert(sizeof(long long) > sizeof(id_t), \"\");"
        print "#endif"
        assert_fix++
        next
    }
    in_ffr && /^[[:space:]]*intmax_t[[:space:]]/ {
        im_fix += sub(/intmax_t/, "magnum_id_wide_t")
    }
    in_ffr {
        sub_fix += gsub(/max - min \+ 1LL/, "((magnum_id_wide_t)max - (magnum_id_wide_t)min + 1)")
        add_fix += gsub(/max \+ 1LL/, "((magnum_id_wide_t)max + 1)")
    }
    { print }
    END {
        if (min_fix != 1 || assert_fix != 1 || im_fix != 2 || sub_fix != 1 || add_fix != 2) {
            print "ERROR: subordinateio.c patch mismatch (min=" min_fix+0 ", assert=" assert_fix+0 ", intmax=" im_fix+0 ", sub=" sub_fix+0 ", add=" add_fix+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' lib/subordinateio.c > lib/subordinateio.c.new && mv lib/subordinateio.c.new lib/subordinateio.c

awk '
    /^[[:space:]]*utent->ut_session[[:space:]]*=[[:space:]]*getsid[[:space:]]*\(0\);[[:space:]]*$/ {
        print "#ifdef __linux__"
        print
        print "#endif"
        found++
        next
    }
    { print }
    END {
        if (found != 1) {
            print "ERROR: utmp.c ut_session patch mismatch (found=" found+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' lib/utmp.c > lib/utmp.c.new && mv lib/utmp.c.new lib/utmp.c

awk '
    /^[[:space:]]*uid_t[[:space:]]+sub_uid_start[[:space:]]*=[[:space:]]*0;[[:space:]]*$/ {
        sub(/uid_t/, "id_t")
        u++
    }
    /^[[:space:]]*gid_t[[:space:]]+sub_gid_start[[:space:]]*=[[:space:]]*0;[[:space:]]*$/ {
        sub(/gid_t/, "id_t")
        g++
    }
    { print }
    END {
        if (u != 1 || g != 1) {
            print "ERROR: newusers.c patch mismatch (uid=" u+0 ", gid=" g+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' src/newusers.c > src/newusers.c.new && mv src/newusers.c.new src/newusers.c

awk '
    /^#include[[:space:]]+<sys\/statfs\.h>[[:space:]]*$/ {
        print "#ifdef WITH_BTRFS"
        print
        print "#endif"
        inc++
        next
    }
    { print }
    END {
        if (inc != 1) {
            print "ERROR: btrfs.h patch mismatch (inc=" inc+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' lib/btrfs.h > lib/btrfs.h.new && mv lib/btrfs.h.new lib/btrfs.h

awk '
    /^#include[[:space:]]+<sys\/statfs\.h>[[:space:]]*$/ {
        print "#ifdef WITH_BTRFS"
        print
        print "#endif"
        inc++
        next
    }
    /^static[[:space:]]+uid_t[[:space:]]+sub_uid_start[[:space:]]*(=[[:space:]]*0)?;/ {
        sub(/uid_t/, "id_t")
        u++
    }
    /^static[[:space:]]+gid_t[[:space:]]+sub_gid_start[[:space:]]*(=[[:space:]]*0)?;/ {
        sub(/gid_t/, "id_t")
        g++
    }
    { print }
    END {
        if (inc != 1 || u != 1 || g != 1) {
            print "ERROR: useradd.c patch mismatch (inc=" inc+0 ", uid=" u+0 ", gid=" g+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' src/useradd.c > src/useradd.c.new && mv src/useradd.c.new src/useradd.c

awk '
    /^(static[[:space:]]+struct[[:space:]]+id_range[[:space:]]+)?getid_range\(/ { in_gir = 1 }
    in_gir && /^\}/ { in_gir = 0 }
    in_gir && /^[[:space:]]*static_assert\(is_same_type\(id_t, uid_t\), ""\);[[:space:]]*$/ {
        print "\tstatic_assert(is_same_type(id_t, uid_t) || sizeof(id_t) > sizeof(uid_t), \"\");"
        u++
        next
    }
    in_gir && /^[[:space:]]*static_assert\(is_same_type\(id_t, gid_t\), ""\);[[:space:]]*$/ {
        print "\tstatic_assert(is_same_type(id_t, gid_t) || sizeof(id_t) > sizeof(gid_t), \"\");"
        g++
        next
    }
    in_gir && /^[[:space:]]*first[[:space:]]*=[[:space:]]*minof\(id_t\);[[:space:]]*$/ {
        print "\tfirst = ((id_t)minof(uid_t) > (id_t)minof(gid_t)) ? (id_t)minof(uid_t) : (id_t)minof(gid_t);"
        lo++
        next
    }
    in_gir && /^[[:space:]]*last[[:space:]]*=[[:space:]]*maxof\(id_t\);[[:space:]]*$/ {
        print "\tlast = ((id_t)maxof(uid_t) < (id_t)maxof(gid_t)) ? (id_t)maxof(uid_t) : (id_t)maxof(gid_t);"
        hi++
        next
    }
    { print }
    END {
        if (u != 1 || g != 1 || lo != 1 || hi != 1) {
            print "ERROR: usermod.c getid_range patch mismatch (u=" u+0 ", g=" g+0 ", lo=" lo+0 ", hi=" hi+0 ")" > "/dev/stderr"
            exit 1
        }
    }
' src/usermod.c > src/usermod.c.new && mv src/usermod.c.new src/usermod.c
