#include <errno.h>
#include <fcntl.h>
#include <pwd.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <security/pam_appl.h>
#include <security/pam_modules.h>

#define SHADOW_PATH "/etc/shadow"
#define SHADOW_LOCK "/etc/shadow.lock"

static void wipe_str(char *s) {
    if (!s)
        return;
    volatile char *p = (volatile char *)s;
    while (*p)
        *p++ = '\0';
}

static int ct_equal(const char *a, const char *b) {
    size_t la = strlen(a);
    size_t lb = strlen(b);
    size_t len = la < lb ? la : lb;
    unsigned char diff = (unsigned char)(la != lb);
    for (size_t i = 0; i < len; i++)
        diff |= (unsigned char)(a[i] ^ b[i]);
    return diff == 0;
}

static int has_opt(int argc, const char **argv, const char *opt) {
    for (int i = 0; i < argc; i++) {
        if (strcmp(argv[i], opt) == 0)
            return 1;
    }
    return 0;
}

static char *next_field(char **p) {
    char *s = *p;
    if (!s)
        return NULL;
    char *c = strchr(s, ':');
    if (c) {
        *c = '\0';
        *p = c + 1;
    } else {
        *p = NULL;
    }
    return s;
}

static int send_msg(pam_handle_t *pamh, int style, const char *text) {
    const void *item = NULL;
    if (pam_get_item(pamh, PAM_CONV, &item) != PAM_SUCCESS || !item)
        return PAM_CONV_ERR;
    const struct pam_conv *conv = (const struct pam_conv *)item;
    if (!conv->conv)
        return PAM_CONV_ERR;

    struct pam_message msg = { .msg_style = style, .msg = text };
    const struct pam_message *pmsg = &msg;
    struct pam_response *resp = NULL;
    int rc = conv->conv(1, &pmsg, &resp, conv->appdata_ptr);
    if (resp) {
        if (resp->resp) {
            wipe_str(resp->resp);
            free(resp->resp);
        }
        free(resp);
    }
    return rc;
}

static int prompt_secret(pam_handle_t *pamh, const char *prompt, char **out) {
    *out = NULL;
    const void *item = NULL;
    if (pam_get_item(pamh, PAM_CONV, &item) != PAM_SUCCESS || !item)
        return PAM_CONV_ERR;
    const struct pam_conv *conv = (const struct pam_conv *)item;
    if (!conv->conv)
        return PAM_CONV_ERR;

    struct pam_message msg = { .msg_style = PAM_PROMPT_ECHO_OFF, .msg = prompt };
    const struct pam_message *pmsg = &msg;
    struct pam_response *resp = NULL;
    int rc = conv->conv(1, &pmsg, &resp, conv->appdata_ptr);
    if (rc != PAM_SUCCESS || !resp || !resp->resp) {
        if (resp) {
            if (resp->resp) {
                wipe_str(resp->resp);
                free(resp->resp);
            }
            free(resp);
        }
        return (rc == PAM_SUCCESS) ? PAM_CONV_ERR : rc;
    }

    *out = resp->resp;
    free(resp);
    return PAM_SUCCESS;
}

static int reject_unknown_user(pam_handle_t *pamh) {
    char *password = NULL;
    int rc = prompt_secret(pamh, "Password: ", &password);
    if (rc != PAM_SUCCESS)
        return rc;

    /* Hash at the configured SHA-512 default cost without accepting this user. */
    (void)crypt(password, "$6$rounds=5000$magnum-unknown$");
    wipe_str(password);
    free(password);
    return PAM_AUTH_ERR;
}

/* Returns: 1 found, 0 not found, -1 error */
static int read_shadow(const char *user, char *hash_out, size_t hash_sz, long long *expire_out) {
    FILE *fp = fopen(SHADOW_PATH, "r");
    if (!fp)
        return -1;

    char *line = NULL;
    size_t cap = 0;
    ssize_t n;
    int found = 0;
    if (expire_out)
        *expire_out = -1;

    while ((n = getline(&line, &cap, fp)) != -1) {
        while (n > 0 && (line[n - 1] == '\n' || line[n - 1] == '\r'))
            line[--n] = '\0';
        if (n == 0 || line[0] == '#')
            continue;

        char *cur = line;
        char *f[9];
        for (int i = 0; i < 9; i++)
            f[i] = next_field(&cur);

        if (!f[0] || !f[1] || strcmp(f[0], user) != 0)
            continue;

        size_t hlen = strlen(f[1]);
        if (hlen + 1 > hash_sz) {
            found = -1;
            break;
        }
        memcpy(hash_out, f[1], hlen + 1);
        if (expire_out && f[7] && f[7][0] != '\0') {
            char *end = NULL;
            long long d = strtoll(f[7], &end, 10);
            if (end != f[7] && *end == '\0' && d > 0)
                *expire_out = d;
        }
        found = 1;
        break;
    }

    free(line);
    fclose(fp);
    return found;
}

