//! Unit graph, dependency ordering, job/phase execution engine, aliasing,
//! emergency-mode `emergency.target` continuation, and control socket lifecycle.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::protocol::{
    DEFAULT_TARGET_NAME, EMERGENCY_SERVICE_NAME, EMERGENCY_TARGET_NAME, FINAL_TARGET_NAME,
    HALT_TARGET_NAME, LOCAL_FS_PRE_TARGET_NAME, LOCAL_FS_TARGET_NAME, LOG_DIR,
    MULTI_USER_TARGET_NAME, POWEROFF_TARGET_NAME, REBOOT_TARGET_NAME, RESCUE_SERVICE_NAME,
    RESCUE_TARGET_NAME, SHUTDOWN_TARGET_NAME, SOCK_PATH, SWAP_TARGET_NAME, SYSINIT_TARGET_NAME,
    UMOUNT_TARGET_NAME, UNIT_DIRS, find_unit_src, get_default_target_name,
    is_supported_unit_file, is_template_file, normalize_name, resolve_unit_alias_name,
};
use crate::shim::{self, ExitStatus};
use crate::supervisor::{
    SubreaperEvent, clear_spinner_line, console_print, create_unit_notify_socket,
    draw_spinner_frame, log_fail, log_ok, log_warn, spawn_aux, spawn_service_main,
    subreaper_drain_events, subreaper_kill_all, subreaper_kill_main, subreaper_query_pids,
    subreaper_quit_when_idle,
};
use crate::unit::{
    ExecPhase, KillMode, LoadState, PathWatchKind, RestartPolicy, SocketListenSpec, UnitKind,
    UnitRt, UnitSpec, UnitState, UnitType, load_unit_with_dropins, parse_cmd,
};

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Debug)]
struct CalendarField {
    any: bool,
    ranges: Vec<(i32, i32, i32)>,
    last_ranges: Vec<(i32, i32, i32)>,
}

impl CalendarField {
    fn matches(&self, value: i32) -> bool {
        self.any || self.ranges.iter().any(|(lo, hi, step)| value >= *lo && value <= *hi && (value - *lo) % *step == 0)
    }
    fn max_value(&self) -> Option<i32> {
        if self.any { None } else { self.ranges.iter().map(|(_, hi, _)| *hi).max() }
    }

    fn first_match(&self, min: i32, max: i32) -> Option<i32> {
        if self.any { return Some(min); }
        let mut result = None;
        for (lo, hi, step) in &self.ranges {
            let start = min.max(*lo);
            if start > *hi || start > max { continue; }
            let offset = (start - *lo).rem_euclid(*step);
            let value = if offset == 0 { start } else { start + (*step - offset) };
            if value <= (*hi).min(max) && result.map_or(true, |v| value < v) { result = Some(value); }
        }
        result
    }

    fn matches_day(&self, day: i32, month_days: i32) -> bool {
        self.matches(day) || self.last_ranges.iter().any(|(start, end, step)| {
            let offset = month_days - day;
            offset <= *start && offset >= *end && (*start - offset) % *step == 0
        })
    }
}

struct CalendarExpr {
    weekday: CalendarField,
    year: CalendarField,
    month: CalendarField,
    day: CalendarField,
    hour: CalendarField,
    minute: CalendarField,
    second: CalendarField,
    timezone: Option<String>,
}

fn calendar_named_value(s: &str, names: &[&str]) -> Option<i32> {
    names.iter().position(|name| name.eq_ignore_ascii_case(s)).map(|i| i as i32)
}

fn parse_calendar_value(s: &str, kind: usize) -> Option<i32> {
    if kind == 3 {
        let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
        let mut whole = whole.parse::<i32>().ok()?;
        if !fraction.is_empty() && !fraction.chars().all(|c| c.is_ascii_digit()) { return None; }
        let mut frac = fraction.to_string();
        if frac.len() > 6 {
            let round_up = frac.as_bytes()[6] >= b'5';
            frac.truncate(6);
            if round_up {
                let rounded = frac.parse::<i32>().ok()?.saturating_add(1);
                frac = format!("{:06}", rounded);
                if rounded >= 1_000_000 { whole += 1; frac = "000000".to_string(); }
            }
        }
        while frac.len() < 6 { frac.push('0'); }
        let micros = if frac.is_empty() { 0 } else { frac.parse::<i32>().ok()? };
        return Some(whole * 1_000_000 + micros);
    }
    if let Ok(v) = s.parse::<i32>() { return Some(v); }
    match kind {
        1 => calendar_named_value(s, &["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"])
            .or_else(|| calendar_named_value(s, &["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"]))
            .map(|v| v + 1),
        2 => calendar_named_value(s, &["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"])
            .or_else(|| calendar_named_value(s, &["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"])),
        _ => None,
    }
}

fn parse_calendar_field(s: &str, kind: usize, min: i32, max: i32) -> Option<CalendarField> {
    if s == "*" { return Some(CalendarField { any: true, ranges: Vec::new(), last_ranges: Vec::new() }); }
    let mut ranges = Vec::new();
    let mut last_ranges = Vec::new();
    for item in s.split(',') {
        if item.is_empty() { return None; }
        let (range, step) = if let Some((r, n)) = item.split_once('/') {
            let step = if kind == 3 { parse_calendar_value(n, kind)? } else { n.parse::<i32>().ok()? };
            (r, step)
        } else { (item, 1) };
        if step <= 0 { return None; }
        if kind == 4 && range.starts_with('~') {
            let (start, end) = if let Some((a, b)) = range.split_once("..") {
                let a = a.strip_prefix('~')?.parse::<i32>().ok()?;
                let b = b.strip_prefix('~')?.parse::<i32>().ok()?;
                (a, b)
            } else {
                let n = range[1..].parse::<i32>().ok()?;
                if item.contains('/') { (n, 1) } else { (n, n) }
            };
            if start < 1 || start > 31 || end < 1 || end > 31 { return None; }
            let start_offset = start - 1;
            let end_offset = end - 1;
            last_ranges.push((start_offset.max(end_offset), start_offset.min(end_offset), step));
            continue;
        }
        let (lo, hi) = if range == "*" { (min, max) }
            else if let Some((a, b)) = range.split_once("..") {
                (parse_calendar_value(a, kind)?, parse_calendar_value(b, kind)?)
            } else {
                let v = parse_calendar_value(range, kind)?;
                if item.contains('/') { (v, max) } else { (v, v) }
            };
        if lo < min || hi > max { return None; }
        if lo > hi {
            if kind != 2 { return None; }
            let distance = (hi - lo).rem_euclid(7);
            for d in (0..=distance).step_by(step as usize) {
                let v = (lo + d) % 7;
                ranges.push((v, v, 1));
            }
        } else {
            ranges.push((lo, hi, step));
        }
    }
    Some(CalendarField { any: false, ranges, last_ranges })
}

fn parse_calendar_expr(raw: &str) -> Option<CalendarExpr> {
    let mut words: Vec<String> = raw.split_whitespace().map(|s| s.trim_end_matches(',').to_string()).collect();
    if words.is_empty() { return None; }
    let timezone = words.last().cloned().and_then(|last| {
        let alpha_only = last.chars().all(|c| c.is_ascii_alphabetic() || c == '_' || c == '-');
        let is_weekday = parse_calendar_field(&last, 2, 0, 6).is_some();
        if last.eq_ignore_ascii_case("UTC") || last.eq_ignore_ascii_case("GMT") || (last.contains('/') && !last.contains(':')) || (alpha_only && !is_weekday && words.len() >= 2) {
            words.pop();
            Some(last)
        } else { None }
    });
    let core = normalize_calendar_expr(&words.join(" "));
    words = core.split_whitespace().map(str::to_string).collect();
    if words.is_empty() { return None; }

    let mut weekday = parse_calendar_field("*", 2, 0, 6)?;
    if words.first().is_some_and(|first| first.chars().any(|c| c.is_ascii_alphabetic()) && parse_calendar_field(first, 2, 0, 6).is_some()) {
        weekday = parse_calendar_field(&words.remove(0), 2, 0, 6)?;
    }
    let mut date = "*-*-*".to_string();
    let mut time = "00:00:00".to_string();
    let word_count = words.len();
    let mut saw_date = false;
    let mut saw_time = false;
    for word in words {
        if word.contains('T') || word.contains('t') {
            let (d, t) = word.split_once('T').or_else(|| word.split_once('t'))?;
            if saw_date || saw_time { return None; }
            date = d.to_string(); time = t.to_string();
            saw_date = true; saw_time = true;
        } else if word.contains(':') {
            if saw_time { return None; }
            time = word;
            saw_time = true;
        } else if word.contains('-') || word.contains('~') {
            if saw_date { return None; }
            date = word;
            saw_date = true;
        } else if word_count == 1 && (word == "*" || word.starts_with('~') || word.parse::<i32>().is_ok() || word.contains("..")) {
            // A bare component is a day of month, except a four-digit year.
            if let Ok(value) = word.parse::<i32>() {
                date = if value > 31 { format!("{}-*-*", word) } else { word };
            } else { date = word; }
        } else {
            return None;
        }
    }

    let date = if date.starts_with('~') {
        format!("*-*-{}", date)
    } else if date.contains('~') {
        let first = date.find('-')?;
        let (year, rest) = date.split_at(first);
        let rest = &rest[1..];
        let second = rest.find('~')?;
        format!("{}-{}-~{}", year, &rest[..second], &rest[second + 1..])
    } else { date };
    let raw_date_parts: Vec<&str> = date.split('-').collect();
    let date_parts: (String, String, String) = match raw_date_parts.as_slice() {
        [year, month, day] => {
            let year = if year.len() == 2 && year.chars().all(|c| c.is_ascii_digit()) {
                (2000 + year.parse::<i32>().ok()?).to_string()
            } else { (*year).to_string() };
            (year, (*month).to_string(), (*day).to_string())
        }
        [first, second] if *first == "*" => ("*".into(), "*".into(), (*second).to_string()),
        [first, second] if first.len() == 4 && first.chars().all(|c| c.is_ascii_digit()) => ((*first).to_string(), (*second).to_string(), "*".into()),
        [month, day] => ("*".into(), (*month).to_string(), (*day).to_string()),
        [day] => ("*".into(), "*".into(), (*day).to_string()),
        _ => return None,
    };

    let time_parts: Vec<&str> = time.split(':').collect();
    if !(time_parts.len() == 2 || time_parts.len() == 3) { return None; }
    Some(CalendarExpr {
        weekday,
        year: parse_calendar_field(&date_parts.0, 0, 1970, 9999)?,
        month: parse_calendar_field(&date_parts.1, 1, 1, 12)?,
        day: parse_calendar_field(&date_parts.2, 4, 1, 31)?,
        hour: parse_calendar_field(time_parts[0], 0, 0, 23)?,
        minute: parse_calendar_field(time_parts[1], 0, 0, 59)?,
        second: parse_calendar_field(time_parts.get(2).copied().unwrap_or("0"), 3, 0, 59_999_999)?,
        timezone,
    })
}

fn normalize_calendar_expr(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "minutely" => "*-*-* *:*:00".to_string(),
        "hourly" => "*-*-* *:00:00".to_string(),
        "daily" | "midnight" => "*-*-* 00:00:00".to_string(),
        "weekly" => "Mon *-*-* 00:00:00".to_string(),
        "monthly" => "*-*-01 00:00:00".to_string(),
        "quarterly" => "*-01,04,07,10-01 00:00:00".to_string(),
        "semiannually" => "*-01,07-01 00:00:00".to_string(),
        "yearly" | "annually" => "*-01-01 00:00:00".to_string(),
        _ => trimmed.to_string(),
    }
}

pub fn calendar_expr_is_valid(expr: &str) -> bool {
    parse_calendar_expr(&normalize_calendar_expr(expr)).is_some()
}

fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn weekday(year: i32, month: i32, day: i32) -> i32 {
    const OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    (y + y / 4 - y / 100 + y / 400 + OFFSETS[(month - 1) as usize] + day) % 7
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootMode {
    Normal,
    Maintenance {
        service: String,
        pending_target: String,
        in_shell: bool,
        continuing_to_default: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownPhase {
    None,
    StoppingServices,
    Unmounting,
    Done,
}

pub struct Manager {
    pub kq: i32,
    pub units: BTreeMap<String, UnitRt>,
    /// Alias map: alias name -> canonical unit name (e.g. `default.target` -> `multi-user.target`).
    pub aliases: HashMap<String, String>,
    pub ctl_listener: Option<UnixListener>,
    pub ctl_fd: Option<i32>,
    pub ctl_run_dev: Option<u64>,
    pub console_pty_fd: Option<i32>,
    pub boot_mode: BootMode,
    next_timer_id: usize,
    restart_timers: HashMap<usize, String>,
    stop_timers: HashMap<usize, String>,
    start_timers: HashMap<usize, String>,
    idle_timers: HashMap<usize, String>,
    trigger_timers: HashMap<usize, (String, TimerTrigger)>,
    watchdog_timers: HashMap<usize, String>,
    subreaper_fd_map: HashMap<i32, String>,
    subreaper_pd_map: HashMap<i32, String>,
    notify_fd_map: HashMap<i32, String>,
    socket_fd_map: HashMap<i32, String>,
    vnode_fd_map: HashMap<i32, String>,
    spinner_timer_id: Option<usize>,
    spinner_frame: usize,
    pub shutdown_mode: Option<i32>,
    shutdown_phase: ShutdownPhase,
    shutdown_timer_id: Option<usize>,
    /// Retained units for an isolate request while the old foreground service
    /// session is still shutting down.
    pending_isolate: Option<HashSet<String>>,
    pub default_target: String,
}

#[derive(Clone)]
enum TimerTrigger {
    OneShotUs(i64),
    RepeatingUs(i64),
    Calendar(String),
}

impl Manager {
    pub fn new(kq: i32, boot_mode: BootMode) -> Self {
        Manager {
            kq,
            units: BTreeMap::new(),
            aliases: HashMap::new(),
            ctl_listener: None,
            ctl_fd: None,
            ctl_run_dev: None,
            console_pty_fd: None,
            boot_mode,
            next_timer_id: 1,
            restart_timers: HashMap::new(),
            stop_timers: HashMap::new(),
            start_timers: HashMap::new(),
            idle_timers: HashMap::new(),
            trigger_timers: HashMap::new(),
            watchdog_timers: HashMap::new(),
            subreaper_fd_map: HashMap::new(),
            subreaper_pd_map: HashMap::new(),
            notify_fd_map: HashMap::new(),
            socket_fd_map: HashMap::new(),
            vnode_fd_map: HashMap::new(),
            spinner_timer_id: None,
            spinner_frame: 0,
            shutdown_mode: None,
            shutdown_phase: ShutdownPhase::None,
            shutdown_timer_id: None,
            pending_isolate: None,
            default_target: get_default_target_name(),
        }
    }

    pub fn alloc_timer(&mut self, ms: i64) -> usize {
        let id = self.next_timer_id;
        self.next_timer_id += 1;
        let _ = shim::kq_add_timer_ms(self.kq, id, ms.max(0));
        id
    }

    pub fn alloc_timer_us(&mut self, us: i64, periodic: bool) -> usize {
        let id = self.next_timer_id;
        self.next_timer_id += 1;
        let _ = shim::kq_add_timer_us(self.kq, id, us.max(1), periodic);
        id
    }

    fn alloc_calendar_timer(&mut self, expr: &str) -> Option<usize> {
        let epoch_us = Self::calendar_next_epoch(expr)?;
        let id = self.next_timer_id;
        self.next_timer_id += 1;
        if shim::kq_add_realtime_timer_us(self.kq, id, epoch_us) == 0 { Some(id) } else { None }
    }

    fn add_timer_trigger(&mut self, name: &str, trigger: TimerTrigger) -> bool {
        let id = match &trigger {
            TimerTrigger::OneShotUs(us) | TimerTrigger::RepeatingUs(us) => {
                self.alloc_timer_us(*us, false)
            }
            TimerTrigger::Calendar(expr) => match self.alloc_calendar_timer(expr) {
                Some(id) => id,
                None => return false,
            },
        };
        self.trigger_timers.insert(id, (name.to_string(), trigger));
        if let Some(rt) = self.units.get_mut(name) { rt.trigger_timer_ids.push(id); }
        true
    }

    pub fn cancel_timer(&mut self, id: Option<usize>) {
        if let Some(tid) = id {
            let _ = shim::kq_del_timer(self.kq, tid);
            self.restart_timers.remove(&tid);
            self.stop_timers.remove(&tid);
            self.start_timers.remove(&tid);
            self.trigger_timers.remove(&tid);
            self.watchdog_timers.remove(&tid);
        }
    }

    /// Start or stop the systemd-style `[ ***  ]` spinner timer depending on
    /// whether any job is currently activating or stopping.
    pub fn update_spinner(&mut self) {
        self.update_spinner_inner(false);
    }

    fn update_spinner_inner(&mut self, draw_now: bool) {
        let in_maintenance_shell = matches!(
            self.boot_mode,
            BootMode::Maintenance { in_shell: true, .. }
        );
        let active_job = if in_maintenance_shell || self.shutdown_mode.is_some() {
            None
        } else {
            self.units
                .values()
                .find(|rt| matches!(rt.state, UnitState::Activating | UnitState::Stopping))
                .map(|rt| {
                    let verb = if rt.state == UnitState::Stopping {
                        "Stopping"
                    } else {
                        "Starting"
                    };
                    let elapsed = rt
                        .phase_started_at
                        .map_or(0, |t| t.elapsed().as_secs());
                    let timeout = if rt.state == UnitState::Stopping {
                        (rt.spec.timeout_stop_ms.max(0) / 1000) as u64
                    } else {
                        (rt.spec.timeout_start_ms.max(0) / 1000) as u64
                    };
                    (verb, rt.spec.description.clone(), elapsed, timeout)
                })
        };

        if let Some((verb, desc, elapsed, timeout)) = active_job {
            if draw_now {
                draw_spinner_frame(self.spinner_frame, verb, &desc, elapsed, timeout);
            }
            if self.spinner_timer_id.is_none() {
                let tid = self.alloc_timer(120);
                self.spinner_timer_id = Some(tid);
            }
        } else {
            if let Some(tid) = self.spinner_timer_id.take() {
                let _ = shim::kq_del_timer(self.kq, tid);
            }
            clear_spinner_line();
            self.spinner_frame = 0;
        }
    }

    fn tick_spinner(&mut self) {
        self.spinner_timer_id = None;
        self.update_spinner_inner(true);
        self.spinner_frame = self.spinner_frame.wrapping_add(1);
    }

    /// Resolve a unit name through alias chains (`default.target` -> `multi-user.target`).
    pub fn resolve_alias(&self, name: &str) -> String {
        let mut cur = normalize_name(name);
        for _ in 0..8 {
            if let Some(next) = self.aliases.get(&cur) {
                if next == &cur {
                    break;
                }
                cur = next.clone();
            } else {
                break;
            }
        }
        cur
    }

    /// Ensure the early runtime filesystems exist: `/run` as tmpfs, `/dev/fd`
    /// as fdescfs, and the initd log directory.
    pub fn ensure_runtime_dir(&self) {
        let root_dev = shim::path_dev("/");
        let run_dev = shim::path_dev("/run");
        let needs_mount = match (root_dev, run_dev) {
            (Some(r), Some(d)) => r == d,
            (_, None) => true,
            _ => false,
        };
        if needs_mount {
            let _ = fs::create_dir_all("/run");
            if let Err(e) = shim::mount_tmpfs("/run", "0755") {
                log_warn(&format!("Failed to mount tmpfs on /run: {}", e));
            }
        }

        // Make sure devfs is present before mounting fdescfs on its /dev/fd
        // mountpoint. The kernel normally mounts devfs, but do not depend on it.
        let root_dev = shim::path_dev("/");
        let dev_dev = shim::path_dev("/dev");
        let needs_devfs = match (root_dev, dev_dev) {
            (Some(r), Some(d)) => r == d,
            (_, None) => true,
            _ => false,
        };
        if needs_devfs {
            let _ = fs::create_dir_all("/dev");
            if let Err(e) = shim::mount_devfs("/dev") {
                log_warn(&format!("Failed to mount devfs on /dev: {}", e));
            }
        }

        // makepkg and several build tools expect /dev/fd to expose the
        // process file descriptors. Mount it early, alongside /run.
        let dev_dev = shim::path_dev("/dev");
        let fd_dev = shim::path_dev("/dev/fd");
        let needs_fdescfs = match (dev_dev, fd_dev) {
            (Some(d), Some(fd)) => d == fd,
            (_, None) => true,
            _ => false,
        };
        if needs_fdescfs {
            let _ = fs::create_dir_all("/dev/fd");
            if let Err(e) = shim::mount_fdescfs("/dev/fd") {
                log_warn(&format!("Failed to mount fdescfs on /dev/fd: {}", e));
            }
        }
        let _ = fs::create_dir_all(LOG_DIR);
    }

    pub fn enable_console_suppression(&mut self) {
        if self.console_pty_fd.is_some() {
            return;
        }
        if let Some(fd) = shim::capture_console() {
            let _ = shim::kq_add_fd(self.kq, fd);
            self.console_pty_fd = Some(fd);
        }
    }

    pub fn disable_console_suppression(&mut self) {
        if let Some(fd) = self.console_pty_fd.take() {
            let _ = shim::kq_del_fd(self.kq, fd);
            shim::close_fd(fd);
        }
        shim::release_console();
    }

    fn update_console_tty_exclusions(&self) {
        if self.shutdown_mode.is_some() {
            shim::set_console_tty_exclusions("");
            return;
        }

        let mut names: Vec<String> = Vec::new();
        for rt in self.units.values() {
            if rt.spec.kind != UnitKind::Service
                || !(rt.state.is_active() || rt.state.is_transitioning())
            {
                continue;
            }
            // /dev/console may fan out to a tty that cannot be mapped back to
            // its ttyu/ttyv device. Keep initd's status output off all login
            // consoles while a foreground emergency or rescue shell owns them.
            if rt.spec.name == EMERGENCY_SERVICE_NAME || rt.spec.name == RESCUE_SERVICE_NAME {
                names.push("*".to_owned());
                break;
            }
            if rt.spec.std_in_tty || rt.spec.tty_path.is_some() {
                let path = rt.spec.tty_path.as_deref().unwrap_or("/dev/console");
                let tty = path.strip_prefix("/dev/").unwrap_or(path);
                if !tty.is_empty() && !names.iter().any(|known| known == tty) {
                    names.push(tty.to_owned());
                }
            }
        }
        shim::set_console_tty_exclusions(&names.join(","));
    }

    pub fn drain_console_pty(&mut self) {
        let Some(fd) = self.console_pty_fd else { return };
        let mut f = unsafe { fs::File::from_raw_fd(fd) };
        let mut buf = [0u8; 4096];
        let mut eof = false;
        loop {
            match f.read(&mut buf) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    eof = true;
                    break;
                }
            }
        }
        let _ = f.into_raw_fd();
        if eof {
            self.disable_console_suppression();
        }
    }

    pub fn ensure_unit_loaded(&mut self, name: &str) -> bool {
        let norm = self.resolve_alias(name);
        if norm.is_empty() {
            return false;
        }
        if self.units.contains_key(&norm) {
            return true;
        }
        let Some((path, inst, masked)) = find_unit_src(&norm) else {
            if norm.ends_with(".target") {
                self.units.insert(
                    norm.clone(),
                    UnitRt::new(UnitSpec::new(norm, "builtin".to_string())),
                );
                return true;
            }
            return false;
        };
        if masked {
            self.units.insert(
                norm.clone(),
                UnitRt::new(UnitSpec::masked(norm, path.to_string_lossy().into_owned())),
            );
            return true;
        }
        let Some(spec) = load_unit_with_dropins(&norm, &path, &inst) else {
            return false;
        };
        for a in &spec.aliases {
            if a != &norm {
                self.aliases.insert(a.clone(), norm.clone());
            }
        }
        self.units.insert(norm, UnitRt::new(spec));
        true
    }

    fn synthesize_emergency_units(&mut self) {
        let ensure_target = |units: &mut BTreeMap<String, UnitRt>,
                             name: &str,
                             desc: &str,
                             requires: &[&str],
                             wants: &[&str],
                             after: &[&str],
                             allow_isolate: bool,
                             refuse_manual_start: bool| {
            if !units.contains_key(name) {
                let mut tgt = UnitSpec::new(name.to_string(), "builtin".to_string());
                tgt.description = desc.to_string();
                tgt.default_dependencies = false;
                tgt.requires.extend(requires.iter().map(|s| (*s).to_string()));
                tgt.wants.extend(wants.iter().map(|s| (*s).to_string()));
                tgt.after.extend(after.iter().map(|s| (*s).to_string()));
                tgt.allow_isolate = allow_isolate;
                tgt.refuse_manual_start = refuse_manual_start;
                units.insert(name.to_string(), UnitRt::new(tgt));
            }
        };

        ensure_target(
            &mut self.units,
            LOCAL_FS_PRE_TARGET_NAME,
            "Preparation for Local File Systems",
            &[],
            &[],
            &[],
            false,
            true,
        );
        ensure_target(
            &mut self.units,
            LOCAL_FS_TARGET_NAME,
            "Local File Systems",
            &[],
            &[],
            &[LOCAL_FS_PRE_TARGET_NAME],
            false,
            false,
        );
        ensure_target(
            &mut self.units,
            SWAP_TARGET_NAME,
            "Swaps",
            &[],
            &[],
            &[],
            false,
            false,
        );
        ensure_target(
            &mut self.units,
            SYSINIT_TARGET_NAME,
            "System Initialization",
            &[],
            &[LOCAL_FS_TARGET_NAME, SWAP_TARGET_NAME],
            &[LOCAL_FS_TARGET_NAME, SWAP_TARGET_NAME],
            false,
            false,
        );
        ensure_target(
            &mut self.units,
            SHUTDOWN_TARGET_NAME,
            "System Shutdown",
            &[],
            &[],
            &[],
            false,
            true,
        );
        ensure_target(
            &mut self.units,
            UMOUNT_TARGET_NAME,
            "Unmount All Filesystems",
            &[],
            &[],
            &[],
            false,
            true,
        );
        ensure_target(
            &mut self.units,
            FINAL_TARGET_NAME,
            "Late Shutdown Services",
            &[],
            &[],
            &[SHUTDOWN_TARGET_NAME, UMOUNT_TARGET_NAME],
            false,
            true,
        );
        ensure_target(
            &mut self.units,
            REBOOT_TARGET_NAME,
            "System Reboot",
            &["magnum-reboot.service"],
            &[],
            &["magnum-reboot.service"],
            true,
            false,
        );
        ensure_target(
            &mut self.units,
            POWEROFF_TARGET_NAME,
            "System Power Off",
            &["magnum-poweroff.service"],
            &[],
            &["magnum-poweroff.service"],
            true,
            false,
        );
        ensure_target(
            &mut self.units,
            HALT_TARGET_NAME,
            "System Halt",
            &["magnum-halt.service"],
            &[],
            &["magnum-halt.service"],
            true,
            false,
        );

        if !self.units.contains_key(EMERGENCY_TARGET_NAME) {
            let mut tgt = UnitSpec::new(EMERGENCY_TARGET_NAME.to_string(), "builtin".to_string());
            tgt.description = "Emergency Mode".to_string();
            tgt.default_dependencies = false;
            tgt.requires.push(EMERGENCY_SERVICE_NAME.to_string());
            tgt.after.push(EMERGENCY_SERVICE_NAME.to_string());
            tgt.allow_isolate = true;
            self.units.insert(EMERGENCY_TARGET_NAME.to_string(), UnitRt::new(tgt));
        }
        if !self.units.contains_key(EMERGENCY_SERVICE_NAME) {
            let mut svc = UnitSpec::new(EMERGENCY_SERVICE_NAME.to_string(), "builtin".to_string());
            svc.description = "Emergency Shell".to_string();
            svc.default_dependencies = false;
            svc.unit_type = UnitType::Exec;
            svc.conflicts.push(SHUTDOWN_TARGET_NAME.to_string());
            svc.conflicts.push(RESCUE_SERVICE_NAME.to_string());
            svc.before.push(SHUTDOWN_TARGET_NAME.to_string());
            svc.before.push(RESCUE_SERVICE_NAME.to_string());
            svc.env.push(("HOME".to_string(), "/root".to_string()));
            svc.env.push(("TERM".to_string(), "xterm".to_string()));
            svc.env.push(("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string()));
            svc.working_dir = Some("/root".to_string());
            if let Some(cmd) = parse_cmd("-/usr/lib/magnum-initd/sulogin-shell emergency") {
                svc.exec_start.push(cmd);
            }
            self.units.insert(EMERGENCY_SERVICE_NAME.to_string(), UnitRt::new(svc));
        } else if let Some(tr) = self.units.get_mut(EMERGENCY_TARGET_NAME) {
            if !tr.spec.requires.contains(&EMERGENCY_SERVICE_NAME.to_string())
                && !tr.spec.wants.contains(&EMERGENCY_SERVICE_NAME.to_string())
            {
                tr.spec.requires.push(EMERGENCY_SERVICE_NAME.to_string());
            }
        }

        if !self.units.contains_key(RESCUE_TARGET_NAME) {
            let mut tgt = UnitSpec::new(RESCUE_TARGET_NAME.to_string(), "builtin".to_string());
            tgt.description = "Rescue Mode".to_string();
            tgt.default_dependencies = false;
            tgt.requires.push(SYSINIT_TARGET_NAME.to_string());
            tgt.requires.push(RESCUE_SERVICE_NAME.to_string());
            tgt.after.push(SYSINIT_TARGET_NAME.to_string());
            tgt.after.push(RESCUE_SERVICE_NAME.to_string());
            tgt.allow_isolate = true;
            self.units.insert(RESCUE_TARGET_NAME.to_string(), UnitRt::new(tgt));
        }
        if !self.units.contains_key(RESCUE_SERVICE_NAME) {
            let mut svc = UnitSpec::new(RESCUE_SERVICE_NAME.to_string(), "builtin".to_string());
            svc.description = "Rescue Shell".to_string();
            svc.default_dependencies = false;
            svc.unit_type = UnitType::Exec;
            svc.conflicts.push(SHUTDOWN_TARGET_NAME.to_string());
            svc.after.push(SYSINIT_TARGET_NAME.to_string());
            svc.before.push(SHUTDOWN_TARGET_NAME.to_string());
            svc.env.push(("HOME".to_string(), "/root".to_string()));
            svc.env.push(("TERM".to_string(), "xterm".to_string()));
            svc.env.push(("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string()));
            svc.working_dir = Some("/root".to_string());
            if let Some(cmd) = parse_cmd("-/usr/lib/magnum-initd/sulogin-shell rescue") {
                svc.exec_start.push(cmd);
            }
            self.units.insert(RESCUE_SERVICE_NAME.to_string(), UnitRt::new(svc));
        }
    }

    /// Scan `UNIT_DIRS`, resolve symlink aliases (`default.target -> multi-user.target`)
    /// without creating duplicate unit entries, and safely refresh on `daemon-reload`.
    pub fn load_all_units(&mut self) {
        self.default_target = get_default_target_name();

        let mut new_aliases: HashMap<String, String> = HashMap::new();
        let mut discovered: HashSet<String> = HashSet::new();
        let mut seen_names: HashSet<String> = HashSet::new();

        for dir in UNIT_DIRS {
            let Ok(entries) = fs::read_dir(dir) else { continue };
            for ent in entries.flatten() {
                let p = ent.path();
                let Some(n) = p.file_name().and_then(|s| s.to_str()) else { continue };
                if !is_supported_unit_file(n) || is_template_file(n) {
                    continue;
                }
                if !seen_names.insert(n.to_string()) {
                    // Higher-precedence directory already defined this unit name.
                    continue;
                }
                if let Some(target_name) = resolve_unit_alias_name(&p) {
                    new_aliases.insert(n.to_string(), target_name);
                    continue;
                }
                if p.is_file() || crate::protocol::is_masked_path(&p) {
                    discovered.insert(n.to_string());
                }
            }
        }

        // Always keep default.target aliased to the resolved default target.
        if self.default_target != DEFAULT_TARGET_NAME {
            new_aliases.insert(DEFAULT_TARGET_NAME.to_string(), self.default_target.clone());
        }

        // Gather *.wants/* and *.requires/* links from all unit directories.
        let mut wants_edges: Vec<(String, String)> = Vec::new();
        let mut requires_edges: Vec<(String, String)> = Vec::new();
        for dir in UNIT_DIRS {
            let Ok(entries) = fs::read_dir(dir) else { continue };
            for ent in entries.flatten() {
                let p = ent.path();
                if !p.is_dir() {
                    continue;
                }
                let Some(dname) = p.file_name().and_then(|s| s.to_str()) else { continue };
                let (is_wants, is_req, tgt_raw) = if let Some(t) = dname.strip_suffix(".wants") {
                    (true, false, t)
                } else if let Some(t) = dname.strip_suffix(".requires") {
                    (false, true, t)
                } else {
                    continue;
                };
                if let Ok(sub) = fs::read_dir(&p) {
                    for se in sub.flatten() {
                        if let Some(wn) = se.file_name().to_str() {
                            if is_wants {
                                wants_edges.push((normalize_name(tgt_raw), normalize_name(wn)));
                            } else if is_req {
                                requires_edges.push((normalize_name(tgt_raw), normalize_name(wn)));
                            }
                        }
                    }
                }
            }
        }

        // Load or reload every discovered canonical unit, preserving live runtime state.
        let mut loaded_specs: BTreeMap<String, UnitSpec> = BTreeMap::new();
        for name in &discovered {
            let Some((path, inst, masked)) = find_unit_src(name) else { continue };
            let spec = if masked {
                UnitSpec::masked(name.clone(), path.to_string_lossy().into_owned())
            } else if let Some(s) = load_unit_with_dropins(name, &path, &inst) {
                s
            } else {
                continue;
            };
            for a in &spec.aliases {
                if a != name {
                    new_aliases.insert(a.clone(), name.clone());
                }
            }
            loaded_specs.insert(name.clone(), spec);
        }

        // Collect all targets/units referenced by .wants / .requires (including template instances).
        for (tgt, wanted) in wants_edges.iter().chain(requires_edges.iter()) {
            let ct = resolve_in_map(&new_aliases, tgt);
            let cw = resolve_in_map(&new_aliases, wanted);
            if !loaded_specs.contains_key(&ct) && ct.ends_with(".target") {
                loaded_specs.insert(ct.clone(), UnitSpec::new(ct, "builtin".to_string()));
            }
            if !loaded_specs.contains_key(&cw) {
                if let Some((path, inst, masked)) = find_unit_src(&cw) {
                    let spec = if masked {
                        UnitSpec::masked(cw.clone(), path.to_string_lossy().into_owned())
                    } else if let Some(s) = load_unit_with_dropins(&cw, &path, &inst) {
                        s
                    } else {
                        continue;
                    };
                    for a in &spec.aliases {
                        if a != &cw {
                            new_aliases.insert(a.clone(), cw.clone());
                        }
                    }
                    loaded_specs.insert(cw, spec);
                }
            }
        }

        // Merge wants/requires edges from symlink directories.
        for (tgt, wanted) in wants_edges {
            let ct = resolve_in_map(&new_aliases, &tgt);
            let cw = resolve_in_map(&new_aliases, &wanted);
            if let Some(spec) = loaded_specs.get_mut(&ct) {
                if !spec.wants.contains(&cw) {
                    spec.wants.push(cw);
                }
            }
        }
        for (tgt, req) in requires_edges {
            let ct = resolve_in_map(&new_aliases, &tgt);
            let cr = resolve_in_map(&new_aliases, &req);
            if let Some(spec) = loaded_specs.get_mut(&ct) {
                if !spec.requires.contains(&cr) {
                    spec.requires.push(cr);
                }
            }
        }

        // Apply systemd DefaultDependencies=yes: implicit Conflicts=/Before=shutdown.target.
        for (name, spec) in &mut loaded_specs {
            if spec.default_dependencies && name != SHUTDOWN_TARGET_NAME {
                if !spec.conflicts.iter().any(|c| resolve_in_map(&new_aliases, c) == SHUTDOWN_TARGET_NAME) {
                    spec.conflicts.push(SHUTDOWN_TARGET_NAME.to_string());
                }
                if !spec.before.iter().any(|b| resolve_in_map(&new_aliases, b) == SHUTDOWN_TARGET_NAME) {
                    spec.before.push(SHUTDOWN_TARGET_NAME.to_string());
                }
            }
        }

        // Normalize Before= into the target unit's After=.
        let before_edges: Vec<(String, String)> = loaded_specs
            .iter()
            .flat_map(|(n, spec)| {
                spec.before
                    .iter()
                    .map(|b| (n.clone(), resolve_in_map(&new_aliases, b)))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (a, b) in before_edges {
            if let Some(spec_b) = loaded_specs.get_mut(&b) {
                if !spec_b.after.contains(&a) {
                    spec_b.after.push(a);
                }
            }
        }

        // Apply reloaded specs while preserving live state of active/transitioning units.
        self.aliases = new_aliases;
        let fresh_names: HashSet<String> = loaded_specs.keys().cloned().collect();
        for (name, spec) in loaded_specs {
            if let Some(rt) = self.units.get_mut(&name) {
                rt.spec = spec;
            } else {
                self.units.insert(name, UnitRt::new(spec));
            }
        }

        // Prune removed units that are completely inactive (keep builtin emergency units if active/needed).
        self.units.retain(|name, rt| {
            fresh_names.contains(name)
                || rt.state.is_active()
                || rt.state.is_transitioning()
                || rt.has_live_process()
                || rt.spec.source_path == "builtin"
        });

        self.synthesize_emergency_units();
    }

    pub fn try_bind_ctl(&mut self) {
        let cur_dev = shim::path_dev("/run");
        if self.ctl_listener.is_some() {
            // Rebind automatically if an early unit mounted a new filesystem over /run.
            if cur_dev.is_some() && cur_dev != self.ctl_run_dev && Path::new(SOCK_PATH).exists() == false {
                if let Some(old_fd) = self.ctl_fd.take() {
                    let _ = shim::kq_del_fd(self.kq, old_fd);
                }
                self.ctl_listener = None;
            } else {
                return;
            }
        }
        let _ = fs::create_dir_all(LOG_DIR);
        let _ = fs::remove_file(SOCK_PATH);
        let Ok(listener) = UnixListener::bind(SOCK_PATH) else { return };
        let _ = fs::set_permissions(SOCK_PATH, fs::Permissions::from_mode(0o666));
        let _ = listener.set_nonblocking(true);
        let fd = listener.as_raw_fd();
        let _ = shim::set_cloexec(fd);
        let _ = shim::kq_add_fd(self.kq, fd);
        self.ctl_fd = Some(fd);
        self.ctl_listener = Some(listener);
        self.ctl_run_dev = cur_dev;
    }

    pub fn queue_start_recursive(&mut self, name: &str, seen: &mut HashSet<String>) -> Result<(), String> {
        let norm = self.resolve_alias(name);
        if !seen.insert(norm.clone()) {
            return Ok(());
        }
        if !self.ensure_unit_loaded(&norm) {
            return Err(format!("Unit {} not found.", norm));
        }

        let (load_state, wants, reqs, binds, already_ok) = {
            let rt = &self.units[&norm];
            (
                rt.spec.load_state.clone(),
                rt.spec.wants.clone(),
                rt.spec.requires.clone(),
                rt.spec.binds_to.clone(),
                rt.state.is_active() || rt.state == UnitState::Activating,
            )
        };

        match load_state {
            LoadState::Masked => return Err(format!("Unit {} is masked.", norm)),
            LoadState::Error(msg) => return Err(msg),
            LoadState::NotFound => return Err(format!("Unit {} not found.", norm)),
            LoadState::Loaded => {}
        }

        if !already_ok {
            if let Some(rt) = self.units.get_mut(&norm) {
                rt.want_start = true;
                rt.satisfied = false;
                rt.pending_stop_fail = false;
            }
        }

        for d in wants {
            let _ = self.queue_start_recursive(&d, seen);
        }
        for d in reqs.into_iter().chain(binds.into_iter()) {
            if let Err(e) = self.queue_start_recursive(&d, seen) {
                log_fail(&format!("Required dependency {} for {}: {}", d, norm, e));
            }
        }
        Ok(())
    }

    pub fn check_manual_start_allowed(&mut self, name: &str) -> Result<(), String> {
        let norm = self.resolve_alias(name);
        if !self.ensure_unit_loaded(&norm) {
            return Err(format!("Unit {} not found.", norm));
        }
        if self.units.get(&norm).map_or(false, |rt| rt.spec.refuse_manual_start) {
            return Err(format!("Operation refused, unit {} may be requested by dependency only (it is configured to refuse manual start/stop).", norm));
        }
        Ok(())
    }

    pub fn isolate_target(&mut self, target_name: &str) -> Result<(), String> {
        let target = self.resolve_alias(target_name);
        if target == REBOOT_TARGET_NAME {
            self.begin_shutdown(0);
            return Ok(());
        }
        if target == POWEROFF_TARGET_NAME {
            self.begin_shutdown(1);
            return Ok(());
        }
        if target == HALT_TARGET_NAME {
            self.begin_shutdown(2);
            return Ok(());
        }
        if !self.ensure_unit_loaded(&target) {
            return Err(format!("Unit {} not found.", target));
        }
        let (load_state, allow_iso) = {
            let rt = &self.units[&target];
            (rt.spec.load_state.clone(), rt.spec.allow_isolate)
        };
        if let LoadState::Masked = load_state {
            return Err(format!("Unit {} is masked.", target));
        }
        if !allow_iso {
            return Err(format!("Refusing to isolate to {}: AllowIsolate=no.", target));
        }

        let mut keep = HashSet::new();
        self.queue_start_recursive(&target, &mut keep)?;

        if target == EMERGENCY_TARGET_NAME {
            self.boot_mode = BootMode::Maintenance {
                service: EMERGENCY_SERVICE_NAME.to_string(),
                pending_target: self.default_target.clone(),
                in_shell: true,
                continuing_to_default: false,
            };
        } else if target == RESCUE_TARGET_NAME {
            self.boot_mode = BootMode::Maintenance {
                service: RESCUE_SERVICE_NAME.to_string(),
                pending_target: self.default_target.clone(),
                in_shell: true,
                continuing_to_default: false,
            };
        } else if matches!(self.boot_mode, BootMode::Maintenance { .. }) {
            self.boot_mode = BootMode::Normal;
            self.enable_console_suppression();
        }

        let to_stop: Vec<String> = self
            .units
            .iter()
            .filter(|(n, rt)| {
                !keep.contains(*n)
                    && (rt.state.is_active() || rt.state.is_transitioning() || rt.has_live_process())
            })
            .map(|(n, _)| n.clone())
            .collect();
        self.pending_isolate = if to_stop.is_empty() { None } else { Some(keep.clone()) };
        for n in to_stop {
            let _ = self.stop_unit(&n, false);
        }

        self.process_queue();
        Ok(())
    }

    fn detach_subreaper(&mut self, name: &str) {
        let Some(rt) = self.units.get_mut(name) else { return };
        if let Some(sub) = rt.subreaper.take() {
            self.subreaper_fd_map.remove(&sub.cmd_fd);
            self.subreaper_pd_map.remove(&sub.pd_fd);
            let _ = shim::kq_del_fd(self.kq, sub.cmd_fd);
            shim::close_fd(sub.cmd_fd);
            shim::close_fd(sub.pd_fd);
        }
    }

    fn detach_notify(&mut self, name: &str) {
        let Some(rt) = self.units.get_mut(name) else { return };
        if let Some(nfd) = rt.notify_fd.take() {
            self.notify_fd_map.remove(&nfd);
            let _ = shim::kq_del_fd(self.kq, nfd);
            shim::close_fd(nfd);
        }
        if let Some(np) = rt.notify_path.take() {
            let _ = fs::remove_file(np);
        }
    }

    fn cancel_unit_timers(&mut self, name: &str) {
        let (st_t, sp_t, rs_t, tr_ts, wd_t) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            (
                rt.start_timer_id.take(),
                rt.stop_timer_id.take(),
                rt.restart_timer_id.take(),
                std::mem::take(&mut rt.trigger_timer_ids),
                rt.watchdog_timer_id.take(),
            )
        };
        self.cancel_timer(st_t);
        self.cancel_timer(sp_t);
        self.cancel_timer(rs_t);
        for tid in tr_ts { self.cancel_timer(Some(tid)); }
        self.cancel_timer(wd_t);
        let idle_ts: Vec<usize> = self
            .idle_timers
            .iter()
            .filter_map(|(&tid, u)| (u == name).then_some(tid))
            .collect();
        for tid in idle_ts {
            self.idle_timers.remove(&tid);
            self.cancel_timer(Some(tid));
        }
    }

    fn arm_watchdog(&mut self, name: &str) {
        let (wd_ms, old_tid) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            (rt.spec.watchdog_sec_ms, rt.watchdog_timer_id.take())
        };
        self.cancel_timer(old_tid);
        if wd_ms > 0 {
            let tid = self.alloc_timer(wd_ms);
            self.watchdog_timers.insert(tid, name.to_string());
            if let Some(rt) = self.units.get_mut(name) {
                rt.watchdog_timer_id = Some(tid);
            }
        }
    }

    fn default_trigger_unit(name: &str, override_unit: &Option<String>) -> String {
        if let Some(u) = override_unit {
            return normalize_name(u);
        }
        let base = name.rsplit_once('.').map(|(a, _)| a).unwrap_or(name);
        format!("{}.service", base)
    }

    fn parse_listen_addr(raw: &str) -> (Option<String>, String) {
        if let Some(rest) = raw.strip_prefix('[') {
            if let Some((host, port)) = rest.split_once("]:") {
                return (Some(host.to_string()), port.to_string());
            }
        }
        if let Some((host, port)) = raw.rsplit_once(':') {
            return (Some(host.to_string()), port.to_string());
        }
        (None, raw.to_string())
    }

    fn calendar_next_epoch(expr: &str) -> Option<i64> {
        let normalized = normalize_calendar_expr(expr);
        let fields = parse_calendar_expr(&normalized)?;
        let (now_fields, now_epoch_us) = shim::calendar_now(fields.timezone.as_deref()).ok()?;
        let start_year = now_fields[0];
        let end_year = fields.year.max_value().unwrap_or(start_year + 400).min(start_year + 400);
        let mut next: Option<i64> = None;
        for year in start_year..=end_year {
            if !fields.year.matches(year) { continue; }
            for month in 1..=12 {
                if !fields.month.matches(month) { continue; }
                let days = days_in_month(year, month);
                for day in 1..=days {
                    if !fields.day.matches_day(day, days) || !fields.weekday.matches(weekday(year, month, day)) { continue; }
                    for hour in 0..24 {
                        if !fields.hour.matches(hour) { continue; }
                        for minute in 0..60 {
                            if !fields.minute.matches(minute) { continue; }
                            for second in 0..60 {
                                let second_base_us = second * 1_000_000;
                                let Some(second_us) = fields.second.first_match(second_base_us, second_base_us + 999_999) else { continue };
                                let Some(epoch) = shim::calendar_mktime(fields.timezone.as_deref(), year, month, day, hour, minute, second) else { continue };
                                let epoch_us = epoch.saturating_mul(1_000_000).saturating_add((second_us - second_base_us) as i64);
                                if epoch_us > now_epoch_us && next.map_or(true, |v| epoch_us < v) { next = Some(epoch_us); }
                                if next.is_some() { break; }
                            }
                            if next.is_some() { break; }
                        }
                        if next.is_some() { break; }
                    }
                    if next.is_some() { break; }
                }
                if next.is_some() { break; }
            }
            if next.is_some() { break; }
        }
        next
    }

    fn activate_socket(&mut self, name: &str) {
        let spec = match self.units.get(name) {
            Some(rt) => rt.spec.clone(),
            None => return,
        };
        let mut opened_fds = Vec::new();
        let mut opened_paths = Vec::new();

        for listen in &spec.socket.listen {
            let res = match listen {
                SocketListenSpec::Stream(addr) if addr.starts_with('/') => {
                    opened_paths.push(addr.clone());
                    shim::listen_unix(addr, true, spec.socket.socket_mode, spec.socket.directory_mode, spec.socket.backlog)
                }
                SocketListenSpec::Datagram(addr) if addr.starts_with('/') => {
                    opened_paths.push(addr.clone());
                    shim::listen_unix(addr, false, spec.socket.socket_mode, spec.socket.directory_mode, spec.socket.backlog)
                }
                SocketListenSpec::Stream(addr) => {
                    let (host, port) = Self::parse_listen_addr(addr);
                    shim::listen_inet(host.as_deref(), &port, true, spec.socket.backlog)
                }
                SocketListenSpec::Datagram(addr) => {
                    let (host, port) = Self::parse_listen_addr(addr);
                    shim::listen_inet(host.as_deref(), &port, false, spec.socket.backlog)
                }
                SocketListenSpec::Fifo(path) => {
                    opened_paths.push(path.clone());
                    shim::open_fifo(path, spec.socket.socket_mode, spec.socket.directory_mode)
                }
            };
            match res {
                Ok(fd) => {
                    let _ = shim::kq_add_fd(self.kq, fd);
                    self.socket_fd_map.insert(fd, name.to_string());
                    opened_fds.push(fd);
                }
                Err(e) => {
                    for fd in opened_fds {
                        self.socket_fd_map.remove(&fd);
                        let _ = shim::kq_del_fd(self.kq, fd);
                        shim::close_fd(fd);
                    }
                    self.fail_unit(name, &format!("socket bind failed: {}", e));
                    return;
                }
            }
        }

        if let Some(rt) = self.units.get_mut(name) {
            rt.listen_fds = opened_fds;
            rt.listen_paths = opened_paths;
            rt.state = UnitState::ActiveRunning;
            rt.phase = ExecPhase::Listening;
            rt.satisfied = true;
            rt.since_ts = Some(now_secs());
            rt.phase_started_at = None;
        }
        log_ok(&format!("Listening on {}", spec.description));
    }

    fn cleanup_socket(&mut self, name: &str) {
        let (fds, paths, remove) = match self.units.get_mut(name) {
            Some(rt) => (
                std::mem::take(&mut rt.listen_fds),
                std::mem::take(&mut rt.listen_paths),
                rt.spec.socket.remove_on_stop,
            ),
            None => return,
        };
        for fd in fds {
            self.socket_fd_map.remove(&fd);
            let _ = shim::kq_del_fd(self.kq, fd);
            shim::close_fd(fd);
        }
        if remove {
            for p in paths {
                let _ = fs::remove_file(p);
            }
        }
    }

    fn rearm_socket_for_service(&mut self, service_name: &str) {
        let sockets: Vec<(String, Vec<i32>)> = self
            .units
            .iter()
            .filter(|(_, rt)| {
                rt.spec.kind == UnitKind::Socket
                    && rt.state == UnitState::ActiveRunning
                    && Self::default_trigger_unit(&rt.spec.name, &rt.spec.socket.service) == service_name
            })
            .map(|(n, rt)| (n.clone(), rt.listen_fds.clone()))
            .collect();
        for (sock_name, fds) in sockets {
            for fd in fds {
                if !self.socket_fd_map.contains_key(&fd) {
                    let _ = shim::kq_add_fd(self.kq, fd);
                    self.socket_fd_map.insert(fd, sock_name.clone());
                }
            }
        }
    }

    pub fn handle_socket_fd(&mut self, fd: i32) -> bool {
        let Some(sock_name) = self.socket_fd_map.get(&fd).cloned() else {
            return false;
        };
        let (fds, target_svc) = match self.units.get(&sock_name) {
            Some(rt) => (
                rt.listen_fds.clone(),
                Self::default_trigger_unit(&rt.spec.name, &rt.spec.socket.service),
            ),
            None => return true,
        };

        // Temporarily disarm socket fds while the target service runs so kqueue doesn't spin.
        for &sfd in &fds {
            self.socket_fd_map.remove(&sfd);
            let _ = shim::kq_del_fd(self.kq, sfd);
        }

        let target = self.resolve_alias(&target_svc);
        if self.ensure_unit_loaded(&target) {
            let already = self
                .units
                .get(&target)
                .map_or(false, |r| r.state.is_active() || r.state == UnitState::Activating);
            if !already {
                if let Some(rt) = self.units.get_mut(&target) {
                    rt.pending_listen_fds = fds;
                }
                let mut seen = HashSet::new();
                let _ = self.queue_start_recursive(&target, &mut seen);
                self.process_queue();
            }
        }
        true
    }

    fn activate_timer(&mut self, name: &str) {
        let spec = match self.units.get(name) {
            Some(rt) => rt.spec.clone(),
            None => return,
        };
        for us in spec.timer.on_boot_sec_us.iter().chain(&spec.timer.on_active_sec_us) {
            let _ = self.add_timer_trigger(name, TimerTrigger::OneShotUs(*us));
        }
        for us in spec.timer.on_unit_active_sec_us.iter().chain(&spec.timer.on_unit_inactive_sec_us) {
            let _ = self.add_timer_trigger(name, TimerTrigger::RepeatingUs(*us));
        }
        for expr in &spec.timer.on_calendar {
            if !self.add_timer_trigger(name, TimerTrigger::Calendar(expr.clone())) {
                self.fail_unit(name, &format!("invalid or unschedulable OnCalendar={}", expr));
                return;
            }
        }
        if let Some(rt) = self.units.get_mut(name) {
            rt.state = UnitState::ActiveRunning;
            rt.phase = ExecPhase::WaitingTimer;
            rt.satisfied = true;
            rt.since_ts = Some(now_secs());
            rt.phase_started_at = None;
        }
        log_ok(&format!("Started {}", spec.description));
    }

    fn path_watch_triggered(watch: &PathWatchKind) -> bool {
        match watch {
            PathWatchKind::Exists(p) => Path::new(p).exists(),
            PathWatchKind::ExistsGlob(p) => shim::glob_paths(p).map_or(false, |v| !v.is_empty()),
            PathWatchKind::DirectoryNotEmpty(p) => fs::read_dir(p)
                .ok()
                .and_then(|mut it| it.next())
                .is_some(),
            PathWatchKind::Changed(_) | PathWatchKind::Modified(_) => true,
        }
    }

    fn cleanup_path(&mut self, name: &str) {
        let fds = match self.units.get_mut(name) {
            Some(rt) => std::mem::take(&mut rt.path_watch_fds),
            None => return,
        };
        for fd in fds {
            self.vnode_fd_map.remove(&fd);
            let _ = shim::kq_del_vnode(self.kq, fd);
            shim::close_fd(fd);
        }
    }

    fn install_path_watches(&mut self, name: &str) {
        self.cleanup_path(name);
        let watches = match self.units.get(name) {
            Some(rt) => rt.spec.path.watches.clone(),
            None => return,
        };
        let mut fds = Vec::new();
        for w in &watches {
            let is_glob = matches!(w, PathWatchKind::ExistsGlob(_));
            let paths = if let PathWatchKind::ExistsGlob(pattern) = w {
                shim::glob_paths(pattern).unwrap_or_default()
            } else {
                vec![w.path().to_string()]
            };
            let mut watch_targets: Vec<String> = if paths.is_empty() {
                let p = Path::new(w.path());
                vec![p.parent().unwrap_or_else(|| Path::new("/")).to_string_lossy().into_owned()]
            } else {
                paths.into_iter().map(|path| {
                    let p = Path::new(&path);
                    if p.exists() { path } else { p.parent().unwrap_or_else(|| Path::new("/")).to_string_lossy().into_owned() }
                }).collect()
            };
            if is_glob {
                // Watch the nearest existing directory too, so files created after
                // activation can begin matching the pattern.
                let mut ancestor = Path::new(w.path()).parent().unwrap_or_else(|| Path::new("/"));
                while !ancestor.exists() && ancestor.parent().is_some() {
                    ancestor = ancestor.parent().unwrap();
                }
                let dir = if ancestor.is_dir() { ancestor } else { ancestor.parent().unwrap_or(ancestor) };
                watch_targets.push(dir.to_string_lossy().into_owned());
            }
            watch_targets.sort();
            watch_targets.dedup();
            for watch_target in watch_targets {
                if let Ok(fd) = shim::open_vnode_watch(&watch_target) {
                    if shim::kq_add_vnode(self.kq, fd) == 0 {
                        self.vnode_fd_map.insert(fd, name.to_string());
                        fds.push(fd);
                    } else {
                        shim::close_fd(fd);
                    }
                }
            }
        }
        if let Some(rt) = self.units.get_mut(name) {
            rt.path_watch_fds = fds;
        }
    }

    fn activate_path(&mut self, name: &str) {
        let spec = match self.units.get(name) {
            Some(rt) => rt.spec.clone(),
            None => return,
        };
        if spec.path.make_directory {
            for w in &spec.path.watches {
                let _ = fs::create_dir_all(w.path());
            }
        }
        let immediate = spec.path.watches.iter().any(|w| match w {
            PathWatchKind::Exists(_) | PathWatchKind::ExistsGlob(_) | PathWatchKind::DirectoryNotEmpty(_) => Self::path_watch_triggered(w),
            _ => false,
        });
        self.install_path_watches(name);
        if let Some(rt) = self.units.get_mut(name) {
            rt.state = UnitState::ActiveRunning;
            rt.phase = ExecPhase::WatchingPath;
            rt.satisfied = true;
            rt.since_ts = Some(now_secs());
            rt.phase_started_at = None;
        }
        log_ok(&format!("Started {}", spec.description));
        if immediate {
            let target = Self::default_trigger_unit(&spec.name, &spec.path.unit);
            let mut seen = HashSet::new();
            let _ = self.queue_start_recursive(&target, &mut seen);
        }
    }

    pub fn handle_vnode_event(&mut self, fd: i32) {
        let Some(path_name) = self.vnode_fd_map.get(&fd).cloned() else { return };
        let (watches, target_svc) = match self.units.get(&path_name) {
            Some(rt) => (
                rt.spec.path.watches.clone(),
                Self::default_trigger_unit(&rt.spec.name, &rt.spec.path.unit),
            ),
            None => return,
        };
        let should_trigger = watches.iter().any(Self::path_watch_triggered);
        self.install_path_watches(&path_name);
        if should_trigger {
            let mut seen = HashSet::new();
            let _ = self.queue_start_recursive(&target_svc, &mut seen);
            self.process_queue();
        }
    }

    fn fail_unit(&mut self, name: &str, reason: &str) {
        let (desc, on_fail) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            rt.want_start = false;
            rt.state = UnitState::Failed;
            rt.phase = ExecPhase::Failed;
            rt.satisfied = false;
            (rt.spec.description.clone(), rt.spec.on_failure.clone())
        };
        self.cancel_unit_timers(name);
        log_fail(&format!("Failed to start {}: {}", desc, reason));
        if on_fail.iter().any(|unit| self.resolve_alias(unit) == EMERGENCY_TARGET_NAME) {
            if name != EMERGENCY_SERVICE_NAME && name != EMERGENCY_TARGET_NAME {
                let already_emergency = matches!(
                    &self.boot_mode,
                    BootMode::Maintenance { service, in_shell: true, .. }
                        if service == EMERGENCY_SERVICE_NAME
                );
                if !already_emergency {
                    let _ = self.isolate_target(EMERGENCY_TARGET_NAME);
                }
            }
        } else if !on_fail.is_empty() {
            let mut seen = HashSet::new();
            for f in on_fail {
                let _ = self.queue_start_recursive(&f, &mut seen);
            }
        }
        self.update_spinner();
        self.check_shutdown_complete();
    }

    fn finish_start_ok(&mut self, name: &str, is_oneshot: bool) {
        let desc = {
            let Some(rt) = self.units.get_mut(name) else { return };
            rt.satisfied = true;
            rt.since_ts = Some(now_secs());
            rt.phase_started_at = None;
            rt.phase = if is_oneshot {
                ExecPhase::Exited
            } else {
                ExecPhase::Running
            };
            rt.state = if is_oneshot && !rt.spec.remain_after_exit {
                UnitState::Inactive
            } else if is_oneshot {
                UnitState::ActiveExited
            } else {
                UnitState::ActiveRunning
            };
            rt.spec.description.clone()
        };
        let t = self.units.get_mut(name).and_then(|r| r.start_timer_id.take());
        self.cancel_timer(t);
        if !is_oneshot {
            self.arm_watchdog(name);
        }
        self.update_console_tty_exclusions();
        if is_oneshot {
            log_ok(&format!("Finished {}", desc));
        } else {
            log_ok(&format!("Started {}", desc));
        }
        if self.shutdown_mode.is_none() {
            self.try_bind_ctl();
        }
        self.update_spinner();
        self.check_shutdown_complete();
    }

    fn start_post_or_finish(&mut self, name: &str, post_idx: usize) {
        let (spec, is_oneshot, cmd_opt) = {
            let Some(rt) = self.units.get(name) else { return };
            (
                rt.spec.clone(),
                rt.spec.unit_type == UnitType::Oneshot,
                rt.spec.exec_start_post.get(post_idx).cloned(),
            )
        };

        let Some(cmd) = cmd_opt else {
            self.finish_start_ok(name, is_oneshot);
            return;
        };

        let notify_path = self.units.get(name).and_then(|r| r.notify_path.clone());
        match spawn_aux(&spec, &cmd, notify_path.as_deref()) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.phase = ExecPhase::StartPost(post_idx);
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                    // For Type=simple / idle, main process is already running concurrently.
                    if matches!(spec.unit_type, UnitType::Simple | UnitType::Idle) {
                        rt.state = UnitState::ActiveRunning;
                    } else {
                        rt.state = UnitState::Activating;
                    }
                }
            }
            Err(e) => {
                if cmd.ignore_fail {
                    self.start_post_or_finish(name, post_idx + 1);
                } else {
                    self.begin_stop_after_post_fail(name, &format!("ExecStartPost: {}", e));
                }
            }
        }
    }

    fn begin_stop_after_post_fail(&mut self, name: &str, reason: &str) {
        let has_main = self.units.get(name).map_or(false, |r| r.main_pid.is_some() || r.subreaper.is_some());
        if has_main {
            if let Some(rt) = self.units.get_mut(name) {
                rt.pending_stop_fail = true;
            }
            log_fail(&format!("{} ({})", self.units[name].spec.description, reason));
            self.enter_stop_signal(name);
        } else {
            self.enter_stop_post(name, 0, true);
        }
    }

    fn start_oneshot_cmd(&mut self, name: &str, idx: usize) {
        let (spec, cmd_opt) = {
            let Some(rt) = self.units.get(name) else { return };
            (rt.spec.clone(), rt.spec.exec_start.get(idx).cloned())
        };
        let Some(cmd) = cmd_opt else {
            self.start_post_or_finish(name, 0);
            return;
        };

        match spawn_aux(&spec, &cmd, None) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.phase = ExecPhase::StartOneshot(idx);
                    rt.state = UnitState::Activating;
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                    rt.main_pid = Some(pid);
                }
            }
            Err(e) => {
                if cmd.ignore_fail {
                    self.start_oneshot_cmd(name, idx + 1);
                } else {
                    self.enter_stop_post(name, 0, true);
                    log_fail(&format!("Failed to start {}: {}", spec.description, e));
                }
            }
        }
    }

    fn start_condition_cmd(&mut self, name: &str, idx: usize) {
        let (spec, cmd_opt) = {
            let Some(rt) = self.units.get(name) else { return };
            (rt.spec.clone(), rt.spec.exec_condition.get(idx).cloned())
        };
        let Some(cmd) = cmd_opt else {
            if !spec.exec_start_pre.is_empty() {
                self.start_pre_cmd(name, 0);
            } else {
                self.start_main_after_pre(name);
            }
            return;
        };

        match spawn_aux(&spec, &cmd, None) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.phase = ExecPhase::Condition(idx);
                    rt.state = UnitState::Activating;
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                }
            }
            Err(e) => self.fail_unit(name, &format!("ExecCondition: {}", e)),
        }
    }

    fn start_pre_cmd(&mut self, name: &str, idx: usize) {
        let (spec, cmd_opt) = {
            let Some(rt) = self.units.get(name) else { return };
            (rt.spec.clone(), rt.spec.exec_start_pre.get(idx).cloned())
        };
        let Some(cmd) = cmd_opt else {
            self.start_main_after_pre(name);
            return;
        };

        match spawn_aux(&spec, &cmd, None) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.phase = ExecPhase::StartPre(idx);
                    rt.state = UnitState::Activating;
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                }
            }
            Err(e) => {
                if cmd.ignore_fail {
                    self.start_pre_cmd(name, idx + 1);
                } else {
                    self.fail_unit(name, &format!("ExecStartPre: {}", e));
                }
            }
        }
    }

    fn start_main_after_pre(&mut self, name: &str) {
        let spec = {
            let Some(rt) = self.units.get(name) else { return };
            rt.spec.clone()
        };

        if spec.exec_start.is_empty() {
            if spec.unit_type == UnitType::Oneshot {
                self.start_post_or_finish(name, 0);
            } else {
                self.fail_unit(name, "missing ExecStart=");
            }
            return;
        }

        if spec.unit_type == UnitType::Oneshot {
            self.start_oneshot_cmd(name, 0);
            return;
        }

        let cmd = spec.exec_start[0].clone();
        let notify_path = if spec.notify_access || spec.unit_type == UnitType::Notify {
            match create_unit_notify_socket(&spec.name) {
                Ok((fd, path)) => {
                    let _ = shim::kq_add_fd(self.kq, fd);
                    self.notify_fd_map.insert(fd, name.to_string());
                    if let Some(rt) = self.units.get_mut(name) {
                        rt.notify_fd = Some(fd);
                        rt.notify_path = Some(path.clone());
                    }
                    Some(path)
                }
                Err(e) => {
                    self.fail_unit(name, &e);
                    return;
                }
            }
        } else {
            None
        };

        let log_path = if !spec.std_in_tty && Path::new(LOG_DIR).is_dir() {
            Some(format!("{}/{}.log", LOG_DIR, spec.name))
        } else {
            None
        };

        let wait_exec = spec.unit_type == UnitType::Exec;
        let pass_fds = self
            .units
            .get_mut(name)
            .map(|rt| std::mem::take(&mut rt.pending_listen_fds))
            .unwrap_or_default();
        match spawn_service_main(&spec, &cmd, notify_path.as_deref(), wait_exec, &pass_fds) {
            Ok(spawned) => {
                if let (Some(sub_pid), Some(sub_pd), Some(cmd_fd)) =
                    (spawned.subreaper_pid, spawned.subreaper_pd, spawned.subreaper_cmd_fd)
                {
                    let _ = shim::kq_add_fd(self.kq, cmd_fd);
                    let _ = shim::kq_add_procdesc(self.kq, sub_pd);
                    self.subreaper_fd_map.insert(cmd_fd, name.to_string());
                    self.subreaper_pd_map.insert(sub_pd, name.to_string());
                    if let Some(rt) = self.units.get_mut(name) {
                        rt.subreaper = Some(crate::unit::state::SubreaperHandle {
                            pid: sub_pid,
                            pd_fd: sub_pd,
                            cmd_fd,
                        });
                    }
                }
                if let Some(rt) = self.units.get_mut(name) {
                    rt.main_pid = Some(spawned.main_pid);
                    rt.main_pgid = Some(spawned.main_pid);
                    rt.log_path = log_path;
                    rt.since_ts = Some(now_secs());
                }

                match spec.unit_type {
                    UnitType::Simple | UnitType::Exec | UnitType::Idle => {
                        self.start_post_or_finish(name, 0);
                    }
                    UnitType::Forking => {
                        if let Some(rt) = self.units.get_mut(name) {
                            rt.state = UnitState::Activating;
                            rt.phase = ExecPhase::WaitForking;
                        }
                    }
                    UnitType::Notify => {
                        if let Some(rt) = self.units.get_mut(name) {
                            rt.state = UnitState::Activating;
                            rt.phase = ExecPhase::WaitNotify;
                        }
                    }
                    UnitType::Oneshot => unreachable!(),
                }
            }
            Err(e) => {
                self.detach_notify(name);
                self.fail_unit(name, &e);
            }
        }
    }

    pub fn start_unit_now(&mut self, name: &str) {
        let name = self.resolve_alias(name);
        let (kind, load_state, desc, has_cond, has_pre, timeout_ms) = {
            let Some(rt) = self.units.get_mut(&name) else { return };
            rt.want_start = false;
            (
                rt.spec.kind,
                rt.spec.load_state.clone(),
                rt.spec.description.clone(),
                !rt.spec.exec_condition.is_empty(),
                !rt.spec.exec_start_pre.is_empty(),
                rt.spec.timeout_start_ms,
            )
        };

        if let LoadState::Error(msg) = load_state {
            self.fail_unit(&name, &msg);
            return;
        }
        if load_state == LoadState::Masked {
            self.fail_unit(&name, "unit is masked");
            return;
        }

        match kind {
            UnitKind::Target => {
                if let Some(rt) = self.units.get_mut(&name) {
                    rt.state = UnitState::ActiveExited;
                    rt.phase = ExecPhase::Exited;
                    rt.satisfied = true;
                    rt.since_ts = Some(now_secs());
                    rt.phase_started_at = None;
                }
                log_ok(&format!("Reached target {}", desc));
                self.try_bind_ctl();
                self.update_spinner();
                return;
            }
            UnitKind::Socket => {
                self.activate_socket(&name);
                self.update_spinner();
                return;
            }
            UnitKind::Timer => {
                self.activate_timer(&name);
                self.update_spinner();
                return;
            }
            UnitKind::Path => {
                self.activate_path(&name);
                self.update_spinner();
                return;
            }
            UnitKind::Service => {}
        }

        if timeout_ms > 0 {
            let tid = self.alloc_timer(timeout_ms);
            self.start_timers.insert(tid, name.clone());
            if let Some(rt) = self.units.get_mut(&name) {
                rt.start_timer_id = Some(tid);
            }
        }

        if let Some(rt) = self.units.get_mut(&name) {
            rt.state = UnitState::Activating;
            rt.pending_stop_fail = false;
            rt.phase_started_at = Some(std::time::Instant::now());
        }
        self.update_console_tty_exclusions();
        self.update_spinner();

        if has_cond {
            self.start_condition_cmd(&name, 0);
        } else if has_pre {
            self.start_pre_cmd(&name, 0);
        } else {
            self.start_main_after_pre(&name);
        }
    }

    pub fn process_queue(&mut self) {
        if self.shutdown_mode.is_some() {
            return;
        }
        if let Some(keep) = self.pending_isolate.as_ref() {
            let old_services_stopping = self.units.iter().any(|(name, rt)| {
                !keep.contains(name)
                    && (rt.has_live_process() || rt.state.is_active() || rt.state.is_transitioning())
            });
            if old_services_stopping {
                return;
            }
            self.pending_isolate = None;
        }
        loop {
            let mut ready = Vec::new();
            let mut ready_idle = Vec::new();
            let mut fail_req = Vec::new();
            let mut waiting_count = 0usize;
            let mut any_activating = false;
            let mut non_idle_pending = false;

            for (name, rt) in &self.units {
                if rt.state == UnitState::Activating {
                    any_activating = true;
                    if rt.spec.unit_type != UnitType::Idle {
                        non_idle_pending = true;
                    }
                }
                if !rt.want_start
                    || rt.state.is_active()
                    || rt.state.is_transitioning()
                {
                    continue;
                }
                waiting_count += 1;

                let req_failed = rt.spec.requires.iter().chain(rt.spec.binds_to.iter()).any(|r| {
                    let cr = self.resolve_alias(r);
                    self.units.get(&cr).map_or(false, |drt| drt.state == UnitState::Failed)
                });
                if req_failed {
                    fail_req.push(name.clone());
                    continue;
                }

                let blocked = rt.spec.after.iter().any(|a| {
                    let ca = self.resolve_alias(a);
                    self.units
                        .get(&ca)
                        .map_or(false, |drt| drt.want_start || drt.state == UnitState::Activating)
                });
                if !blocked {
                    if rt.spec.unit_type == UnitType::Idle {
                        ready_idle.push(name.clone());
                    } else {
                        non_idle_pending = true;
                        ready.push(name.clone());
                    }
                } else if rt.spec.unit_type != UnitType::Idle {
                    non_idle_pending = true;
                }
            }

            for n in fail_req {
                self.fail_unit(&n, "dependency failed");
            }

            if ready.is_empty() {
                if !ready_idle.is_empty() {
                    if !non_idle_pending {
                        for n in ready_idle {
                            let stale: Vec<usize> = self
                                .idle_timers
                                .iter()
                                .filter_map(|(&tid, u)| (u == &n).then_some(tid))
                                .collect();
                            for tid in stale {
                                self.idle_timers.remove(&tid);
                                self.cancel_timer(Some(tid));
                            }
                            self.start_unit_now(&n);
                        }
                        continue;
                    }
                    for n in ready_idle {
                        if !self.idle_timers.values().any(|u| u == &n) {
                            let tid = self.alloc_timer(5000);
                            self.idle_timers.insert(tid, n);
                        }
                    }
                    break;
                }
                if waiting_count > 0
                    && !any_activating
                    && self.restart_timers.is_empty()
                    && self.idle_timers.is_empty()
                {
                    if let Some(first) = self
                        .units
                        .iter()
                        .find(|(_, r)| r.want_start && !r.state.is_active())
                        .map(|(n, _)| n.clone())
                    {
                        console_print(&format!("magnum-initd: breaking dependency cycle at {}", first));
                        self.start_unit_now(&first);
                        continue;
                    }
                }
                break;
            }

            for n in ready {
                self.start_unit_now(&n);
            }
        }

        // Handle post-emergency continuation outcome.
        self.check_emergency_continuation();
    }

    fn check_emergency_continuation(&mut self) {
        let (continuing, service, pending_target) = match &self.boot_mode {
            BootMode::Maintenance {
                continuing_to_default: true,
                service,
                pending_target,
                ..
            } => (true, service.clone(), pending_target.clone()),
            _ => return,
        };
        if !continuing {
            return;
        }
        let still_busy = self
            .units
            .values()
            .any(|rt| rt.want_start || rt.state == UnitState::Activating);
        if still_busy {
            return;
        }

        let target = self.resolve_alias(&pending_target);
        let failed = self
            .units
            .get(&target)
            .map_or(true, |rt| !rt.state.is_active());
        if failed {
            log_fail(&format!(
                "Failed to reach {}; respawning {} shell.",
                target,
                if service == RESCUE_SERVICE_NAME { "rescue" } else { "emergency" }
            ));
            self.boot_mode = BootMode::Maintenance {
                service: service.clone(),
                pending_target,
                in_shell: true,
                continuing_to_default: false,
            };
            let fallback_target = if service == RESCUE_SERVICE_NAME {
                RESCUE_TARGET_NAME
            } else {
                EMERGENCY_TARGET_NAME
            };
            let mut seen = HashSet::new();
            let _ = self.queue_start_recursive(fallback_target, &mut seen);
            self.start_unit_now(&service);
        } else {
            self.boot_mode = BootMode::Normal;
            log_ok(&format!("Continued boot to {}", target));
        }
    }

    fn send_unit_signal(&self, name: &str, sig: i32, main_only: bool) {
        let Some(rt) = self.units.get(name) else { return };
        if let Some(ref sub) = rt.subreaper {
            if main_only {
                subreaper_kill_main(sub.cmd_fd, sig);
            } else {
                subreaper_kill_all(sub.cmd_fd, sig);
            }
        } else if let Some(pid) = rt.main_pid {
            if main_only {
                let _ = shim::kill(pid, sig);
            } else {
                let pg = rt.main_pgid.unwrap_or(pid);
                if shim::kill(-pg, sig) != 0 {
                    let _ = shim::kill(pid, sig);
                }
            }
        }
    }

    fn enter_stop_cmd(&mut self, name: &str, idx: usize) {
        let (spec, cmd_opt) = {
            let Some(rt) = self.units.get(name) else { return };
            (rt.spec.clone(), rt.spec.exec_stop.get(idx).cloned())
        };
        let Some(cmd) = cmd_opt else {
            self.enter_stop_signal(name);
            return;
        };

        match spawn_aux(&spec, &cmd, None) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.phase = ExecPhase::StopCmd(idx);
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                }
            }
            Err(_) => self.enter_stop_cmd(name, idx + 1),
        }
    }

    fn enter_stop_signal(&mut self, name: &str) {
        let (kill_mode, kill_sig_name, has_live, timeout_ms, tty_login) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            rt.phase = ExecPhase::StopSignal;
            (
                rt.spec.kill_mode,
                rt.spec.kill_signal.clone(),
                rt.main_pid.is_some() || rt.subreaper.is_some(),
                rt.spec.timeout_stop_ms,
                rt.spec.std_in_tty || rt.spec.tty_path.is_some(),
            )
        };

        if !has_live {
            self.enter_stop_post(name, 0, self.units.get(name).map_or(false, |r| r.pending_stop_fail));
            return;
        }

        let sig = shim::sig_by_name(&kill_sig_name).unwrap_or_else(shim::sigterm);
        // During shutdown only signal the getty supervisor on login ttys: its
        // group also contains the interactive shell that invoked `poweroff` and
        // the systemctl client itself, which would die on SIGTERM and print job
        // or prompt noise into shutdown status output. Getty detaches its ctty
        // before exiting, so remaining shell fds on the tty are never revoked.
        let main_only = tty_login && self.shutdown_mode.is_some();
        match kill_mode {
            KillMode::ControlGroup if !main_only => self.send_unit_signal(name, sig, false),
            KillMode::ControlGroup | KillMode::Mixed | KillMode::Process => {
                self.send_unit_signal(name, sig, true)
            }
            KillMode::None => {
                self.enter_stop_post(name, 0, self.units.get(name).map_or(false, |r| r.pending_stop_fail));
                return;
            }
        }

        if let Some(sub) = self.units.get(name).and_then(|r| r.subreaper.as_ref()) {
            subreaper_quit_when_idle(sub.cmd_fd);
        }

        if timeout_ms > 0 {
            let tid = self.alloc_timer(timeout_ms);
            self.stop_timers.insert(tid, name.to_string());
            if let Some(rt) = self.units.get_mut(name) {
                rt.stop_timer_id = Some(tid);
            }
        }
    }

    fn enter_stop_post(&mut self, name: &str, idx: usize, failed: bool) {
        let (spec, cmd_opt) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            rt.pending_stop_fail = failed;
            (rt.spec.clone(), rt.spec.exec_stop_post.get(idx).cloned())
        };
        let Some(cmd) = cmd_opt else {
            self.finish_stopped(name);
            return;
        };

        match spawn_aux(&spec, &cmd, None) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.phase = ExecPhase::StopPost(idx);
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                }
            }
            Err(_) => self.enter_stop_post(name, idx + 1, failed),
        }
    }

    fn finish_stopped(&mut self, name: &str) {
        self.detach_subreaper(name);
        self.detach_notify(name);
        self.cancel_unit_timers(name);

        let (desc, failed, restart_after) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            rt.main_pid = None;
            rt.main_pgid = None;
            rt.main_pd = None;
            rt.aux = None;
            rt.satisfied = false;
            rt.tracked_pids.clear();
            let failed = rt.pending_stop_fail;
            rt.pending_stop_fail = false;
            let restart = rt.pending_restart && self.shutdown_mode.is_none();
            rt.pending_restart = false;
            rt.state = if failed {
                UnitState::Failed
            } else {
                UnitState::Inactive
            };
            rt.phase = if failed {
                ExecPhase::Failed
            } else {
                ExecPhase::Idle
            };
            if restart {
                rt.want_start = true;
            }
            (rt.spec.description.clone(), failed, restart)
        };

        self.update_console_tty_exclusions();
        if failed {
            log_fail(&format!("Failed {}", desc));
        } else {
            log_ok(&format!("Stopped {}", desc));
        }
        let _ = restart_after;
        if let Some(rt) = self.units.get_mut(name) {
            rt.phase_started_at = None;
        }
        self.rearm_socket_for_service(name);
        self.update_spinner();
        self.process_queue();
        self.check_shutdown_complete();
    }

    pub fn stop_unit(&mut self, name: &str, restart_after: bool) -> Result<(), String> {
        let norm = self.resolve_alias(name);
        let (kind, is_active, has_live, has_stop, has_stop_post) = {
            let Some(rt) = self.units.get_mut(&norm) else {
                return Err(format!("Unit {} not found.\n", norm));
            };
            rt.want_start = false;
            rt.pending_restart = restart_after;
            (
                rt.spec.kind,
                rt.state.is_active(),
                rt.has_live_process(),
                !rt.spec.exec_stop.is_empty(),
                !rt.spec.exec_stop_post.is_empty(),
            )
        };

        match kind {
            UnitKind::Socket => {
                self.cleanup_socket(&norm);
                self.cancel_unit_timers(&norm);
                if let Some(rt) = self.units.get_mut(&norm) {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.satisfied = false;
                    if restart_after {
                        rt.pending_restart = false;
                        rt.want_start = true;
                    }
                }
                log_ok(&format!("Closed {}", self.units[&norm].spec.description));
                self.update_spinner();
                return Ok(());
            }
            UnitKind::Timer => {
                self.cancel_unit_timers(&norm);
                if let Some(rt) = self.units.get_mut(&norm) {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.satisfied = false;
                    if restart_after {
                        rt.pending_restart = false;
                        rt.want_start = true;
                    }
                }
                log_ok(&format!("Stopped {}", self.units[&norm].spec.description));
                self.update_spinner();
                return Ok(());
            }
            UnitKind::Path => {
                self.cleanup_path(&norm);
                self.cancel_unit_timers(&norm);
                if let Some(rt) = self.units.get_mut(&norm) {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.satisfied = false;
                    if restart_after {
                        rt.pending_restart = false;
                        rt.want_start = true;
                    }
                }
                log_ok(&format!("Stopped {}", self.units[&norm].spec.description));
                self.update_spinner();
                return Ok(());
            }
            UnitKind::Target => {
                if let Some(rt) = self.units.get_mut(&norm) {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.satisfied = false;
                    if restart_after {
                        rt.pending_restart = false;
                        rt.want_start = true;
                    }
                }
                return Ok(());
            }
            UnitKind::Service => {}
        }

        if !is_active && !has_live {
            if let Some(rt) = self.units.get_mut(&norm) {
                rt.state = UnitState::Inactive;
                rt.phase = ExecPhase::Idle;
                rt.satisfied = false;
                if restart_after {
                    rt.pending_restart = false;
                    rt.want_start = true;
                }
            }
            return Ok(());
        }

        if let Some(rt) = self.units.get_mut(&norm) {
            rt.state = UnitState::Stopping;
            rt.phase_started_at = Some(std::time::Instant::now());
        }
        self.cancel_unit_timers(&norm);
        self.update_spinner();

        if has_stop {
            self.enter_stop_cmd(&norm, 0);
        } else if has_live {
            self.enter_stop_signal(&norm);
        } else if has_stop_post {
            self.enter_stop_post(&norm, 0, false);
        } else {
            self.finish_stopped(&norm);
        }
        Ok(())
    }

    pub fn restart_unit(&mut self, name: &str) -> Result<(), String> {
        let norm = self.resolve_alias(name);
        if !self.ensure_unit_loaded(&norm) {
            return Err(format!("Failed to restart {}: Unit not found.\n", norm));
        }
        let need_stop = self
            .units
            .get(&norm)
            .map_or(false, |r| r.state.is_active() || r.has_live_process());
        if need_stop {
            self.stop_unit(&norm, true)
        } else {
            let mut seen = HashSet::new();
            self.queue_start_recursive(&norm, &mut seen)
                .map_err(|e| format!("{}\n", e))?;
            self.process_queue();
            Ok(())
        }
    }

    pub fn reload_unit(&mut self, name: &str) -> Result<(), String> {
        let norm = self.resolve_alias(name);
        let (spec, has_reload, main_pid, active) = {
            let Some(rt) = self.units.get(&norm) else {
                return Err(format!("Unit {} not found.\n", norm));
            };
            (
                rt.spec.clone(),
                !rt.spec.exec_reload.is_empty(),
                rt.main_pid,
                rt.state.is_active(),
            )
        };
        if !active {
            return Err(format!("Unit {} is not active.\n", norm));
        }
        if has_reload {
            self.run_reload_cmd(&norm, 0, &spec)
        } else if main_pid.is_some() {
            self.send_unit_signal(&norm, shim::sighup(), true);
            Ok(())
        } else {
            Err(format!("Unit {} cannot be reloaded.\n", norm))
        }
    }

    fn run_reload_cmd(&mut self, name: &str, idx: usize, spec: &UnitSpec) -> Result<(), String> {
        let Some(cmd) = spec.exec_reload.get(idx).cloned() else {
            if let Some(rt) = self.units.get_mut(name) {
                rt.state = UnitState::ActiveRunning;
                rt.phase = ExecPhase::Running;
            }
            return Ok(());
        };
        match spawn_aux(spec, &cmd, None) {
            Ok(pid) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.state = UnitState::Reloading;
                    rt.phase = ExecPhase::Reload(idx);
                    rt.aux = Some(crate::unit::state::AuxProc {
                        pid,
                        pd_fd: None,
                        ignore_fail: cmd.ignore_fail,
                    });
                }
                Ok(())
            }
            Err(e) => Err(format!("{}\n", e)),
        }
    }

    pub fn reset_failed(&mut self, name: Option<&str>) {
        if let Some(n) = name {
            let norm = self.resolve_alias(n);
            if let Some(rt) = self.units.get_mut(&norm) {
                if rt.state == UnitState::Failed {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.last_exit = None;
                    rt.restart_count = 0;
                }
            }
        } else {
            for rt in self.units.values_mut() {
                if rt.state == UnitState::Failed {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.last_exit = None;
                    rt.restart_count = 0;
                }
            }
        }
    }

    pub fn handle_subreaper_fd(&mut self, cmd_fd: i32) {
        let Some(name) = self.subreaper_fd_map.get(&cmd_fd).cloned() else {
            return;
        };
        let events = subreaper_drain_events(cmd_fd);
        for ev in events {
            self.apply_subreaper_event(&name, ev);
        }
    }

    pub fn handle_procdesc_exit(&mut self, pd_fd: i32) {
        let Some(name) = self.subreaper_pd_map.remove(&pd_fd) else {
            shim::close_fd(pd_fd);
            return;
        };
        if let Some(rt) = self.units.get_mut(&name) {
            if let Some(sub) = rt.subreaper.take() {
                self.subreaper_fd_map.remove(&sub.cmd_fd);
                let _ = shim::kq_del_fd(self.kq, sub.cmd_fd);
                shim::close_fd(sub.cmd_fd);
                shim::close_fd(sub.pd_fd);
            }
        }
        // If subreaper died while stopping, finish cleanly.
        if let Some(rt) = self.units.get(&name) {
            if rt.state == UnitState::Stopping && rt.phase == ExecPhase::StopSignal {
                let failed = rt.pending_stop_fail;
                self.enter_stop_post(&name, 0, failed);
            }
        }
    }

    fn apply_subreaper_event(&mut self, name: &str, ev: SubreaperEvent) {
        match ev {
            SubreaperEvent::MainExit { code, sig } => {
                self.on_main_exit(name, ExitStatus { code, sig });
            }
            SubreaperEvent::IdleDone | SubreaperEvent::Closed => {
                self.detach_subreaper(name);
                if let Some(rt) = self.units.get(name) {
                    if rt.state == UnitState::Stopping && rt.phase == ExecPhase::StopSignal {
                        let failed = rt.pending_stop_fail;
                        self.enter_stop_post(name, 0, failed);
                    }
                }
            }
        }
    }

    pub fn handle_notify_fd(&mut self, fd: i32) {
        let Some(name) = self.notify_fd_map.get(&fd).cloned() else { return };
        let mut f = unsafe { fs::File::from_raw_fd(fd) };
        let mut buf = [0u8; 4096];
        let mut ready = false;
        let mut stopping = false;
        let mut watchdog = false;
        let mut status_text: Option<String> = None;
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(txt) = std::str::from_utf8(&buf[..n]) {
                        for line in txt.lines() {
                            if line == "READY=1" {
                                ready = true;
                            } else if line == "STOPPING=1" {
                                stopping = true;
                            } else if line == "WATCHDOG=1" {
                                watchdog = true;
                            } else if let Some(st) = line.strip_prefix("STATUS=") {
                                status_text = Some(st.to_string());
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let _ = f.into_raw_fd();

        if let Some(st) = status_text {
            if let Some(rt) = self.units.get_mut(&name) {
                rt.status_text = if st.is_empty() { None } else { Some(st) };
            }
        }
        if watchdog {
            self.arm_watchdog(&name);
        }
        if ready {
            if let Some(rt) = self.units.get(&name) {
                if rt.phase == ExecPhase::WaitNotify {
                    self.start_post_or_finish(&name, 0);
                }
            }
        } else if stopping {
            if let Some(rt) = self.units.get_mut(&name) {
                rt.state = UnitState::Stopping;
            }
        }
    }

    pub fn reap_children(&mut self) {
        let mut exited = Vec::new();
        while let Some((pid, st)) = shim::wait_any() {
            exited.push((pid, st));
        }

        for (pid, st) in exited {
            // Check aux processes first (StartPre, Oneshot, StartPost, StopCmd, StopPost, Reload).
            let aux_match = self
                .units
                .iter()
                .find(|(_, rt)| rt.aux.as_ref().map_or(false, |a| a.pid == pid))
                .map(|(n, _)| n.clone());

            if let Some(name) = aux_match {
                self.on_aux_exit(&name, st);
                continue;
            }

            // Fallback non-subreaper main process match.
            let main_match = self
                .units
                .iter()
                .find(|(_, rt)| rt.main_pid == Some(pid) && rt.subreaper.is_none())
                .map(|(n, _)| n.clone());

            if let Some(name) = main_match {
                self.on_main_exit(&name, st);
            }
        }

        self.try_bind_ctl();
        self.process_queue();
        self.check_shutdown_complete();
    }

    fn on_aux_exit(&mut self, name: &str, st: ExitStatus) {
        let (phase, ignore_fail, stopping, spec) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            let ignore = rt.aux.take().map_or(false, |a| a.ignore_fail);
            rt.last_exit = Some((st.code, st.sig));
            (rt.phase, ignore, rt.state == UnitState::Stopping, rt.spec.clone())
        };
        let ok = st.success() || ignore_fail;

        match phase {
            ExecPhase::Condition(idx) => {
                if st.success() {
                    self.start_condition_cmd(name, idx + 1);
                } else if st.sig == 0 && (1..=254).contains(&st.code) {
                    // systemd ExecCondition= semantics: 1..=254 skips unit cleanly.
                    self.cancel_unit_timers(name);
                    if let Some(rt) = self.units.get_mut(name) {
                        rt.state = UnitState::Inactive;
                        rt.phase = ExecPhase::Idle;
                        rt.satisfied = true;
                        rt.phase_started_at = None;
                    }
                    self.update_spinner();
                } else {
                    self.fail_unit(name, &format!("ExecCondition exit code={}", st.code));
                }
            }
            ExecPhase::StartPre(idx) => {
                if ok && !stopping {
                    self.start_pre_cmd(name, idx + 1);
                } else {
                    self.fail_unit(name, &format!("ExecStartPre exit code={}", st.code));
                }
            }
            ExecPhase::StartOneshot(idx) => {
                if let Some(rt) = self.units.get_mut(name) {
                    rt.main_pid = None;
                }
                if ok && !stopping {
                    self.start_oneshot_cmd(name, idx + 1);
                } else {
                    self.enter_stop_post(name, 0, true);
                }
            }
            ExecPhase::StartPost(idx) => {
                if ok && !stopping {
                    self.start_post_or_finish(name, idx + 1);
                } else {
                    self.begin_stop_after_post_fail(name, &format!("ExecStartPost exit code={}", st.code));
                }
            }
            ExecPhase::StopCmd(idx) => {
                let _ = self.enter_stop_cmd(name, idx + 1);
            }
            ExecPhase::StopPost(idx) => {
                let failed = self.units.get(name).map_or(false, |r| r.pending_stop_fail);
                self.enter_stop_post(name, idx + 1, failed);
            }
            ExecPhase::Reload(idx) => {
                if ok {
                    let _ = self.run_reload_cmd(name, idx + 1, &spec);
                } else {
                    if let Some(rt) = self.units.get_mut(name) {
                        rt.state = UnitState::ActiveRunning;
                        rt.phase = ExecPhase::Running;
                    }
                    log_warn(&format!("Reload failed for {}", spec.description));
                }
            }
            _ => {}
        }
    }

    fn on_main_exit(&mut self, name: &str, st: ExitStatus) {
        let (phase, state, restart, restart_sec_ms, pid_file, desc, success_codes, prevent_codes, limit_iv_ms, limit_burst) = {
            let Some(rt) = self.units.get_mut(name) else { return };
            rt.last_exit = Some((st.code, st.sig));
            if rt.phase != ExecPhase::WaitForking {
                rt.main_pid = None;
            }
            (
                rt.phase,
                rt.state,
                rt.spec.restart,
                rt.spec.restart_sec_ms,
                rt.spec.pid_file.clone(),
                rt.spec.description.clone(),
                rt.spec.success_exit_status.clone(),
                rt.spec.restart_prevent_exit_status.clone(),
                rt.spec.start_limit_interval_ms,
                rt.spec.start_limit_burst,
            )
        };

        if state == UnitState::Stopping {
            if let Some(rt) = self.units.get_mut(name) {
                rt.main_pid = None;
            }
            let failed = self.units.get(name).map_or(false, |r| r.pending_stop_fail);
            self.enter_stop_post(name, 0, failed);
            return;
        }

        if phase == ExecPhase::WaitForking {
            if st.success() {
                if let Some(pf) = pid_file {
                    if let Ok(txt) = fs::read_to_string(&pf) {
                        if let Ok(pid) = txt.trim().parse::<i32>() {
                            if let Some(rt) = self.units.get_mut(name) {
                                rt.main_pid = Some(pid);
                            }
                        }
                    }
                }
                self.start_post_or_finish(name, 0);
            } else {
                self.detach_subreaper(name);
                self.detach_notify(name);
                self.enter_stop_post(name, 0, true);
                log_fail(&format!("Failed to start {} (code={})", desc, st.code));
            }
            return;
        }

        // Maintenance shell (emergency.service or rescue.service) exited:
        // try continuing boot to default.target.
        if let BootMode::Maintenance {
            service,
            pending_target,
            in_shell: true,
            ..
        } = self.boot_mode.clone()
        {
            if name == service {
                self.detach_subreaper(name);
                if let Some(rt) = self.units.get_mut(name) {
                    rt.state = UnitState::Inactive;
                    rt.phase = ExecPhase::Idle;
                    rt.satisfied = false;
                }
                console_print(&format!("Continuing boot to {}...", pending_target));
                self.boot_mode = BootMode::Maintenance {
                    service: service.clone(),
                    pending_target: pending_target.clone(),
                    in_shell: false,
                    continuing_to_default: true,
                };
                self.enable_console_suppression();
                let mut seen = HashSet::new();
                if let Err(e) = self.queue_start_recursive(&pending_target, &mut seen) {
                    log_fail(&format!("Cannot continue to {}: {}", pending_target, e));
                    self.boot_mode = BootMode::Maintenance {
                        service: service.clone(),
                        pending_target,
                        in_shell: true,
                        continuing_to_default: false,
                    };
                    self.start_unit_now(&service);
                } else {
                    self.process_queue();
                }
                return;
            }
        }

        let is_success = st.success() || (st.sig == 0 && success_codes.contains(&st.code));
        let failed = !is_success;
        let prevented = st.sig == 0 && prevent_codes.contains(&st.code);
        let should_restart = self.shutdown_mode.is_none()
            && !prevented
            && match restart {
                RestartPolicy::Always => true,
                RestartPolicy::OnSuccess => !failed,
                RestartPolicy::OnFailure => failed,
                RestartPolicy::OnAbnormal => st.sig != 0,
                RestartPolicy::OnAbort => st.sig != 0 && st.sig != shim::sigterm(),
                RestartPolicy::No => false,
            };

        self.detach_subreaper(name);
        self.detach_notify(name);

        if should_restart {
            // Enforce StartLimitIntervalSec= / StartLimitBurst= to stop crash loops.
            let limit_hit = if limit_iv_ms > 0 && limit_burst > 0 {
                let now = now_secs();
                let iv_s = ((limit_iv_ms as u64) + 999) / 1000;
                if let Some(rt) = self.units.get_mut(name) {
                    let reset = rt
                        .restart_window_start
                        .map_or(true, |ws| now.saturating_sub(ws) > iv_s);
                    if reset {
                        rt.restart_window_start = Some(now);
                        rt.restart_window_hits = 1;
                    } else {
                        rt.restart_window_hits += 1;
                    }
                    rt.restart_window_hits > limit_burst
                } else {
                    false
                }
            } else {
                false
            };

            if limit_hit {
                self.fail_unit(name, "Start request repeated too quickly");
                self.update_spinner();
                return;
            }

            let tid = self.alloc_timer(restart_sec_ms);
            self.restart_timers.insert(tid, name.to_string());
            if let Some(rt) = self.units.get_mut(name) {
                rt.state = UnitState::Activating;
                rt.phase = ExecPhase::Idle;
                rt.restart_timer_id = Some(tid);
                rt.restart_count += 1;
            }
            self.update_spinner();
        } else {
            self.enter_stop_post(name, 0, failed);
        }
    }

    pub fn refresh_tracked_pids(&mut self, name: &str) -> Vec<i32> {
        let cmd_fd = self
            .units
            .get(name)
            .and_then(|r| r.subreaper.as_ref().map(|s| s.cmd_fd));
        if let Some(fd) = cmd_fd {
            let (pids, deferred) = subreaper_query_pids(fd);
            if let Some(rt) = self.units.get_mut(name) {
                rt.tracked_pids = pids.clone();
            }
            for ev in deferred {
                self.apply_subreaper_event(name, ev);
            }
            return pids;
        }
        self.units
            .get(name)
            .and_then(|r| r.main_pid)
            .into_iter()
            .collect()
    }

    pub fn handle_timer(&mut self, id: usize) {
        if self.spinner_timer_id == Some(id) {
            self.tick_spinner();
            return;
        }
        if self.shutdown_timer_id == Some(id) {
            self.shutdown_timer_id = None;
            if let Some(mode) = self.shutdown_mode {
                match self.shutdown_phase {
                    ShutdownPhase::StoppingServices => {
                        let kill = shim::sigkill();
                        let names: Vec<String> = self
                            .units
                            .keys()
                            .filter(|n| !is_shutdown_phase_unit(n))
                            .cloned()
                            .collect();
                        for n in names {
                            self.send_unit_signal(&n, kill, false);
                            if let Some(rt) = self.units.get_mut(&n) {
                                rt.state = UnitState::Inactive;
                                rt.phase = ExecPhase::Idle;
                                rt.main_pid = None;
                                rt.aux = None;
                            }
                            self.detach_subreaper(&n);
                        }
                        let _ = shim::reap_kill_all(kill);
                        self.advance_shutdown_to_umount();
                    }
                    ShutdownPhase::Unmounting => {
                        self.finish_shutdown(mode);
                    }
                    ShutdownPhase::None | ShutdownPhase::Done => {
                        shim::reboot(mode);
                    }
                }
            }
            return;
        }
        if let Some((name, trigger)) = self.trigger_timers.remove(&id) {
            if self.shutdown_mode.is_none() {
                if let Some(rt) = self.units.get_mut(&name) {
                    rt.trigger_timer_ids.retain(|tid| *tid != id);
                }
                let target_unit = match self.units.get(&name) {
                    Some(rt) => Self::default_trigger_unit(&rt.spec.name, &rt.spec.timer.unit),
                    None => return,
                };
                let mut seen = HashSet::new();
                let _ = self.queue_start_recursive(&target_unit, &mut seen);
                self.process_queue();

                match trigger {
                    TimerTrigger::RepeatingUs(us) => { self.add_timer_trigger(&name, TimerTrigger::RepeatingUs(us)); }
                    TimerTrigger::Calendar(expr) => { self.add_timer_trigger(&name, TimerTrigger::Calendar(expr)); }
                    TimerTrigger::OneShotUs(_) => {}
                }
            }
            return;
        }
        if let Some(name) = self.watchdog_timers.remove(&id) {
            if self.shutdown_mode.is_none() {
                log_fail(&format!("Watchdog timeout expired for {}", name));
                if let Some(rt) = self.units.get_mut(&name) {
                    rt.watchdog_timer_id = None;
                    rt.pending_stop_fail = true;
                }
                self.send_unit_signal(&name, shim::sigkill(), false);
            }
            return;
        }
        if let Some(name) = self.idle_timers.remove(&id) {
            if self.shutdown_mode.is_none() {
                let can_start = self.units.get(&name).map_or(false, |rt| {
                    rt.want_start
                        && !rt.state.is_active()
                        && !rt.state.is_transitioning()
                        && !rt.spec.after.iter().any(|a| {
                            let ca = self.resolve_alias(a);
                            self.units
                                .get(&ca)
                                .map_or(false, |drt| drt.want_start || drt.state == UnitState::Activating)
                        })
                });
                if can_start {
                    self.start_unit_now(&name);
                }
            }
            return;
        }
        if let Some(name) = self.restart_timers.remove(&id) {
            if self.shutdown_mode.is_none() {
                if let Some(rt) = self.units.get_mut(&name) {
                    rt.restart_timer_id = None;
                }
                self.start_unit_now(&name);
            }
            return;
        }
        if let Some(name) = self.start_timers.remove(&id) {
            if let Some(rt) = self.units.get(&name) {
                if rt.state == UnitState::Activating {
                    self.begin_stop_after_post_fail(&name, "start timeout exceeded");
                }
            }
            return;
        }
        if let Some(name) = self.stop_timers.remove(&id) {
            let (stopping, send_kill) = self
                .units
                .get(&name)
                .map_or((false, false), |r| (r.state == UnitState::Stopping, r.spec.send_sigkill));
            if stopping {
                if send_kill {
                    let kill = shim::sigkill();
                    self.send_unit_signal(&name, kill, false);
                } else {
                    self.enter_stop_post(&name, 0, true);
                }
            }
        }
    }

    fn mark_target_reached(&mut self, name: &str, fallback_desc: &str) {
        let desc = if let Some(rt) = self.units.get_mut(name) {
            rt.state = UnitState::ActiveExited;
            rt.phase = ExecPhase::Exited;
            rt.satisfied = true;
            rt.since_ts = Some(now_secs());
            rt.phase_started_at = None;
            if rt.spec.description.is_empty() {
                fallback_desc.to_string()
            } else {
                rt.spec.description.clone()
            }
        } else {
            fallback_desc.to_string()
        };
        log_ok(&format!("Reached target {}", desc));
    }

    fn advance_shutdown_to_umount(&mut self) {
        if self.shutdown_phase != ShutdownPhase::StoppingServices {
            return;
        }
        self.mark_target_reached(SHUTDOWN_TARGET_NAME, "System Shutdown");
        self.shutdown_phase = ShutdownPhase::Unmounting;
        let tid = self.shutdown_timer_id.take();
        self.cancel_timer(tid);

        let has_umount_svc = self.units.contains_key("magnum-umount.service");
        if has_umount_svc {
            self.shutdown_timer_id = Some(self.alloc_timer(5000));
            self.start_unit_now("magnum-umount.service");
        } else if let Some(mode) = self.shutdown_mode {
            self.finish_shutdown(mode);
        }
    }

    fn finish_shutdown(&mut self, mode: i32) {
        if self.shutdown_phase == ShutdownPhase::Done {
            return;
        }
        self.shutdown_phase = ShutdownPhase::Done;
        let tid = self.shutdown_timer_id.take();
        self.cancel_timer(tid);
        self.mark_target_reached(UMOUNT_TARGET_NAME, "Unmount All Filesystems");
        self.mark_target_reached(FINAL_TARGET_NAME, "Late Shutdown Services");
        let (target, desc) = match mode {
            1 => (POWEROFF_TARGET_NAME, "System Power Off"),
            2 => (HALT_TARGET_NAME, "System Halt"),
            _ => (REBOOT_TARGET_NAME, "System Reboot"),
        };
        self.mark_target_reached(target, desc);
        shim::reboot(mode);
    }

    pub fn begin_shutdown(&mut self, mode: i32) {
        if self.shutdown_mode.is_some() {
            return;
        }
        self.shutdown_mode = Some(mode);
        self.shutdown_phase = ShutdownPhase::StoppingServices;
        shim::set_console_shutdown_mode(true);
        self.update_console_tty_exclusions();
        // Mute cnputc (UART THR polling) before dropping TIOCCONS suppression so
        // neither flushed consmsgbuf bytes nor later kernel printfs interleave
        // byte-by-byte with status lines written through t_outq.
        shim::mute_kernel_console(true);
        self.disable_console_suppression();
        let label = match mode {
            1 => "Powering off",
            2 => "Halting",
            _ => "Rebooting",
        };
        // Let the systemctl client consume the OK reply and exit (and its shell
        // draw its prompt) before status output, then start on a fresh line.
        std::thread::sleep(std::time::Duration::from_millis(100));
        console_print("");
        console_print(&format!("{} system...", label));

        // Stop non-shutdown services in reverse dependency order.
        let mut live: Vec<(usize, String)> = self
            .units
            .iter()
            .filter(|(n, rt)| {
                !is_shutdown_phase_unit(n)
                    && (rt.has_live_process()
                        || rt.state.is_active()
                        || rt.state.is_transitioning())
            })
            .map(|(n, rt)| (rt.spec.after.len(), n.clone()))
            .collect();
        live.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, n) in live {
            let _ = self.stop_unit(&n, false);
        }

        self.shutdown_timer_id = Some(self.alloc_timer(5000));
        self.check_shutdown_complete();
    }

    pub fn check_shutdown_complete(&mut self) {
        let Some(mode) = self.shutdown_mode else { return };
        match self.shutdown_phase {
            ShutdownPhase::StoppingServices => {
                if self
                    .units
                    .iter()
                    .any(|(n, rt)| !is_shutdown_phase_unit(n) && rt.has_live_process())
                {
                    return;
                }
                self.advance_shutdown_to_umount();
            }
            ShutdownPhase::Unmounting => {
                if self
                    .units
                    .get("magnum-umount.service")
                    .map_or(false, |rt| rt.has_live_process() || rt.state == UnitState::Activating)
                {
                    return;
                }
                self.finish_shutdown(mode);
            }
            ShutdownPhase::None | ShutdownPhase::Done => {}
        }
    }

    pub fn boot_initial_target(&mut self) {
        match self.boot_mode.clone() {
            BootMode::Maintenance { service, .. } => {
                let target = if service == RESCUE_SERVICE_NAME {
                    console_print("Entering rescue mode (magnum-initd PID 1 active)...");
                    RESCUE_TARGET_NAME
                } else {
                    console_print("Entering emergency mode (magnum-initd PID 1 active)...");
                    EMERGENCY_TARGET_NAME
                };
                let mut seen = HashSet::new();
                let _ = self.queue_start_recursive(target, &mut seen);
                self.process_queue();
            }
            BootMode::Normal => {
                let target = self.default_target.clone();
                let mut seen = HashSet::new();
                if let Err(e) = self.queue_start_recursive(&target, &mut seen) {
                    log_fail(&format!("Failed to queue {}: {}", target, e));
                    let _ = self.queue_start_recursive(MULTI_USER_TARGET_NAME, &mut seen);
                }
                self.process_queue();
            }
        }
        self.try_bind_ctl();
    }
}

