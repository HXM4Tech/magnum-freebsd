//! FreeBSD native syscall wrappers (FFI into `sys_shim.c`).
//! On non-FreeBSD hosts (e.g. running unit tests on Linux), minimal stubs keep
//! non-PID-1 library code and CLI tests compiling cleanly.

use std::ffi::CString;
#[cfg(target_os = "freebsd")]
use std::os::raw::{c_char, c_int};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerUnit {
    Seconds = 0,
    Millis = 1,
    Micros = 2,
    Nanos = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KqEvent {
    Timeout,
    Signal(i32),
    FdRead(i32),
    Timer(usize),
    ProcDescExit { pd_fd: i32, raw_status: i32 },
    Vnode(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitStatus {
    pub code: i32,
    pub sig: i32,
}

impl ExitStatus {
    pub fn success(&self) -> bool {
        self.code == 0 && self.sig == 0
    }
}

#[cfg(target_os = "freebsd")]
unsafe extern "C" {
    fn shim_sigterm() -> c_int;
    fn shim_sigint() -> c_int;
    fn shim_sighup() -> c_int;
    fn shim_sigchld() -> c_int;
    fn shim_sigusr1() -> c_int;
    fn shim_sigusr2() -> c_int;
    fn shim_sigkill() -> c_int;
    fn shim_sig_by_name(name: *const c_char) -> c_int;
    fn shim_reap_acquire() -> c_int;
    fn shim_reap_status(out_children: *mut c_int, out_descendants: *mut c_int) -> c_int;
    fn shim_reap_kill_all(sig: c_int, out_killed: *mut c_int) -> c_int;
    fn shim_reap_getpids(out_pids: *mut c_int, max_count: c_int) -> c_int;
    fn shim_pdfork(out_fd: *mut c_int) -> c_int;
    fn shim_pdkill(fd: c_int, sig: c_int) -> c_int;
    fn shim_socketpair_cloexec(fds: *mut c_int) -> c_int;
    fn shim_set_nonblock(fd: c_int) -> c_int;
    fn shim_set_cloexec(fd: c_int) -> c_int;
    fn shim_close_fd(fd: c_int) -> c_int;
    fn shim_block_init_signals() -> c_int;
    fn shim_reset_signals() -> c_int;
    fn shim_default_sigint() -> c_int;
    fn shim_catch_sigterm() -> c_int;
    fn shim_detach_ctty() -> c_int;
    fn shim_sigterm_received() -> c_int;
    fn shim_make_pgrp() -> c_int;
    fn shim_kqueue_create() -> c_int;
    fn shim_kq_add_signal(kq: c_int, sig: c_int) -> c_int;
    fn shim_kq_add_fd(kq: c_int, fd: c_int) -> c_int;
    fn shim_kq_del_fd(kq: c_int, fd: c_int) -> c_int;
    fn shim_kq_add_procdesc(kq: c_int, pd_fd: c_int) -> c_int;
    fn shim_kq_add_vnode(kq: c_int, fd: c_int) -> c_int;
    fn shim_kq_del_vnode(kq: c_int, fd: c_int) -> c_int;
    fn shim_open_vnode_watch(path: *const c_char) -> c_int;
    fn shim_glob_paths(pattern: *const c_char, out: *mut c_char, out_len: usize) -> isize;
    fn shim_calendar_now(zone: *const c_char, year: *mut c_int, month: *mut c_int, day: *mut c_int, hour: *mut c_int, minute: *mut c_int, second: *mut c_int, weekday: *mut c_int, epoch_us: *mut i64) -> c_int;
    fn shim_calendar_mktime(zone: *const c_char, year: c_int, month: c_int, day: c_int, hour: c_int, minute: c_int, second: c_int) -> i64;
    fn shim_kq_add_timer(kq: c_int, id: usize, value: i64, unit: c_int, periodic: c_int) -> c_int;
    fn shim_kq_add_timer_ms(kq: c_int, id: usize, ms: i64) -> c_int;
    fn shim_kq_add_timer_us(kq: c_int, id: usize, us: i64, periodic: c_int) -> c_int;
    fn shim_kq_add_timer_ns(kq: c_int, id: usize, ns: i64, periodic: c_int) -> c_int;
    fn shim_kq_add_realtime_timer_us(kq: c_int, id: usize, epoch_us: i64) -> c_int;
    fn shim_kq_del_timer(kq: c_int, id: usize) -> c_int;
    fn shim_kq_wait(
        kq: c_int,
        timeout_ns: i64,
        out_kind: *mut c_int,
        out_ident: *mut usize,
        out_data: *mut isize,
    ) -> c_int;
    fn shim_decode_status(st: c_int, out_exit: *mut c_int, out_sig: *mut c_int);
    fn shim_wait_any(out_pid: *mut c_int, out_exit: *mut c_int, out_sig: *mut c_int) -> c_int;
    fn shim_kill(pid: c_int, sig: c_int) -> c_int;
    fn shim_peer_uid(fd: c_int) -> c_int;
    fn shim_peer_in_group(fd: c_int, group_name: *const c_char) -> c_int;
    fn shim_fd_matches_tty(fd: c_int, path: *const c_char) -> c_int;
    fn shim_controlling_tty_matches(path: *const c_char) -> c_int;
    fn shim_attach_tty(path: *const c_char) -> c_int;
    fn shim_open_tty(path: *const c_char, reset: c_int) -> c_int;
    fn shim_set_user_group(user: *const c_char, group: *const c_char) -> c_int;
    fn shim_set_login_class(class_name: *const c_char) -> c_int;
    fn shim_set_rlimit(resource_id: c_int, soft: u64, hard: u64) -> c_int;
    fn shim_set_cpuset(cpus: *const c_int, count: c_int) -> c_int;
    fn shim_set_nice(nice_val: c_int) -> c_int;
    fn shim_set_umask(mask: c_int) -> c_int;
    fn shim_chroot(path: *const c_char) -> c_int;
    fn shim_create_notify_socket(path: *const c_char) -> c_int;
    fn shim_listen_unix(path: *const c_char, is_stream: c_int, sock_mode: c_int, dir_mode: c_int, backlog: c_int) -> c_int;
    fn shim_listen_inet(host: *const c_char, port: *const c_char, is_stream: c_int, backlog: c_int) -> c_int;
    fn shim_open_fifo(path: *const c_char, mode: c_int, dir_mode: c_int) -> c_int;
    fn shim_dup_listen_fd(src_fd: c_int, target_fd: c_int) -> c_int;
    fn shim_kenv_get(name: *const c_char, buf: *mut c_char, len: c_int) -> c_int;
    fn shim_sysctl_string(name: *const c_char, buf: *mut c_char, len: c_int) -> c_int;
    fn shim_set_tty_echo(fd: c_int, enabled: c_int) -> c_int;
    fn shim_verify_password(password: *const c_char, hash: *const c_char) -> c_int;
    fn shim_get_root_shell(buf: *mut c_char, len: c_int) -> c_int;
    fn shim_sync();
    fn shim_gethostname(buf: *mut c_char, len: c_int) -> c_int;
    fn shim_tty_sane(fd: c_int, echoctl: c_int) -> c_int;
    fn shim_root_is_ro() -> c_int;
    fn shim_remount_root_rw() -> c_int;
    fn shim_sethostname(name: *const c_char) -> c_int;
    fn shim_mount_tmpfs(target: *const c_char, mode_str: *const c_char) -> c_int;
    fn shim_mount_devfs(target: *const c_char) -> c_int;
    fn shim_mount_fdescfs(target: *const c_char) -> c_int;
    fn shim_path_dev(path: *const c_char, out_dev: *mut u64) -> c_int;
    fn shim_capture_console() -> c_int;
    fn shim_release_console();
    fn shim_set_console_tty_exclusions(names: *const c_char);
    fn shim_set_console_shutdown_mode(enabled: c_int);
    fn shim_mute_kernel_console(mute: c_int) -> c_int;
    fn shim_log_console(msg: *const c_char);
    fn shim_subreaper_run(cmd_fd: c_int, main_pd: c_int, main_pid: c_int, exec_wait_fd: c_int) -> c_int;
    fn shim_reboot(mode: c_int) -> c_int;
}

#[cfg(target_os = "freebsd")]
pub fn sigterm() -> i32 { unsafe { shim_sigterm() } }
#[cfg(target_os = "freebsd")]
pub fn sigint() -> i32 { unsafe { shim_sigint() } }
#[cfg(target_os = "freebsd")]
pub fn sighup() -> i32 { unsafe { shim_sighup() } }
#[cfg(target_os = "freebsd")]
pub fn sigchld() -> i32 { unsafe { shim_sigchld() } }
#[cfg(target_os = "freebsd")]
pub fn sigusr1() -> i32 { unsafe { shim_sigusr1() } }
#[cfg(target_os = "freebsd")]
pub fn sigusr2() -> i32 { unsafe { shim_sigusr2() } }
#[cfg(target_os = "freebsd")]
pub fn sigkill() -> i32 { unsafe { shim_sigkill() } }

#[cfg(target_os = "freebsd")]
pub fn sig_by_name(name: &str) -> Option<i32> {
    let cs = CString::new(name).ok()?;
    let s = unsafe { shim_sig_by_name(cs.as_ptr()) };
    if s > 0 { Some(s) } else { None }
}

#[cfg(target_os = "freebsd")]
pub fn reap_acquire() -> i32 { unsafe { shim_reap_acquire() } }

#[cfg(target_os = "freebsd")]
pub fn reap_status() -> Option<(i32, i32)> {
    let mut c = 0;
    let mut d = 0;
    if unsafe { shim_reap_status(&mut c, &mut d) } >= 0 { Some((c, d)) } else { None }
}

#[cfg(target_os = "freebsd")]
pub fn reap_kill_all(sig: i32) -> i32 {
    let mut killed = 0;
    unsafe { shim_reap_kill_all(sig, &mut killed) }
}

#[cfg(target_os = "freebsd")]
pub fn reap_getpids(max: usize) -> Vec<i32> {
    let cap = max.min(256);
    let mut buf = vec![0i32; cap];
    let n = unsafe { shim_reap_getpids(buf.as_mut_ptr(), cap as c_int) };
    if n > 0 { buf.truncate(n as usize); buf } else { Vec::new() }
}

#[cfg(target_os = "freebsd")]
pub fn pdfork() -> Result<(i32, i32), std::io::Error> {
    let mut pd = -1;
    let pid = unsafe { shim_pdfork(&mut pd) };
    if pid < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok((pid, pd))
    }
}

#[cfg(target_os = "freebsd")]
pub fn pdkill(fd: i32, sig: i32) -> i32 { unsafe { shim_pdkill(fd, sig) } }

#[cfg(target_os = "freebsd")]
pub fn socketpair_cloexec() -> Result<(i32, i32), std::io::Error> {
    let mut fds = [-1i32; 2];
    if unsafe { shim_socketpair_cloexec(fds.as_mut_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok((fds[0], fds[1]))
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_nonblock(fd: i32) -> i32 { unsafe { shim_set_nonblock(fd) } }
#[cfg(target_os = "freebsd")]
pub fn set_cloexec(fd: i32) -> i32 { unsafe { shim_set_cloexec(fd) } }
#[cfg(target_os = "freebsd")]
pub fn close_fd(fd: i32) { unsafe { let _ = shim_close_fd(fd); } }
#[cfg(target_os = "freebsd")]
pub fn block_init_signals() -> i32 { unsafe { shim_block_init_signals() } }
#[cfg(target_os = "freebsd")]
pub fn reset_signals() -> i32 { unsafe { shim_reset_signals() } }
#[cfg(target_os = "freebsd")]
pub fn default_sigint() -> Result<(), std::io::Error> {
    if unsafe { shim_default_sigint() } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn catch_sigterm() -> Result<(), std::io::Error> {
    if unsafe { shim_catch_sigterm() } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn detach_ctty() {
    unsafe { shim_detach_ctty(); };
}

#[cfg(target_os = "freebsd")]
pub fn sigterm_received() -> bool {
    unsafe { shim_sigterm_received() != 0 }
}
#[cfg(target_os = "freebsd")]
pub fn make_pgrp() -> i32 { unsafe { shim_make_pgrp() } }
#[cfg(target_os = "freebsd")]
pub fn kqueue_create() -> i32 { unsafe { shim_kqueue_create() } }
#[cfg(target_os = "freebsd")]
pub fn kq_add_signal(kq: i32, sig: i32) -> i32 { unsafe { shim_kq_add_signal(kq, sig) } }
#[cfg(target_os = "freebsd")]
pub fn kq_add_fd(kq: i32, fd: i32) -> i32 { unsafe { shim_kq_add_fd(kq, fd) } }
#[cfg(target_os = "freebsd")]
pub fn kq_del_fd(kq: i32, fd: i32) -> i32 { unsafe { shim_kq_del_fd(kq, fd) } }
#[cfg(target_os = "freebsd")]
pub fn kq_add_procdesc(kq: i32, pd_fd: i32) -> i32 { unsafe { shim_kq_add_procdesc(kq, pd_fd) } }
#[cfg(target_os = "freebsd")]
pub fn kq_add_vnode(kq: i32, fd: i32) -> i32 { unsafe { shim_kq_add_vnode(kq, fd) } }
#[cfg(target_os = "freebsd")]
pub fn kq_del_vnode(kq: i32, fd: i32) -> i32 { unsafe { shim_kq_del_vnode(kq, fd) } }
#[cfg(target_os = "freebsd")]
pub fn open_vnode_watch(path: &str) -> Result<i32, std::io::Error> {
    let cs = CString::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad path"))?;
    let fd = unsafe { shim_open_vnode_watch(cs.as_ptr()) };
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(fd) }
}
#[cfg(target_os = "freebsd")]
pub fn glob_paths(pattern: &str) -> Result<Vec<String>, std::io::Error> {
    let cs = CString::new(pattern).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad glob pattern"))?;
    let mut buf = vec![0u8; 1024 * 1024];
    let n = unsafe { shim_glob_paths(cs.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 { return Err(std::io::Error::last_os_error()); }
    buf.truncate(n as usize);
    Ok(buf.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect())
}
#[cfg(target_os = "freebsd")]
pub fn calendar_now(zone: Option<&str>) -> Result<([i32; 7], i64), std::io::Error> {
    let zone = CString::new(zone.unwrap_or("")).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad time zone"))?;
    let mut fields = [0i32; 7];
    let mut epoch_us = 0i64;
    let rc = unsafe { shim_calendar_now(zone.as_ptr(), &mut fields[0], &mut fields[1], &mut fields[2], &mut fields[3], &mut fields[4], &mut fields[5], &mut fields[6], &mut epoch_us) };
    if rc != 0 { Err(std::io::Error::last_os_error()) } else { Ok((fields, epoch_us)) }
}
#[cfg(target_os = "freebsd")]
pub fn calendar_mktime(zone: Option<&str>, year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<i64> {
    let zone = CString::new(zone.unwrap_or("")).ok()?;
    let value = unsafe { shim_calendar_mktime(zone.as_ptr(), year, month, day, hour, minute, second) };
    if value < 0 { None } else { Some(value) }
}
#[cfg(target_os = "freebsd")]
pub fn kq_add_timer(kq: i32, id: usize, value: i64, unit: TimerUnit, periodic: bool) -> i32 {
    unsafe { shim_kq_add_timer(kq, id, value, unit as c_int, if periodic { 1 } else { 0 }) }
}
#[cfg(target_os = "freebsd")]
pub fn kq_add_timer_ms(kq: i32, id: usize, ms: i64) -> i32 {
    unsafe { shim_kq_add_timer_ms(kq, id, ms) }
}
#[cfg(target_os = "freebsd")]
pub fn kq_add_timer_us(kq: i32, id: usize, us: i64, periodic: bool) -> i32 {
    unsafe { shim_kq_add_timer_us(kq, id, us, if periodic { 1 } else { 0 }) }
}
#[cfg(target_os = "freebsd")]
pub fn kq_add_timer_ns(kq: i32, id: usize, ns: i64, periodic: bool) -> i32 {
    unsafe { shim_kq_add_timer_ns(kq, id, ns, if periodic { 1 } else { 0 }) }
}
#[cfg(target_os = "freebsd")]
pub fn kq_add_realtime_timer_us(kq: i32, id: usize, epoch_us: i64) -> i32 {
    unsafe { shim_kq_add_realtime_timer_us(kq, id, epoch_us) }
}
#[cfg(target_os = "freebsd")]
pub fn kq_del_timer(kq: i32, id: usize) -> i32 { unsafe { shim_kq_del_timer(kq, id) } }

#[cfg(target_os = "freebsd")]
pub fn kq_wait(kq: i32, timeout_ns: i64) -> Result<KqEvent, ()> {
    let mut kind = 0;
    let mut ident = 0usize;
    let mut data = 0isize;
    let n = unsafe { shim_kq_wait(kq, timeout_ns, &mut kind, &mut ident, &mut data) };
    if n < 0 {
        return Err(());
    }
    if n == 0 {
        return Ok(KqEvent::Timeout);
    }
    Ok(match kind {
        1 => KqEvent::Signal(ident as i32),
        2 => KqEvent::FdRead(ident as i32),
        3 => KqEvent::Timer(ident),
        4 => KqEvent::ProcDescExit { pd_fd: ident as i32, raw_status: data as i32 },
        5 => KqEvent::Vnode(ident as i32),
        _ => KqEvent::Timeout,
    })
}

#[cfg(target_os = "freebsd")]
pub fn decode_status(raw: i32) -> ExitStatus {
    let mut code = -1;
    let mut sig = 0;
    unsafe { shim_decode_status(raw, &mut code, &mut sig) };
    ExitStatus { code, sig }
}

#[cfg(target_os = "freebsd")]
pub fn wait_any() -> Option<(i32, ExitStatus)> {
    let mut pid = 0;
    let mut code = 0;
    let mut sig = 0;
    let r = unsafe { shim_wait_any(&mut pid, &mut code, &mut sig) };
    if r > 0 { Some((pid, ExitStatus { code, sig })) } else { None }
}

#[cfg(target_os = "freebsd")]
pub fn kill(pid: i32, sig: i32) -> i32 { unsafe { shim_kill(pid, sig) } }
#[cfg(target_os = "freebsd")]
pub fn peer_uid(fd: i32) -> i32 { unsafe { shim_peer_uid(fd) } }

#[cfg(target_os = "freebsd")]
pub fn peer_in_group(fd: i32, group_name: &str) -> bool {
    let Ok(group_name) = CString::new(group_name) else { return false };
    unsafe { shim_peer_in_group(fd, group_name.as_ptr()) != 0 }
}

#[cfg(target_os = "freebsd")]
pub fn fd_matches_tty(fd: i32, path: &str) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    unsafe { shim_fd_matches_tty(fd, path.as_ptr()) != 0 }
}

#[cfg(target_os = "freebsd")]
pub fn controlling_tty_matches(path: &str) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    unsafe { shim_controlling_tty_matches(path.as_ptr()) != 0 }
}

#[cfg(target_os = "freebsd")]
pub fn attach_tty(path: &str) -> Result<bool, std::io::Error> {
    let path = CString::new(path)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad tty path"))?;
    match unsafe { shim_attach_tty(path.as_ptr()) } {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(target_os = "freebsd")]
pub fn open_tty(path: &str, reset: bool) -> Result<(), std::io::Error> {
    let cs = CString::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad tty path"))?;
    if unsafe { shim_open_tty(cs.as_ptr(), if reset { 1 } else { 0 }) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_user_group(user: Option<&str>, group: Option<&str>) -> Result<(), std::io::Error> {
    let uc = user.map(CString::new).transpose().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad user"))?;
    let gc = group.map(CString::new).transpose().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad group"))?;
    let up = uc.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    let gp = gc.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    if unsafe { shim_set_user_group(up, gp) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_login_class(name: &str) -> Result<(), std::io::Error> {
    let cs = CString::new(name).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad login class"))?;
    if unsafe { shim_set_login_class(cs.as_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_rlimit(resource_id: i32, soft: u64, hard: u64) -> Result<(), std::io::Error> {
    if unsafe { shim_set_rlimit(resource_id, soft, hard) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_cpuset(cpus: &[i32]) -> Result<(), std::io::Error> {
    if cpus.is_empty() { return Ok(()); }
    if unsafe { shim_set_cpuset(cpus.as_ptr(), cpus.len() as c_int) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_nice(nice: i32) -> Result<(), std::io::Error> {
    if unsafe { shim_set_nice(nice) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_umask(mask: u32) { unsafe { let _ = shim_set_umask(mask as c_int); } }

#[cfg(target_os = "freebsd")]
pub fn chroot(path: &str) -> Result<(), std::io::Error> {
    let cs = CString::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad chroot path"))?;
    if unsafe { shim_chroot(cs.as_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn create_notify_socket(path: &str) -> Result<i32, std::io::Error> {
    let cs = CString::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad notify path"))?;
    let fd = unsafe { shim_create_notify_socket(cs.as_ptr()) };
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(fd) }
}

#[cfg(target_os = "freebsd")]
pub fn listen_unix(path: &str, is_stream: bool, sock_mode: u32, dir_mode: u32, backlog: i32) -> Result<i32, std::io::Error> {
    let cs = CString::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad socket path"))?;
    let fd = unsafe { shim_listen_unix(cs.as_ptr(), if is_stream { 1 } else { 0 }, sock_mode as c_int, dir_mode as c_int, backlog as c_int) };
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(fd) }
}

#[cfg(target_os = "freebsd")]
pub fn listen_inet(host: Option<&str>, port: &str, is_stream: bool, backlog: i32) -> Result<i32, std::io::Error> {
    let hc = host.map(CString::new).transpose().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad host"))?;
    let pc = CString::new(port).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad port"))?;
    let hp = hc.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    let fd = unsafe { shim_listen_inet(hp, pc.as_ptr(), if is_stream { 1 } else { 0 }, backlog as c_int) };
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(fd) }
}

#[cfg(target_os = "freebsd")]
pub fn open_fifo(path: &str, mode: u32, dir_mode: u32) -> Result<i32, std::io::Error> {
    let cs = CString::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad fifo path"))?;
    let fd = unsafe { shim_open_fifo(cs.as_ptr(), mode as c_int, dir_mode as c_int) };
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(fd) }
}

#[cfg(target_os = "freebsd")]
pub fn dup_listen_fd(src_fd: i32, target_fd: i32) -> Result<(), std::io::Error> {
    if unsafe { shim_dup_listen_fd(src_fd, target_fd) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn kenv_get(name: &str) -> Option<String> {
    let cs = CString::new(name).ok()?;
    let mut buf = vec![0u8; 256];
    let n = unsafe { shim_kenv_get(cs.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len() as c_int) };
    if n <= 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

#[cfg(target_os = "freebsd")]
pub fn sysctl_string(name: &str) -> Option<String> {
    let cs = CString::new(name).ok()?;
    let mut buf = vec![0u8; 1024];
    if unsafe { shim_sysctl_string(cs.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len() as c_int) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

#[cfg(target_os = "freebsd")]
pub fn set_tty_echo(fd: i32, enabled: bool) -> Result<(), std::io::Error> {
    if unsafe { shim_set_tty_echo(fd, if enabled { 1 } else { 0 }) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn verify_password(password: &str, hash: &str) -> Option<bool> {
    let pc = CString::new(password).ok()?;
    let hc = CString::new(hash).ok()?;
    match unsafe { shim_verify_password(pc.as_ptr(), hc.as_ptr()) } {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "freebsd")]
pub fn get_root_shell() -> String {
    let mut buf = vec![0u8; 256];
    if unsafe { shim_get_root_shell(buf.as_mut_ptr() as *mut c_char, buf.len() as c_int) } == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        if let Ok(s) = String::from_utf8(buf[..end].to_vec()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    "/bin/sh".to_owned()
}

#[cfg(target_os = "freebsd")]
pub fn sync_filesystems() {
    unsafe { shim_sync() };
}

#[cfg(target_os = "freebsd")]
pub fn get_hostname() -> Option<String> {
    let mut buf = vec![0u8; 256];
    if unsafe { shim_gethostname(buf.as_mut_ptr() as *mut c_char, buf.len() as c_int) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let s = String::from_utf8(buf[..end].to_vec()).ok()?;
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(target_os = "freebsd")]
pub fn tty_sane(fd: i32, echoctl: bool) -> Result<(), std::io::Error> {
    if unsafe { shim_tty_sane(fd, if echoctl { 1 } else { 0 }) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn root_is_ro() -> Option<bool> {
    match unsafe { shim_root_is_ro() } {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "freebsd")]
pub fn remount_root_rw() -> Result<(), std::io::Error> {
    if unsafe { shim_remount_root_rw() } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_hostname(name: &str) -> Result<(), std::io::Error> {
    let cs = CString::new(name).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    if unsafe { shim_sethostname(cs.as_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn mount_tmpfs(target: &str, mode: &str) -> Result<(), std::io::Error> {
    let tc = CString::new(target).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad target"))?;
    let mc = CString::new(mode).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad mode"))?;
    if unsafe { shim_mount_tmpfs(tc.as_ptr(), mc.as_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn mount_fdescfs(target: &str) -> Result<(), std::io::Error> {
    let tc = CString::new(target).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad target"))?;
    if unsafe { shim_mount_fdescfs(tc.as_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn mount_devfs(target: &str) -> Result<(), std::io::Error> {
    let tc = CString::new(target).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad target"))?;
    if unsafe { shim_mount_devfs(tc.as_ptr()) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "freebsd")]
pub fn path_dev(path: &str) -> Option<u64> {
    let cs = CString::new(path).ok()?;
    let mut dev = 0u64;
    if unsafe { shim_path_dev(cs.as_ptr(), &mut dev) } == 0 { Some(dev) } else { None }
}

#[cfg(target_os = "freebsd")]
pub fn capture_console() -> Option<i32> {
    let fd = unsafe { shim_capture_console() };
    if fd >= 0 { Some(fd) } else { None }
}

#[cfg(target_os = "freebsd")]
pub fn release_console() { unsafe { shim_release_console() }; }

#[cfg(target_os = "freebsd")]
pub fn set_console_tty_exclusions(names: &str) {
    if let Ok(cs) = CString::new(names) {
        unsafe { shim_set_console_tty_exclusions(cs.as_ptr()) };
    }
}

#[cfg(target_os = "freebsd")]
pub fn set_console_shutdown_mode(enabled: bool) {
    unsafe { shim_set_console_shutdown_mode(if enabled { 1 } else { 0 }) };
}

#[cfg(target_os = "freebsd")]
pub fn mute_kernel_console(mute: bool) {
    unsafe { shim_mute_kernel_console(if mute { 1 } else { 0 }) };
}

#[cfg(target_os = "freebsd")]
pub fn log_console(msg: &str) {
    if let Ok(cs) = CString::new(msg) {
        unsafe { shim_log_console(cs.as_ptr()) };
    }
}

#[cfg(target_os = "freebsd")]
pub fn subreaper_run(cmd_fd: i32, main_pd: i32, main_pid: i32, exec_wait_fd: i32) -> ! {
    unsafe { shim_subreaper_run(cmd_fd, main_pd, main_pid, exec_wait_fd) };
    std::process::exit(0);
}

#[cfg(target_os = "freebsd")]
pub fn reboot(mode: i32) -> i32 { unsafe { shim_reboot(mode) } }

// ---------- Non-FreeBSD stubs (for host-side unit tests / cargo check) ----------
#[cfg(not(target_os = "freebsd"))]
pub fn sigterm() -> i32 { 15 }
#[cfg(not(target_os = "freebsd"))]
pub fn sigint() -> i32 { 2 }
#[cfg(not(target_os = "freebsd"))]
pub fn sighup() -> i32 { 1 }
#[cfg(not(target_os = "freebsd"))]
pub fn sigchld() -> i32 { 17 }
#[cfg(not(target_os = "freebsd"))]
pub fn sigusr1() -> i32 { 10 }
#[cfg(not(target_os = "freebsd"))]
pub fn sigusr2() -> i32 { 12 }
#[cfg(not(target_os = "freebsd"))]
pub fn sigkill() -> i32 { 9 }

#[cfg(not(target_os = "freebsd"))]
pub fn sig_by_name(name: &str) -> Option<i32> {
    if let Ok(n) = name.parse::<i32>() {
        return if n > 0 && n < 64 { Some(n) } else { None };
    }
    let s = name.strip_prefix("SIG").or_else(|| name.strip_prefix("sig")).unwrap_or(name);
    match s.to_ascii_uppercase().as_str() {
        "HUP" => Some(1),
        "INT" => Some(2),
        "QUIT" => Some(3),
        "ABRT" => Some(6),
        "KILL" => Some(9),
        "USR1" => Some(10),
        "USR2" => Some(12),
        "PIPE" => Some(13),
        "ALRM" => Some(14),
        "TERM" => Some(15),
        "CONT" => Some(18),
        "STOP" => Some(19),
        "TSTP" => Some(20),
        "WINCH" => Some(28),
        _ => None,
    }
}

#[cfg(not(target_os = "freebsd"))]
pub fn reap_acquire() -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn reap_status() -> Option<(i32, i32)> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn reap_kill_all(_sig: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn reap_getpids(_max: usize) -> Vec<i32> { Vec::new() }
#[cfg(not(target_os = "freebsd"))]
pub fn pdfork() -> Result<(i32, i32), std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "pdfork requires FreeBSD"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn pdkill(_fd: i32, _sig: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn socketpair_cloexec() -> Result<(i32, i32), std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn set_nonblock(_fd: i32) -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn set_cloexec(_fd: i32) -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn close_fd(_fd: i32) {}
#[cfg(not(target_os = "freebsd"))]
pub fn block_init_signals() -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn reset_signals() -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn default_sigint() -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn catch_sigterm() -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn detach_ctty() {}
#[cfg(not(target_os = "freebsd"))]
pub fn sigterm_received() -> bool { false }
#[cfg(not(target_os = "freebsd"))]
pub fn make_pgrp() -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn kqueue_create() -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_signal(_kq: i32, _sig: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_fd(_kq: i32, _fd: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_del_fd(_kq: i32, _fd: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_procdesc(_kq: i32, _pd_fd: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_vnode(_kq: i32, _fd: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_del_vnode(_kq: i32, _fd: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn open_vnode_watch(_path: &str) -> Result<i32, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn glob_paths(_pattern: &str) -> Result<Vec<String>, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn calendar_now(_zone: Option<&str>) -> Result<([i32; 7], i64), std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn calendar_mktime(_zone: Option<&str>, _year: i32, _month: i32, _day: i32, _hour: i32, _minute: i32, _second: i32) -> Option<i64> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_timer(_kq: i32, _id: usize, _value: i64, _unit: TimerUnit, _periodic: bool) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_timer_ms(_kq: i32, _id: usize, _ms: i64) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_timer_us(_kq: i32, _id: usize, _us: i64, _periodic: bool) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_timer_ns(_kq: i32, _id: usize, _ns: i64, _periodic: bool) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_add_realtime_timer_us(_kq: i32, _id: usize, _epoch_us: i64) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_del_timer(_kq: i32, _id: usize) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn kq_wait(_kq: i32, _timeout_ns: i64) -> Result<KqEvent, ()> { Err(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn decode_status(raw: i32) -> ExitStatus { ExitStatus { code: raw, sig: 0 } }
#[cfg(not(target_os = "freebsd"))]
pub fn wait_any() -> Option<(i32, ExitStatus)> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn kill(_pid: i32, _sig: i32) -> i32 { -1 }
#[cfg(not(target_os = "freebsd"))]
pub fn peer_uid(_fd: i32) -> i32 { 0 }
#[cfg(not(target_os = "freebsd"))]
pub fn peer_in_group(_fd: i32, _group_name: &str) -> bool { false }
#[cfg(not(target_os = "freebsd"))]
pub fn fd_matches_tty(_fd: i32, _path: &str) -> bool { true }
#[cfg(not(target_os = "freebsd"))]
pub fn controlling_tty_matches(_path: &str) -> bool { true }
#[cfg(not(target_os = "freebsd"))]
pub fn attach_tty(_path: &str) -> Result<bool, std::io::Error> { Ok(false) }
#[cfg(not(target_os = "freebsd"))]
pub fn open_tty(_path: &str, _reset: bool) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_user_group(_user: Option<&str>, _group: Option<&str>) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_login_class(_name: &str) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_rlimit(_resource_id: i32, _soft: u64, _hard: u64) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_cpuset(_cpus: &[i32]) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_nice(_nice: i32) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_umask(_mask: u32) {}
#[cfg(not(target_os = "freebsd"))]
pub fn chroot(_path: &str) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn create_notify_socket(_path: &str) -> Result<i32, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn listen_unix(_path: &str, _is_stream: bool, _sock_mode: u32, _dir_mode: u32, _backlog: i32) -> Result<i32, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn listen_inet(_host: Option<&str>, _port: &str, _is_stream: bool, _backlog: i32) -> Result<i32, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn open_fifo(_path: &str, _mode: u32, _dir_mode: u32) -> Result<i32, std::io::Error> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FreeBSD only"))
}
#[cfg(not(target_os = "freebsd"))]
pub fn dup_listen_fd(_src_fd: i32, _target_fd: i32) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn kenv_get(_name: &str) -> Option<String> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn sysctl_string(_name: &str) -> Option<String> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn set_tty_echo(_fd: i32, _enabled: bool) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn verify_password(_password: &str, _hash: &str) -> Option<bool> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn get_root_shell() -> String { "/bin/sh".to_owned() }
#[cfg(not(target_os = "freebsd"))]
pub fn sync_filesystems() {}
#[cfg(not(target_os = "freebsd"))]
pub fn get_hostname() -> Option<String> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn tty_sane(_fd: i32, _echoctl: bool) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn root_is_ro() -> Option<bool> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn remount_root_rw() -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn set_hostname(_name: &str) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn mount_tmpfs(_target: &str, _mode: &str) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn mount_fdescfs(_target: &str) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn mount_devfs(_target: &str) -> Result<(), std::io::Error> { Ok(()) }
#[cfg(not(target_os = "freebsd"))]
pub fn path_dev(_path: &str) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(_path).ok().map(|m| m.dev())
}
#[cfg(not(target_os = "freebsd"))]
pub fn capture_console() -> Option<i32> { None }
#[cfg(not(target_os = "freebsd"))]
pub fn release_console() {}
#[cfg(not(target_os = "freebsd"))]
pub fn set_console_tty_exclusions(_names: &str) {}
#[cfg(not(target_os = "freebsd"))]
pub fn set_console_shutdown_mode(_enabled: bool) {}
#[cfg(not(target_os = "freebsd"))]
pub fn mute_kernel_console(_mute: bool) {}
#[cfg(not(target_os = "freebsd"))]
pub fn log_console(msg: &str) { let _ = CString::new(msg); }
#[cfg(not(target_os = "freebsd"))]
pub fn subreaper_run(_cmd_fd: i32, _main_pd: i32, _main_pid: i32, _exec_wait_fd: i32) -> ! {
    std::process::exit(0);
}
#[cfg(not(target_os = "freebsd"))]
pub fn reboot(_mode: i32) -> i32 { -1 }
