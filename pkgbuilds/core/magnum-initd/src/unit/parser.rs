//! systemd unit file parser with line continuations, drop-in overrides,
//! validation (including multiple `ExecStart=` only for `Type=oneshot`),
//! resource limits, CPU affinity, and command prefix parsing.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::protocol::{UNIT_DIRS, normalize_name};
use crate::unit::spec::{
    CmdSpec, KillMode, LoadState, PathWatchKind, RestartPolicy, RlimitSpec, SocketListenSpec,
    UnitKind, UnitSpec, UnitType,
};

pub fn split_cmdline(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut started = false;

    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                cur.push(c);
            }
        } else if in_double {
            match c {
                '"' => in_double = false,
                '\\' => {
                    if let Some(nc) = chars.next() {
                        cur.push(nc);
                    }
                }
                _ => cur.push(c),
            }
        } else {
            match c {
                '\'' => {
                    in_single = true;
                    started = true;
                }
                '"' => {
                    in_double = true;
                    started = true;
                }
                '\\' => {
                    started = true;
                    if let Some(nc) = chars.next() {
                        cur.push(nc);
                    }
                }
                c if c.is_whitespace() => {
                    if started {
                        args.push(std::mem::take(&mut cur));
                        started = false;
                    }
                }
                _ => {
                    cur.push(c);
                    started = true;
                }
            }
        }
    }
    if started {
        args.push(cur);
    }
    args
}

