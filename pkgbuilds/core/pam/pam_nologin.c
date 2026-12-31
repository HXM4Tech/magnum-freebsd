#include <pwd.h>
#include <stdio.h>
#include <stdlib.h>
#include <security/pam_appl.h>
#include <security/pam_modules.h>

PAM_EXTERN int pam_sm_acct_mgmt(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags; (void)argc; (void)argv;
    const char *paths[] = { "/run/nologin", "/etc/nologin" };
    FILE *fp = NULL;
    for (int i = 0; i < 2; i++) {
        fp = fopen(paths[i], "r");
        if (fp)
            break;
    }
    if (!fp)
        return PAM_SUCCESS;

    const char *user = NULL;
    struct passwd *pw = NULL;
    if (pam_get_user(pamh, &user, NULL) == PAM_SUCCESS && user)
        pw = getpwnam(user);

    char buf[1024];
    size_t n = fread(buf, 1, sizeof(buf) - 1, fp);
    fclose(fp);
    buf[n] = '\0';

    const void *item = NULL;
    if (n > 0 && pam_get_item(pamh, PAM_CONV, &item) == PAM_SUCCESS && item) {
        const struct pam_conv *conv = (const struct pam_conv *)item;
        if (conv->conv) {
            struct pam_message msg = { .msg_style = PAM_ERROR_MSG, .msg = buf };
            const struct pam_message *pmsg = &msg;
            struct pam_response *resp = NULL;
            (void)conv->conv(1, &pmsg, &resp, conv->appdata_ptr);
            if (resp) {
                free(resp->resp);
                free(resp);
            }
        }
    }

    return (pw && pw->pw_uid == 0) ? PAM_SUCCESS : PAM_AUTH_ERR;
}
