//! Unix domain socket IPC server for `systemctl`.

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::manager::{Manager, now_secs};
use crate::protocol::{
    EMERGENCY_TARGET_NAME, RESCUE_TARGET_NAME, UNIT_DIRS, is_supported_unit_file, normalize_name,
    unit_enablement_state,
};
use crate::shim;
use crate::unit::{ExecPhase, LoadState, UnitState};

pub fn drain_ctl(mgr: &mut Manager) {
    let mut accepted = Vec::new();
    if let Some(ref listener) = mgr.ctl_listener {
        loop {
            match listener.accept() {
                Ok((s, _)) => accepted.push(s),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }
    for s in accepted {
        handle_client(mgr, s);
    }
}

fn display_substate(rt: &crate::unit::UnitRt) -> (&'static str, &'static str) {
    match (rt.state, rt.phase) {
        (UnitState::ActiveRunning, ExecPhase::Listening) => ("active", "listening"),
        (UnitState::ActiveRunning, ExecPhase::WaitingTimer) => ("active", "waiting"),
        (UnitState::ActiveRunning, ExecPhase::WatchingPath) => ("active", "waiting"),
        _ => rt.state.as_pair(),
    }
}

fn format_status(mgr: &mut Manager, name: &str) -> (i32, String) {
    let req = normalize_name(name);
    let norm = mgr.resolve_alias(&req);
    if !mgr.units.contains_key(&norm) {
        return (4, format!("Unit {} could not be found.\n", req));
    }
    let pids = mgr.refresh_tracked_pids(&norm);
    let rt = &mgr.units[&norm];
    let (st, sub) = display_substate(rt);
    let dot = match rt.state {
        UnitState::ActiveRunning | UnitState::ActiveExited | UnitState::Reloading => {
            "\x1b[32m●\x1b[0m"
        }
        UnitState::Failed => "\x1b[31m×\x1b[0m",
        _ => "○",
    };
    let enabled = unit_enablement_state(&norm);
    let load = rt.spec.load_state.as_str();

    let mut out = format!(
        "{} {} - {}\n     Loaded: {} ({}; {})\n",
        dot, norm, rt.spec.description, load, rt.spec.source_path, enabled
    );
    if !rt.spec.dropin_paths.is_empty() {
        out.push_str(&format!("    Drop-In: {}\n", rt.spec.dropin_paths.join(", ")));
    }
    if let LoadState::Error(ref msg) = rt.spec.load_state {
        out.push_str(&format!("      Error: {}\n", msg));
    }
    out.push_str(&format!("     Active: {} ({})", st, sub));
    if let Some(ts) = rt.since_ts {
        let ago = now_secs().saturating_sub(ts);
        out.push_str(&format!("; {}s ago", ago));
    }
    out.push('\n');

    if let Some(ref text) = rt.status_text {
        out.push_str(&format!("     Status: \"{}\"\n", text));
    }
    if let Some(p) = rt.main_pid {
        out.push_str(&format!("   Main PID: {}\n", p));
    } else if let Some((code, sig)) = rt.last_exit {
        if sig != 0 {
            out.push_str(&format!("   Last Exit: killed by signal {}\n", sig));
        } else {
            out.push_str(&format!("   Last Exit: status={}\n", code));
        }
    }
    if !pids.is_empty() {
        out.push_str(&format!("      Tasks: {}\n", pids.len()));
        out.push_str(&format!("    Process: {}\n", pids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" ")));
    }
    if let Some(ref lp) = rt.log_path {
        if let Ok(txt) = fs::read_to_string(lp) {
            let lines: Vec<&str> = txt.lines().rev().take(10).collect();
            if !lines.is_empty() {
                out.push('\n');
                for l in lines.into_iter().rev() {
                    out.push_str(&format!("  {}\n", l));
                }
            }
        }
    }
    let rc = if rt.state.is_active() { 0 } else { 3 };
    (rc, out)
}

fn format_list_units(mgr: &Manager, opts: &[&str]) -> String {
    let show_all = opts.contains(&"--all");
    let only_failed = opts.contains(&"--failed");
    let type_filter = opts
        .iter()
        .find_map(|o| o.strip_prefix("--type="))
        .map(|s| s.to_string());
    let state_filter = opts
        .iter()
        .find_map(|o| o.strip_prefix("--state="))
        .map(|s| s.to_string());

    let mut out = format!(
        "{:<36} {:<10} {:<13} {:<10} {}\n",
        "UNIT", "LOAD", "ACTIVE", "SUB", "DESCRIPTION"
    );
    let mut count = 0usize;
    for (name, rt) in &mgr.units {
        if let Some(ref tf) = type_filter {
            let suffix = format!(".{}", tf);
            if !name.ends_with(&suffix) {
                continue;
            }
        }
        let (st, sub) = display_substate(rt);
        if let Some(ref sf) = state_filter {
            if st != sf && sub != sf {
                continue;
            }
        } else if only_failed {
            if rt.state != UnitState::Failed {
                continue;
            }
        } else if !show_all && rt.state == UnitState::Inactive {
            continue;
        }
        out.push_str(&format!(
            "{:<36} {:<10} {:<13} {:<10} {}\n",
            name,
            rt.spec.load_state.as_str(),
            st,
            sub,
            rt.spec.description
        ));
        count += 1;
    }
    out.push_str(&format!("\n{} loaded units listed.\n", count));
    if !show_all && !only_failed {
        out.push_str("To show all installed unit files use 'systemctl list-unit-files'.\n");
    }
    out
}

fn format_list_unit_files() -> String {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for dir in UNIT_DIRS {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for ent in entries.flatten() {
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
            if !is_supported_unit_file(name) || !seen.insert(name.to_string()) {
                continue;
            }
            let state = unit_enablement_state(name);
            rows.push((name.to_string(), state));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = format!("{:<40} {}\n", "UNIT FILE", "STATE");
    let count = rows.len();
    for (name, state) in rows {
        out.push_str(&format!("{:<40} {}\n", name, state));
    }
    out.push_str(&format!("\n{} unit files listed.\n", count));
    out
}

fn handle_client(mgr: &mut Manager, mut stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let euid = shim::peer_uid(stream.as_raw_fd());
    let mut line = String::new();
    {
        let mut r = BufReader::new(&stream);
        if r.read_line(&mut line).is_err() {
            return;
        }
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    let cmd = parts.first().copied().unwrap_or("");
    let rest = if parts.len() > 1 { &parts[1..] } else { &[] };
    let arg = rest.first().copied().unwrap_or("");

    let shutdown_command = matches!(cmd, "reboot" | "poweroff" | "halt");
    let privileged = matches!(
        cmd,
        "start"
            | "stop"
            | "restart"
            | "reload"
            | "reset-failed"
            | "isolate"
            | "default"
            | "rescue"
            | "emergency"
            | "daemon-reload"
    );
    let allowed =
        euid == 0 || (shutdown_command && shim::peer_in_group(stream.as_raw_fd(), "operator"));
    if (privileged || shutdown_command) && !allowed {
        let requirement = if shutdown_command {
            "root or operator group membership required"
        } else {
            "root required"
        };
        let _ = write!(stream, "ERR 1\nPermission denied ({requirement}).\n");
        return;
    }

    let (rc, body) = match cmd {
        "status" => format_status(mgr, arg),
        "list-units" | "" => (0, format_list_units(mgr, rest)),
        "list-unit-files" => (0, format_list_unit_files()),
        "get-default" => (0, format!("{}\n", mgr.default_target)),
        "is-active" => {
            let norm = mgr.resolve_alias(arg);
            match mgr.units.get(&norm) {
                Some(rt) => {
                    let (st, _) = rt.state.as_pair();
                    (if rt.state.is_active() { 0 } else { 3 }, format!("{}\n", st))
                }
                None => (3, "inactive\n".into()),
            }
        }
        "is-failed" => {
            let norm = mgr.resolve_alias(arg);
            match mgr.units.get(&norm) {
                Some(rt) => {
                    let (st, _) = rt.state.as_pair();
                    let failed = rt.state == UnitState::Failed;
                    (if failed { 0 } else { 1 }, format!("{}\n", st))
                }
                None => (1, "unknown\n".into()),
            }
        }
        "start" => {
            if let Err(e) = mgr.check_manual_start_allowed(arg) {
                let (rc, body) = (4, format!("Failed to start {}: {}\n", normalize_name(arg), e));
                let _ = write!(stream, "ERR {}\n{}", rc, body);
                return;
            }
            let mut seen = HashSet::new();
            match mgr.queue_start_recursive(arg, &mut seen) {
                Ok(()) => {
                    mgr.process_queue();
                    (0, String::new())
                }
                Err(e) => (5, format!("Failed to start {}: {}\n", normalize_name(arg), e)),
            }
        }
        "stop" => match mgr.stop_unit(arg, false) {
            Ok(()) => (0, String::new()),
            Err(e) => (5, e),
        },
        "restart" => match mgr.restart_unit(arg) {
            Ok(()) => (0, String::new()),
            Err(e) => (5, e),
        },
        "reload" => match mgr.reload_unit(arg) {
            Ok(()) => (0, String::new()),
            Err(e) => (1, e),
        },
        "reset-failed" => {
            if arg.is_empty() {
                mgr.reset_failed(None);
            } else {
                mgr.reset_failed(Some(arg));
            }
            (0, String::new())
        }
        "isolate" => match mgr.isolate_target(arg) {
            Ok(()) => (0, String::new()),
            Err(e) => (1, format!("Failed to isolate {}: {}\n", normalize_name(arg), e)),
        },
        "default" => {
            let target = mgr.default_target.clone();
            match mgr.isolate_target(&target) {
                Ok(()) => (0, String::new()),
                Err(e) => (1, format!("{}\n", e)),
            }
        }
        "rescue" => match mgr.isolate_target(RESCUE_TARGET_NAME) {
            Ok(()) => (0, String::new()),
            Err(e) => (1, format!("{}\n", e)),
        },
        "emergency" => match mgr.isolate_target(EMERGENCY_TARGET_NAME) {
            Ok(()) => (0, String::new()),
            Err(e) => (1, format!("{}\n", e)),
        },
        "daemon-reload" => {
            mgr.load_all_units();
            (0, String::new())
        }
        "reboot" => {
            let _ = write!(stream, "OK 0\n");
            let _ = stream.flush();
            drop(stream);
            mgr.begin_shutdown(0);
            return;
        }
        "poweroff" => {
            let _ = write!(stream, "OK 0\n");
            let _ = stream.flush();
            drop(stream);
            mgr.begin_shutdown(1);
            return;
        }
        "halt" => {
            let _ = write!(stream, "OK 0\n");
            let _ = stream.flush();
            drop(stream);
            mgr.begin_shutdown(2);
            return;
        }
        _ => (1, format!("Unknown command verb '{}'.\n", cmd)),
    };

    let tag = if rc == 0 { "OK" } else { "ERR" };
    let _ = write!(stream, "{} {}\n{}", tag, rc, body);
}
