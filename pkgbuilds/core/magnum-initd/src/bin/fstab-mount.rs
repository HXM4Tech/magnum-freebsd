//! fstab-mount — mount/check/unmount `/etc/fstab` entries respecting local vs
//! remote filesystems, swap, `noauto`, `nofail`/`failok`, and `_netdev`.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use magnum_initd::protocol::LOG_DIR;
use magnum_initd::shim;

const FSTAB_PATH: &str = "/etc/fstab";

#[derive(Clone, Debug, PartialEq, Eq)]
struct FstabEntry {
    spec: String,
    mountpoint: String,
    fstype: String,
    options: Vec<String>,
    passno: u32,
}

impl FstabEntry {
    fn has_opt(&self, name: &str) -> bool {
        self.options.iter().any(|o| o.eq_ignore_ascii_case(name))
    }

    fn is_swap(&self) -> bool {
        self.fstype.eq_ignore_ascii_case("swap")
    }

    fn is_noauto(&self) -> bool {
        self.has_opt("noauto")
    }

    fn is_nofail(&self) -> bool {
        self.has_opt("nofail") || self.has_opt("failok")
    }

    fn is_ro(&self) -> bool {
        self.has_opt("ro")
    }

    fn is_remote(&self) -> bool {
        if self.has_opt("_netdev") {
            return true;
        }
        let fs = self.fstype.to_ascii_lowercase();
        if matches!(
            fs.as_str(),
            "nfs"
                | "nfs4"
                | "smbfs"
                | "cifs"
                | "sshfs"
                | "fuse.sshfs"
                | "afpfs"
                | "afp"
                | "ftp"
                | "davfs"
                | "glusterfs"
                | "ceph"
                | "lustre"
                | "gfs"
                | "gfs2"
                | "ncpfs"
                | "ocfs2"
                | "9p"
                | "plan9"
                | "s3fs"
                | "rclone"
        ) {
            return true;
        }
        if self.spec.starts_with("//") {
            return true;
        }
        if !self.spec.starts_with('/') && self.spec.contains(":/") {
            return true;
        }
        false
    }

    fn is_checkable_fs(&self) -> bool {
        matches!(
            self.fstype.to_ascii_lowercase().as_str(),
            "ufs" | "ffs" | "msdosfs" | "msdos"
        )
    }

    fn is_root(&self) -> bool {
        self.mountpoint == "/"
    }
}

fn parse_fstab(contents: &str) -> Vec<FstabEntry> {
    let mut entries = Vec::new();
    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let options = fields[3]
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let passno = fields
            .get(5)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        entries.push(FstabEntry {
            spec: fields[0].to_owned(),
            mountpoint: fields[1].to_owned(),
            fstype: fields[2].to_owned(),
            options,
            passno,
        });
    }
    entries
}

fn load_fstab() -> Vec<FstabEntry> {
    match fs::read_to_string(FSTAB_PATH) {
        Ok(contents) => parse_fstab(&contents),
        Err(err) => {
            eprintln!("fstab-mount: could not read {FSTAB_PATH}: {err}");
            Vec::new()
        }
    }
}

fn is_mountpoint_mounted(mountpoint: &str) -> bool {
    if mountpoint == "/" {
        return true;
    }
    let path = Path::new(mountpoint);
    let Some(parent) = path.parent() else {
        return false;
    };
    let parent_str = parent.to_str().unwrap_or("/");
    match (shim::path_dev(mountpoint), shim::path_dev(parent_str)) {
        (Some(d), Some(pd)) => d != pd,
        _ => false,
    }
}

fn run_cmd(prog: &str, args: &[&str]) -> bool {
    match Command::new(prog).args(args).status() {
        Ok(status) => status.success(),
        Err(err) => {
            eprintln!("fstab-mount: failed to execute {prog}: {err}");
            false
        }
    }
}

