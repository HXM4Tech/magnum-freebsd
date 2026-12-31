#include <grp.h>
#include <pwd.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "shadow.h"

#define PWD_LOCK_PATH "/etc/.pwd.lock"

static pthread_mutex_t spent_mu = PTHREAD_MUTEX_INITIALIZER;
static FILE *spent_fp = NULL;

static pthread_mutex_t static_mu = PTHREAD_MUTEX_INITIALIZER;
static char *static_buf = NULL;
static size_t static_cap = 0;
static struct spwd static_sp;

static pthread_mutex_t lock_mu = PTHREAD_MUTEX_INITIALIZER;
static int lock_fd = -1;

static int parse_long(const char *s, long *out) {
    if (!s || *s == '\0') {
        *out = -1L;
        return 0;
    }
    errno = 0;
    char *end = NULL;
    long v = strtol(s, &end, 10);
    if (end == s || *end != '\0' || errno == ERANGE)
        return -1;
    *out = v;
    return 0;
}

static int parse_ulong(const char *s, unsigned long *out) {
    if (!s || *s == '\0') {
        *out = ~0UL;
        return 0;
    }
    if (s[0] == '-')
        return -1;
    errno = 0;
    char *end = NULL;
    unsigned long v = strtoul(s, &end, 10);
    if (end == s || *end != '\0' || errno == ERANGE)
        return -1;
    *out = v;
    return 0;
}

static int parse_spwd(const char *line, struct spwd *sp, char *buf, size_t buflen) {
    if (!line || !sp || !buf || buflen == 0)
        return EINVAL;

    size_t len = strlen(line);
    while (len > 0 && (line[len - 1] == '\n' || line[len - 1] == '\r'))
        len--;

    if (len + 1 > buflen)
        return ERANGE;

    memcpy(buf, line, len);
    buf[len] = '\0';

    char *f[9];
    char *p = buf;
    for (int i = 0; i < 9; i++) {
        if (!p) {
            f[i] = "";
            continue;
        }
        f[i] = p;
        char *c = strchr(p, ':');
        if (i == 0 && !c)
            return EINVAL;
        if (i < 8 && c) {
            *c = '\0';
            p = c + 1;
        } else {
            p = NULL;
        }
    }

    if (f[0][0] == '\0')
        return EINVAL;

    memset(sp, 0, sizeof(*sp));
    sp->sp_namp = f[0];
    sp->sp_pwdp = f[1];

    if (parse_long(f[2], &sp->sp_lstchg) != 0 ||
        parse_long(f[3], &sp->sp_min)    != 0 ||
        parse_long(f[4], &sp->sp_max)    != 0 ||
        parse_long(f[5], &sp->sp_warn)   != 0 ||
        parse_long(f[6], &sp->sp_inact)  != 0 ||
        parse_long(f[7], &sp->sp_expire) != 0 ||
        parse_ulong(f[8], &sp->sp_flag)  != 0) {
        return EINVAL;
    }

    return 0;
}

int sgetspent_r(const char *s, struct spwd *spbuf, char *buf, size_t buflen, struct spwd **spbufp) {
    if (!spbufp) {
        errno = EINVAL;
        return EINVAL;
    }
    int rc = parse_spwd(s, spbuf, buf, buflen);
    if (rc != 0) {
        *spbufp = NULL;
        errno = rc;
        return rc;
    }
    *spbufp = spbuf;
    return 0;
}

int fgetspent_r(FILE *stream, struct spwd *spbuf, char *buf, size_t buflen, struct spwd **spbufp) {
    if (!stream || !spbuf || !buf || !spbufp) {
        if (spbufp)
            *spbufp = NULL;
        errno = EINVAL;
        return EINVAL;
    }

    char *line = NULL;
    size_t cap = 0;

    for (;;) {
        off_t pos = ftello(stream);
        errno = 0;
        ssize_t n = getline(&line, &cap, stream);
        if (n == -1) {
            int err = ferror(stream) ? (errno ? errno : EIO) : ENOENT;
            free(line);
            *spbufp = NULL;
            errno = err;
            return err;
        }

        const char *s = line;
        while (*s == ' ' || *s == '\t')
            s++;
        if (*s == '\0' || *s == '\n' || *s == '\r' || *s == '#')
            continue;

        int rc = parse_spwd(line, spbuf, buf, buflen);
        if (rc == 0) {
            free(line);
            *spbufp = spbuf;
            return 0;
        }
        if (rc == ERANGE) {
            if (pos != -1)
                (void)fseeko(stream, pos, SEEK_SET);
            free(line);
            *spbufp = NULL;
            errno = ERANGE;
            return ERANGE;
        }
    }
}

