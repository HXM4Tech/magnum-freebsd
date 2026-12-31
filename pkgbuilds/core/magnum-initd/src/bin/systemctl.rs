//! systemctl — systemd-compatible control CLI for magnum-initd.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::exit;

use magnum_initd::protocol::{
    DEFAULT_TARGET_NAME, SOCK_PATH, SYS_DIR, UNIT_DIRS, VERSION, find_unit_src, is_masked_path,
    normalize_name, read_install_entries, unit_enablement_state,
};

#[derive(Default, Debug, PartialEq, Eq)]
struct CliOptions {
    help: bool,
    version: bool,
    all: bool,
    failed: bool,
    now: bool,
    quiet: bool,
    force: bool,
    full: bool,
    no_pager: bool,
    unit_type: Option<String>,
    state: Option<String>,
    positionals: Vec<String>,
}

fn print_help() {
    print!(
        "systemctl [OPTIONS...] COMMAND ...\n\
         \n\
         Query or send control commands to the system manager (magnum-initd).\n\
         \n\
         Unit Commands:\n\
         \x20 list-units [PATTERN...]          List units currently in memory\n\
         \x20 status UNIT...                   Show runtime status of one or more units\n\
         \x20 start UNIT...                    Start (activate) one or more units\n\
         \x20 stop UNIT...                     Stop (deactivate) one or more units\n\
         \x20 restart UNIT...                  Start or restart one or more units\n\
         \x20 reload UNIT...                   Reload one or more units\n\
         \x20 is-active UNIT...                Check whether units are active\n\
         \x20 is-failed UNIT...                Check whether units are failed\n\
         \x20 reset-failed [UNIT...]           Reset failed state for all or specified units\n\
         \x20 isolate TARGET                   Start one unit and stop all others\n\
         \x20 cat UNIT...                      Show files and drop-ins of specified units\n\
         \n\
         Unit File Commands:\n\
         \x20 list-unit-files                  List installed unit files\n\
         \x20 enable UNIT...                   Enable one or more unit files\n\
         \x20 disable UNIT...                  Disable one or more unit files\n\
         \x20 is-enabled UNIT...               Check whether unit files are enabled\n\
         \x20 mask UNIT...                     Mask one or more units\n\
         \x20 unmask UNIT...                   Unmask one or more units\n\
         \x20 get-default                      Get the name of the default target\n\
         \x20 set-default TARGET               Set the default target\n\
         \n\
         System Commands:\n\
         \x20 daemon-reload                    Reload systemd manager configuration\n\
         \x20 default                          Enter system default mode\n\
         \x20 rescue                           Enter system rescue mode\n\
         \x20 emergency                        Enter system emergency mode\n\
         \x20 halt                             Shut down and halt the system\n\
         \x20 poweroff                         Shut down and power off the system\n\
         \x20 reboot                           Shut down and reboot the system\n\
         \n\
         Options:\n\
         \x20 -h --help                        Show this help\n\
         \x20    --version                     Show package version\n\
         \x20 -a --all                         Show all units currently in memory\n\
         \x20 -t --type=TYPE                   List units of a particular type\n\
         \x20    --state=STATE                 List units with particular LOAD/ACTIVE/SUB state\n\
         \x20    --failed                      Shortcut for --state=failed\n\
         \x20    --now                         Start or stop unit after enabling or disabling it\n\
         \x20 -q --quiet                       Suppress output\n\
         \x20    --no-pager                    Do not pipe output into a pager\n\
         \x20 -l --full                        Do not ellipsize unit names in output\n\
         \x20 -f --force                       Overwrite existing symlinks when enabling\n"
    );
}

