#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <glob.h>
#include <grp.h>
#include <kenv.h>
#include <libgen.h>
#include <netdb.h>
#include <poll.h>
#include <pwd.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/cpuset.h>
#include <sys/event.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/param.h>
#include <sys/procdesc.h>
#include <sys/procctl.h>
#include <sys/reboot.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/time.h>
#include <time.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

static int console_slave_fd = -1;
static char console_tty_exclusions[1024];
static int console_shutdown_mode;

/* Signal constants */
int shim_sigterm(void) { return SIGTERM; }
int shim_sigint(void)  { return SIGINT; }
int shim_sighup(void)  { return SIGHUP; }
int shim_sigchld(void) { return SIGCHLD; }
int shim_sigusr1(void) { return SIGUSR1; }
int shim_sigusr2(void) { return SIGUSR2; }
int shim_sigkill(void) { return SIGKILL; }

int shim_sig_by_name(const char *name) {
    if (!name || name[0] == '\0')
        return -1;

    if (isdigit((unsigned char)name[0])) {
        char *end = NULL;
        long v = strtol(name, &end, 10);
        if (end && *end == '\0' && v > 0 && v < NSIG)
            return (int)v;
        return -1;
    }

    const char *s = name;
    if (strncasecmp(s, "SIG", 3) == 0)
        s += 3;

    if (strcasecmp(s, "HUP") == 0)   return SIGHUP;
    if (strcasecmp(s, "INT") == 0)   return SIGINT;
    if (strcasecmp(s, "QUIT") == 0)  return SIGQUIT;
    if (strcasecmp(s, "ILL") == 0)   return SIGILL;
    if (strcasecmp(s, "ABRT") == 0)  return SIGABRT;
    if (strcasecmp(s, "KILL") == 0)  return SIGKILL;
    if (strcasecmp(s, "ALRM") == 0)  return SIGALRM;
    if (strcasecmp(s, "TERM") == 0)  return SIGTERM;
    if (strcasecmp(s, "USR1") == 0)  return SIGUSR1;
    if (strcasecmp(s, "USR2") == 0)  return SIGUSR2;
    if (strcasecmp(s, "CONT") == 0)  return SIGCONT;
    if (strcasecmp(s, "STOP") == 0)  return SIGSTOP;
    if (strcasecmp(s, "TSTP") == 0)  return SIGTSTP;
    if (strcasecmp(s, "WINCH") == 0) return SIGWINCH;
    if (strcasecmp(s, "PIPE") == 0)  return SIGPIPE;
    return -1;
}

/* Process reaper (procctl(2)) */
int shim_reap_acquire(void) {
    return procctl(P_PID, getpid(), PROC_REAP_ACQUIRE, NULL);
}

int shim_reap_status(int *out_children, int *out_descendants) {
    struct procctl_reaper_status rs;
    memset(&rs, 0, sizeof(rs));
    if (procctl(P_PID, getpid(), PROC_REAP_STATUS, &rs) != 0)
        return -1;
    if (out_children)    *out_children = (int)rs.rs_children;
    if (out_descendants) *out_descendants = (int)rs.rs_descendants;
    return (rs.rs_flags & REAPER_STATUS_OWNED) ? 1 : 0;
}

int shim_reap_kill_all(int sig, int *out_killed) {
    struct procctl_reaper_kill rk;
    memset(&rk, 0, sizeof(rk));
    rk.rk_sig = sig;
    rk.rk_flags = 0;
    rk.rk_subtree = 0;
    int rc = procctl(P_PID, getpid(), PROC_REAP_KILL, &rk);
    if (out_killed)
        *out_killed = (int)rk.rk_killed;
    return rc;
}

int shim_reap_getpids(int *out_pids, int max_count) {
    if (!out_pids || max_count <= 0)
        return 0;

    /* Use a fixed stack/static buffer to stay async-signal-safe when needed. */
    struct procctl_reaper_pidinfo buf[256];
    int cap = max_count < 256 ? max_count : 256;
    memset(buf, 0, (size_t)cap * sizeof(buf[0]));

    struct procctl_reaper_pids rp;
    rp.rp_count = (u_int)cap;
    rp.rp_pids = buf;

    if (procctl(P_PID, getpid(), PROC_REAP_GETPIDS, &rp) != 0)
        return -1;

    int count = 0;
    for (int i = 0; i < cap; i++) {
        if (!(buf[i].pi_flags & REAPER_PIDINFO_VALID))
            break;
        if (buf[i].pi_flags & REAPER_PIDINFO_ZOMBIE)
            continue;
        out_pids[count++] = (int)buf[i].pi_pid;
    }
    return count;
}

/* Process descriptors (pdfork(2) / pdkill(2)) */
int shim_pdfork(int *out_fd) {
    int fd = -1;
    pid_t p = pdfork(&fd, PD_CLOEXEC | PD_DAEMON);
    if (p > 0 && out_fd)
        *out_fd = fd;
    else if (p < 0 && out_fd)
        *out_fd = -1;
    return (int)p;
}

int shim_pdkill(int fd, int sig) {
    return pdkill(fd, sig);
}

int shim_socketpair_cloexec(int fds[2]) {
    int rc = socketpair(AF_UNIX, SOCK_STREAM, 0, fds);
    if (rc == 0) {
        (void)fcntl(fds[0], F_SETFD, FD_CLOEXEC);
        (void)fcntl(fds[1], F_SETFD, FD_CLOEXEC);
    }
    return rc;
}

int shim_set_nonblock(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0)
        return -1;
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

int shim_set_cloexec(int fd) {
    return fcntl(fd, F_SETFD, FD_CLOEXEC);
}

int shim_close_fd(int fd) {
    return close(fd);
}

/* Signals */
int shim_block_init_signals(void) {
    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, SIGTERM);
    sigaddset(&set, SIGINT);
    sigaddset(&set, SIGHUP);
    sigaddset(&set, SIGCHLD);
    sigaddset(&set, SIGUSR1);
    sigaddset(&set, SIGUSR2);
    return sigprocmask(SIG_BLOCK, &set, NULL);
}

int shim_reset_signals(void) {
    sigset_t empty;
    sigemptyset(&empty);
    sigprocmask(SIG_SETMASK, &empty, NULL);
    signal(SIGTERM, SIG_DFL);
    signal(SIGINT,  SIG_DFL);
    signal(SIGHUP,  SIG_DFL);
    signal(SIGCHLD, SIG_DFL);
    signal(SIGUSR1, SIG_DFL);
    signal(SIGUSR2, SIG_DFL);
    signal(SIGPIPE, SIG_DFL);
    return 0;
}

static volatile sig_atomic_t sigterm_received = 0;

static void sigterm_flag_handler(int sig) {
    (void)sig;
    sigterm_received = 1;
}