pub fn parse_cmd(raw: &str) -> Option<CmdSpec> {
    let mut s = raw.trim();
    let mut ignore_fail = false;
    let mut has_argv0 = false;
    let mut no_env_expand = false;
    let mut privileged = false;

    loop {
        if let Some(rest) = s.strip_prefix('-') {
            ignore_fail = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix('@') {
            has_argv0 = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix(':') {
            no_env_expand = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix("!!") {
            privileged = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix('!') {
            privileged = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix('+') {
            privileged = true;
            s = rest;
        } else {
            break;
        }
    }

    let mut argv = split_cmdline(s);
    if argv.is_empty() {
        return None;
    }

    let argv0 = if has_argv0 && argv.len() >= 2 {
        let exe = argv[0].clone();
        let custom = argv.remove(1);
        argv[0] = exe;
        Some(custom)
    } else {
        None
    };

    Some(CmdSpec {
        argv,
        argv0,
        ignore_fail,
        no_env_expand,
        privileged,
    })
}

pub fn parse_bool(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "yes" | "true" | "1" | "on"
    )
}

pub fn parse_duration_us(s: &str) -> i64 {
    let s = s.trim();
    if s.eq_ignore_ascii_case("infinity") {
        return 0;
    }
    let parse_f = |num: &str, mult: f64| -> Option<i64> {
        let v = num.trim().parse::<f64>().ok()?;
        let us = (v * mult).round();
        Some(us.clamp(0.0, i64::MAX as f64) as i64)
    };
    if let Some(v) = s.strip_suffix("ns") {
        parse_f(v, 0.001).unwrap_or(1)
    } else if let Some(v) = s.strip_suffix("us") {
        parse_f(v, 1.0).unwrap_or(1)
    } else if let Some(v) = s.strip_suffix("ms") {
        parse_f(v, 1_000.0).unwrap_or(1_000_000)
    } else if let Some(v) = s.strip_suffix("min") {
        parse_f(v, 60_000_000.0).unwrap_or(60_000_000)
    } else if let Some(v) = s.strip_suffix("s") {
        parse_f(v, 1_000_000.0).unwrap_or(1_000_000)
    } else if let Some(v) = s.strip_suffix("m") {
        parse_f(v, 60_000_000.0).unwrap_or(60_000_000)
    } else if let Some(v) = s.strip_suffix("h") {
        parse_f(v, 3_600_000_000.0).unwrap_or(3_600_000_000)
    } else if let Some(v) = s.strip_suffix("d") {
        parse_f(v, 86_400_000_000.0).unwrap_or(86_400_000_000)
    } else {
        parse_f(s, 1_000_000.0).unwrap_or(1_000_000)
    }
}

pub fn parse_duration_ms(s: &str) -> i64 {
    parse_duration_us(s) / 1000
}

fn parse_limit_value(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("infinity") {
        return Some(u64::MAX);
    }
    let (num, mult) = if let Some(v) = s.strip_suffix('K').or_else(|| s.strip_suffix('k')) {
        (v, 1024u64)
    } else if let Some(v) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) {
        (v, 1024u64 * 1024)
    } else if let Some(v) = s.strip_suffix('G').or_else(|| s.strip_suffix('g')) {
        (v, 1024u64 * 1024 * 1024)
    } else if let Some(v) = s.strip_suffix('T').or_else(|| s.strip_suffix('t')) {
        (v, 1024u64 * 1024 * 1024 * 1024)
    } else {
        (s, 1u64)
    };
    num.trim().parse::<u64>().ok().map(|v| v.saturating_mul(mult))
}

pub fn parse_rlimit_pair(resource_id: i32, raw: &str) -> Option<RlimitSpec> {
    let s = raw.trim();
    if let Some((soft_s, hard_s)) = s.split_once(':') {
        let soft = parse_limit_value(soft_s)?;
        let hard = parse_limit_value(hard_s)?;
        Some(RlimitSpec { resource_id, soft, hard })
    } else {
        let v = parse_limit_value(s)?;
        Some(RlimitSpec { resource_id, soft: v, hard: v })
    }
}

pub fn parse_cpuset(raw: &str) -> Vec<i32> {
    let mut cpus = Vec::new();
    for tok in raw.split(|c: char| c.is_whitespace() || c == ',') {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        if let Some((a, b)) = tok.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<i32>(), b.trim().parse::<i32>()) {
                if start >= 0 && end >= start && (end - start) < 1024 {
                    for id in start..=end {
                        if !cpus.contains(&id) {
                            cpus.push(id);
                        }
                    }
                }
            }
        } else if let Ok(id) = tok.parse::<i32>() {
            if id >= 0 && !cpus.contains(&id) {
                cpus.push(id);
            }
        }
    }
    cpus
}

pub fn expand_specifiers(s: &str, name: &str, instance: &str) -> String {
    let prefix = name.rsplit_once('.').map(|(a, _)| a).unwrap_or(name);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('%') => out.push('%'),
                Some('i') | Some('I') => out.push_str(instance),
                Some('n') => out.push_str(name),
                Some('N') => out.push_str(prefix),
                Some('p') | Some('P') => out.push_str(prefix.split('@').next().unwrap_or(prefix)),
                Some('t') => out.push_str("/run"),
                Some('S') => out.push_str("/var/lib"),
                Some('L') => out.push_str("/var/log"),
                Some('E') => out.push_str("/etc"),
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Join backslash-continued lines (ignoring comment lines starting with `#`/`;`).
fn logical_lines(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut acc = String::new();
    let mut continuing = false;

    for raw in content.lines() {
        let trimmed = raw.trim_end();
        if !continuing {
            let lead = trimmed.trim_start();
            if lead.is_empty() || lead.starts_with('#') || lead.starts_with(';') {
                continue;
            }
        }
        if let Some(without_bs) = trimmed.strip_suffix('\\') {
            acc.push_str(without_bs);
            acc.push(' ');
            continuing = true;
        } else {
            acc.push_str(trimmed);
            out.push(std::mem::take(&mut acc));
            continuing = false;
        }
    }
    if !acc.trim().is_empty() {
        out.push(acc);
    }
    out
}

fn push_cmd_list(target: &mut Vec<CmdSpec>, val: &str) {
    if val.is_empty() {
        target.clear();
    } else if let Some(cmd) = parse_cmd(val) {
        target.push(cmd);
    }
}

fn set_rlimit(rlimits: &mut Vec<RlimitSpec>, resource_id: i32, val: &str) {
    if val.is_empty() {
        rlimits.retain(|r| r.resource_id != resource_id);
        return;
    }
    if let Some(spec) = parse_rlimit_pair(resource_id, val) {
        if let Some(existing) = rlimits.iter_mut().find(|r| r.resource_id == resource_id) {
            *existing = spec;
        } else {
            rlimits.push(spec);
        }
    }
}

fn apply_unit_content(spec: &mut UnitSpec, content: &str, name: &str, instance: &str) {
    let mut section = String::new();
    for line in logical_lines(content) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let Some((k, v_raw)) = line.split_once('=') else { continue };
        let key = k.trim();
        let val = expand_specifiers(v_raw.trim(), name, instance);

        match (section.as_str(), key) {
            ("Unit", "Description") => spec.description = val,
            ("Unit", "After") => {
                if val.is_empty() { spec.after.clear(); }
                else { spec.after.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "Before") => {
                if val.is_empty() { spec.before.clear(); }
                else { spec.before.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "Wants") => {
                if val.is_empty() { spec.wants.clear(); }
                else { spec.wants.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "Requires") => {
                if val.is_empty() { spec.requires.clear(); }
                else { spec.requires.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "BindsTo") => {
                if val.is_empty() { spec.binds_to.clear(); }
                else { spec.binds_to.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "PartOf") => {
                if val.is_empty() { spec.part_of.clear(); }
                else { spec.part_of.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "Conflicts") => {
                if val.is_empty() { spec.conflicts.clear(); }
                else { spec.conflicts.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "OnFailure") => {
                if val.is_empty() { spec.on_failure.clear(); }
                else { spec.on_failure.extend(val.split_whitespace().map(normalize_name)); }
            }
            ("Unit", "AllowIsolate") => spec.allow_isolate = parse_bool(&val),
            ("Unit", "DefaultDependencies") => spec.default_dependencies = parse_bool(&val),
            ("Unit", "RefuseManualStart") => spec.refuse_manual_start = parse_bool(&val),
            ("Unit", "RefuseManualStop") => spec.refuse_manual_stop = parse_bool(&val),
            ("Unit", "StartLimitIntervalSec") | ("Unit", "StartLimitInterval") => {
                spec.start_limit_interval_ms = parse_duration_ms(&val);
            }
            ("Unit", "StartLimitBurst") => {
                if let Ok(n) = val.parse::<u32>() {
                    spec.start_limit_burst = n;
                }
            }

            ("Install", "Alias") => {
                for a in val.split_whitespace().map(normalize_name) {
                    if !spec.aliases.contains(&a) {
                        spec.aliases.push(a);
                    }
                }
            }

            ("Service", "Type") => {
                spec.unit_type = match val.as_str() {
                    "forking" => UnitType::Forking,
                    "oneshot" => UnitType::Oneshot,
                    "exec" => UnitType::Exec,
                    "notify" => UnitType::Notify,
                    "idle" => UnitType::Idle,
                    _ => UnitType::Simple,
                };
            }
            ("Service", "ExecCondition") => push_cmd_list(&mut spec.exec_condition, &val),
            ("Service", "ExecStartPre") => push_cmd_list(&mut spec.exec_start_pre, &val),
            ("Service", "ExecStart") => push_cmd_list(&mut spec.exec_start, &val),
            ("Service", "ExecStartPost") => push_cmd_list(&mut spec.exec_start_post, &val),
            ("Service", "ExecReload") => push_cmd_list(&mut spec.exec_reload, &val),
            ("Service", "ExecStop") => push_cmd_list(&mut spec.exec_stop, &val),
            ("Service", "ExecStopPost") => push_cmd_list(&mut spec.exec_stop_post, &val),
            ("Service", "Restart") => {
                spec.restart = match val.as_str() {
                    "always" => RestartPolicy::Always,
                    "on-success" => RestartPolicy::OnSuccess,
                    "on-failure" => RestartPolicy::OnFailure,
                    "on-abnormal" => RestartPolicy::OnAbnormal,
                    "on-abort" => RestartPolicy::OnAbort,
                    _ => RestartPolicy::No,
                };
            }
            ("Service", "RestartSec") => spec.restart_sec_ms = parse_duration_ms(&val),
            ("Service", "RestartPreventExitStatus") => {
                if val.is_empty() {
                    spec.restart_prevent_exit_status.clear();
                } else {
                    for tok in val.split_whitespace() {
                        if let Ok(code) = tok.parse::<i32>() {
                            spec.restart_prevent_exit_status.push(code);
                        }
                    }
                }
            }
            ("Service", "SuccessExitStatus") => {
                if val.is_empty() {
                    spec.success_exit_status.clear();
                } else {
                    for tok in val.split_whitespace() {
                        if let Ok(code) = tok.parse::<i32>() {
                            spec.success_exit_status.push(code);
                        }
                    }
                }
            }
            ("Service", "WatchdogSec") => spec.watchdog_sec_ms = parse_duration_ms(&val),
            ("Service", "TimeoutStartSec") => spec.timeout_start_ms = parse_duration_ms(&val),
            ("Service", "TimeoutStopSec") => spec.timeout_stop_ms = parse_duration_ms(&val),
            ("Service", "TimeoutSec") => {
                let ms = parse_duration_ms(&val);
                spec.timeout_start_ms = ms;
                spec.timeout_stop_ms = ms;
            }
            ("Service", "RemainAfterExit") => spec.remain_after_exit = parse_bool(&val),
            ("Service", "KillMode") => {
                spec.kill_mode = match val.as_str() {
                    "process" => KillMode::Process,
                    "mixed" => KillMode::Mixed,
                    "none" => KillMode::None,
                    _ => KillMode::ControlGroup,
                };
            }
            ("Service", "KillSignal") => {
                if !val.is_empty() {
                    spec.kill_signal = val;
                }
            }
            ("Service", "SendSIGKILL") => spec.send_sigkill = parse_bool(&val),
            ("Service", "User") => spec.user = if val.is_empty() { None } else { Some(val) },
            ("Service", "Group") => spec.group = if val.is_empty() { None } else { Some(val) },
            ("Service", "LoginClass") | ("Service", "X-FreeBSD-LoginClass") => {
                spec.login_class = if val.is_empty() { None } else { Some(val) };
            }
            ("Service", "WorkingDirectory") => {
                if val.is_empty() {
                    spec.working_dir = None;
                    spec.working_dir_optional = false;
                } else if let Some(rest) = val.strip_prefix('-') {
                    spec.working_dir = if rest.is_empty() { None } else { Some(rest.to_string()) };
                    spec.working_dir_optional = spec.working_dir.is_some();
                } else {
                    spec.working_dir = Some(val);
                    spec.working_dir_optional = false;
                }
            }
            ("Service", "RootDirectory") => {
                spec.root_dir = if val.is_empty() { None } else { Some(val) };
            }
            ("Service", "PIDFile") => {
                spec.pid_file = if val.is_empty() { None } else { Some(val) };
            }
            ("Service", "StandardInput") => {
                spec.std_in_tty = matches!(val.as_str(), "tty" | "tty-force" | "tty-fail");
            }
            ("Service", "TTYPath") => {
                spec.tty_path = if val.is_empty() { None } else { Some(val) };
            }
            ("Service", "TTYReset") => spec.tty_reset = parse_bool(&val),
            ("Service", "Nice") => {
                spec.nice = if val.is_empty() {
                    None
                } else {
                    val.parse::<i32>().ok().map(|n| n.clamp(-20, 20))
                };
            }
            ("Service", "UMask") => {
                spec.umask = if val.is_empty() {
                    None
                } else {
                    u32::from_str_radix(&val, 8).ok()
                };
            }
            ("Service", "CPUAffinity") => {
                if val.is_empty() {
                    spec.cpu_affinity.clear();
                } else {
                    spec.cpu_affinity.extend(parse_cpuset(&val));
                }
            }
            ("Service", "RuntimeDirectory") => {
                if val.is_empty() { spec.runtime_dirs.clear(); }
                else { spec.runtime_dirs.extend(val.split_whitespace().map(str::to_string)); }
            }
            ("Service", "StateDirectory") => {
                if val.is_empty() { spec.state_dirs.clear(); }
                else { spec.state_dirs.extend(val.split_whitespace().map(str::to_string)); }
            }
            ("Service", "LogsDirectory") => {
                if val.is_empty() { spec.logs_dirs.clear(); }
                else { spec.logs_dirs.extend(val.split_whitespace().map(str::to_string)); }
            }
            ("Service", "NotifyAccess") => {
                spec.notify_access = !matches!(val.as_str(), "none" | "");
            }
            ("Service", "LimitNOFILE") => set_rlimit(&mut spec.rlimits, 0, &val),
            ("Service", "LimitNPROC") => set_rlimit(&mut spec.rlimits, 1, &val),
            ("Service", "LimitCORE") => set_rlimit(&mut spec.rlimits, 2, &val),
            ("Service", "LimitAS") => set_rlimit(&mut spec.rlimits, 3, &val),
            ("Service", "LimitDATA") => set_rlimit(&mut spec.rlimits, 4, &val),
            ("Service", "LimitSTACK") => set_rlimit(&mut spec.rlimits, 5, &val),
            ("Service", "LimitFSIZE") => set_rlimit(&mut spec.rlimits, 6, &val),
            ("Service", "LimitMEMLOCK") => set_rlimit(&mut spec.rlimits, 7, &val),
            ("Service", "LimitCPU") => set_rlimit(&mut spec.rlimits, 8, &val),
            ("Service", "Environment") => {
                if val.is_empty() {
                    spec.env.clear();
                } else {
                    for tok in split_cmdline(&val) {
                        if let Some((ek, ev)) = tok.split_once('=') {
                            spec.env.push((ek.to_string(), ev.to_string()));
                        }
                    }
                }
            }
            ("Service", "EnvironmentFile") => {
                if val.is_empty() {
                    spec.env_files.clear();
                } else if let Some(rest) = val.strip_prefix('-') {
                    spec.env_files.push((rest.to_string(), true));
                } else {
                    spec.env_files.push((val, false));
                }
            }

            ("Socket", "ListenStream") => {
                if val.is_empty() { spec.socket.listen.clear(); }
                else { spec.socket.listen.push(SocketListenSpec::Stream(val)); }
            }
            ("Socket", "ListenDatagram") => {
                if val.is_empty() { spec.socket.listen.clear(); }
                else { spec.socket.listen.push(SocketListenSpec::Datagram(val)); }
            }
            ("Socket", "ListenFIFO") => {
                if val.is_empty() { spec.socket.listen.clear(); }
                else { spec.socket.listen.push(SocketListenSpec::Fifo(val)); }
            }
            ("Socket", "Service") => {
                spec.socket.service = if val.is_empty() { None } else { Some(normalize_name(&val)) };
            }
            ("Socket", "SocketMode") => {
                if let Ok(m) = u32::from_str_radix(&val, 8) { spec.socket.socket_mode = m; }
            }
            ("Socket", "DirectoryMode") => {
                if let Ok(m) = u32::from_str_radix(&val, 8) { spec.socket.directory_mode = m; }
            }
            ("Socket", "Accept") => spec.socket.accept = parse_bool(&val),
            ("Socket", "Backlog") => {
                if let Ok(b) = val.parse::<i32>() { spec.socket.backlog = b; }
            }
            ("Socket", "RemoveOnStop") => spec.socket.remove_on_stop = parse_bool(&val),

            ("Timer", "OnBootSec") | ("Timer", "OnStartupSec") => {
                if val.is_empty() { spec.timer.on_boot_sec_us.clear(); }
                else { spec.timer.on_boot_sec_us.push(parse_duration_us(&val)); }
            }
            ("Timer", "OnActiveSec") => {
                if val.is_empty() { spec.timer.on_active_sec_us.clear(); }
                else { spec.timer.on_active_sec_us.push(parse_duration_us(&val)); }
            }
            ("Timer", "OnUnitActiveSec") => {
                if val.is_empty() { spec.timer.on_unit_active_sec_us.clear(); }
                else { spec.timer.on_unit_active_sec_us.push(parse_duration_us(&val)); }
            }
            ("Timer", "OnUnitInactiveSec") => {
                if val.is_empty() { spec.timer.on_unit_inactive_sec_us.clear(); }
                else { spec.timer.on_unit_inactive_sec_us.push(parse_duration_us(&val)); }
            }
            ("Timer", "OnCalendar") => {
                if val.is_empty() { spec.timer.on_calendar.clear(); }
                else { spec.timer.on_calendar.push(val); }
            }
            ("Timer", "Unit") => {
                spec.timer.unit = if val.is_empty() { None } else { Some(normalize_name(&val)) };
            }
            ("Timer", "Persistent") => spec.timer.persistent = parse_bool(&val),

            ("Path", "PathExists") => {
                if val.is_empty() { spec.path.watches.clear(); }
                else { spec.path.watches.push(PathWatchKind::Exists(val)); }
            }
            ("Path", "PathExistsGlob") => {
                if val.is_empty() { spec.path.watches.clear(); }
                else { spec.path.watches.push(PathWatchKind::ExistsGlob(val)); }
            }
            ("Path", "PathChanged") => {
                if val.is_empty() { spec.path.watches.clear(); }
                else { spec.path.watches.push(PathWatchKind::Changed(val)); }
            }
            ("Path", "PathModified") => {
                if val.is_empty() { spec.path.watches.clear(); }
                else { spec.path.watches.push(PathWatchKind::Modified(val)); }
            }
            ("Path", "DirectoryNotEmpty") => {
                if val.is_empty() { spec.path.watches.clear(); }
                else { spec.path.watches.push(PathWatchKind::DirectoryNotEmpty(val)); }
            }
            ("Path", "Unit") => {
                spec.path.unit = if val.is_empty() { None } else { Some(normalize_name(&val)) };
            }
            ("Path", "MakeDirectory") => spec.path.make_directory = parse_bool(&val),
            ("Path", "DirectoryMode") => {
                if let Ok(m) = u32::from_str_radix(&val, 8) { spec.path.directory_mode = m; }
            }
            _ => {}
        }
    }
}

fn validate_unit_spec(spec: &mut UnitSpec) {
    match spec.kind {
        UnitKind::Service => {
            if spec.exec_start.len() > 1 && spec.unit_type != UnitType::Oneshot {
                spec.load_state = LoadState::Error(format!(
                    "Unit {} has more than one ExecStart= setting, which is only allowed for Type=oneshot services.",
                    spec.name
                ));
            }
            if spec.unit_type == UnitType::Notify || spec.watchdog_sec_ms > 0 {
                spec.notify_access = true;
            }
        }
        UnitKind::Socket => {
            if spec.socket.listen.is_empty() {
                spec.load_state = LoadState::Error(format!(
                    "Socket unit {} has no ListenStream=/ListenDatagram=/ListenFIFO= directive.",
                    spec.name
                ));
            }
        }
        UnitKind::Timer => {
            let t = &spec.timer;
            if t.on_boot_sec_us.is_empty()
                && t.on_active_sec_us.is_empty()
                && t.on_unit_active_sec_us.is_empty()
                && t.on_unit_inactive_sec_us.is_empty()
                && t.on_calendar.is_empty()
            {
                spec.load_state = LoadState::Error(format!(
                    "Timer unit {} lacks value setting. Refusing.",
                    spec.name
                ));
            } else if let Some(expr) = t.on_calendar.iter().find(|expr| !crate::manager::calendar_expr_is_valid(expr)) {
                    spec.load_state = LoadState::Error(format!(
                        "Timer unit {} has unsupported or invalid OnCalendar={}.",
                        spec.name, expr
                    ));
            }
        }
        UnitKind::Path => {
            if spec.path.watches.is_empty() {
                spec.load_state = LoadState::Error(format!(
                    "Path unit {} lacks path trigger directive.",
                    spec.name
                ));
            }
        }
        UnitKind::Target => {}
    }
}

pub fn parse_unit_str(name: &str, source_path: &str, instance: &str, content: &str) -> UnitSpec {
    let mut spec = UnitSpec::new(name.to_string(), source_path.to_string());
    apply_unit_content(&mut spec, content, name, instance);
    if spec.description.is_empty() {
        spec.description = name.to_string();
    }
    validate_unit_spec(&mut spec);
    spec
}

fn collect_dropins(name: &str) -> Vec<std::path::PathBuf> {
    let mut by_filename: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    let mut dir_names = vec![format!("{}.d", name)];
    if let Some((_, _, ext)) = crate::protocol::split_template(name) {
        dir_names.push(format!("{}.d", ext));
        if let Some((left, _, _)) = crate::protocol::split_template(name) {
            dir_names.push(format!("{}@.{}.d", left, ext));
        }
    }

    // Iterate lower-precedence -> higher-precedence so /etc overrides /run overrides /usr/lib.
    for unit_dir in UNIT_DIRS.iter().rev() {
        for dname in &dir_names {
            let dropdir = Path::new(unit_dir).join(dname);
            let Ok(entries) = fs::read_dir(&dropdir) else { continue };
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                        if fname.ends_with(".conf") {
                            by_filename.insert(fname.to_string(), p);
                        }
                    }
                }
            }
        }
    }
    by_filename.into_values().collect()
}

pub fn load_unit_with_dropins(name: &str, path: &Path, instance: &str) -> Option<UnitSpec> {
    let content = fs::read_to_string(path).ok()?;
    let mut spec = UnitSpec::new(name.to_string(), path.to_string_lossy().into_owned());
    apply_unit_content(&mut spec, &content, name, instance);

    for dropin in collect_dropins(name) {
        if let Ok(dc) = fs::read_to_string(&dropin) {
            apply_unit_content(&mut spec, &dc, name, instance);
            spec.dropin_paths.push(dropin.to_string_lossy().into_owned());
        }
    }

    if spec.description.is_empty() {
        spec.description = name.to_string();
    }
    validate_unit_spec(&mut spec);
    Some(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oneshot_allows_multiple_exec_start() {
        let src = r#"
[Unit]
Description=Early setup

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/echo one
ExecStart=-/usr/bin/echo two
ExecStartPost=/usr/bin/echo post1
ExecStartPost=/usr/bin/echo post2
"#;
        let spec = parse_unit_str("setup.service", "/etc/systemd/system/setup.service", "", src);
        assert_eq!(spec.load_state, LoadState::Loaded);
        assert_eq!(spec.unit_type, UnitType::Oneshot);
        assert_eq!(spec.exec_start.len(), 2);
        assert!(!spec.exec_start[0].ignore_fail);
        assert!(spec.exec_start[1].ignore_fail);
        assert_eq!(spec.exec_start_post.len(), 2);
    }

    #[test]
    fn simple_rejects_multiple_exec_start() {
        let src = r#"
[Service]
Type=simple
ExecStart=/usr/bin/foo
ExecStart=/usr/bin/bar
"#;
        let spec = parse_unit_str("bad.service", "/etc/systemd/system/bad.service", "", src);
        assert!(matches!(spec.load_state, LoadState::Error(_)));
    }

    #[test]
    fn empty_exec_start_resets_list() {
        let src = r#"
[Service]
Type=simple
ExecStart=/usr/bin/foo
ExecStart=
ExecStart=/usr/bin/bar
"#;
        let spec = parse_unit_str("reset.service", "/etc/systemd/system/reset.service", "", src);
        assert_eq!(spec.load_state, LoadState::Loaded);
        assert_eq!(spec.exec_start.len(), 1);
        assert_eq!(spec.exec_start[0].argv, vec!["/usr/bin/bar"]);
    }

    #[test]
    fn line_continuation_and_prefixes() {
        let src = r#"
[Service]
Type=oneshot
ExecStart=-@/usr/bin/foo custom0 \
    --flag value
ExecStartPost=+/usr/bin/post-helper
"#;
        let spec = parse_unit_str("cont.service", "/etc/systemd/system/cont.service", "", src);
        assert_eq!(spec.load_state, LoadState::Loaded);
        assert!(spec.exec_start[0].ignore_fail);
        assert_eq!(spec.exec_start[0].argv0.as_deref(), Some("custom0"));
        assert_eq!(spec.exec_start[0].argv, vec!["/usr/bin/foo", "--flag", "value"]);
        assert!(spec.exec_start_post[0].privileged);
    }

    #[test]
    fn parses_optional_working_directory() {
        let mut spec = UnitSpec::new("test.service".into(), "test".into());
        apply_unit_content(&mut spec, "[Service]\nWorkingDirectory=-/root\n", "test.service", "");
        assert_eq!(spec.working_dir.as_deref(), Some("/root"));
        assert!(spec.working_dir_optional);

        apply_unit_content(&mut spec, "[Service]\nWorkingDirectory=/var\n", "test.service", "");
        assert_eq!(spec.working_dir.as_deref(), Some("/var"));
        assert!(!spec.working_dir_optional);

        apply_unit_content(&mut spec, "[Service]\nWorkingDirectory=\n", "test.service", "");
        assert_eq!(spec.working_dir, None);
        assert!(!spec.working_dir_optional);
    }

    #[test]
    fn parse_limits_cpuset_and_durations() {
        assert_eq!(parse_duration_ms("500ms"), 500);
        assert_eq!(parse_duration_ms("2s"), 2000);
        assert_eq!(parse_duration_ms("2min"), 120_000);
        assert_eq!(parse_rlimit_pair(0, "1024:4096"), Some(RlimitSpec { resource_id: 0, soft: 1024, hard: 4096 }));
        assert_eq!(parse_rlimit_pair(2, "infinity"), Some(RlimitSpec { resource_id: 2, soft: u64::MAX, hard: u64::MAX }));
        assert_eq!(parse_cpuset("0-2,5 7-8"), vec![0, 1, 2, 5, 7, 8]);
    }

    #[test]
    fn parse_socket_timer_and_path_units() {
        let sock = parse_unit_str(
            "demo.socket",
            "/etc/systemd/system/demo.socket",
            "",
            "[Socket]\nListenStream=/run/demo.sock\nListenStream=127.0.0.1:8080\nSocketMode=0660\nRemoveOnStop=yes\n",
        );
        assert_eq!(sock.kind, UnitKind::Socket);
        assert_eq!(sock.load_state, LoadState::Loaded);
        assert_eq!(sock.socket.listen.len(), 2);
        assert_eq!(sock.socket.socket_mode, 0o660);
        assert!(sock.socket.remove_on_stop);

        let timer = parse_unit_str(
            "backup.timer",
            "/etc/systemd/system/backup.timer",
            "",
            "[Timer]\nOnBootSec=10s\nOnUnitActiveSec=1h\nOnCalendar=daily\nOnCalendar=Mon..Fri 08:15 UTC\nUnit=backup.service\n",
        );
        assert_eq!(timer.kind, UnitKind::Timer);
        assert_eq!(timer.load_state, LoadState::Loaded);
        assert_eq!(timer.timer.on_boot_sec_us, vec![10_000_000]);
        assert_eq!(timer.timer.on_unit_active_sec_us, vec![3_600_000_000]);
        assert_eq!(timer.timer.on_calendar, vec!["daily", "Mon..Fri 08:15 UTC"]);

        let path = parse_unit_str(
            "watch.path",
            "/etc/systemd/system/watch.path",
            "",
            "[Path]\nPathChanged=/etc/foo.conf\nDirectoryNotEmpty=/var/spool/jobs\nMakeDirectory=yes\n",
        );
        assert_eq!(path.kind, UnitKind::Path);
        assert_eq!(path.load_state, LoadState::Loaded);
        assert_eq!(path.path.watches.len(), 2);
        assert!(path.path.make_directory);
    }

    #[test]
    fn parse_supervision_directives() {
        let svc = parse_unit_str(
            "daemon.service",
            "/etc/systemd/system/daemon.service",
            "",
            "[Unit]\nStartLimitIntervalSec=30s\nStartLimitBurst=3\n[Service]\nType=notify\nExecCondition=/usr/bin/true\nExecStart=/usr/bin/daemon\nWatchdogSec=15s\nSuccessExitStatus=0 143\nRestartPreventExitStatus=2 3\n",
        );
        assert_eq!(svc.load_state, LoadState::Loaded);
        assert_eq!(svc.start_limit_interval_ms, 30_000);
        assert_eq!(svc.start_limit_burst, 3);
        assert_eq!(svc.watchdog_sec_ms, 15_000);
        assert_eq!(svc.exec_condition.len(), 1);
        assert_eq!(svc.success_exit_status, vec![0, 143]);
        assert_eq!(svc.restart_prevent_exit_status, vec![2, 3]);
    }
}