fn parse_args(args: &[String]) -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut end_of_opts = false;
    let mut i = 0;

    while i < args.len() {
        let a = args[i].as_str();
        if end_of_opts || !a.starts_with('-') || a == "-" {
            opts.positionals.push(a.to_string());
            i += 1;
            continue;
        }
        if a == "--" {
            end_of_opts = true;
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            if let Some(val) = a.strip_prefix("--type=") {
                opts.unit_type = Some(val.to_string());
            } else if let Some(val) = a.strip_prefix("--state=") {
                opts.state = Some(val.to_string());
            } else {
                match a {
                    "--help" => opts.help = true,
                    "--version" => opts.version = true,
                    "--all" => opts.all = true,
                    "--failed" => opts.failed = true,
                    "--now" => opts.now = true,
                    "--quiet" => opts.quiet = true,
                    "--force" => opts.force = true,
                    "--full" => opts.full = true,
                    "--no-pager" => opts.no_pager = true,
                    "--type" => {
                        i += 1;
                        let val = args.get(i).ok_or_else(|| "Option '--type' requires an argument.".to_string())?;
                        opts.unit_type = Some(val.clone());
                    }
                    "--state" => {
                        i += 1;
                        let val = args.get(i).ok_or_else(|| "Option '--state' requires an argument.".to_string())?;
                        opts.state = Some(val.clone());
                    }
                    _ => return Err(format!("systemctl: unrecognized option '{}'", a)),
                }
            }
            i += 1;
            continue;
        }

        // Short options (supports bundling like -aq).
        let mut chars = a[1..].chars();
        while let Some(ch) = chars.next() {
            match ch {
                'h' => opts.help = true,
                'a' => opts.all = true,
                'q' => opts.quiet = true,
                'f' => opts.force = true,
                'l' => opts.full = true,
                't' => {
                    let rest: String = chars.collect();
                    if !rest.is_empty() {
                        opts.unit_type = Some(rest);
                    } else {
                        i += 1;
                        let val = args.get(i).ok_or_else(|| "systemctl: option requires an argument -- 't'".to_string())?;
                        opts.unit_type = Some(val.clone());
                    }
                    break;
                }
                _ => return Err(format!("systemctl: invalid option -- '{}'", ch)),
            }
        }
        i += 1;
    }

    Ok(opts)
}

fn send_cmd(line: &str) -> (i32, String) {
    let mut stream = match UnixStream::connect(SOCK_PATH) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to connect to magnum-initd ({}): {}", SOCK_PATH, e);
            exit(1);
        }
    };
    if let Err(e) = writeln!(stream, "{}", line) {
        eprintln!("Write failed: {}", e);
        exit(1);
    }
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let mut header = String::new();
    if reader.read_line(&mut header).is_err() || header.is_empty() {
        eprintln!("Empty response from magnum-initd.");
        exit(1);
    }
    let code = header
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(1);

    let mut body = String::new();
    let _ = reader.read_to_string(&mut body);
    (code, body)
}

fn cmd_enable(name: &str, quiet: bool) -> i32 {
    let norm = normalize_name(name);
    let Some((src, _, masked)) = find_unit_src(&norm) else {
        eprintln!("Failed to enable unit: Unit file {} does not exist.", norm);
        return 1;
    };
    if masked {
        eprintln!("Failed to enable unit: Unit file {} is masked.", norm);
        return 1;
    }
    let (wanted_by, required_by, aliases) = read_install_entries(&src);
    if wanted_by.is_empty() && required_by.is_empty() && aliases.is_empty() {
        if !quiet {
            eprintln!("The unit files have no installation config (WantedBy=, RequiredBy=, Alias=).");
        }
        return 0;
    }
    let src_str = src.to_string_lossy().into_owned();
    for (suffix, targets) in [(".wants", wanted_by), (".requires", required_by)] {
        for t in targets {
            let wdir = Path::new(SYS_DIR).join(format!("{}{}", t, suffix));
            if let Err(e) = fs::create_dir_all(&wdir) {
                eprintln!("mkdir {}: {}", wdir.display(), e);
                return 1;
            }
            let link = wdir.join(&norm);
            let _ = fs::remove_file(&link);
            if let Err(e) = symlink(&src, &link) {
                eprintln!("symlink {} -> {}: {}", link.display(), src_str, e);
                return 1;
            }
            if !quiet {
                println!("Created symlink {} -> {}.", link.display(), src_str);
            }
        }
    }
    for alias in aliases {
        let link = Path::new(SYS_DIR).join(&alias);
        let _ = fs::remove_file(&link);
        if let Err(e) = symlink(&src, &link) {
            eprintln!("symlink {} -> {}: {}", link.display(), src_str, e);
            return 1;
        }
        if !quiet {
            println!("Created symlink {} -> {}.", link.display(), src_str);
        }
    }
    0
}

fn cmd_disable(name: &str, quiet: bool) -> i32 {
    let norm = normalize_name(name);
    let Ok(entries) = fs::read_dir(SYS_DIR) else { return 0 };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            let dname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if dname.ends_with(".wants") || dname.ends_with(".requires") {
                let link = p.join(&norm);
                if fs::symlink_metadata(&link).is_ok() && fs::remove_file(&link).is_ok() && !quiet {
                    println!("Removed \"{}\".", link.display());
                }
            }
        }
    }
    0
}

