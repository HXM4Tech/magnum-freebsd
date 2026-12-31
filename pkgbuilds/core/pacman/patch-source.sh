#!/bin/sh

set -eu

python3 - <<'PY'
from pathlib import Path
import re

path = Path('src/pacman/conf.c')
text = path.read_text()
if 'newarch = strdup("x86_64_freebsd")' not in text:
    pattern = r'^[ \t]*newarch = strdup\(un\.machine\);$'
    replacement = '''#ifdef __FreeBSD__
			if(strcmp(un.machine, "amd64") == 0) {
				newarch = strdup("x86_64_freebsd");
			} else {
				size_t len = strlen(un.machine) + sizeof("_freebsd");
				newarch = malloc(len);
				if(newarch) snprintf(newarch, len, "%s_freebsd", un.machine);
			}
#else
			newarch = strdup(un.machine);
#endif'''
    text, count = re.subn(pattern, replacement, text, count=1, flags=re.MULTILINE)
    if count != 1:
        raise SystemExit(f'expected one architecture assignment, found {count}')
    path.write_text(text)

path = Path('meson.build')
text = path.read_text()
new = """if host_machine.system() == 'freebsd'
  carch = (carch == 'x86_64' or carch == 'amd64') ? 'x86_64_freebsd' : carch + '_freebsd'
endif
substs.set('CARCH', carch)"""
old = "substs.set('CARCH', carch)"
if new not in text:
    if text.count(old) != 1:
        raise SystemExit(f'expected one CARCH substitution, found {text.count(old)}')
    path.write_text(text.replace(old, new, 1))
PY
