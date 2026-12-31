#include <errno.h>
#include <nsswitch.h>
#include <pthread.h>
#include <pwd.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define PASSWD_PATH "/etc/passwd"
#define SHADOW_PATH "/etc/shadow"

static pthread_mutex_t pwent_lock = PTHREAD_MUTEX_INITIALIZER;
static FILE *pwent_fp = NULL;

static char *next_field(char **p) {
    char *start = *p;
    if (!start)
        return NULL;
    char *colon = strchr(start, ':');
    if (colon) {
        *colon = '\0';
        *p = colon + 1;
    } else {
        *p = NULL;
    }
    return start;
}

static char *copy_str(char **buf, size_t *rem, const char *s) {
    size_t len = strlen(s) + 1;
    if (len > *rem)
        return NULL;
    char *out = *buf;
    memcpy(out, s, len);
    *buf += len;
    *rem -= len;
    return out;
}

static int shadow_lookup(const char *name, char **out_hash, time_t *out_expire) {
    FILE *sfp = fopen(SHADOW_PATH, "r");
    if (!sfp)
        return 0;

    char *line = NULL;
    size_t cap = 0;
    ssize_t n;
    int found = 0;

    while ((n = getline(&line, &cap, sfp)) != -1) {
        while (n > 0 && (line[n - 1] == '\n' || line[n - 1] == '\r'))
            line[--n] = '\0';
        if (n == 0 || line[0] == '#')
            continue;

        char *cur = line;
        char *sf[9];
        for (int i = 0; i < 9; i++)
            sf[i] = next_field(&cur);

        if (!sf[0] || !sf[1])
            continue;
        if (strcmp(sf[0], name) == 0) {
            *out_hash = strdup(sf[1]);
            if (sf[7] && sf[7][0] != '\0') {
                char *end = NULL;
                long long days = strtoll(sf[7], &end, 10);
                if (end != sf[7] && *end == '\0' && days > 0)
                    *out_expire = (time_t)(days * 86400LL);
            }
            found = (*out_hash != NULL);
            break;
        }
    }

    free(line);
    fclose(sfp);
    return found;
}

/* Returns: 0 ok, -1 skip/malformed, -2 ERANGE */
static int parse_passwd_line(char *line, struct passwd *pwd, char *buf, size_t bufsz) {
    size_t len = strlen(line);
    while (len > 0 && (line[len - 1] == '\n' || line[len - 1] == '\r'))
        line[--len] = '\0';
    if (len == 0 || line[0] == '#')
        return -1;

    char *cur = line;
    char *f[7];
    for (int i = 0; i < 7; i++) {
        f[i] = next_field(&cur);
        if (!f[i])
            return -1;
    }

    char *end = NULL;
    unsigned long uid = strtoul(f[2], &end, 10);
    if (end == f[2] || *end != '\0')
        return -1;
    unsigned long gid = strtoul(f[3], &end, 10);
    if (end == f[3] || *end != '\0')
        return -1;

    const char *pw = f[1];
    char *sh_hash = NULL;
    time_t expire = 0;

    if (strcmp(f[1], "x") == 0 && geteuid() == 0) {
        if (shadow_lookup(f[0], &sh_hash, &expire))
            pw = sh_hash;
        else
            pw = "*";
    }

    memset(pwd, 0, sizeof(*pwd));
    char *p = buf;
    size_t rem = bufsz;

    if (!(pwd->pw_name   = copy_str(&p, &rem, f[0])) ||
        !(pwd->pw_passwd = copy_str(&p, &rem, pw))   ||
        !(pwd->pw_class  = copy_str(&p, &rem, ""))   ||
        !(pwd->pw_gecos  = copy_str(&p, &rem, f[4])) ||
        !(pwd->pw_dir    = copy_str(&p, &rem, f[5])) ||
        !(pwd->pw_shell  = copy_str(&p, &rem, f[6]))) {
        free(sh_hash);
        return -2;
    }

    pwd->pw_uid = (uid_t)uid;
    pwd->pw_gid = (gid_t)gid;
    pwd->pw_change = 0;
    pwd->pw_expire = expire;
    pwd->pw_fields = _PWF_NAME | _PWF_PASSWD | _PWF_UID | _PWF_GID |
                     _PWF_CHANGE | _PWF_CLASS | _PWF_GECOS | _PWF_DIR |
                     _PWF_SHELL | _PWF_EXPIRE;

    free(sh_hash);
    return 0;
}

