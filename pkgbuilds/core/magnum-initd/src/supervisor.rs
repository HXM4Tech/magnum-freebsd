//! Process spawning and FreeBSD-native subreaper/procdesc supervision.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::{FromRawFd, IntoRawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::protocol::{LOG_DIR, NOTIFY_DIR};
use crate::shim;
use crate::unit::{CmdSpec, UnitSpec};

static SPINNER_VISIBLE: AtomicBool = AtomicBool::new(false);

pub const SPINNER_FRAMES: &[&str] = &[
    "*     ",
    "**    ",
    "***   ",
    " ***  ",
    "  *** ",
    "   ***",
    "    **",
    "     *",
    "    **",
    "   ***",
    "  *** ",
    " ***  ",
    "***   ",
    "**    ",
];

pub fn clear_spinner_line() {
    if SPINNER_VISIBLE.swap(false, Ordering::Relaxed) {
        shim::log_console("\r\x1b[0m\x1b[K");
    }
}

pub fn draw_spinner_frame(frame_idx: usize, verb: &str, desc: &str, elapsed_s: u64, timeout_s: u64) {
    let stars = SPINNER_FRAMES[frame_idx % SPINNER_FRAMES.len()];
    let line = if elapsed_s >= 1 && timeout_s > 0 {
        format!(
            "\r\x1b[0m\x1b[K[\x1b[1;31m{}\x1b[0m] {} {} ({}s / {}s)",
            stars, verb, desc, elapsed_s, timeout_s
        )
    } else if elapsed_s >= 1 {
        format!(
            "\r\x1b[0m\x1b[K[\x1b[1;31m{}\x1b[0m] {} {} ({}s)",
            stars, verb, desc, elapsed_s
        )
    } else {
        format!("\r\x1b[0m\x1b[K[\x1b[1;31m{}\x1b[0m] {} {}...", stars, verb, desc)
    };
    shim::log_console(&line);
    SPINNER_VISIBLE.store(true, Ordering::Relaxed);
}

pub fn console_print(line: &str) {
    let mut s = if SPINNER_VISIBLE.swap(false, Ordering::Relaxed) {
        String::from("\r\x1b[0m\x1b[K")
    } else {
        String::new()
    };
    s.push_str(line);
    s.push('\n');
    shim::log_console(&s);
}

pub fn log_ok(msg: &str) {
    console_print(&format!("\x1b[0m[\x1b[32m  OK  \x1b[0m] {}", msg));
}

pub fn log_fail(msg: &str) {
    console_print(&format!("\x1b[0m[\x1b[31mFAILED\x1b[0m] {}", msg));
}

pub fn log_warn(msg: &str) {
    console_print(&format!("\x1b[0m[\x1b[33m WARN \x1b[0m] {}", msg));
}

fn ensure_service_dirs(unit: &UnitSpec) {
    for d in &unit.runtime_dirs {
        let p = Path::new("/run").join(d);
        let _ = fs::create_dir_all(p);
    }
    for d in &unit.state_dirs {
        let p = Path::new("/var/lib").join(d);
        let _ = fs::create_dir_all(p);
    }
    for d in &unit.logs_dirs {
        let p = Path::new("/var/log").join(d);
        let _ = fs::create_dir_all(p);
    }
}

fn load_env_file(cmd: &mut Command, path: &str, ignore_missing: bool) -> Result<(), String> {
    match fs::read_to_string(path) {
        Ok(text) => {
            for raw in text.lines() {
                let mut l = raw.trim();
                if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
                    continue;
                }
                if let Some(rest) = l.strip_prefix("export ") {
                    l = rest.trim();
                }
                if let Some((ek, ev)) = l.split_once('=') {
                    let ev = ev.trim();
                    let unquoted = if (ev.starts_with('"') && ev.ends_with('"') && ev.len() >= 2)
                        || (ev.starts_with('\'') && ev.ends_with('\'') && ev.len() >= 2)
                    {
                        &ev[1..ev.len() - 1]
                    } else {
                        ev
                    };
                    cmd.env(ek.trim(), unquoted);
                }
            }
            Ok(())
        }
        Err(_) if ignore_missing => Ok(()),
        Err(e) => Err(format!("EnvironmentFile {}: {}", path, e)),
    }
}

