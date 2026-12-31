//! magnum-initd — systemd-compatible PID 1 service manager for Magnum FreeBSD.

use std::env;

use magnum_initd::ctl_server;
use magnum_initd::manager::{BootMode, Manager};
use magnum_initd::protocol::get_default_target_name;
use magnum_initd::shim::{self, KqEvent};
use magnum_initd::supervisor::console_print;

fn configured_hostname() -> String {
    if let Ok(contents) = std::fs::read_to_string("/etc/hostname") {
        if let Some(hostname) = contents
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
        {
            return hostname.to_string();
        }
    }

    if let Ok(contents) = std::fs::read_to_string("/etc/os-release") {
        for line in contents.lines().map(str::trim) {
            let Some(value) = line.strip_prefix("DEFAULT_HOSTNAME=") else {
                continue;
            };
            let value = value.trim();
            let value = if value.len() >= 2
                && ((value.starts_with('\"') && value.ends_with('\"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                &value[1..value.len() - 1]
            } else {
                value
            };
            if !value.trim().is_empty() {
                return value.trim().to_string();
            }
        }
    }

    "magnum".to_string()
}

fn set_boot_hostname() {
    let hostname = configured_hostname();
    if let Err(error) = shim::set_hostname(&hostname) {
        console_print(&format!(
            "WARNING: could not set hostname to '{}': {}",
            hostname, error
        ));
    }
}

fn is_single_user_requested(args: &[String]) -> bool {
    for arg in args.iter().skip(1) {
        if arg == "-s" || arg == "single" {
            return true;
        }
        if let Some(flags) = arg.strip_prefix('-') {
            if !flags.starts_with('-') && flags.contains('s') {
                return true;
            }
        }
    }
    if let Some(val) = shim::kenv_get("boot_single") {
        if matches!(val.trim().to_ascii_lowercase().as_str(), "yes" | "1" | "true") {
            return true;
        }
    }
    false
}

fn main() {
    if std::process::id() != 1 {
        eprintln!("magnum-initd: must be run as PID 1");
        std::process::exit(1);
    }

    let args: Vec<String> = env::args().collect();
    let single_user = is_single_user_requested(&args);

    let _ = shim::reap_acquire();
    let _ = shim::block_init_signals();

    let kq = shim::kqueue_create();
    if kq < 0 {
        console_print("FATAL: kqueue() failed");
        std::process::exit(1);
    }

    let sigterm = shim::sigterm();
    let sigint = shim::sigint();
    let sighup = shim::sighup();
    let sigchld = shim::sigchld();
    let sigusr1 = shim::sigusr1();
    let sigusr2 = shim::sigusr2();

    for s in [sigterm, sigint, sighup, sigchld, sigusr1, sigusr2] {
        let _ = shim::kq_add_signal(kq, s);
    }

    let default_target = get_default_target_name();
    let boot_mode = if single_user {
        BootMode::Maintenance {
            service: magnum_initd::protocol::RESCUE_SERVICE_NAME.to_string(),
            pending_target: default_target,
            in_shell: true,
            continuing_to_default: false,
        }
    } else {
        BootMode::Normal
    };

    let mut mgr = Manager::new(kq, boot_mode);
    mgr.ensure_runtime_dir();

    mgr.enable_console_suppression();
    set_boot_hostname();
    console_print("magnum-initd starting...");

    mgr.load_all_units();
    mgr.boot_initial_target();

    loop {
        let Ok(ev) = shim::kq_wait(kq, -1) else { continue };
        match ev {
            KqEvent::Timeout => {}
            KqEvent::Signal(s) => {
                if s == sigchld {
                    mgr.reap_children();
                } else if s == sighup {
                    mgr.load_all_units();
                } else if s == sigusr1 {
                    mgr.begin_shutdown(2);
                } else if s == sigusr2 {
                    mgr.begin_shutdown(1);
                } else if s == sigterm || s == sigint {
                    mgr.begin_shutdown(0);
                }
            }
            KqEvent::FdRead(fd) => {
                if mgr.ctl_fd == Some(fd) {
                    ctl_server::drain_ctl(&mut mgr);
                } else if mgr.console_pty_fd == Some(fd) {
                    mgr.drain_console_pty();
                } else if !mgr.handle_socket_fd(fd) {
                    mgr.handle_notify_fd(fd);
                    mgr.handle_subreaper_fd(fd);
                }
            }
            KqEvent::Vnode(fd) => {
                mgr.handle_vnode_event(fd);
            }
            KqEvent::ProcDescExit { pd_fd, .. } => {
                mgr.handle_procdesc_exit(pd_fd);
            }
            KqEvent::Timer(id) => {
                mgr.handle_timer(id);
            }
        }
    }
}