fn is_shutdown_phase_unit(name: &str) -> bool {
    matches!(
        name,
        SHUTDOWN_TARGET_NAME
            | UMOUNT_TARGET_NAME
            | FINAL_TARGET_NAME
            | REBOOT_TARGET_NAME
            | POWEROFF_TARGET_NAME
            | HALT_TARGET_NAME
            | "magnum-umount.service"
            | "magnum-reboot.service"
            | "magnum-poweroff.service"
            | "magnum-halt.service"
    )
}

fn resolve_in_map(aliases: &HashMap<String, String>, name: &str) -> String {
    let mut cur = normalize_name(name);
    for _ in 0..8 {
        if let Some(next) = aliases.get(&cur) {
            if next == &cur {
                break;
            }
            cur = next.clone();
        } else {
            break;
        }
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_parser_covers_systemd_calendar_forms() {
        for expr in [
            "Thu,Fri 2012-*-1,5 11:12:13",
            "2003-03-05T05:40:00 UTC",
            "Wed, 17:48",
            "Mon..Fri,Sun *-*-* 09:00",
            "*-02~03",
            "~03",
            "Mon *-05~07/1 00:00 UTC",
            "2003-02..04-05",
            "2028",
            "03-05 08:05:40",
            "12..14:10,20,30",
            "05:40:23.4200004/3.1700005",
            "weekly Pacific/Auckland",
            "semiannually",
            "Sun..Mon *-*-* 00:00",
        ] {
            assert!(calendar_expr_is_valid(expr), "expected valid calendar expression: {expr}");
        }
        for expr in ["Funday 10:00", "*-13-01", "25:00", "*-*-* 10:80:00", "garbage"] {
            assert!(!calendar_expr_is_valid(expr), "expected invalid calendar expression: {expr}");
        }
    }

    #[test]
    fn calendar_last_day_offsets_and_fractional_steps_parse() {
        let expr = parse_calendar_expr("*-02~03 05:40:23.4200004/3.1700005").unwrap();
        assert!(expr.day.matches_day(26, 28));
        assert!(!expr.day.matches_day(25, 28));
        assert_eq!(expr.second.first_match(23_000_000, 23_999_999), Some(23_420_000));
    }

    #[test]
    fn alias_resolution_follows_chains() {
        let mut map = HashMap::new();
        map.insert("default.target".to_string(), "graphical.target".to_string());
        map.insert("graphical.target".to_string(), "multi-user.target".to_string());
        assert_eq!(resolve_in_map(&map, "default.target"), "multi-user.target");
        assert_eq!(resolve_in_map(&map, "sshd"), "sshd.service");
    }

    #[test]
    fn emergency_and_rescue_mode_synthesize_expected_graph() {
        let mut mgr = Manager::new(
            -1,
            BootMode::Maintenance {
                service: EMERGENCY_SERVICE_NAME.to_string(),
                pending_target: "multi-user.target".to_string(),
                in_shell: true,
                continuing_to_default: false,
            },
        );
        mgr.synthesize_emergency_units();

        let etgt = &mgr.units[EMERGENCY_TARGET_NAME].spec;
        assert_eq!(etgt.requires, vec![EMERGENCY_SERVICE_NAME]);
        assert!(etgt.allow_isolate);
        let esvc = &mgr.units[EMERGENCY_SERVICE_NAME].spec;
        assert!(!esvc.default_dependencies);
        assert_eq!(
            esvc.exec_start[0].argv,
            vec!["/usr/lib/magnum-initd/sulogin-shell", "emergency"]
        );

        let rtgt = &mgr.units[RESCUE_TARGET_NAME].spec;
        assert_eq!(rtgt.requires, vec![SYSINIT_TARGET_NAME, RESCUE_SERVICE_NAME]);
        assert!(rtgt.allow_isolate);
        let rsvc = &mgr.units[RESCUE_SERVICE_NAME].spec;
        assert_eq!(
            rsvc.exec_start[0].argv,
            vec!["/usr/lib/magnum-initd/sulogin-shell", "rescue"]
        );

        let sysinit = &mgr.units[SYSINIT_TARGET_NAME].spec;
        assert_eq!(sysinit.wants, vec![LOCAL_FS_TARGET_NAME, SWAP_TARGET_NAME]);
        let local_fs = &mgr.units[LOCAL_FS_TARGET_NAME].spec;
        assert_eq!(local_fs.after, vec![LOCAL_FS_PRE_TARGET_NAME]);
        assert!(mgr.units[LOCAL_FS_PRE_TARGET_NAME].spec.refuse_manual_start);
        assert!(mgr.units[SHUTDOWN_TARGET_NAME].spec.refuse_manual_start);
        assert!(mgr.units[REBOOT_TARGET_NAME].spec.allow_isolate);
        assert!(mgr.check_manual_start_allowed(LOCAL_FS_PRE_TARGET_NAME).is_err());
        assert!(mgr.check_manual_start_allowed(SHUTDOWN_TARGET_NAME).is_err());
    }
}