int getspent_r(struct spwd *spbuf, char *buf, size_t buflen, struct spwd **spbufp) {
    if (!spbufp) {
        errno = EINVAL;
        return EINVAL;
    }
    pthread_mutex_lock(&spent_mu);
    if (!spent_fp) {
        spent_fp = fopen(SHADOW, "r");
        if (!spent_fp) {
            int err = errno ? errno : ENOENT;
            pthread_mutex_unlock(&spent_mu);
            *spbufp = NULL;
            errno = err;
            return err;
        }
    }
    int rc = fgetspent_r(spent_fp, spbuf, buf, buflen, spbufp);
    pthread_mutex_unlock(&spent_mu);
    return rc;
}

int getspnam_r(const char *name, struct spwd *spbuf, char *buf, size_t buflen, struct spwd **spbufp) {
    if (!name || !spbuf || !buf || !spbufp) {
        if (spbufp)
            *spbufp = NULL;
        errno = EINVAL;
        return EINVAL;
    }

    FILE *fp = fopen(SHADOW, "r");
    if (!fp) {
        int err = errno ? errno : ENOENT;
        *spbufp = NULL;
        errno = err;
        return err;
    }

    int rc = ENOENT;
    for (;;) {
        rc = fgetspent_r(fp, spbuf, buf, buflen, spbufp);
        if (rc != 0)
            break;
        if (strcmp(spbuf->sp_namp, name) == 0)
            break;
    }

    fclose(fp);
    if (rc != 0) {
        *spbufp = NULL;
        errno = rc;
    }
    return rc;
}

static int ensure_static_buf(size_t need) {
    if (need <= static_cap)
        return 0;
    char *nb = realloc(static_buf, need);
    if (!nb)
        return -1;
    static_buf = nb;
    static_cap = need;
    return 0;
}

void setspent(void) {
    pthread_mutex_lock(&spent_mu);
    if (spent_fp)
        rewind(spent_fp);
    else
        spent_fp = fopen(SHADOW, "r");
    pthread_mutex_unlock(&spent_mu);
}

void endspent(void) {
    pthread_mutex_lock(&spent_mu);
    if (spent_fp) {
        fclose(spent_fp);
        spent_fp = NULL;
    }
    pthread_mutex_unlock(&spent_mu);
}

struct spwd *sgetspent(const char *s) {
    if (!s) {
        errno = EINVAL;
        return NULL;
    }
    struct spwd *res = NULL;
    pthread_mutex_lock(&static_mu);
    size_t need = strlen(s) + 1;
    if (need < 256)
        need = 256;
    if (ensure_static_buf(need) != 0) {
        pthread_mutex_unlock(&static_mu);
        return NULL;
    }
    int rc = sgetspent_r(s, &static_sp, static_buf, static_cap, &res);
    pthread_mutex_unlock(&static_mu);
    if (rc != 0) {
        errno = rc;
        return NULL;
    }
    return res;
}

struct spwd *fgetspent(FILE *stream) {
    if (!stream) {
        errno = EINVAL;
        return NULL;
    }
    struct spwd *res = NULL;
    pthread_mutex_lock(&static_mu);
    size_t cap = static_cap < 4096 ? 4096 : static_cap;
    int rc = ERANGE;
    while (cap <= 1024 * 1024) {
        if (ensure_static_buf(cap) != 0) {
            pthread_mutex_unlock(&static_mu);
            return NULL;
        }
        rc = fgetspent_r(stream, &static_sp, static_buf, static_cap, &res);
        if (rc != ERANGE)
            break;
        cap *= 2;
    }
    pthread_mutex_unlock(&static_mu);
    if (rc != 0) {
        errno = rc;
        return NULL;
    }
    return res;
}