fn cmd_mask(name: &str, quiet: bool) -> i32 {
    let norm = normalize_name(name);
    let link = Path::new(SYS_DIR).join(&norm);
    if fs::create_dir_all(SYS_DIR).is_err() {
        eprintln!("Failed to create {}.", SYS_DIR);
        return 1;
    }
    if fs::symlink_metadata(&link).is_ok() && !is_masked_path(&link) {
        eprintln!("Failed to mask unit: File {} already exists.", link.display());
        return 1;
    }
    let _ = fs::remove_file(&link);
    if let Err(e) = symlink("/dev/null", &link) {
        eprintln!("Failed to mask {}: {}", norm, e);
        return 1;
    }
    if !quiet {
        println!("Created symlink {} -> /dev/null.", link.display());
    }
    0
}

fn cmd_unmask(name: &str, quiet: bool) -> i32 {
    let norm = normalize_name(name);
    let link = Path::new(SYS_DIR).join(&norm);
    if is_masked_path(&link) {
        if let Err(e) = fs::remove_file(&link) {
            eprintln!("Failed to unmask {}: {}", norm, e);
            return 1;
        }
        if !quiet {
            println!("Removed \"{}\".", link.display());
        }
    }
    0
}

fn cmd_set_default(name: &str, quiet: bool) -> i32 {
    let norm = normalize_name(name);
    let Some((src, _, masked)) = find_unit_src(&norm) else {
        eprintln!("Failed to set default target: Unit file {} does not exist.", norm);
        return 1;
    };
    if masked {
        eprintln!("Failed to set default target: Unit file {} is masked.", norm);
        return 1;
    }
    let link = Path::new(SYS_DIR).join(DEFAULT_TARGET_NAME);
    let _ = fs::remove_file(&link);
    if let Err(e) = symlink(&src, &link) {
        eprintln!("Failed to symlink {} -> {}: {}", link.display(), src.display(), e);
        return 1;
    }
    if !quiet {
        println!("Created symlink {} -> {}.", link.display(), src.display());
    }
    0
}

fn cmd_cat(name: &str) -> i32 {
    let norm = normalize_name(name);
    let Some((src, _, masked)) = find_unit_src(&norm) else {
        eprintln!("No files found for {}.", norm);
        return 1;
    };
    if masked {
        println!("# {} -> /dev/null", src.display());
        return 0;
    }
    match fs::read_to_string(&src) {
        Ok(text) => {
            println!("# {}", src.display());
            print!("{}", text);
            if !text.ends_with('\n') {
                println!();
            }
        }
        Err(e) => {
            eprintln!("Failed to read {}: {}", src.display(), e);
            return 1;
        }
    }
    // Print drop-ins in precedence order.
    let drop_name = format!("{}.d", norm);
    for dir in UNIT_DIRS.iter().rev() {
        let dd = Path::new(dir).join(&drop_name);
        let Ok(entries) = fs::read_dir(&dd) else { continue };
        let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "conf")).collect();
        files.sort();
        for f in files {
            if let Ok(text) = fs::read_to_string(&f) {
                println!("\n# {}", f.display());
                print!("{}", text);
                if !text.ends_with('\n') {
                    println!();
                }
            }
        }
    }
    0
}