fn mount_local() -> i32 {
    let entries = load_fstab();
    let mut failed = false;

    // 1. Check and remount root first (skip fsck when / is already mounted RW).
    let root_ro = shim::root_is_ro();
    if let Some(root) = entries
        .iter()
        .find(|e| e.is_root() && !e.is_swap() && !e.is_noauto() && !e.is_remote())
    {
        if root.passno > 0
            && root.is_checkable_fs()
            && root_ro != Some(false)
            && !run_cmd("/usr/bin/fsck", &["-p", "/"])
        {
            eprintln!("fstab-mount: fsck -p / failed");
            if !root.is_nofail() {
                return 1;
            }
        }
        if !root.is_ro() {
            if let Err(err) = shim::remount_root_rw() {
                eprintln!("fstab-mount: failed to remount / read-write: {err}");
                if !root.is_nofail() {
                    return 1;
                }
            }
        }
    } else if root_ro == Some(true) {
        if let Err(err) = shim::remount_root_rw() {
            eprintln!("fstab-mount: warning: failed to remount / read-write: {err}");
        }
    }

    // 2. Check and mount remaining local filesystems.
    for entry in entries.iter().filter(|e| {
        !e.is_root() && !e.is_swap() && !e.is_noauto() && !e.is_remote()
    }) {
        if entry.passno > 0
            && entry.is_checkable_fs()
            && !is_mountpoint_mounted(&entry.mountpoint)
            && !run_cmd("/usr/bin/fsck", &["-p", &entry.mountpoint])
        {
            eprintln!("fstab-mount: fsck -p {} failed", entry.mountpoint);
            if entry.is_nofail() {
                continue;
            }
            failed = true;
            continue;
        }
        if is_mountpoint_mounted(&entry.mountpoint) {
            continue;
        }
        if !run_cmd("/usr/bin/mount", &[&entry.mountpoint]) {
            eprintln!("fstab-mount: mount {} failed", entry.mountpoint);
            if !entry.is_nofail() {
                failed = true;
            }
        }
    }

    // Ensure /tmp sticky bit and initd runtime log directory exist.
    if Path::new("/tmp").is_dir() {
        let _ = fs::set_permissions("/tmp", fs::Permissions::from_mode(0o1777));
    }
    let _ = fs::create_dir_all(LOG_DIR);

    if failed { 1 } else { 0 }
}

fn mount_swap() -> i32 {
    let entries = load_fstab();
    let mut failed = false;

    for entry in entries
        .iter()
        .filter(|e| e.is_swap() && !e.is_noauto() && !e.is_remote())
    {
        if !run_cmd("/usr/bin/swapon", &[&entry.spec]) {
            eprintln!("fstab-mount: swapon {} failed", entry.spec);
            if !entry.is_nofail() {
                failed = true;
            }
        }
    }

    if failed { 1 } else { 0 }
}

fn mount_remote() -> i32 {
    let entries = load_fstab();
    let mut failed = false;

    for entry in entries
        .iter()
        .filter(|e| !e.is_swap() && !e.is_noauto() && e.is_remote())
    {
        if is_mountpoint_mounted(&entry.mountpoint) {
            continue;
        }
        if !run_cmd("/usr/bin/mount", &[&entry.mountpoint]) {
            eprintln!("fstab-mount: remote mount {} failed", entry.mountpoint);
            if !entry.is_nofail() {
                failed = true;
            }
        }
    }

    if failed { 1 } else { 0 }
}

fn umount_all() -> i32 {
    shim::sync_filesystems();
    let entries = load_fstab();
    for entry in entries.iter().rev() {
        if entry.is_swap() || entry.is_root() {
            continue;
        }
        if matches!(
            entry.mountpoint.as_str(),
            "/dev" | "/dev/fd" | "/run" | "/proc" | "/sys"
        ) {
            continue;
        }
        if is_mountpoint_mounted(&entry.mountpoint) {
            let _ = run_cmd("/usr/bin/umount", &[&entry.mountpoint]);
        }
    }
    shim::sync_filesystems();
    0
}

fn main() {
    let action = env::args().nth(1).unwrap_or_default();
    let rc = match action.as_str() {
        "local" => mount_local(),
        "swap" => mount_swap(),
        "remote" => mount_remote(),
        "umount" => umount_all(),
        _ => {
            eprintln!("Usage: fstab-mount <local|swap|remote|umount>");
            1
        }
    };
    std::process::exit(rc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_local_remote_swap_and_options() {
        let fstab = "\
# comment
/dev/vtbd0p2   /          ufs     rw                   1 1
tmpfs          /tmp       tmpfs   rw,mode=1777         0 0
/dev/vtbd0p3   none       swap    sw                   0 0
server:/export /mnt/nfs   nfs     rw,nofail            0 0
//nas/share    /mnt/smb   smbfs   rw,noauto            0 0
/dev/ada1p1    /mnt/iscsi ufs     rw,_netdev,failok    0 2
/dev/ada2p1    /mnt/opt   ufs     rw,noauto            0 2
";
        let entries = parse_fstab(fstab);
        assert_eq!(entries.len(), 7);

        assert!(entries[0].is_root());
        assert!(!entries[0].is_remote());
        assert!(!entries[0].is_ro());
        assert!(entries[0].is_checkable_fs());
        assert_eq!(entries[0].passno, 1);

        assert!(!entries[1].is_remote());
        assert!(!entries[1].is_checkable_fs());

        assert!(entries[2].is_swap());
        assert!(!entries[2].is_noauto());

        assert!(entries[3].is_remote());
        assert!(entries[3].is_nofail());

        assert!(entries[4].is_remote());
        assert!(entries[4].is_noauto());

        assert!(entries[5].is_remote());
        assert!(entries[5].is_nofail());

        assert!(!entries[6].is_remote());
        assert!(entries[6].is_noauto());
    }
}