struct spwd *getspent(void) {
    struct spwd *res = NULL;
    pthread_mutex_lock(&spent_mu);
    if (!spent_fp) {
        spent_fp = fopen(SHADOW, "r");
        if (!spent_fp) {
            int err = errno ? errno : ENOENT;
            pthread_mutex_unlock(&spent_mu);
            errno = err;
            return NULL;
        }
    }
    pthread_mutex_lock(&static_mu);
    size_t cap = static_cap < 4096 ? 4096 : static_cap;
    int rc = ERANGE;
    while (cap <= 1024 * 1024) {
        if (ensure_static_buf(cap) != 0) {
            pthread_mutex_unlock(&static_mu);
            pthread_mutex_unlock(&spent_mu);
            return NULL;
        }
        rc = fgetspent_r(spent_fp, &static_sp, static_buf, static_cap, &res);
        if (rc != ERANGE)
            break;
        cap *= 2;
    }
    pthread_mutex_unlock(&static_mu);
    pthread_mutex_unlock(&spent_mu);
    if (rc != 0) {
        errno = rc;
        return NULL;
    }
    return res;
}

struct spwd *getspnam(const char *name) {
    if (!name) {
        errno = EINVAL;
        return NULL;
    }
    struct spwd *res = NULL;
    pthread_mutex_lock(&static_mu);
    size_t cap = static_cap < 4096 ? 4096 : static_cap;
    int rc = ERANGE;
    while (cap <= 1024 * 1024) {
        if (ensure_static_buf(cap) != 0) {
            pthread_mutex_unlock(&static_mu);
            return NULL;
        }
        rc = getspnam_r(name, &static_sp, static_buf, static_cap, &res);
        if (rc != ERANGE)
            break;
        cap *= 2;
    }
    pthread_mutex_unlock(&static_mu);
    if (rc != 0) {
        errno = rc;
        return NULL;
    }
    return res;
}

static int put_field_long(long v, FILE *fp) {
    if (v >= 0 && fprintf(fp, "%ld", v) < 0)
        return -1;
    return fputc(':', fp) == EOF ? -1 : 0;
}

int putspent(const struct spwd *p, FILE *stream) {
    if (!p || !p->sp_namp || !stream) {
        errno = EINVAL;
        return -1;
    }
    const char *pw = p->sp_pwdp ? p->sp_pwdp : "";
    if (strpbrk(p->sp_namp, ":\n") != NULL || strpbrk(pw, ":\n") != NULL) {
        errno = EINVAL;
        return -1;
    }

    flockfile(stream);
    int rc = 0;
    if (fprintf(stream, "%s:%s:", p->sp_namp, pw) < 0 ||
        put_field_long(p->sp_lstchg, stream) != 0 ||
        put_field_long(p->sp_min, stream)    != 0 ||
        put_field_long(p->sp_max, stream)    != 0 ||
        put_field_long(p->sp_warn, stream)   != 0 ||
        put_field_long(p->sp_inact, stream)  != 0 ||
        put_field_long(p->sp_expire, stream) != 0 ||
        (p->sp_flag != ~0UL && fprintf(stream, "%lu", p->sp_flag) < 0) ||
        fputc('\n', stream) == EOF) {
        rc = -1;
    }
    funlockfile(stream);
    return rc;
}

int lckpwdf(void) {
    pthread_mutex_lock(&lock_mu);
    if (lock_fd >= 0) {
        pthread_mutex_unlock(&lock_mu);
        return -1;
    }

    int fd = open(PWD_LOCK_PATH, O_WRONLY | O_CREAT | O_CLOEXEC, 0600);
    if (fd < 0) {
        pthread_mutex_unlock(&lock_mu);
        return -1;
    }

    struct flock fl;
    memset(&fl, 0, sizeof(fl));
    fl.l_type = F_WRLCK;
    fl.l_whence = SEEK_SET;

    struct timespec req = { .tv_sec = 0, .tv_nsec = 100000000L };
    for (int i = 0; i < 150; i++) {
        if (fcntl(fd, F_SETLK, &fl) == 0) {
            lock_fd = fd;
            pthread_mutex_unlock(&lock_mu);
            return 0;
        }
        if (errno != EACCES && errno != EAGAIN && errno != EINTR)
            break;
        (void)nanosleep(&req, NULL);
    }

    close(fd);
    pthread_mutex_unlock(&lock_mu);
    return -1;
}

