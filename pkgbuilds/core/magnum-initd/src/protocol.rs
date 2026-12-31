//! Shared constants, unit name helpers, and unit-file lookup utilities.

use std::fs;
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SOCK_PATH: &str = "/run/magnum-initd.sock";
pub const LOG_DIR: &str = "/run/log/magnum";
pub const NOTIFY_DIR: &str = "/run/magnum-initd/notify";
pub const SYS_DIR: &str = "/etc/systemd/system";
pub const UNIT_DIRS: &[&str] = &[
    "/etc/systemd/system",
    "/run/systemd/system",
    "/usr/lib/systemd/system",
];
pub const DEFAULT_TARGET_NAME: &str = "default.target";
pub const EMERGENCY_TARGET_NAME: &str = "emergency.target";
pub const RESCUE_TARGET_NAME: &str = "rescue.target";
pub const SYSINIT_TARGET_NAME: &str = "sysinit.target";
pub const BASIC_TARGET_NAME: &str = "basic.target";
pub const LOCAL_FS_TARGET_NAME: &str = "local-fs.target";
pub const LOCAL_FS_PRE_TARGET_NAME: &str = "local-fs-pre.target";
pub const SWAP_TARGET_NAME: &str = "swap.target";
pub const REMOTE_FS_TARGET_NAME: &str = "remote-fs.target";
pub const REMOTE_FS_PRE_TARGET_NAME: &str = "remote-fs-pre.target";
pub const MULTI_USER_TARGET_NAME: &str = "multi-user.target";
pub const SHUTDOWN_TARGET_NAME: &str = "shutdown.target";
pub const UMOUNT_TARGET_NAME: &str = "umount.target";
pub const FINAL_TARGET_NAME: &str = "final.target";
pub const REBOOT_TARGET_NAME: &str = "reboot.target";
pub const POWEROFF_TARGET_NAME: &str = "poweroff.target";
pub const HALT_TARGET_NAME: &str = "halt.target";
pub const EMERGENCY_SERVICE_NAME: &str = "emergency.service";
pub const RESCUE_SERVICE_NAME: &str = "rescue.service";

pub fn normalize_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('.') {
        trimmed.to_string()
    } else {
        format!("{}.service", trimmed)
    }
}

pub fn split_template(name: &str) -> Option<(&str, &str, &str)> {
    let (left, right) = name.split_once('@')?;
    let (inst, ext) = right.rsplit_once('.')?;
    Some((left, inst, ext))
}

pub fn is_template_file(file_name: &str) -> bool {
    file_name.contains("@.")
}

pub fn is_supported_unit_file(file_name: &str) -> bool {
    file_name.ends_with(".service")
        || file_name.ends_with(".target")
        || file_name.ends_with(".socket")
        || file_name.ends_with(".timer")
        || file_name.ends_with(".path")
}

/// Returns true if `path` is a symlink pointing to `/dev/null` (systemd mask).
pub fn is_masked_path(path: &Path) -> bool {
    match fs::read_link(path) {
        Ok(target) => target.as_os_str() == "/dev/null",
        Err(_) => false,
    }
}

/// Locate a unit file (or matching template `@.` file) following `UNIT_DIRS`
/// precedence. Returns `(path, instance, is_masked)`.
pub fn find_unit_src(name: &str) -> Option<(PathBuf, String, bool)> {
    for dir in UNIT_DIRS {
        let p = Path::new(dir).join(name);
        if is_masked_path(&p) {
            return Some((p, String::new(), true));
        }
        if p.is_file() {
            let inst = split_template(name)
                .map(|(_, i, _)| i.to_string())
                .unwrap_or_default();
            return Some((p, inst, false));
        }
    }

    if let Some((left, inst, ext)) = split_template(name) {
        if !inst.is_empty() {
            let tmpl = format!("{}@.{}", left, ext);
            for dir in UNIT_DIRS {
                let p = Path::new(dir).join(&tmpl);
                if is_masked_path(&p) {
                    return Some((p, inst.to_string(), true));
                }
                if p.is_file() {
                    return Some((p, inst.to_string(), false));
                }
            }
        }
    }
    None
}

/// If `path` is a symlink pointing to another unit inside `UNIT_DIRS`, return
/// that target's file name (for canonical unit aliasing such as
/// `default.target -> multi-user.target`).
pub fn resolve_unit_alias_name(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    let link_target = fs::read_link(path).ok()?;
    if link_target.as_os_str() == "/dev/null" {
        return None;
    }
    let resolved = if link_target.is_absolute() {
        link_target
    } else {
        path.parent()?.join(link_target)
    };
    let canon = resolved.file_name()?.to_str()?;
    let self_name = path.file_name()?.to_str()?;
    if canon == self_name || !is_supported_unit_file(canon) || is_template_file(canon) {
        return None;
    }
    Some(canon.to_string())
}

/// Resolve symlink chain starting from `/etc/systemd/system/default.target`
/// (or fallback to `multi-user.target`).
pub fn get_default_target_name() -> String {
    let default_path = Path::new(SYS_DIR).join(DEFAULT_TARGET_NAME);
    let mut current = default_path;
    for _ in 0..8 {
        match fs::read_link(&current) {
            Ok(target) => {
                if target.as_os_str() == "/dev/null" {
                    break;
                }
                let next = if target.is_absolute() {
                    target
                } else {
                    match current.parent() {
                        Some(p) => p.join(target),
                        None => break,
                    }
                };
                if fs::symlink_metadata(&next)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    current = next;
                    continue;
                }
                if let Some(name) = next.file_name().and_then(|s| s.to_str()) {
                    return name.to_string();
                }
                break;
            }
            Err(_) => break,
        }
    }
    MULTI_USER_TARGET_NAME.to_string()
}

pub fn read_install_entries(unit_file: &Path) -> (Vec<String>, Vec<String>, Vec<String>) {
    let Ok(text) = fs::read_to_string(unit_file) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut in_install = false;
    let mut wanted_by = Vec::new();
    let mut required_by = Vec::new();
    let mut aliases = Vec::new();

    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            in_install = l[1..l.len() - 1].trim() == "Install";
            continue;
        }
        if !in_install {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let val = v.trim();
        match k.trim() {
            "WantedBy" => wanted_by.extend(val.split_whitespace().map(normalize_name)),
            "RequiredBy" => required_by.extend(val.split_whitespace().map(normalize_name)),
            "Alias" => aliases.extend(val.split_whitespace().map(normalize_name)),
            _ => {}
        }
    }
    (wanted_by, required_by, aliases)
}

pub fn unit_enablement_state(name: &str) -> &'static str {
    let norm = normalize_name(name);
    if let Some((_, _, true)) = find_unit_src(&norm) {
        return "masked";
    }
    for d in UNIT_DIRS {
        let Ok(entries) = fs::read_dir(d) else { continue };
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() {
                let dname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if dname.ends_with(".wants") || dname.ends_with(".requires") {
                    if fs::symlink_metadata(p.join(&norm)).is_ok() {
                        return "enabled";
                    }
                }
            }
        }
    }
    if let Some((src, _, false)) = find_unit_src(&norm) {
        let (wb, rb, aliases) = read_install_entries(&src);
        if wb.is_empty() && rb.is_empty() && aliases.is_empty() {
            return "static";
        }
        return "disabled";
    }
    "not-found"
}
