use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

use magnum_initd::shim;

fn usage() -> ! {
    eprintln!("Usage: magnum-getty <tty> [TERM]");
    std::process::exit(1);
}

fn command_output(program: &str, arg: &str) -> Option<String> {
    let output = Command::new(program).arg(arg).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn pretty_name() -> String {
    if let Ok(contents) = fs::read_to_string("/etc/os-release") {
        for line in contents.lines() {
            if let Some(value) = line.strip_prefix("PRETTY_NAME=") {
                let value = value.trim();
                let value = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                    .unwrap_or(value);
                if !value.is_empty() {
                    return value.to_owned();
                }
            }
        }
    }

    command_output("/usr/bin/uname", "-o")
        .or_else(|| command_output("/usr/bin/uname", "-s"))
        .unwrap_or_else(|| "Magnum FreeBSD".to_owned())
}

fn render_issue(tty_name: &str) {
    let Ok(issue) = fs::read_to_string("/etc/issue") else {
        return;
    };

    let release = command_output("/usr/bin/uname", "-r").unwrap_or_default();
    let name = pretty_name();
    let rendered = issue
        .replace("\\S{PRETTY_NAME}", &name)
        .replace("\\S", &name)
        .replace("\\r", &release)
        .replace("\\l", tty_name);
    print!("{rendered}");
    let _ = io::stdout().flush();
}

fn hostname() -> String {
    shim::get_hostname().unwrap_or_else(|| "localhost".to_owned())
}

fn clear_screen() {
    print!("\x1b[H\x1b[2J");
    let _ = io::stdout().flush();
}

fn quit(code: i32) -> ! {
    // Always detach the controlling terminal before exiting as session leader:
    // otherwise kernel session-leader exit revokes the tty vnode (flushing
    // queued tty output on close) and sends SIGHUP to the foreground pgrp.
    shim::detach_ctty();
    std::process::exit(code);
}

fn read_login_line(stdin: &mut io::StdinLock<'_>, buf: &mut String) -> io::Result<usize> {
    // read_line() retries EINTR internally, which would swallow SIGTERM while
    // blocked on terminal input. Use fill_buf()/consume() so EINTR surfaces.
    let mut raw = Vec::new();
    loop {
        let available = stdin.fill_buf()?;
        if available.is_empty() {
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            raw.extend_from_slice(&available[..=pos]);
            stdin.consume(pos + 1);
            break;
        }
        raw.extend_from_slice(available);
        let len = available.len();
        stdin.consume(len);
    }
    buf.push_str(&String::from_utf8_lossy(&raw));
    Ok(raw.len())
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(tty_arg) = args.next() else { usage() };
    let tty_name = tty_arg.strip_prefix("/dev/").unwrap_or(&tty_arg);
    let term_arg = args.next();
    let tty_path = format!("/dev/{tty_name}");

    let Ok(metadata) = fs::metadata(&tty_path) else {
        usage();
    };
    if !metadata.file_type().is_char_device() {
        usage();
    }

    let all_fds_on_tty = [
        io::stdin().as_raw_fd(),
        io::stdout().as_raw_fd(),
        io::stderr().as_raw_fd(),
    ]
    .into_iter()
    .all(|fd| shim::fd_matches_tty(fd, &tty_path));

    if !all_fds_on_tty || !shim::controlling_tty_matches(&tty_path) {
        match shim::attach_tty(&tty_path) {
            Ok(true) => quit(0),
            Ok(false) => {}
            Err(error) => {
                eprintln!("magnum-getty: cannot attach to {tty_path}: {error}");
                quit(1);
            }
        }
    }

    let term = term_arg
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            if tty_name.starts_with("ttyu") {
                "xterm".to_owned()
            } else {
                "xterm".to_owned()
            }
        });
    
    // The process is single-threaded here, before starting any child process.
    unsafe { env::set_var("TERM", term) };

    if let Err(error) = shim::default_sigint() {
        eprintln!("magnum-getty: cannot restore SIGINT default action: {error}");
        quit(1);
    }
    let _ = shim::catch_sigterm();

    let hostname = hostname();
    loop {
        if shim::sigterm_received() {
            quit(0);
        }
        let _ = shim::tty_sane(io::stdin().as_raw_fd(), false);
        render_issue(tty_name);

        let username = loop {
            if shim::sigterm_received() {
                quit(0);
            }
            print!("{hostname} login: ");
            let _ = io::stdout().flush();

            let mut input = String::new();
            match read_login_line(&mut io::stdin().lock(), &mut input) {
                Ok(0) => {
                    if shim::sigterm_received() {
                        quit(0);
                    }
                    println!();
                    continue;
                }
                Ok(_) => {
                    let username = input.trim();
                    if username.is_empty() {
                        println!();
                        continue;
                    }
                    break username.to_owned();
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    if shim::sigterm_received() {
                        quit(0);
                    }
                    print!("\r\x1b[K");
                    let _ = io::stdout().flush();
                }
                Err(error) => {
                    eprintln!("magnum-getty: could not read login name: {error}");
                    quit(1);
                }
            }
        };

        let mut login = Command::new("/usr/bin/login");
        login.arg(&username);
        unsafe {
            login.pre_exec(shim::default_sigint);
        }
        let mut child = match login.spawn() {
            Ok(child) => child,
            Err(error) => {
                eprintln!("magnum-getty: cannot execute /usr/bin/login: {error}");
                quit(1);
            }
        };
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if shim::sigterm_received() {
                        quit(0);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    eprintln!("magnum-getty: cannot wait for /usr/bin/login: {error}");
                    quit(1);
                }
            }
        };
        if shim::sigterm_received() {
            quit(0);
        }
        if status.success() {
            clear_screen();
        }
    }
}