int shim_default_sigint(void) {
    return signal(SIGINT, SIG_DFL) == SIG_ERR ? -1 : 0;
}

int shim_catch_sigterm(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = sigterm_flag_handler;
    sigemptyset(&sa.sa_mask);
    /* Do not set SA_RESTART so blocking reads return EINTR promptly. */
    sa.sa_flags = 0;
    return sigaction(SIGTERM, &sa, NULL);
}

/*
 * Detach the process's controlling terminal without revoking the device vnode.
 * A getty supervisor that is session leader must call this before exiting:
 * otherwise kernel exit -> killjobc() revokes the controlling tty (flushing
 * t_outq on every FREVOKE close) and sends SIGHUP to the foreground group.
 */
int shim_detach_ctty(void) {
    int fd = open("/dev/tty", O_RDWR | O_NOCTTY | O_CLOEXEC);
    if (fd < 0) {
        if (errno == ENOTTY || errno == ENXIO)
            return 0;
        return -1;
    }
    int rc = ioctl(fd, TIOCNOTTY, 0);
    int saved_errno = errno;
    close(fd);
    if (rc == 0)
        return 0;
    if (saved_errno == ENOTTY || saved_errno == EPERM)
        return 0;
    errno = saved_errno;
    return -1;
}

int shim_sigterm_received(void) {
    return sigterm_received != 0;
}

int shim_make_pgrp(void) {
    return setpgid(0, 0);
}

/* kqueue helpers */
int shim_kqueue_create(void) {
    int kq = kqueue();
    if (kq >= 0)
        (void)fcntl(kq, F_SETFD, FD_CLOEXEC);
    return kq;
}

