#!/bin/sh

set -eu

if ! grep -Fxq '#include <xlocale.h>' lib/c_strtod.c; then
    sed -i.bak '1i #include <xlocale.h>' lib/c_strtod.c
fi
if ! grep -q 'extern void \*reallocarray' include/xalloc.h; then
    sed -i.bak '1i #include <stddef.h>\n#include <stdarg.h>\nextern char *strndup(const char *s, size_t n);\nextern int vasprintf(char **ret, const char *format, va_list ap);\nextern void *reallocarray(void *ptr, size_t nmemb, size_t size);' include/xalloc.h
fi

if ! grep -q 'extern int dprintf' include/c.h; then
    awk '
        !done && /^#include <stdio\.h>/ {
            print
            print "extern int dprintf(int fd, const char *fmt, ...);"
            done = 1
            next
        }
        { print }
        END { if (!done) exit 1 }
    ' include/c.h > include/c.h.new
    mv include/c.h.new include/c.h
fi