int ulckpwdf(void) {
    pthread_mutex_lock(&lock_mu);
    if (lock_fd < 0) {
        pthread_mutex_unlock(&lock_mu);
        return -1;
    }
    int rc = close(lock_fd);
    lock_fd = -1;
    pthread_mutex_unlock(&lock_mu);
    return rc == 0 ? 0 : -1;
}

int putgrent(const struct group *gr, FILE *stream) {
    if (!gr || !gr->gr_name || !stream) {
        errno = EINVAL;
        return -1;
    }
    const char *pw = gr->gr_passwd ? gr->gr_passwd : "";
    if (strpbrk(gr->gr_name, ":\n") != NULL || strpbrk(pw, ":\n") != NULL) {
        errno = EINVAL;
        return -1;
    }
    if (gr->gr_mem) {
        for (size_t i = 0; gr->gr_mem[i] != NULL; i++) {
            if (strpbrk(gr->gr_mem[i], ":,\n") != NULL) {
                errno = EINVAL;
                return -1;
            }
        }
    }

    flockfile(stream);
    int rc = 0;
    if (fprintf(stream, "%s:%s:%lu:", gr->gr_name, pw, (unsigned long)gr->gr_gid) < 0) {
        rc = -1;
    } else {
        if (gr->gr_mem) {
            for (size_t i = 0; gr->gr_mem[i] != NULL; i++) {
                if ((i > 0 && fputc(',', stream) == EOF) ||
                    fputs(gr->gr_mem[i], stream) == EOF) {
                    rc = -1;
                    break;
                }
            }
        }
        if (rc == 0 && fputc('\n', stream) == EOF)
            rc = -1;
    }
    funlockfile(stream);
    return rc;
}

static int compat_parse_id(const char *s, unsigned long *out) {
    if (!s || s[0] < '0' || s[0] > '9')
        return -1;
    errno = 0;
    char *end = NULL;
    unsigned long v = strtoul(s, &end, 10);
    if (end == s || *end != '\0' || errno == ERANGE)
        return -1;
    *out = v;
    return 0;
}

struct passwd *fgetpwent(FILE *stream) {
    static pthread_mutex_t pw_mu = PTHREAD_MUTEX_INITIALIZER;
    static char *pw_buf = NULL;
    static size_t pw_cap = 0;
    static struct passwd static_pw;

    if (!stream) {
        errno = EINVAL;
        return NULL;
    }

    pthread_mutex_lock(&pw_mu);
    for (;;) {
        errno = 0;
        ssize_t n = getline(&pw_buf, &pw_cap, stream);
        if (n == -1) {
            int err = ferror(stream) ? (errno ? errno : EIO) : ENOENT;
            pthread_mutex_unlock(&pw_mu);
            errno = err;
            return NULL;
        }
        while (n > 0 && (pw_buf[n - 1] == '\n' || pw_buf[n - 1] == '\r'))
            pw_buf[--n] = '\0';

        char *s = pw_buf;
        while (*s == ' ' || *s == '\t')
            s++;
        if (*s == '\0' || *s == '#')
            continue;

        char *f[7];
        char *p = s;
        int ok = 1;
        for (int i = 0; i < 7; i++) {
            f[i] = p;
            if (i < 6) {
                char *c = strchr(p, ':');
                if (!c) {
                    ok = 0;
                    break;
                }
                *c = '\0';
                p = c + 1;
            }
        }
        if (!ok || f[0][0] == '\0')
            continue;

        unsigned long uid_v = 0, gid_v = 0;
        if (compat_parse_id(f[2], &uid_v) != 0 || compat_parse_id(f[3], &gid_v) != 0)
            continue;
        uid_t uid = (uid_t)uid_v;
        gid_t gid = (gid_t)gid_v;
        if ((unsigned long)uid != uid_v || (unsigned long)gid != gid_v)
            continue;

        memset(&static_pw, 0, sizeof(static_pw));
        static_pw.pw_name   = f[0];
        static_pw.pw_passwd = f[1];
        static_pw.pw_uid    = uid;
        static_pw.pw_gid    = gid;
        static_pw.pw_class  = (char *)"";
        static_pw.pw_gecos  = f[4];
        static_pw.pw_dir    = f[5];
        static_pw.pw_shell  = f[6];

        pthread_mutex_unlock(&pw_mu);
        return &static_pw;
    }
}