static int lookup_by(int by_uid, const char *name, uid_t uid,
                     struct passwd *pwd, char *buf, size_t bufsz,
                     int *errnop, struct passwd **result) {
    FILE *fp = fopen(PASSWD_PATH, "r");
    if (!fp) {
        *result = NULL;
        return NS_UNAVAIL;
    }

    char *line = NULL;
    size_t cap = 0;
    int status = NS_NOTFOUND;
    *result = NULL;

    while (getline(&line, &cap, fp) != -1) {
        char *dup = strdup(line);
        if (!dup) {
            *errnop = ENOMEM;
            status = NS_UNAVAIL;
            break;
        }
        int rc = parse_passwd_line(dup, pwd, buf, bufsz);
        free(dup);

        if (rc == -2) {
            *errnop = ERANGE;
            status = NS_TRYAGAIN;
            break;
        }
        if (rc == 0) {
            if ((!by_uid && strcmp(pwd->pw_name, name) == 0) ||
                (by_uid && pwd->pw_uid == uid)) {
                *result = pwd;
                status = NS_SUCCESS;
                break;
            }
        }
    }

    free(line);
    fclose(fp);
    return status;
}

static int sh_getpwnam_r(void *retval, void *mdata __unused, va_list ap) {
    const char *name = va_arg(ap, const char *);
    struct passwd *pwd = va_arg(ap, struct passwd *);
    char *buf = va_arg(ap, char *);
    size_t bufsz = va_arg(ap, size_t);
    int *errnop = va_arg(ap, int *);
    return lookup_by(0, name, 0, pwd, buf, bufsz, errnop, (struct passwd **)retval);
}

static int sh_getpwuid_r(void *retval, void *mdata __unused, va_list ap) {
    uid_t uid = va_arg(ap, uid_t);
    struct passwd *pwd = va_arg(ap, struct passwd *);
    char *buf = va_arg(ap, char *);
    size_t bufsz = va_arg(ap, size_t);
    int *errnop = va_arg(ap, int *);
    return lookup_by(1, NULL, uid, pwd, buf, bufsz, errnop, (struct passwd **)retval);
}

static int sh_getpwent_r(void *retval, void *mdata __unused, va_list ap) {
    struct passwd *pwd = va_arg(ap, struct passwd *);
    char *buf = va_arg(ap, char *);
    size_t bufsz = va_arg(ap, size_t);
    int *errnop = va_arg(ap, int *);
    struct passwd **result = (struct passwd **)retval;
    *result = NULL;

    pthread_mutex_lock(&pwent_lock);
    if (!pwent_fp) {
        pwent_fp = fopen(PASSWD_PATH, "r");
        if (!pwent_fp) {
            pthread_mutex_unlock(&pwent_lock);
            return NS_UNAVAIL;
        }
    }

    char *line = NULL;
    size_t cap = 0;
    int status = NS_NOTFOUND;

    for (;;) {
        off_t pos = ftello(pwent_fp);
        if (getline(&line, &cap, pwent_fp) == -1)
            break;
        int rc = parse_passwd_line(line, pwd, buf, bufsz);
        if (rc == -2) {
            fseeko(pwent_fp, pos, SEEK_SET);
            *errnop = ERANGE;
            status = NS_TRYAGAIN;
            break;
        }
        if (rc == 0) {
            *result = pwd;
            status = NS_SUCCESS;
            break;
        }
    }

    free(line);
    pthread_mutex_unlock(&pwent_lock);
    return status;
}

static int sh_setpwent(void *retval __unused, void *mdata __unused, va_list ap __unused) {
    pthread_mutex_lock(&pwent_lock);
    if (pwent_fp)
        rewind(pwent_fp);
    else
        pwent_fp = fopen(PASSWD_PATH, "r");
    pthread_mutex_unlock(&pwent_lock);
    return NS_SUCCESS;
}

static int sh_endpwent(void *retval __unused, void *mdata __unused, va_list ap __unused) {
    pthread_mutex_lock(&pwent_lock);
    if (pwent_fp) {
        fclose(pwent_fp);
        pwent_fp = NULL;
    }
    pthread_mutex_unlock(&pwent_lock);
    return NS_SUCCESS;
}

static ns_mtab methods[] = {
    { NSDB_PASSWD, "getpwnam_r", sh_getpwnam_r, NULL },
    { NSDB_PASSWD, "getpwuid_r", sh_getpwuid_r, NULL },
    { NSDB_PASSWD, "getpwent_r", sh_getpwent_r, NULL },
    { NSDB_PASSWD, "setpwent",   sh_setpwent,   NULL },
    { NSDB_PASSWD, "endpwent",   sh_endpwent,   NULL },
};

ns_mtab *nss_module_register(const char *source __unused,
                             unsigned int *mtabsize,
                             nss_module_unregister_fn *unreg) {
    *mtabsize = sizeof(methods) / sizeof(methods[0]);
    *unreg = NULL;
    return methods;
}