int shim_kq_add_signal(int kq, int sig) {
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)sig, EVFILT_SIGNAL, EV_ADD | EV_ENABLE, 0, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_add_fd(int kq, int fd) {
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)fd, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_del_fd(int kq, int fd) {
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)fd, EVFILT_READ, EV_DELETE, 0, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_add_procdesc(int kq, int pd_fd) {
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)pd_fd, EVFILT_PROCDESC, EV_ADD | EV_ENABLE, NOTE_EXIT, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_add_vnode(int kq, int fd) {
    struct kevent ev;
    u_int fflags = NOTE_WRITE | NOTE_DELETE | NOTE_EXTEND | NOTE_ATTRIB | NOTE_RENAME | NOTE_LINK;
    EV_SET(&ev, (uintptr_t)fd, EVFILT_VNODE, EV_ADD | EV_ENABLE | EV_CLEAR, fflags, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_del_vnode(int kq, int fd) {
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)fd, EVFILT_VNODE, EV_DELETE, 0, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_open_vnode_watch(const char *path) {
    if (!path || path[0] == '\0')
        return -1;
    int fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    return fd;
}

/* Write glob() results as consecutive NUL-terminated paths. */
ssize_t shim_glob_paths(const char *pattern, char *out, size_t out_len) {
    if (!pattern || !out || out_len == 0) {
        errno = EINVAL;
        return -1;
    }
    glob_t matches;
    memset(&matches, 0, sizeof(matches));
    int rc = glob(pattern, GLOB_NOSORT, NULL, &matches);
    if (rc == GLOB_NOMATCH) {
        globfree(&matches);
        return 0;
    }
    if (rc != 0) {
        globfree(&matches);
        errno = (rc == GLOB_NOSPACE) ? ENOMEM : EIO;
        return -1;
    }
    size_t used = 0;
    for (size_t i = 0; i < matches.gl_pathc; i++) {
        size_t len = strlen(matches.gl_pathv[i]) + 1;
        if (len > out_len - used) {
            globfree(&matches);
            errno = ENOSPC;
            return -1;
        }
        memcpy(out + used, matches.gl_pathv[i], len);
        used += len;
    }
    globfree(&matches);
    return (ssize_t)used;
}

struct shim_tz_guard { char *saved; int had_value; int changed; };

static int shim_calendar_tz_push(const char *zone, struct shim_tz_guard *guard) {
    memset(guard, 0, sizeof(*guard));
    if (!zone || zone[0] == '\0' || strcasecmp(zone, "local") == 0)
        return 0;
    if (strchr(zone, '/') == zone || strstr(zone, "..") != NULL)
        return -1;
    if (strcasecmp(zone, "UTC") != 0 && strcasecmp(zone, "GMT") != 0) {
        char path[PATH_MAX];
        int n = snprintf(path, sizeof(path), "/usr/share/zoneinfo/%s", zone);
        struct stat st;
        if (n <= 0 || (size_t)n >= sizeof(path) || stat(path, &st) != 0 || !S_ISREG(st.st_mode))
            return -1;
    }
    const char *old = getenv("TZ");
    if (old) {
        guard->saved = strdup(old);
        if (!guard->saved) return -1;
        guard->had_value = 1;
    }
    guard->changed = 1;
    if (setenv("TZ", zone, 1) != 0) {
        free(guard->saved);
        memset(guard, 0, sizeof(*guard));
        return -1;
    }
    tzset();
    return 0;
}

static void shim_calendar_tz_pop(struct shim_tz_guard *guard) {
    if (guard->changed) {
        if (guard->had_value) (void)setenv("TZ", guard->saved, 1);
        else (void)unsetenv("TZ");
        tzset();
    }
    free(guard->saved);
}

int shim_calendar_now(const char *zone, int *year, int *month, int *day, int *hour, int *minute,
                      int *second, int *weekday, int64_t *epoch_us) {
    struct shim_tz_guard guard;
    if (shim_calendar_tz_push(zone, &guard) != 0) { errno = EINVAL; return -1; }
    struct timeval tv;
    if (gettimeofday(&tv, NULL) != 0) { shim_calendar_tz_pop(&guard); return -1; }
    time_t now = tv.tv_sec;
    struct tm tmv;
    if (now == (time_t)-1 || localtime_r(&now, &tmv) == NULL) {
        shim_calendar_tz_pop(&guard);
        return -1;
    }
    if (year) *year = tmv.tm_year + 1900;
    if (month) *month = tmv.tm_mon + 1;
    if (day) *day = tmv.tm_mday;
    if (hour) *hour = tmv.tm_hour;
    if (minute) *minute = tmv.tm_min;
    if (second) *second = tmv.tm_sec;
    if (weekday) *weekday = tmv.tm_wday;
    if (epoch_us) *epoch_us = (int64_t)tv.tv_sec * 1000000 + tv.tv_usec;
    shim_calendar_tz_pop(&guard);
    return 0;
}

int64_t shim_calendar_mktime(const char *zone, int year, int month, int day, int hour, int minute, int second) {
    struct shim_tz_guard guard;
    if (shim_calendar_tz_push(zone, &guard) != 0) { errno = EINVAL; return -1; }
    struct tm tmv;
    memset(&tmv, 0, sizeof(tmv));
    tmv.tm_year = year - 1900;
    tmv.tm_mon = month - 1;
    tmv.tm_mday = day;
    tmv.tm_hour = hour;
    tmv.tm_min = minute;
    tmv.tm_sec = second;
    tmv.tm_isdst = -1;
    time_t value = mktime(&tmv);
    if (value == (time_t)-1) {
        shim_calendar_tz_pop(&guard);
        return -1;
    }
    struct tm check;
    if (localtime_r(&value, &check) == NULL ||
        check.tm_year != year - 1900 || check.tm_mon != month - 1 ||
        check.tm_mday != day || check.tm_hour != hour ||
        check.tm_min != minute || check.tm_sec != second) {
        shim_calendar_tz_pop(&guard);
        return -1;
    }
    shim_calendar_tz_pop(&guard);
    return (int64_t)value;
}

/*
 * unit: 0=seconds (NOTE_SECONDS), 1=ms (NOTE_MSECONDS),
 *       2=us (NOTE_USECONDS),     3=ns (NOTE_NSECONDS)
 * periodic: 0=oneshot (EV_ONESHOT), 1=repeating
 */
int shim_kq_add_timer(int kq, uintptr_t id, int64_t value, int unit, int periodic) {
    struct kevent ev;
    u_int fflags = NOTE_MSECONDS;
    switch (unit) {
        case 0: fflags = NOTE_SECONDS;  break;
        case 1: fflags = NOTE_MSECONDS; break;
        case 2: fflags = NOTE_USECONDS; break;
        case 3: fflags = NOTE_NSECONDS; break;
        default:
            errno = EINVAL;
            return -1;
    }
    intptr_t data = 0;
    if (value > 0) {
        data = (value > (int64_t)INTPTR_MAX) ? INTPTR_MAX : (intptr_t)value;
    }
    u_short flags = periodic ? (EV_ADD | EV_ENABLE) : (EV_ADD | EV_ONESHOT);
    EV_SET(&ev, id, EVFILT_TIMER, flags, fflags, data, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_add_timer_ms(int kq, uintptr_t id, int64_t ms) {
    return shim_kq_add_timer(kq, id, ms, 1, 0);
}

int shim_kq_add_timer_us(int kq, uintptr_t id, int64_t us, int periodic) {
    return shim_kq_add_timer(kq, id, us, 2, periodic);
}

int shim_kq_add_timer_ns(int kq, uintptr_t id, int64_t ns, int periodic) {
    return shim_kq_add_timer(kq, id, ns, 3, periodic);
}

int shim_kq_add_realtime_timer_us(int kq, uintptr_t id, int64_t epoch_us) {
    struct kevent ev;
    EV_SET(&ev, id, EVFILT_TIMER, EV_ADD | EV_ONESHOT, NOTE_USECONDS | NOTE_ABSTIME,
           (intptr_t)epoch_us, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

int shim_kq_del_timer(int kq, uintptr_t id) {
    struct kevent ev;
    EV_SET(&ev, id, EVFILT_TIMER, EV_DELETE, 0, 0, NULL);
    return kevent(kq, &ev, 1, NULL, 0, NULL);
}

/*
 * timeout_ns < 0 waits indefinitely.
 * Returns 1 on event (kind: 1=sig, 2=fd_read, 3=timer, 4=procdesc_exit, 5=vnode),
 * 0 on timeout/EINTR, -1 on error.
 */
int shim_kq_wait(int kq, int64_t timeout_ns, int *out_kind, uintptr_t *out_ident, intptr_t *out_data) {
    struct kevent ev;
    struct timespec ts;
    struct timespec *tsp = NULL;

    if (timeout_ns >= 0) {
        ts.tv_sec = (time_t)(timeout_ns / 1000000000LL);
        ts.tv_nsec = (long)(timeout_ns % 1000000000LL);
        tsp = &ts;
    }

    int n = kevent(kq, NULL, 0, &ev, 1, tsp);
    if (n < 0)
        return (errno == EINTR) ? 0 : -1;
    if (n == 0) {
        *out_kind = 0;
        *out_ident = 0;
        *out_data = 0;
        return 0;
    }

    *out_ident = ev.ident;
    *out_data = ev.data;
    if (ev.filter == EVFILT_SIGNAL)        *out_kind = 1;
    else if (ev.filter == EVFILT_READ)     *out_kind = 2;
    else if (ev.filter == EVFILT_TIMER)    *out_kind = 3;
    else if (ev.filter == EVFILT_PROCDESC) *out_kind = 4;
    else if (ev.filter == EVFILT_VNODE)    *out_kind = 5;
    else                                   *out_kind = 0;
    return 1;
}

void shim_decode_status(int st, int *out_exit, int *out_sig) {
    if (WIFEXITED(st)) {
        *out_exit = WEXITSTATUS(st);
        *out_sig = 0;
    } else if (WIFSIGNALED(st)) {
        *out_exit = -1;
        *out_sig = WTERMSIG(st);
    } else {
        *out_exit = -1;
        *out_sig = 0;
    }
}

int shim_wait_any(int *out_pid, int *out_exit, int *out_sig) {
    int st = 0;
    pid_t p = waitpid(-1, &st, WNOHANG);
    if (p <= 0)
        return (int)p;

    *out_pid = (int)p;
    shim_decode_status(st, out_exit, out_sig);
    return (int)p;
}

int shim_kill(int pid, int sig) {
    return kill((pid_t)pid, sig);
}

int shim_peer_uid(int fd) {
    uid_t euid = 0;
    gid_t egid = 0;
    if (getpeereid(fd, &euid, &egid) != 0)
        return -1;
    return (int)euid;
}

int shim_peer_in_group(int fd, const char *group_name) {
    uid_t euid;
    gid_t egid;
    gid_t group_gid;
    struct group *gr;
    struct passwd *pw;
    gid_t *groups = NULL;
    int capacity = 16;
    int count;
    int i;
    int member = 0;

    if (getpeereid(fd, &euid, &egid) != 0)
        return 0;
    gr = getgrnam(group_name);
    if (gr == NULL)
        return 0;
    group_gid = gr->gr_gid;
    if (egid == group_gid)
        return 1;

    pw = getpwuid(euid);
    if (pw == NULL)
        return 0;

    while (capacity <= 65536) {
        gid_t *next = realloc(groups, (size_t)capacity * sizeof(*groups));
        if (next == NULL) {
            free(groups);
            return 0;
        }
        groups = next;
        count = capacity;
        if (getgrouplist(pw->pw_name, pw->pw_gid, groups, &count) >= 0) {
            for (i = 0; i < count; i++) {
                if (groups[i] == group_gid) {
                    member = 1;
                    break;
                }
            }
            free(groups);
            return member;
        }
        if (count <= capacity)
            break;
        capacity = count;
    }

    free(groups);
    return 0;
}

int shim_fd_matches_tty(int fd, const char *path) {
    struct stat actual, expected;
    if (fstat(fd, &actual) != 0 || stat(path, &expected) != 0)
        return 0;
    return S_ISCHR(actual.st_mode) && S_ISCHR(expected.st_mode) &&
        actual.st_rdev == expected.st_rdev;
}

int shim_controlling_tty_matches(const char *path) {
    struct stat actual, expected;
    int fd = open("/dev/tty", O_RDWR | O_NOCTTY);
    int matches;
    if (fd < 0)
        return 0;
    matches = fstat(fd, &actual) == 0 && stat(path, &expected) == 0 &&
        S_ISCHR(actual.st_mode) && S_ISCHR(expected.st_mode) &&
        actual.st_rdev == expected.st_rdev;
    close(fd);
    return matches;
}

/* Return 1 in the original process when a fork was needed, 0 when attached. */
int shim_attach_tty(const char *path) {
    pid_t child;
    int fd;
    int target;
    int already_controlling = shim_controlling_tty_matches(path);

    if (!already_controlling) {
        if (getpgrp() == getpid()) {
            child = fork();
            if (child < 0)
                return -1;
            if (child > 0)
                return 1;
        }

        if (setsid() < 0)
            return -1;
    }

    fd = open(path, O_RDWR | O_NOCTTY);
    if (fd < 0)
        return -1;
    if (!already_controlling && ioctl(fd, TIOCSCTTY, 0) < 0) {
        int saved_errno = errno;
        close(fd);
        errno = saved_errno;
        return -1;
    }

    for (target = 0; target <= 2; target++) {
        if (dup2(fd, target) < 0) {
            int saved_errno = errno;
            if (fd > 2)
                close(fd);
            errno = saved_errno;
            return -1;
        }
    }
    if (fd > 2)
        close(fd);

    if (tcsetpgrp(0, getpgrp()) < 0)
        return -1;
    return 0;
}

/* Execution environment setup */
int shim_open_tty(const char *path, int reset) {
    int fd = open(path, O_RDWR | O_NOCTTY);
    if (fd < 0)
        return -1;

    (void)setsid();
    (void)ioctl(fd, TIOCSCTTY, 0);

    if (reset) {
        struct termios t;
        if (tcgetattr(fd, &t) == 0) {
            t.c_iflag = IGNBRK | BRKINT | ICRNL | IXON;
            t.c_oflag = OPOST | ONLCR;
            t.c_cflag = (t.c_cflag & ~CSIZE) | CS8 | CREAD | CLOCAL;
            t.c_lflag = ISIG | ICANON | IEXTEN | ECHO | ECHOE | ECHOK | ECHOCTL | ECHOKE;
            tcsetattr(fd, TCSANOW, &t);
        }
    }

    if (fd != 0) dup2(fd, 0);
    if (fd != 1) dup2(fd, 1);
    if (fd != 2) dup2(fd, 2);
    if (fd > 2)  close(fd);
    tcsetpgrp(0, getpgrp());
    return 0;
}

int shim_set_user_group(const char *user, const char *group) {
    struct passwd *pw = NULL;
    struct group *gr = NULL;
    uid_t uid = 0;
    gid_t gid = 0;
    int set_u = 0, set_g = 0;

    if (user && user[0] != '\0') {
        pw = getpwnam(user);
        if (!pw) return -1;
        uid = pw->pw_uid;
        gid = pw->pw_gid;
        set_u = 1;
        set_g = 1;
    }
    if (group && group[0] != '\0') {
        gr = getgrnam(group);
        if (!gr) return -1;
        gid = gr->gr_gid;
        set_g = 1;
    }

    if (set_g) {
        if (pw) initgroups(pw->pw_name, gid);
        if (setgid(gid) != 0) return -1;
    }
    if (set_u) {
        if (setuid(uid) != 0) return -1;
    }
    return 0;
}

int shim_set_login_class(const char *class_name) {
    if (!class_name || class_name[0] == '\0')
        return 0;
    return setloginclass(class_name);
}

/*
 * resource_id:
 *   0=NOFILE, 1=NPROC, 2=CORE, 3=AS, 4=DATA, 5=STACK, 6=FSIZE, 7=MEMLOCK, 8=CPU
 * soft/hard == UINT64_MAX means RLIM_INFINITY.
 */
int shim_set_rlimit(int resource_id, uint64_t soft, uint64_t hard) {
    int res;
    switch (resource_id) {
        case 0: res = RLIMIT_NOFILE;  break;
        case 1: res = RLIMIT_NPROC;   break;
        case 2: res = RLIMIT_CORE;    break;
        case 3: res = RLIMIT_AS;      break;
        case 4: res = RLIMIT_DATA;    break;
        case 5: res = RLIMIT_STACK;   break;
        case 6: res = RLIMIT_FSIZE;   break;
        case 7: res = RLIMIT_MEMLOCK; break;
        case 8: res = RLIMIT_CPU;     break;
        default:
            errno = EINVAL;
            return -1;
    }
    struct rlimit rl;
    rl.rlim_cur = (soft == UINT64_MAX) ? RLIM_INFINITY : (rlim_t)soft;
    rl.rlim_max = (hard == UINT64_MAX) ? RLIM_INFINITY : (rlim_t)hard;
    return setrlimit(res, &rl);
}

int shim_set_cpuset(const int *cpus, int count) {
    if (!cpus || count <= 0)
        return 0;
    cpuset_t mask;
    CPU_ZERO(&mask);
    int added = 0;
    for (int i = 0; i < count; i++) {
        if (cpus[i] >= 0 && cpus[i] < CPU_SETSIZE) {
            CPU_SET(cpus[i], &mask);
            added++;
        }
    }
    if (added == 0)
        return 0;
    return cpuset_setaffinity(CPU_LEVEL_WHICH, CPU_WHICH_PID, -1, sizeof(mask), &mask);
}

int shim_set_nice(int nice_val) {
    return setpriority(PRIO_PROCESS, 0, nice_val);
}

int shim_set_umask(int mask) {
    umask((mode_t)(mask & 0777));
    return 0;
}

int shim_chroot(const char *path) {
    if (!path || path[0] == '\0')
        return 0;
    if (chroot(path) != 0)
        return -1;
    return chdir("/");
}

/* Notify socket (AF_UNIX SOCK_DGRAM) for Type=notify */
int shim_create_notify_socket(const char *path) {
    if (!path || path[0] == '\0')
        return -1;

    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    if (strlen(path) >= sizeof(addr.sun_path)) {
        errno = ENAMETOOLONG;
        return -1;
    }

    (void)unlink(path);
    int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
    if (fd < 0)
        return -1;
    (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
    (void)shim_set_nonblock(fd);

    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);

    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        int e = errno;
        close(fd);
        errno = e;
        return -1;
    }
    (void)chmod(path, 0666);
    return fd;
}

/* Socket & FIFO activation listeners (.socket units) */
static void ensure_parent_dir(const char *path, mode_t mode) {
    char copy[PATH_MAX];
    size_t len = strlen(path);
    if (len == 0 || len >= sizeof(copy))
        return;
    memcpy(copy, path, len + 1);
    char *dir = dirname(copy);
    if (!dir || strcmp(dir, ".") == 0 || strcmp(dir, "/") == 0)
        return;
    for (char *p = dir + 1; *p; p++) {
        if (*p == '/') {
            *p = '\0';
            (void)mkdir(dir, mode);
            *p = '/';
        }
    }
    (void)mkdir(dir, mode);
}

int shim_listen_unix(const char *path, int is_stream, int sock_mode, int dir_mode, int backlog) {
    if (!path || path[0] == '\0')
        return -1;
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    if (strlen(path) >= sizeof(addr.sun_path)) {
        errno = ENAMETOOLONG;
        return -1;
    }

    ensure_parent_dir(path, (mode_t)(dir_mode & 0777));
    (void)unlink(path);

    int type = is_stream ? SOCK_STREAM : SOCK_DGRAM;
    int fd = socket(AF_UNIX, type, 0);
    if (fd < 0)
        return -1;
    (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
    (void)shim_set_nonblock(fd);

    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        int e = errno;
        close(fd);
        errno = e;
        return -1;
    }
    (void)chmod(path, (mode_t)(sock_mode & 0777));
    if (is_stream && listen(fd, backlog > 0 ? backlog : 128) != 0) {
        int e = errno;
        close(fd);
        errno = e;
        return -1;
    }
    return fd;
}

int shim_listen_inet(const char *host, const char *port, int is_stream, int backlog) {
    if (!port || port[0] == '\0')
        return -1;
    struct addrinfo hints, *res = NULL, *rp = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = is_stream ? SOCK_STREAM : SOCK_DGRAM;
    hints.ai_flags = AI_PASSIVE;

    const char *node = (host && host[0] != '\0') ? host : NULL;
    if (getaddrinfo(node, port, &hints, &res) != 0)
        return -1;

    int fd = -1;
    for (rp = res; rp != NULL; rp = rp->ai_next) {
        fd = socket(rp->ai_family, rp->ai_socktype, rp->ai_protocol);
        if (fd < 0)
            continue;
        int on = 1;
        (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on, sizeof(on));
        (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
        (void)shim_set_nonblock(fd);
        if (bind(fd, rp->ai_addr, rp->ai_addrlen) == 0) {
            if (!is_stream || listen(fd, backlog > 0 ? backlog : 128) == 0)
                break;
        }
        close(fd);
        fd = -1;
    }
    freeaddrinfo(res);
    return fd;
}

int shim_open_fifo(const char *path, int mode, int dir_mode) {
    if (!path || path[0] == '\0')
        return -1;
    ensure_parent_dir(path, (mode_t)(dir_mode & 0777));
    if (mkfifo(path, (mode_t)(mode & 0777)) != 0 && errno != EEXIST)
        return -1;
    (void)chmod(path, (mode_t)(mode & 0777));
    return open(path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
}

int shim_dup_listen_fd(int src_fd, int target_fd) {
    if (src_fd != target_fd) {
        if (dup2(src_fd, target_fd) < 0)
            return -1;
    }
    int flags = fcntl(target_fd, F_GETFD, 0);
    if (flags >= 0)
        (void)fcntl(target_fd, F_SETFD, flags & ~FD_CLOEXEC);
    return 0;
}

/* Kernel environment / filesystem helpers */
int shim_kenv_get(const char *name, char *buf, int len) {
    if (!name || !buf || len <= 0)
        return -1;
    return kenv(KENV_GET, name, buf, len);
}

int shim_sysctl_string(const char *name, char *buf, int len) {
    if (!name || !buf || len <= 1) {
        errno = EINVAL;
        return -1;
    }
    size_t sz = (size_t)len - 1;
    if (sysctlbyname(name, buf, &sz, NULL, 0) != 0)
        return -1;
    if (sz >= (size_t)len)
        sz = (size_t)len - 1;
    buf[sz] = '\0';
    return 0;
}

int shim_set_tty_echo(int fd, int enabled) {
    struct termios t;
    if (tcgetattr(fd, &t) != 0)
        return -1;
    if (enabled)
        t.c_lflag |= ECHO;
    else
        t.c_lflag &= ~(tcflag_t)ECHO;
    return tcsetattr(fd, TCSANOW, &t);
}

int shim_verify_password(const char *password, const char *hash) {
    if (!password || !hash)
        return -1;
    char *computed = crypt(password, hash);
    if (!computed)
        return -1;
    size_t clen = strlen(computed);
    size_t hlen = strlen(hash);
    if (clen != hlen)
        return 0;
    unsigned char diff = 0;
    for (size_t i = 0; i < hlen; i++)
        diff |= (unsigned char)(computed[i] ^ hash[i]);
    return diff == 0 ? 1 : 0;
}

int shim_get_root_shell(char *buf, int len) {
    if (!buf || len <= 1) {
        errno = EINVAL;
        return -1;
    }
    struct passwd *pw = getpwuid(0);
    const char *shell = (pw && pw->pw_shell && pw->pw_shell[0] != '\0')
        ? pw->pw_shell
        : "/bin/sh";
    (void)snprintf(buf, (size_t)len, "%s", shell);
    return 0;
}

void shim_sync(void) {
    sync();
}

int shim_gethostname(char *buf, int len) {
    if (!buf || len <= 1) {
        errno = EINVAL;
        return -1;
    }
    if (gethostname(buf, (size_t)len) != 0)
        return -1;
    buf[len - 1] = '\0';
    return 0;
}

int shim_tty_sane(int fd, int echoctl) {
    struct termios t;
    if (tcgetattr(fd, &t) != 0)
        return -1;

    t.c_iflag = IGNBRK | BRKINT | ICRNL | IXON;
#ifdef IMAXBEL
    t.c_iflag |= IMAXBEL;
#endif
#ifdef IUTF8
    t.c_iflag |= IUTF8;
#endif
    t.c_oflag = OPOST | ONLCR;
    t.c_cflag = (t.c_cflag & ~CSIZE) | CS8 | CREAD | CLOCAL;
    t.c_lflag = ISIG | ICANON | IEXTEN | ECHO | ECHOE | ECHOK;
#ifdef ECHOKE
    t.c_lflag |= ECHOKE;
#endif
#ifdef ECHOCTL
    if (echoctl)
        t.c_lflag |= ECHOCTL;
    else
        t.c_lflag &= ~(tcflag_t)ECHOCTL;
#endif

    t.c_cc[VINTR]  = 0x03; /* ^C */
    t.c_cc[VQUIT]  = 0x1c; /* ^\ */
    t.c_cc[VERASE] = 0x7f; /* DEL */
    t.c_cc[VKILL]  = 0x15; /* ^U */
    t.c_cc[VEOF]   = 0x04; /* ^D */
    t.c_cc[VSUSP]  = 0x1a; /* ^Z */
    t.c_cc[VSTART] = 0x11; /* ^Q */
    t.c_cc[VSTOP]  = 0x13; /* ^S */
#ifdef VWERASE
    t.c_cc[VWERASE] = 0x17; /* ^W */
#endif
#ifdef VLNEXT
    t.c_cc[VLNEXT] = 0x16; /* ^V */
#endif
    t.c_cc[VMIN]   = 1;
    t.c_cc[VTIME]  = 0;

    return tcsetattr(fd, TCSANOW, &t);
}

int shim_root_is_ro(void) {
    struct statfs sfs;
    if (statfs("/", &sfs) != 0)
        return -1;
    return (sfs.f_flags & MNT_RDONLY) != 0 ? 1 : 0;
}

int shim_remount_root_rw(void) {
    struct statfs sfs;
    if (statfs("/", &sfs) != 0)
        return -1;
    if ((sfs.f_flags & MNT_RDONLY) == 0)
        return 0;

    char fstype_k[] = "fstype";
    char fspath_k[] = "fspath";
    char fspath_v[] = "/";
    char from_k[]   = "from";
    char noro_k[]   = "noro";
    char errmsg[256] = "";
    char errmsg_k[] = "errmsg";

    struct iovec iov[10];
    iov[0].iov_base = fstype_k;          iov[0].iov_len = sizeof(fstype_k);
    iov[1].iov_base = sfs.f_fstypename;  iov[1].iov_len = strlen(sfs.f_fstypename) + 1;
    iov[2].iov_base = fspath_k;          iov[2].iov_len = sizeof(fspath_k);
    iov[3].iov_base = fspath_v;          iov[3].iov_len = sizeof(fspath_v);
    iov[4].iov_base = from_k;            iov[4].iov_len = sizeof(from_k);
    iov[5].iov_base = sfs.f_mntfromname; iov[5].iov_len = strlen(sfs.f_mntfromname) + 1;
    iov[6].iov_base = noro_k;            iov[6].iov_len = sizeof(noro_k);
    iov[7].iov_base = NULL;              iov[7].iov_len = 0;
    iov[8].iov_base = errmsg_k;          iov[8].iov_len = sizeof(errmsg_k);
    iov[9].iov_base = errmsg;            iov[9].iov_len = sizeof(errmsg);

    return nmount(iov, 10, MNT_UPDATE);
}

int shim_sethostname(const char *name) {
    if (name == NULL || name[0] == '\0') {
        errno = EINVAL;
        return -1;
    }
    return sethostname(name, strlen(name));
}

int shim_mount_tmpfs(const char *target, const char *mode_str) {
    if (!target || target[0] == '\0')
        return -1;
    (void)mkdir(target, 0755);

    struct iovec iov[8];
    char fstype_k[] = "fstype";
    char fstype_v[] = "tmpfs";
    char from_k[]   = "from";
    char from_v[]   = "tmpfs";
    char fspath_k[] = "fspath";
    char mode_k[]   = "mode";
    char mode_buf[16];

    snprintf(mode_buf, sizeof(mode_buf), "%s", (mode_str && mode_str[0]) ? mode_str : "0755");

    iov[0].iov_base = fstype_k; iov[0].iov_len = sizeof(fstype_k);
    iov[1].iov_base = fstype_v; iov[1].iov_len = sizeof(fstype_v);
    iov[2].iov_base = from_k;   iov[2].iov_len = sizeof(from_k);
    iov[3].iov_base = from_v;   iov[3].iov_len = sizeof(from_v);
    iov[4].iov_base = fspath_k; iov[4].iov_len = sizeof(fspath_k);
    iov[5].iov_base = (void *)target; iov[5].iov_len = strlen(target) + 1;
    iov[6].iov_base = mode_k;   iov[6].iov_len = sizeof(mode_k);
    iov[7].iov_base = mode_buf; iov[7].iov_len = strlen(mode_buf) + 1;

    return nmount(iov, 8, 0);
}

int shim_mount_devfs(const char *target) {
    if (!target || target[0] == '\0')
        return -1;
    if (mkdir(target, 0755) != 0 && errno != EEXIST)
        return -1;

    struct iovec iov[6];
    char fstype_k[] = "fstype";
    char fstype_v[] = "devfs";
    char from_k[]   = "from";
    char from_v[]   = "devfs";
    char fspath_k[] = "fspath";

    iov[0].iov_base = fstype_k; iov[0].iov_len = sizeof(fstype_k);
    iov[1].iov_base = fstype_v; iov[1].iov_len = sizeof(fstype_v);
    iov[2].iov_base = from_k;   iov[2].iov_len = sizeof(from_k);
    iov[3].iov_base = from_v;   iov[3].iov_len = sizeof(from_v);
    iov[4].iov_base = fspath_k; iov[4].iov_len = sizeof(fspath_k);
    iov[5].iov_base = (void *)target; iov[5].iov_len = strlen(target) + 1;

    return nmount(iov, 6, 0);
}

int shim_mount_fdescfs(const char *target) {
    if (!target || target[0] == '\0')
        return -1;
    if (mkdir(target, 0755) != 0 && errno != EEXIST)
        return -1;

    struct iovec iov[4];
    char fstype_k[] = "fstype";
    char fstype_v[] = "fdescfs";
    char fspath_k[] = "fspath";

    iov[0].iov_base = fstype_k; iov[0].iov_len = sizeof(fstype_k);
    iov[1].iov_base = fstype_v; iov[1].iov_len = sizeof(fstype_v);
    iov[2].iov_base = fspath_k; iov[2].iov_len = sizeof(fspath_k);
    iov[3].iov_base = (void *)target; iov[3].iov_len = strlen(target) + 1;

    return nmount(iov, 4, 0);
}

int shim_path_dev(const char *path, uint64_t *out_dev) {
    struct stat st;
    if (stat(path, &st) != 0)
        return -1;
    if (out_dev)
        *out_dev = (uint64_t)st.st_dev;
    return 0;
}

/*
 * Redirect FreeBSD kernel console output (constty / /dev/console) into a PTY.
 * Returns the PTY master fd (non-blocking) to drain in kqueue, or -1 if verbose
 * mode is active or on error.
 */
int shim_capture_console(void) {
    if (console_slave_fd >= 0)
        return -1;

    int verbose = 0;
    size_t len = sizeof(verbose);
    if (sysctlbyname("debug.bootverbose", &verbose, &len, NULL, 0) == 0 && verbose != 0)
        return -1;

    int master = posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC);
    if (master < 0)
        return -1;

    if (grantpt(master) != 0 || unlockpt(master) != 0) {
        close(master);
        return -1;
    }

    const char *slave_name = ptsname(master);
    if (!slave_name) {
        close(master);
        return -1;
    }

    int slave = open(slave_name, O_RDWR | O_NOCTTY | O_CLOEXEC);
    if (slave < 0) {
        close(master);
        return -1;
    }

    int on = 1;
    if (ioctl(slave, TIOCCONS, &on) != 0) {
        close(slave);
        close(master);
        return -1;
    }

    (void)shim_set_nonblock(master);
    /* Keep slave open; closing it clears constty on FreeBSD. */
    console_slave_fd = slave;
    return master;
}

void shim_release_console(void) {
    if (console_slave_fd >= 0) {
        int off = 0;
        (void)ioctl(console_slave_fd, TIOCCONS, &off);
        close(console_slave_fd);
        console_slave_fd = -1;
    }
}

void shim_set_console_tty_exclusions(const char *names) {
    if (!names || names[0] == '\0') {
        console_tty_exclusions[0] = '\0';
        return;
    }
    (void)snprintf(console_tty_exclusions, sizeof(console_tty_exclusions), ",%s,", names);
}

void shim_set_console_shutdown_mode(int enabled) {
    console_shutdown_mode = enabled != 0;
}

static int console_tty_is_excluded(const char *path) {
    if (strstr(console_tty_exclusions, ",*,") != NULL)
        return 1;
    const char *name = strrchr(path, '/');
    name = name ? name + 1 : path;
    if (!name[0])
        return 0;
    char needle[128];
    (void)snprintf(needle, sizeof(needle), ",%s,", name);
    return strstr(console_tty_exclusions, needle) != NULL;
}

static int is_vt_or_serial_tty(const char *name) {
    if (!name || (strncmp(name, "ttyv", 4) != 0 && strncmp(name, "ttyu", 4) != 0))
        return 0;
    if (!name[4])
        return 0;
    for (const char *p = name + 4; *p; p++)
        if (!isdigit((unsigned char)*p))
            return 0;
    return 1;
}

/* tty fds are opened O_NONBLOCK so open() never waits on serial carrier, which
 * means a single write() can write only part of the line (or EAGAIN) when the
 * tty output queue fills up — e.g. the burst of synchronous "Stopped" lines at
 * shutdown. Write the whole message, waiting briefly for output space rather
 * than leaving half an escape/OK badge on screen or blocking PID 1 forever. */
static void console_write_all(int fd, const char *msg, size_t len) {
    size_t off = 0;
    while (off < len) {
        ssize_t n = write(fd, msg + off, len - off);
        if (n > 0) {
            off += (size_t)n;
            continue;
        }
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            struct pollfd pfd;
            memset(&pfd, 0, sizeof(pfd));
            pfd.fd = fd;
            pfd.events = POLLOUT;
            int pr;
            do {
                pr = poll(&pfd, 1, 200);
            } while (pr < 0 && errno == EINTR);
            if (pr > 0 && (pfd.revents & (POLLOUT | POLLERR | POLLHUP)))
                continue;
        }
        break;
    }
}

void shim_log_console(const char *msg) {
    size_t len = strlen(msg);
    /* ttyv/ttyu numbering depends on the VM or machine; discover devices
     * instead of assuming that the first virtual and serial consoles exist. */
    DIR *dev = opendir("/dev");
    int wrote = 0;
    struct dirent *entry;
    while (dev && (entry = readdir(dev)) != NULL) {
        if (!is_vt_or_serial_tty(entry->d_name))
            continue;
        char path[PATH_MAX];
        (void)snprintf(path, sizeof(path), "/dev/%s", entry->d_name);
        if (!console_shutdown_mode && console_tty_is_excluded(path))
            continue;
        int fd = open(path, O_WRONLY | O_NOCTTY | O_NONBLOCK);
        if (fd >= 0) {
            console_write_all(fd, msg, len);
            close(fd);
            wrote = 1;
        }
    }
    if (dev)
        closedir(dev);
    if (wrote || console_tty_exclusions[0] != '\0')
        return;

    int fd = open("/dev/console", O_WRONLY | O_NOCTTY);
    if (fd < 0) return;
    console_write_all(fd, msg, len);
    close(fd);
}

/*
 * Lightweight per-service subreaper loop run in a child created via pdfork().
 * Acquires PROC_REAP_ACQUIRE so all descendants (even double-forked or
 * setsid()'d daemons) stay anchored to this process.
 *
 * Control protocol over cmd_fd (binary frames, fixed small sizes):
 *   Parent -> Subreaper (1 byte cmd + 4 byte LE i32 arg):
 *     'K' sig  : PROC_REAP_KILL all descendants with sig
 *     'M' sig  : kill(main_pid, sig) (or pdkill(main_pd, sig))
 *     'P' 0    : reply with 'p' + u32 count + count * i32 pids
 *     'Q' 0    : stop waiting for descendants and exit(0) once idle
 *   Subreaper -> Parent:
 *     'R' + i32 main_pid        : service spawned (or negative -errno)
 *     'E' + i32 exit + i32 sig  : main process exited
 *     'p' + u32 count + pids[]  : response to 'P'
 *     'D' + i32 0               : no descendants remain (subreaper exiting)
 *
 * NOTE: Async-signal-safe / no heap allocation so it is safe to invoke after
 * pdfork() even if another library used threads.
 */
static ssize_t write_all_raw(int fd, const void *buf, size_t n) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t done = 0;
    while (done < n) {
        ssize_t r = write(fd, p + done, n - done);
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        done += (size_t)r;
    }
    return (ssize_t)done;
}

static ssize_t read_all_raw(int fd, void *buf, size_t n) {
    uint8_t *p = (uint8_t *)buf;
    size_t done = 0;
    while (done < n) {
        ssize_t r = read(fd, p + done, n - done);
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (r == 0)
            return 0;
        done += (size_t)r;
    }
    return (ssize_t)done;
}

static void send_u8_i32(int fd, uint8_t tag, int32_t v) {
    uint8_t pkt[5];
    pkt[0] = tag;
    memcpy(pkt + 1, &v, 4);
    (void)write_all_raw(fd, pkt, sizeof(pkt));
}

static void send_exit_evt(int fd, int32_t code, int32_t sig) {
    uint8_t pkt[9];
    pkt[0] = 'E';
    memcpy(pkt + 1, &code, 4);
    memcpy(pkt + 5, &sig, 4);
    (void)write_all_raw(fd, pkt, sizeof(pkt));
}

int shim_subreaper_run(int cmd_fd, int main_pd, int main_pid, int exec_wait_fd) {
    (void)shim_block_init_signals();
    (void)procctl(P_PID, getpid(), PROC_REAP_ACQUIRE, NULL);

    int kq = kqueue();
    if (kq < 0) {
        send_u8_i32(cmd_fd, 'R', -errno);
        _exit(127);
    }

    struct kevent evs[3];
    EV_SET(&evs[0], (uintptr_t)SIGCHLD, EVFILT_SIGNAL, EV_ADD | EV_ENABLE, 0, 0, NULL);
    EV_SET(&evs[1], (uintptr_t)cmd_fd,  EVFILT_READ,   EV_ADD | EV_ENABLE, 0, 0, NULL);
    EV_SET(&evs[2], (uintptr_t)main_pd, EVFILT_PROCDESC, EV_ADD | EV_ENABLE, NOTE_EXIT, 0, NULL);
    if (kevent(kq, evs, 3, NULL, 0, NULL) < 0) {
        send_u8_i32(cmd_fd, 'R', -errno);
        _exit(127);
    }

    /* Wait for execve CLOEXEC pipe if provided (Type=exec semantics) */
    if (exec_wait_fd >= 0) {
        int32_t exec_err = 0;
        ssize_t r = read_all_raw(exec_wait_fd, &exec_err, sizeof(exec_err));
        close(exec_wait_fd);
        if (r == (ssize_t)sizeof(exec_err) && exec_err != 0) {
            send_u8_i32(cmd_fd, 'R', -exec_err);
            _exit(127);
        }
    }

    send_u8_i32(cmd_fd, 'R', (int32_t)main_pid);

    int main_alive = 1;
    int exit_when_empty = 0;

    for (;;) {
        struct kevent ev;
        int n = kevent(kq, NULL, 0, &ev, 1, NULL);
        if (n < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (n == 0) continue;

        if (ev.filter == EVFILT_PROCDESC && (int)ev.ident == main_pd) {
            if (main_alive) {
                int code = -1, sig = 0;
                shim_decode_status((int)ev.data, &code, &sig);
                main_alive = 0;
                close(main_pd);
                main_pd = -1;
                send_exit_evt(cmd_fd, code, sig);
            }
        } else if (ev.filter == EVFILT_SIGNAL && (int)ev.ident == SIGCHLD) {
            int st = 0;
            while (waitpid(-1, &st, WNOHANG) > 0) {
                /* drain reparented zombies */
            }
        } else if (ev.filter == EVFILT_READ && (int)ev.ident == cmd_fd) {
            uint8_t pkt[5];
            ssize_t r = read_all_raw(cmd_fd, pkt, sizeof(pkt));
            if (r <= 0) {
                /* Parent closed channel; exit cleanly once idle. */
                exit_when_empty = 1;
                break;
            }
            uint8_t op = pkt[0];
            int32_t arg = 0;
            memcpy(&arg, pkt + 1, 4);

            if (op == 'K') {
                struct procctl_reaper_kill rk;
                memset(&rk, 0, sizeof(rk));
                rk.rk_sig = (int)arg;
                rk.rk_flags = 0;
                rk.rk_subtree = 0;
                (void)procctl(P_PID, getpid(), PROC_REAP_KILL, &rk);
            } else if (op == 'M') {
                if (main_alive && main_pd >= 0) {
                    (void)pdkill(main_pd, (int)arg);
                } else if (main_alive && main_pid > 0) {
                    (void)kill((pid_t)main_pid, (int)arg);
                }
            } else if (op == 'P') {
                int pids[256];
                int cnt = shim_reap_getpids(pids, 256);
                if (cnt < 0) cnt = 0;
                uint8_t hdr[5];
                uint32_t ucnt = (uint32_t)cnt;
                hdr[0] = 'p';
                memcpy(hdr + 1, &ucnt, 4);
                (void)write_all_raw(cmd_fd, hdr, sizeof(hdr));
                if (cnt > 0) {
                    (void)write_all_raw(cmd_fd, pids, (size_t)cnt * sizeof(int));
                }
            } else if (op == 'Q') {
                exit_when_empty = 1;
            }
        }

        if (!main_alive) {
            int st = 0;
            while (waitpid(-1, &st, WNOHANG) > 0) {}
            int children = 0, desc = 0;
            if (shim_reap_status(&children, &desc) >= 0) {
                if (desc == 0 && (exit_when_empty || children == 0)) {
                    send_u8_i32(cmd_fd, 'D', 0);
                    break;
                }
            } else if (exit_when_empty) {
                send_u8_i32(cmd_fd, 'D', 0);
                break;
            }
        }
    }

    if (main_pd >= 0) close(main_pd);
    close(cmd_fd);
    close(kq);
    _exit(0);
}

/* mode: 0=reboot, 1=poweroff, 2=halt */
/*
 * Mute kernel console (cnputc) output via kern.consmute. Kernel messages still
 * go to the msgbuf log, but stop racing with t_outq bytes on the UART TX path
 * (uart_putc writes THR directly, interleaving mid-line with queued writes).
 */
int shim_mute_kernel_console(int mute) {
    int val = mute != 0 ? 1 : 0;
    if (sysctlbyname("kern.consmute", NULL, NULL, &val, sizeof(val)) != 0)
        return -1;
    return 0;
}

/*
 * Drain queued output on all ttyvN / ttyuN devices with a bounded per-device
 * timeout so final shutdown status lines reach the serial line before poweroff.
 */
static void drain_console_tties(void) {
    DIR *dev = opendir("/dev");
    if (!dev)
        return;
    struct dirent *entry;
    while ((entry = readdir(dev)) != NULL) {
        if (!is_vt_or_serial_tty(entry->d_name))
            continue;
        char path[PATH_MAX];
        (void)snprintf(path, sizeof(path), "/dev/%s", entry->d_name);
        int fd = open(path, O_WRONLY | O_NOCTTY | O_NONBLOCK | O_CLOEXEC);
        if (fd < 0)
            continue;
        int old_secs = 0;
        if (ioctl(fd, TIOCGDRAINWAIT, &old_secs) == 0) {
            int secs = 2;
            (void)ioctl(fd, TIOCSDRAINWAIT, &secs);
            (void)ioctl(fd, TIOCDRAIN, 0);
            (void)ioctl(fd, TIOCSDRAINWAIT, &old_secs);
        }
        close(fd);
    }
    closedir(dev);
}

int shim_reboot(int mode) {
    int howto = RB_AUTOBOOT;
    if (mode == 1)      howto = RB_POWEROFF;
    else if (mode == 2) howto = RB_HALT;
    sync();
    drain_console_tties();
    return reboot(howto);
}
