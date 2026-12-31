//! sulogin-shell — root-only emergency/rescue login shell for Magnum FreeBSD.
//!
//! Spawns a root-only prompt on every active console TTY discovered via
//! FreeBSD's `kern.console` sysctl (falling back to `/dev/ttyv0`, `/dev/ttyu0`,
//! and `/dev/console`). Exiting the root shell or pressing Control-D exits 0
//! so magnum-initd can continue booting to default.target.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

use magnum_initd::shim;

const SHADOW_PATH: &str = "/etc/shadow";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Emergency,
    Rescue,
}

impl Mode {
    fn parse(s: &str) -> Self {
        if s.eq_ignore_ascii_case("rescue") {
            Mode::Rescue
        } else {
            Mode::Emergency
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Mode::Emergency => "emergency",
            Mode::Rescue => "rescue",
        }
    }

    fn banner(self) -> &'static str {
        match self {
            Mode::Emergency => "You are in emergency mode.",
            Mode::Rescue => "You are in rescue mode.",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RootPassword {
    Empty,
    Locked,
    Hash(String),
    Missing,
}

fn parse_root_password_from_shadow(contents: &str) -> RootPassword {
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let (Some(user), Some(hash)) = (fields.next(), fields.next()) else {
            continue;
        };
        if user != "root" {
            continue;
        }
        if hash.is_empty() {
            return RootPassword::Empty;
        }
        if hash.starts_with('!') || hash.starts_with('*') {
            return RootPassword::Locked;
        }
        return RootPassword::Hash(hash.to_owned());
    }
    RootPassword::Missing
}

fn read_root_password() -> RootPassword {
    match fs::read_to_string(SHADOW_PATH) {
        Ok(contents) => parse_root_password_from_shadow(&contents),
        Err(_) => RootPassword::Missing,
    }
}

fn parse_kern_console_names(raw: &str) -> Vec<String> {
    let active = raw.split('/').next().unwrap_or(raw);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in active.split(',') {
        let name = part.trim();
        if name.is_empty() || name == "console" {
            continue;
        }
        let dev = name.strip_prefix("/dev/").unwrap_or(name);
        if seen.insert(dev.to_owned()) {
            out.push(dev.to_owned());
        }
    }
    out
}

fn is_char_device(path: &str) -> bool {
    fs::metadata(path)
        .map(|m| m.file_type().is_char_device())
        .unwrap_or(false)
}

fn discover_console_ttys() -> Vec<String> {
    let mut ttys = Vec::new();
    if let Some(raw) = shim::sysctl_string("kern.console") {
        for name in parse_kern_console_names(&raw) {
            let path = format!("/dev/{name}");
            if is_char_device(&path) {
                ttys.push(path);
            }
        }
    }

    if ttys.is_empty() {
        for fallback in ["/dev/ttyv0", "/dev/ttyu0"] {
            if is_char_device(fallback) {
                ttys.push(fallback.to_owned());
            }
        }
    }

    if ttys.is_empty() {
        ttys.push("/dev/console".to_owned());
    }
    ttys
}

fn zero_string(s: &mut String) {
    // SAFETY: writing zeros leaves valid UTF-8.
    unsafe {
        for b in s.as_bytes_mut() {
            *b = 0;
        }
    }
    s.clear();
}

fn exec_root_shell() -> ! {
    let shell = shim::get_root_shell();
    let shell_name = Path::new(&shell)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("sh");
    let login_arg0 = format!("-{shell_name}");

    let term = env::var("TERM")
        .ok()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "xterm".to_owned());

    let home = if Path::new("/root").is_dir() {
        "/root"
    } else {
        "/"
    };

    let _ = env::set_current_dir(home);

    let err = Command::new(&shell)
        .arg0(login_arg0)
        .env_clear()
        .env("HOME", home)
        .env("USER", "root")
        .env("LOGNAME", "root")
        .env("SHELL", &shell)
        .env("TERM", term)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .exec();

    eprintln!("sulogin-shell: failed to execute {shell}: {err}");
    std::process::exit(127);
}

