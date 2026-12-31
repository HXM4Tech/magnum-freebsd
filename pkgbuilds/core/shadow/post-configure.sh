#!/bin/sh

set -e

grep -qxF 'extern char **environ;' config.h || printf '\nextern char **environ;\n' >> config.h

grep -qF 'int putgrent(' config.h || \
    printf '\n#include <stdio.h>\n#include <grp.h>\nextern int putgrent(const struct group *gr, FILE *stream);\n' >> config.h

grep -qF 'sighandler_t' config.h || \
    cat >> config.h << "EOF"

#ifndef _PATH_SHADOW
#define _PATH_SHADOW "/etc/shadow"
#endif

typedef void (*sighandler_t)(int);

#include <stdio.h>
#include <pwd.h>
#include <grp.h>
extern struct passwd *fgetpwent(FILE *stream);
extern struct group *fgetgrent(FILE *stream);
EOF

grep -qF 'int putpwent(' config.h || \
    printf '\n#include <stdio.h>\n#include <pwd.h>\nextern int putpwent(const struct passwd *pw, FILE *stream);\n' >> config.h

grep -qF '#include <signal.h>' config.h || printf '\n#include <signal.h>\n' >> config.h

awk '
    /^[A-Za-z_][A-Za-z0-9_]*[[:space:]]*(\+|:)?=/ {
        var = $1
        sub(/[[:space:]]*(\+|:)?=.*/, "", var)
        in_list = (var ~ /^(bin_PROGRAMS|sbin_PROGRAMS|noinst_PROGRAMS|PROGRAMS|suidbins|suidubins|ubins|usbins|am__EXEEXT_[0-9]+|am__append_[0-9]+)$/)
    }
    in_list {
        orig = $0
        cont = (orig ~ /\\$/)
        if (cont) sub(/\\$/, "", orig)
        line = " " orig " "
        hit = 0
        while ((n = gsub(/[[:space:]]new[ug]idmap(\$\(EXEEXT\))?[[:space:]]/, " ", line)) > 0) {
            hit += n
        }
        if (hit > 0) {
            sub(/^ /, "", line)
            sub(/ $/, "", line)
            if (cont) line = line " \\"
            $0 = line
            changed += hit
        }
        if (!cont) in_list = 0
    }
    { print }
    END {
        if (changed == 0) {
            print "ERROR: no newuidmap/newgidmap entries removed from src/Makefile" > "/dev/stderr"
            exit 1
        }
    }
' src/Makefile > src/Makefile.new && mv src/Makefile.new src/Makefile