static void make_sha512_salt(char salt[21]) {
    static const char alpha[] =
        "./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    uint8_t rnd[16];
    arc4random_buf(rnd, sizeof(rnd));
    salt[0] = '$';
    salt[1] = '6';
    salt[2] = '$';
    for (int i = 0; i < 16; i++)
        salt[3 + i] = alpha[rnd[i] & 63];
    salt[19] = '$';
    salt[20] = '\0';
}

static int update_shadow_hash(const char *user, const char *new_hash) {
    int lfd = open(SHADOW_LOCK, O_RDWR | O_CREAT, 0600);
    if (lfd < 0)
        return PAM_AUTHTOK_ERR;
    if (flock(lfd, LOCK_EX) != 0) {
        close(lfd);
        return PAM_AUTHTOK_ERR;
    }

    FILE *fp = fopen(SHADOW_PATH, "r");
    if (!fp) {
        flock(lfd, LOCK_UN);
        close(lfd);
        return PAM_AUTHTOK_ERR;
    }

    char tmppath[] = "/etc/.shadow.XXXXXX";
    int tfd = mkstemp(tmppath);
    if (tfd < 0) {
        fclose(fp);
        flock(lfd, LOCK_UN);
        close(lfd);
        return PAM_AUTHTOK_ERR;
    }
    if (fchmod(tfd, 0600) != 0 || fchown(tfd, 0, 0) != 0) {
        close(tfd);
        unlink(tmppath);
        fclose(fp);
        flock(lfd, LOCK_UN);
        close(lfd);
        return PAM_AUTHTOK_ERR;
    }

    FILE *tfp = fdopen(tfd, "w");
    if (!tfp) {
        close(tfd);
        unlink(tmppath);
        fclose(fp);
        flock(lfd, LOCK_UN);
        close(lfd);
        return PAM_AUTHTOK_ERR;
    }

    char *line = NULL;
    size_t cap = 0;
    ssize_t n;
    int updated = 0;
    int io_err = 0;
    long long today = (long long)(time(NULL) / 86400);

    while ((n = getline(&line, &cap, fp)) != -1) {
        size_t ulen = strlen(user);
        if ((size_t)n > ulen && strncmp(line, user, ulen) == 0 && line[ulen] == ':') {
            char *dup = strdup(line);
            if (!dup) {
                io_err = 1;
                break;
            }
            size_t dn = strlen(dup);
            while (dn > 0 && (dup[dn - 1] == '\n' || dup[dn - 1] == '\r'))
                dup[--dn] = '\0';

            char *cur = dup;
            char *f[9];
            for (int i = 0; i < 9; i++) {
                f[i] = next_field(&cur);
                if (!f[i])
                    f[i] = "";
            }
            if (fprintf(tfp, "%s:%s:%lld:%s:%s:%s:%s:%s:%s\n",
                        f[0], new_hash, today, f[3], f[4], f[5], f[6], f[7], f[8]) < 0)
                io_err = 1;
            else
                updated = 1;
            free(dup);
        } else {
            if (fwrite(line, 1, (size_t)n, tfp) != (size_t)n)
                io_err = 1;
        }
        if (io_err)
            break;
    }

    if (ferror(fp) || fflush(tfp) != 0 || fsync(fileno(tfp)) != 0)
        io_err = 1;

    free(line);
    fclose(fp);
    if (fclose(tfp) != 0)
        io_err = 1;

    int rc = PAM_SUCCESS;
    if (io_err) {
        unlink(tmppath);
        rc = PAM_AUTHTOK_ERR;
    } else if (!updated) {
        unlink(tmppath);
        rc = PAM_USER_UNKNOWN;
    } else if (rename(tmppath, SHADOW_PATH) != 0) {
        unlink(tmppath);
        rc = PAM_AUTHTOK_ERR;
    }

    flock(lfd, LOCK_UN);
    close(lfd);
    return rc;
}