struct group *fgetgrent(FILE *stream) {
    static pthread_mutex_t gr_mu = PTHREAD_MUTEX_INITIALIZER;
    static char *gr_buf = NULL;
    static size_t gr_cap = 0;
    static char **gr_mem = NULL;
    static size_t gr_mem_cap = 0;
    static struct group static_gr;

    if (!stream) {
        errno = EINVAL;
        return NULL;
    }

    pthread_mutex_lock(&gr_mu);
    for (;;) {
        errno = 0;
        ssize_t n = getline(&gr_buf, &gr_cap, stream);
        if (n == -1) {
            int err = ferror(stream) ? (errno ? errno : EIO) : ENOENT;
            pthread_mutex_unlock(&gr_mu);
            errno = err;
            return NULL;
        }
        while (n > 0 && (gr_buf[n - 1] == '\n' || gr_buf[n - 1] == '\r'))
            gr_buf[--n] = '\0';

        char *s = gr_buf;
        while (*s == ' ' || *s == '\t')
            s++;
        if (*s == '\0' || *s == '#')
            continue;

        char *f[4];
        char *p = s;
        int ok = 1;
        for (int i = 0; i < 4; i++) {
            f[i] = p;
            if (i < 3) {
                char *c = strchr(p, ':');
                if (!c) {
                    ok = 0;
                    break;
                }
                *c = '\0';
                p = c + 1;
            }
        }
        if (!ok || f[0][0] == '\0')
            continue;

        unsigned long gid_v = 0;
        if (compat_parse_id(f[2], &gid_v) != 0)
            continue;
        gid_t gid = (gid_t)gid_v;
        if ((unsigned long)gid != gid_v)
            continue;

        size_t count = 0;
        if (gr_mem_cap == 0) {
            char **nm = realloc(gr_mem, 16 * sizeof(*nm));
            if (!nm) {
                pthread_mutex_unlock(&gr_mu);
                errno = ENOMEM;
                return NULL;
            }
            gr_mem = nm;
            gr_mem_cap = 16;
        }

        char *m = f[3];
        while (*m != '\0') {
            char *comma = strchr(m, ',');
            if (comma)
                *comma = '\0';
            if (*m != '\0') {
                if (count + 1 >= gr_mem_cap) {
                    size_t new_cap = gr_mem_cap * 2;
                    char **nm = realloc(gr_mem, new_cap * sizeof(*nm));
                    if (!nm) {
                        pthread_mutex_unlock(&gr_mu);
                        errno = ENOMEM;
                        return NULL;
                    }
                    gr_mem = nm;
                    gr_mem_cap = new_cap;
                }
                gr_mem[count++] = m;
            }
            if (!comma)
                break;
            m = comma + 1;
        }
        gr_mem[count] = NULL;

        memset(&static_gr, 0, sizeof(static_gr));
        static_gr.gr_name   = f[0];
        static_gr.gr_passwd = f[1];
        static_gr.gr_gid    = gid;
        static_gr.gr_mem    = gr_mem;

        pthread_mutex_unlock(&gr_mu);
        return &static_gr;
    }
}

int putpwent(const struct passwd *pw, FILE *stream) {
    if (!pw || !pw->pw_name || !stream) {
        errno = EINVAL;
        return -1;
    }
    const char *passwd = pw->pw_passwd ? pw->pw_passwd : "";
    const char *gecos  = pw->pw_gecos  ? pw->pw_gecos  : "";
    const char *dir    = pw->pw_dir    ? pw->pw_dir    : "";
    const char *shell  = pw->pw_shell  ? pw->pw_shell  : "";

    if (strpbrk(pw->pw_name, ":\n") != NULL ||
        strpbrk(passwd, ":\n") != NULL ||
        strpbrk(gecos, ":\n") != NULL ||
        strpbrk(dir, ":\n") != NULL ||
        strpbrk(shell, ":\n") != NULL) {
        errno = EINVAL;
        return -1;
    }

    flockfile(stream);
    int rc = 0;
    if (fprintf(stream, "%s:%s:%lu:%lu:%s:%s:%s\n",
                pw->pw_name, passwd,
                (unsigned long)pw->pw_uid, (unsigned long)pw->pw_gid,
                gecos, dir, shell) < 0) {
        rc = -1;
    }
    funlockfile(stream);
    return rc;
}