fn build_command(
    unit: &UnitSpec,
    spec: &CmdSpec,
    notify_path: Option<&str>,
    listen_fd_count: usize,
) -> Result<Command, String> {
    if spec.argv.is_empty() {
        return Err("empty command".into());
    }
    ensure_service_dirs(unit);

    let mut c = Command::new(&spec.argv[0]);
    if let Some(ref argv0) = spec.argv0 {
        c.arg0(argv0);
    }
    if spec.argv.len() > 1 {
        c.args(&spec.argv[1..]);
    }

    c.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    c.env_remove("LISTEN_PID");
    c.env_remove("LISTEN_FDS");
    c.env_remove("LISTEN_FDNAMES");
    for (ef, ignore_missing) in &unit.env_files {
        load_env_file(&mut c, ef, *ignore_missing)?;
    }
    for (ek, ev) in &unit.env {
        c.env(ek, ev);
    }
    if let Some(np) = notify_path {
        c.env("NOTIFY_SOCKET", np);
    }
    if unit.watchdog_sec_ms > 0 {
        c.env("WATCHDOG_USEC", unit.watchdog_sec_ms.saturating_mul(1000).to_string());
    }
    if listen_fd_count > 0 {
        c.env("LISTEN_FDS", listen_fd_count.to_string());
        let names = std::iter::repeat(unit.name.as_str())
            .take(listen_fd_count)
            .collect::<Vec<_>>()
            .join(":");
        c.env("LISTEN_FDNAMES", names);
    }
    if let Some(ref wd) = unit.working_dir {
        if !unit.working_dir_optional || Path::new(wd).is_dir() {
            c.current_dir(wd);
        }
    }

    if unit.std_in_tty {
        c.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    } else {
        let mut log_attached = false;
        if Path::new(LOG_DIR).is_dir() {
            let lp = format!("{}/{}.log", LOG_DIR, unit.name);
            if let Ok(f) = OpenOptions::new().create(true).append(true).open(&lp) {
                if let Ok(f2) = f.try_clone() {
                    c.stdin(Stdio::null())
                        .stdout(Stdio::from(f))
                        .stderr(Stdio::from(f2));
                    log_attached = true;
                }
            }
        }
        if !log_attached {
            if let Ok(con) = OpenOptions::new().write(true).open("/dev/console") {
                if let Ok(con2) = con.try_clone() {
                    c.stdin(Stdio::null())
                        .stdout(Stdio::from(con))
                        .stderr(Stdio::from(con2));
                } else {
                    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                }
            } else {
                c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
    }

    Ok(c)
}

fn apply_child_isolation(unit: &UnitSpec, cmd: &CmdSpec) -> std::io::Result<()> {
    shim::reset_signals();

    if unit.std_in_tty {
        let p = unit.tty_path.as_deref().unwrap_or("/dev/console");
        shim::open_tty(p, unit.tty_reset)?;
    } else {
        let _ = shim::make_pgrp();
    }

    if let Some(mask) = unit.umask {
        shim::set_umask(mask);
    }
    if let Some(ref rd) = unit.root_dir {
        shim::chroot(rd)?;
    }
    if let Some(nice) = unit.nice {
        let _ = shim::set_nice(nice);
    }
    if !unit.cpu_affinity.is_empty() {
        let _ = shim::set_cpuset(&unit.cpu_affinity);
    }
    for rl in &unit.rlimits {
        let _ = shim::set_rlimit(rl.resource_id, rl.soft, rl.hard);
    }
    if let Some(ref lc) = unit.login_class {
        if !cmd.privileged {
            shim::set_login_class(lc)?;
        }
    }
    if !cmd.privileged && (unit.user.is_some() || unit.group.is_some()) {
        shim::set_user_group(unit.user.as_deref(), unit.group.as_deref())?;
    }
    Ok(())
}

/// Spawn an auxiliary command (`ExecCondition`, `ExecStartPre`, `ExecStartPost`,
/// `ExecStop`, `ExecStopPost`, `ExecReload`, or sequential `Type=oneshot` `ExecStart`).
pub fn spawn_aux(unit: &UnitSpec, spec: &CmdSpec, notify_path: Option<&str>) -> Result<i32, String> {
    let mut c = build_command(unit, spec, notify_path, 0)?;
    let unit_clone = unit.clone();
    let cmd_clone = spec.clone();

    unsafe {
        c.pre_exec(move || apply_child_isolation(&unit_clone, &cmd_clone));
    }

    match c.spawn() {
        Ok(child) => {
            let pid = child.id() as i32;
            std::mem::forget(child);
            Ok(pid)
        }
        Err(e) => Err(e.to_string()),
    }
}

pub struct SpawnedMain {
    pub main_pid: i32,
    pub subreaper_pid: Option<i32>,
    pub subreaper_pd: Option<i32>,
    pub subreaper_cmd_fd: Option<i32>,
}

/// Spawn a service's main process. On FreeBSD, wraps it in a per-service
/// `procctl(PROC_REAP_ACQUIRE)` subreaper tracked via `pdfork`/`EVFILT_PROCDESC`
/// so double-forking and `setsid()` descendants remain supervised.
#[cfg(target_os = "freebsd")]
pub fn spawn_service_main(
    unit: &UnitSpec,
    spec: &CmdSpec,
    notify_path: Option<&str>,
    wait_exec: bool,
    listen_fds: &[i32],
) -> Result<SpawnedMain, String> {
    let mut c = build_command(unit, spec, notify_path, listen_fds.len())?;
    let unit_clone = unit.clone();
    let cmd_clone = spec.clone();
    let pass_fds: Vec<i32> = listen_fds.to_vec();

    let (parent_cmd_fd, child_cmd_fd) =
        shim::socketpair_cloexec().map_err(|e| format!("socketpair: {}", e))?;

    let (sub_pid, sub_pd) = match shim::pdfork() {
        Ok(pair) => pair,
        Err(e) => {
            shim::close_fd(parent_cmd_fd);
            shim::close_fd(child_cmd_fd);
            return Err(format!("pdfork subreaper: {}", e));
        }
    };

    if sub_pid == 0 {
        // --- Subreaper process ---
        shim::close_fd(parent_cmd_fd);
        let _ = shim::reap_acquire();

        let (exec_r, exec_w) = if wait_exec {
            let mut fds = [-1i32; 2];
            if unsafe { pipe_cloexec(&mut fds) } == 0 {
                (fds[0], fds[1])
            } else {
                (-1, -1)
            }
        } else {
            (-1, -1)
        };

        let (main_pid, main_pd) = match shim::pdfork() {
            Ok(pair) => pair,
            Err(e) => {
                let code = -(e.raw_os_error().unwrap_or(1));
                let _ = write_cmd_frame(child_cmd_fd, b'R', code);
                if exec_r >= 0 { shim::close_fd(exec_r); }
                if exec_w >= 0 { shim::close_fd(exec_w); }
                std::process::exit(127);
            }
        };

        if main_pid == 0 {
            // --- Actual service process ---
            shim::close_fd(child_cmd_fd);
            if exec_r >= 0 {
                shim::close_fd(exec_r);
            }
            if let Err(e) = apply_child_isolation(&unit_clone, &cmd_clone) {
                if exec_w >= 0 {
                    let errno = e.raw_os_error().unwrap_or(1);
                    let mut f = unsafe { std::fs::File::from_raw_fd(exec_w) };
                    let _ = f.write_all(&errno.to_ne_bytes());
                }
                std::process::exit(126);
            }
            if !pass_fds.is_empty() {
                for (idx, &src_fd) in pass_fds.iter().enumerate() {
                    let dst_fd = 3 + idx as i32;
                    let _ = shim::dup_listen_fd(src_fd, dst_fd);
                }
                c.env("LISTEN_PID", std::process::id().to_string());
            }
            let err = c.exec();
            if exec_w >= 0 {
                let errno = err.raw_os_error().unwrap_or(1);
                let mut f = unsafe { std::fs::File::from_raw_fd(exec_w) };
                let _ = f.write_all(&errno.to_ne_bytes());
            }
            std::process::exit(127);
        }

        if exec_w >= 0 {
            shim::close_fd(exec_w);
        }
        shim::subreaper_run(child_cmd_fd, main_pd, main_pid, exec_r);
    }

    // --- Parent (PID 1) ---
    shim::close_fd(child_cmd_fd);

    // Wait synchronously for the initial 'R' reply (main_pid or -errno).
    let mut pkt = [0u8; 5];
    if let Err(e) = read_exact_raw(parent_cmd_fd, &mut pkt) {
        shim::close_fd(parent_cmd_fd);
        shim::close_fd(sub_pd);
        return Err(format!("subreaper handshake failed: {}", e));
    }
    let main_pid = i32::from_ne_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
    if pkt[0] != b'R' || main_pid <= 0 {
        shim::close_fd(parent_cmd_fd);
        shim::close_fd(sub_pd);
        return Err(format!("failed to exec (errno={})", -main_pid));
    }

    let _ = shim::set_nonblock(parent_cmd_fd);

    Ok(SpawnedMain {
        main_pid,
        subreaper_pid: Some(sub_pid),
        subreaper_pd: Some(sub_pd),
        subreaper_cmd_fd: Some(parent_cmd_fd),
    })
}

#[cfg(not(target_os = "freebsd"))]
pub fn spawn_service_main(
    unit: &UnitSpec,
    spec: &CmdSpec,
    notify_path: Option<&str>,
    _wait_exec: bool,
    _listen_fds: &[i32],
) -> Result<SpawnedMain, String> {
    let pid = spawn_aux(unit, spec, notify_path)?;
    Ok(SpawnedMain {
        main_pid: pid,
        subreaper_pid: None,
        subreaper_pd: None,
        subreaper_cmd_fd: None,
    })
}

#[cfg(target_os = "freebsd")]
unsafe fn pipe_cloexec(fds: &mut [i32; 2]) -> i32 {
    unsafe extern "C" {
        fn pipe2(fildes: *mut i32, flags: i32) -> i32;
    }
    // O_CLOEXEC on FreeBSD is 0x00100000.
    unsafe { pipe2(fds.as_mut_ptr(), 0x0010_0000) }
}

pub fn create_unit_notify_socket(unit_name: &str) -> Result<(i32, String), String> {
    let _ = fs::create_dir_all(NOTIFY_DIR);
    let path = format!("{}/{}.sock", NOTIFY_DIR, unit_name);
    let fd = shim::create_notify_socket(&path).map_err(|e| format!("notify socket: {}", e))?;
    Ok((fd, path))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubreaperEvent {
    MainExit { code: i32, sig: i32 },
    IdleDone,
    Closed,
}

fn write_cmd_frame(fd: i32, op: u8, arg: i32) -> Result<(), String> {
    let mut pkt = [0u8; 5];
    pkt[0] = op;
    pkt[1..5].copy_from_slice(&arg.to_ne_bytes());
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let res = f.write_all(&pkt);
    let _ = f.into_raw_fd();
    res.map_err(|e| e.to_string())
}

#[cfg(target_os = "freebsd")]
fn read_exact_raw(fd: i32, buf: &mut [u8]) -> Result<(), std::io::Error> {
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let res = f.read_exact(buf);
    let _ = f.into_raw_fd();
    res
}

pub fn subreaper_kill_all(cmd_fd: i32, sig: i32) {
    let _ = write_cmd_frame(cmd_fd, b'K', sig);
}

pub fn subreaper_kill_main(cmd_fd: i32, sig: i32) {
    let _ = write_cmd_frame(cmd_fd, b'M', sig);
}

pub fn subreaper_quit_when_idle(cmd_fd: i32) {
    let _ = write_cmd_frame(cmd_fd, b'Q', 0);
}

/// Drain non-blocking events from a subreaper control socket.
pub fn subreaper_drain_events(cmd_fd: i32) -> Vec<SubreaperEvent> {
    let mut events = Vec::new();
    let mut f = unsafe { std::fs::File::from_raw_fd(cmd_fd) };
    loop {
        let mut tag = [0u8; 1];
        match f.read(&mut tag) {
            Ok(0) => {
                events.push(SubreaperEvent::Closed);
                break;
            }
            Ok(1) => match tag[0] {
                b'E' => {
                    let mut body = [0u8; 8];
                    if read_blocking_slice(&mut f, &mut body).is_ok() {
                        let code = i32::from_ne_bytes([body[0], body[1], body[2], body[3]]);
                        let sig = i32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
                        events.push(SubreaperEvent::MainExit { code, sig });
                    }
                }
                b'D' => {
                    let mut body = [0u8; 4];
                    let _ = read_blocking_slice(&mut f, &mut body);
                    events.push(SubreaperEvent::IdleDone);
                }
                b'p' => {
                    let mut hdr = [0u8; 4];
                    if read_blocking_slice(&mut f, &mut hdr).is_ok() {
                        let cnt = u32::from_ne_bytes(hdr) as usize;
                        let mut skip = vec![0u8; cnt.min(256) * 4];
                        let _ = read_blocking_slice(&mut f, &mut skip);
                    }
                }
                _ => {}
            },
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => {
                events.push(SubreaperEvent::Closed);
                break;
            }
        }
    }
    let _ = f.into_raw_fd();
    events
}

fn read_blocking_slice(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<()> {
    let mut done = 0;
    let mut tries = 0;
    while done < buf.len() {
        match f.read(&mut buf[done..]) {
            Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof")),
            Ok(n) => done += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && tries < 50 => {
                tries += 1;
                std::thread::yield_now();
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Query all live descendant PIDs tracked by a unit's subreaper.
/// Any interleaved `E`/`D` events are returned so the caller never drops them.
pub fn subreaper_query_pids(cmd_fd: i32) -> (Vec<i32>, Vec<SubreaperEvent>) {
    let mut pids = Vec::new();
    let mut deferred = Vec::new();
    if write_cmd_frame(cmd_fd, b'P', 0).is_err() {
        return (pids, deferred);
    }

    let mut f = unsafe { std::fs::File::from_raw_fd(cmd_fd) };
    let mut tries = 0;
    loop {
        let mut tag = [0u8; 1];
        match f.read(&mut tag) {
            Ok(0) => {
                deferred.push(SubreaperEvent::Closed);
                break;
            }
            Ok(1) => match tag[0] {
                b'p' => {
                    let mut hdr = [0u8; 4];
                    if read_blocking_slice(&mut f, &mut hdr).is_ok() {
                        let cnt = (u32::from_ne_bytes(hdr) as usize).min(256);
                        let mut raw = vec![0u8; cnt * 4];
                        if cnt == 0 || read_blocking_slice(&mut f, &mut raw).is_ok() {
                            for chunk in raw.chunks_exact(4) {
                                pids.push(i32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                            }
                        }
                    }
                    break;
                }
                b'E' => {
                    let mut body = [0u8; 8];
                    if read_blocking_slice(&mut f, &mut body).is_ok() {
                        let code = i32::from_ne_bytes([body[0], body[1], body[2], body[3]]);
                        let sig = i32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
                        deferred.push(SubreaperEvent::MainExit { code, sig });
                    }
                }
                b'D' => {
                    let mut body = [0u8; 4];
                    let _ = read_blocking_slice(&mut f, &mut body);
                    deferred.push(SubreaperEvent::IdleDone);
                    break;
                }
                _ => {}
            },
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && tries < 200 => {
                tries += 1;
                std::thread::yield_now();
            }
            Err(_) => break,
        }
    }
    let _ = f.into_raw_fd();
    (pids, deferred)
}