PAM_EXTERN int pam_sm_authenticate(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags;
    const char *user = NULL;
    int rc = pam_get_user(pamh, &user, NULL);
    if (rc != PAM_SUCCESS || !user)
        return PAM_USER_UNKNOWN;
    if (!getpwnam(user))
        return reject_unknown_user(pamh);

    char hash[1024];
    int s = read_shadow(user, hash, sizeof(hash), NULL);
    if (s == 0)
        return reject_unknown_user(pamh);
    if (s < 0)
        return PAM_AUTHINFO_UNAVAIL;

    if (hash[0] == '\0')
        return has_opt(argc, argv, "nullok") ? PAM_SUCCESS : PAM_AUTH_ERR;
    if (hash[0] == '!' || hash[0] == '*')
        return PAM_AUTH_ERR;

    if (has_opt(argc, argv, "try_first_pass") || has_opt(argc, argv, "use_first_pass")) {
        const void *tok_item = NULL;
        if (pam_get_item(pamh, PAM_AUTHTOK, &tok_item) == PAM_SUCCESS && tok_item) {
            const char *calc = crypt((const char *)tok_item, hash);
            if (calc && ct_equal(calc, hash))
                return PAM_SUCCESS;
            if (has_opt(argc, argv, "use_first_pass"))
                return PAM_AUTH_ERR;
        }
    }

    char *pw = NULL;
    rc = prompt_secret(pamh, "Password: ", &pw);
    if (rc != PAM_SUCCESS)
        return rc;

    pam_set_item(pamh, PAM_AUTHTOK, pw);
    const char *calc = crypt(pw, hash);
    int ok = (calc && ct_equal(calc, hash));
    wipe_str(pw);
    free(pw);
    return ok ? PAM_SUCCESS : PAM_AUTH_ERR;
}

PAM_EXTERN int pam_sm_setcred(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv;
    return PAM_SUCCESS;
}

PAM_EXTERN int pam_sm_acct_mgmt(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags; (void)argc; (void)argv;
    const char *user = NULL;
    if (pam_get_user(pamh, &user, NULL) != PAM_SUCCESS || !user)
        return PAM_USER_UNKNOWN;

    char hash[1024];
    long long expire = -1;
    int s = read_shadow(user, hash, sizeof(hash), &expire);
    if (s == 0)
        return PAM_USER_UNKNOWN;
    if (s < 0)
        return PAM_AUTHINFO_UNAVAIL;

    if (expire > 0 && (long long)(time(NULL) / 86400) >= expire)
        return PAM_ACCT_EXPIRED;

    return PAM_SUCCESS;
}

PAM_EXTERN int pam_sm_chauthtok(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)argc; (void)argv;
    const char *user = NULL;
    if (pam_get_user(pamh, &user, NULL) != PAM_SUCCESS || !user)
        return PAM_USER_UNKNOWN;

    char hash[1024];
    int s = read_shadow(user, hash, sizeof(hash), NULL);
    if (s == 0)
        return PAM_USER_UNKNOWN;
    if (s < 0)
        return PAM_AUTHINFO_UNAVAIL;

    if (flags & PAM_PRELIM_CHECK) {
        if (getuid() != 0 && hash[0] != '\0') {
            if (hash[0] == '!' || hash[0] == '*')
                return PAM_AUTH_ERR;
            char *oldpw = NULL;
            int rc = prompt_secret(pamh, "Current password: ", &oldpw);
            if (rc != PAM_SUCCESS)
                return rc;
            const char *calc = crypt(oldpw, hash);
            int ok = (calc && ct_equal(calc, hash));
            wipe_str(oldpw);
            free(oldpw);
            if (!ok)
                return PAM_AUTH_ERR;
        }
        return PAM_SUCCESS;
    }

    if (flags & PAM_UPDATE_AUTHTOK) {
        char *pw1 = NULL;
        char *pw2 = NULL;
        int rc = prompt_secret(pamh, "New password: ", &pw1);
        if (rc != PAM_SUCCESS)
            return rc;
        if (pw1[0] == '\0') {
            send_msg(pamh, PAM_ERROR_MSG, "Password cannot be empty.");
            free(pw1);
            return PAM_AUTHTOK_ERR;
        }

        rc = prompt_secret(pamh, "Retype new password: ", &pw2);
        if (rc != PAM_SUCCESS) {
            wipe_str(pw1);
            free(pw1);
            return rc;
        }
        if (!ct_equal(pw1, pw2)) {
            send_msg(pamh, PAM_ERROR_MSG, "Sorry, passwords do not match.");
            wipe_str(pw1);
            wipe_str(pw2);
            free(pw1);
            free(pw2);
            return PAM_AUTHTOK_ERR;
        }

        char salt[21];
        make_sha512_salt(salt);
        const char *new_hash = crypt(pw1, salt);
        wipe_str(pw1);
        wipe_str(pw2);
        free(pw1);
        free(pw2);

        if (!new_hash || new_hash[0] != '$')
            return PAM_AUTHTOK_ERR;

        return update_shadow_hash(user, new_hash);
    }

    return PAM_SERVICE_ERR;
}

PAM_EXTERN int pam_sm_open_session(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv;
    return PAM_SUCCESS;
}

PAM_EXTERN int pam_sm_close_session(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv;
    return PAM_SUCCESS;
}