fn run_on_tty(tty_path: &str, mode: Mode) -> i32 {
    if let Err(err) = shim::open_tty(tty_path, true) {
        eprintln!("sulogin-shell: cannot open {tty_path}: {err}");
        return 1;
    }
    let _ = shim::tty_sane(0, true);
    let _ = shim::default_sigint();

    let pw_state = read_root_password();
    println!();
    println!("{}", mode.banner());

    match pw_state {
        RootPassword::Locked => {
            println!("Cannot open access to console, the root account is locked.");
            print!("Press Enter to continue: ");
            let _ = io::stdout().flush();
            let mut line = String::new();
            let _ = io::stdin().lock().read_line(&mut line);
            0
        }
        RootPassword::Empty => {
            print!("Press Enter for maintenance\n(or press Control-D to continue): ");
            let _ = io::stdout().flush();
            let mut line = String::new();
            match io::stdin().lock().read_line(&mut line) {
                Ok(0) => {
                    println!();
                    0
                }
                Ok(_) => exec_root_shell(),
                Err(_) => 1,
            }
        }
        RootPassword::Missing => {
            eprintln!("sulogin-shell: root entry missing from {SHADOW_PATH}");
            print!("Press Enter to continue: ");
            let _ = io::stdout().flush();
            let mut line = String::new();
            let _ = io::stdin().lock().read_line(&mut line);
            0
        }
        RootPassword::Hash(hash) => loop {
            print!("Give root password for maintenance\n(or press Control-D to continue): ");
            let _ = io::stdout().flush();

            let _ = shim::set_tty_echo(0, false);
            let mut password = String::new();
            let read_res = io::stdin().lock().read_line(&mut password);
            let _ = shim::set_tty_echo(0, true);
            println!();

            match read_res {
                Ok(0) => return 0,
                Ok(_) => {
                    while password.ends_with('\n') || password.ends_with('\r') {
                        password.pop();
                    }
                    let ok = shim::verify_password(&password, &hash).unwrap_or(false);
                    zero_string(&mut password);
                    if ok {
                        exec_root_shell();
                    }
                    println!("Login incorrect");
                    thread::sleep(Duration::from_secs(1));
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                    zero_string(&mut password);
                    println!();
                }
                Err(_) => {
                    zero_string(&mut password);
                    return 1;
                }
            }
        },
    }
}

fn terminate_children(children: &mut [Child]) {
    let hup = shim::sighup();
    let term = shim::sigterm();
    for child in children.iter() {
        let _ = shim::kill(child.id() as i32, hup);
    }
    thread::sleep(Duration::from_millis(100));
    for child in children.iter_mut() {
        if matches!(child.try_wait(), Ok(None)) {
            let _ = shim::kill(child.id() as i32, term);
        }
    }
    for child in children.iter_mut() {
        let _ = child.wait();
    }
}

fn run_supervisor(mode: Mode) -> i32 {
    let ttys = discover_console_ttys();
    if ttys.len() == 1 {
        return run_on_tty(&ttys[0], mode);
    }

    let Ok(exe) = env::current_exe() else {
        return run_on_tty(&ttys[0], mode);
    };

    let mut children = Vec::new();
    for tty in &ttys {
        match Command::new(&exe)
            .args(["--tty", tty, mode.as_str()])
            .spawn()
        {
            Ok(child) => children.push(child),
            Err(err) => eprintln!("sulogin-shell: failed to spawn on {tty}: {err}"),
        }
    }

    if children.is_empty() {
        return run_on_tty("/dev/console", mode);
    }

    let exit_code = loop {
        let mut alive = 0usize;
        let mut finished = None;
        for (idx, child) in children.iter_mut().enumerate() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        finished = Some((idx, 0));
                        break;
                    }
                }
                Ok(None) => alive += 1,
                Err(_) => {}
            }
        }
        if let Some((_, code)) = finished {
            terminate_children(&mut children);
            break code;
        }
        if alive == 0 {
            break 0;
        }
        thread::sleep(Duration::from_millis(50));
    };

    exit_code
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "--tty" {
        let mode = args.get(2).map(|s| Mode::parse(s)).unwrap_or(Mode::Emergency);
        std::process::exit(run_on_tty(&args[1], mode));
    }
    let mode = args.first().map(|s| Mode::parse(s)).unwrap_or(Mode::Emergency);
    std::process::exit(run_supervisor(mode));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kern_console_active_entries() {
        let names = parse_kern_console_names("ttyv0,uart,ttyu0,ttyv0,console,/ttyv0,ttyu0,");
        assert_eq!(names, vec!["ttyv0", "uart", "ttyu0"]);
    }

    #[test]
    fn parses_root_shadow_states() {
        assert_eq!(
            parse_root_password_from_shadow("# comment\nroot::20000::::::\n"),
            RootPassword::Empty
        );
        assert_eq!(
            parse_root_password_from_shadow("root:!$6$abc$xyz:20000::::::\n"),
            RootPassword::Locked
        );
        assert_eq!(
            parse_root_password_from_shadow("root:*:20000::::::\n"),
            RootPassword::Locked
        );
        assert_eq!(
            parse_root_password_from_shadow("root:$6$salt$hash:20000::::::\n"),
            RootPassword::Hash("$6$salt$hash".to_owned())
        );
        assert_eq!(
            parse_root_password_from_shadow("builder::20000::::::\n"),
            RootPassword::Missing
        );
    }
}