fn cmd_is_enabled(name: &str, quiet: bool) -> i32 {
    let state = unit_enablement_state(name);
    if !quiet {
        println!("{}", state);
    }
    match state {
        "enabled" | "static" => 0,
        _ => 1,
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let prog = Path::new(args.first().map(String::as_str).unwrap_or("systemctl"))
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("systemctl");

    match prog {
        "reboot" | "poweroff" | "halt" => {
            let (rc, body) = send_cmd(prog);
            print!("{}", body);
            exit(rc);
        }
        "shutdown" => {
            let action = if args.iter().any(|a| a == "-r") {
                "reboot"
            } else if args.iter().any(|a| a == "-H") {
                "halt"
            } else {
                "poweroff"
            };
            let (rc, body) = send_cmd(action);
            print!("{}", body);
            exit(rc);
        }
        _ => {}
    }

    let opts = match parse_args(&args[1..]) {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{}", msg);
            exit(1);
        }
    };

    if opts.help {
        print_help();
        exit(0);
    }
    if opts.version {
        println!("magnum-initd {}", VERSION);
        exit(0);
    }

    let verb = opts.positionals.first().map(String::as_str).unwrap_or("list-units");
    let units = if opts.positionals.len() > 1 {
        &opts.positionals[1..]
    } else {
        &[]
    };

    let require_unit = || {
        if units.is_empty() {
            eprintln!("Too few arguments.");
            exit(1);
        }
    };

    match verb {
        "enable" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                let rc = cmd_enable(u, opts.quiet);
                if rc != 0 {
                    worst = rc;
                } else if opts.now {
                    let (src, body) = send_cmd(&format!("start {}", u));
                    if src != 0 {
                        if !body.is_empty() { eprint!("{}", body); }
                        worst = src;
                    }
                }
            }
            exit(worst);
        }
        "disable" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                if opts.now {
                    let (src, body) = send_cmd(&format!("stop {}", u));
                    if src != 0 {
                        if !body.is_empty() { eprint!("{}", body); }
                        worst = src;
                    }
                }
                let rc = cmd_disable(u, opts.quiet);
                if rc != 0 {
                    worst = rc;
                }
            }
            exit(worst);
        }
        "mask" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                let rc = cmd_mask(u, opts.quiet);
                if rc != 0 { worst = rc; }
            }
            exit(worst);
        }
        "unmask" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                let rc = cmd_unmask(u, opts.quiet);
                if rc != 0 { worst = rc; }
            }
            exit(worst);
        }
        "is-enabled" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                let rc = cmd_is_enabled(u, opts.quiet);
                if rc != 0 { worst = rc; }
            }
            exit(worst);
        }
        "cat" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                let rc = cmd_cat(u);
                if rc != 0 { worst = rc; }
            }
            exit(worst);
        }
        "set-default" => {
            require_unit();
            exit(cmd_set_default(&units[0], opts.quiet));
        }
        "get-default" | "list-unit-files" | "daemon-reload" | "default" | "rescue"
        | "emergency" | "reboot" | "poweroff" | "halt" => {
            let (rc, body) = send_cmd(verb);
            if !opts.quiet || rc != 0 {
                if rc != 0 && !body.is_empty() {
                    eprint!("{}", body);
                } else {
                    print!("{}", body);
                }
            }
            exit(rc);
        }
        "list-units" => {
            let mut cmd = String::from("list-units");
            if opts.all {
                cmd.push_str(" --all");
            }
            if opts.failed {
                cmd.push_str(" --failed");
            }
            if let Some(ref tf) = opts.unit_type {
                cmd.push_str(&format!(" --type={}", tf));
            }
            if let Some(ref sf) = opts.state {
                cmd.push_str(&format!(" --state={}", sf));
            }
            let (rc, body) = send_cmd(&cmd);
            if !opts.quiet || rc != 0 {
                print!("{}", body);
            }
            exit(rc);
        }
        "reset-failed" => {
            if units.is_empty() {
                let (rc, body) = send_cmd("reset-failed");
                if rc != 0 && !body.is_empty() { eprint!("{}", body); }
                exit(rc);
            }
            let mut worst = 0;
            for u in units {
                let (rc, body) = send_cmd(&format!("reset-failed {}", u));
                if rc != 0 {
                    if !body.is_empty() { eprint!("{}", body); }
                    worst = rc;
                }
            }
            exit(worst);
        }
        "isolate" => {
            require_unit();
            let (rc, body) = send_cmd(&format!("isolate {}", units[0]));
            if rc != 0 && !body.is_empty() { eprint!("{}", body); }
            exit(rc);
        }
        "start" | "stop" | "restart" | "reload" | "status" | "is-active" | "is-failed" => {
            require_unit();
            let mut worst = 0;
            for u in units {
                let (rc, body) = send_cmd(&format!("{} {}", verb, u));
                if rc != 0 && !body.is_empty() && !matches!(verb, "status" | "is-active" | "is-failed") {
                    eprint!("{}", body);
                } else if !opts.quiet || matches!(verb, "status") {
                    print!("{}", body);
                }
                if rc != 0 {
                    worst = rc;
                }
            }
            exit(worst);
        }
        _ => {
            eprintln!("Unknown command verb '{}'.", verb);
            exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_help_and_version() {
        assert!(parse_args(&s(&["--help"])).unwrap().help);
        assert!(parse_args(&s(&["-h"])).unwrap().help);
        assert!(parse_args(&s(&["--version"])).unwrap().version);
    }

    #[test]
    fn parses_options_around_verb() {
        let opts = parse_args(&s(&["-aq", "list-units", "--type=service", "--failed"])).unwrap();
        assert!(opts.all);
        assert!(opts.quiet);
        assert!(opts.failed);
        assert_eq!(opts.unit_type.as_deref(), Some("service"));
        assert_eq!(opts.positionals, s(&["list-units"]));
    }

    #[test]
    fn rejects_unknown_options() {
        assert_eq!(
            parse_args(&s(&["--bogus"])).unwrap_err(),
            "systemctl: unrecognized option '--bogus'"
        );
        assert_eq!(
            parse_args(&s(&["-z"])).unwrap_err(),
            "systemctl: invalid option -- 'z'"
        );
    }
}
