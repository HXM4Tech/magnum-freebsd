//! Unit specification types matching systemd semantics.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmdSpec {
    pub argv: Vec<String>,
    /// Optional argv[0] override from `@` prefix.
    pub argv0: Option<String>,
    /// `-` prefix: ignore non-zero exit / signal failure.
    pub ignore_fail: bool,
    /// `:` prefix: disable environment variable substitution.
    pub no_env_expand: bool,
    /// `+`, `!`, or `!!` prefix: run with full privileges (skip User=/Group=).
    pub privileged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitType {
    Simple,
    Exec,
    Forking,
    Oneshot,
    Notify,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartPolicy {
    No,
    Always,
    OnSuccess,
    OnFailure,
    OnAbnormal,
    OnAbort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillMode {
    ControlGroup,
    Mixed,
    Process,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Loaded,
    Masked,
    NotFound,
    Error(String),
}

impl LoadState {
    pub fn as_str(&self) -> &'static str {
        match self {
            LoadState::Loaded => "loaded",
            LoadState::Masked => "masked",
            LoadState::NotFound => "not-found",
            LoadState::Error(_) => "error",
        }
    }
}

/// Resource limit IDs matching `shim_set_rlimit()` in `sys_shim.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RlimitSpec {
    pub resource_id: i32,
    pub soft: u64,
    pub hard: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitKind {
    Service,
    Target,
    Socket,
    Timer,
    Path,
}

impl UnitKind {
    pub fn from_name(name: &str) -> Self {
        if name.ends_with(".target") {
            UnitKind::Target
        } else if name.ends_with(".socket") {
            UnitKind::Socket
        } else if name.ends_with(".timer") {
            UnitKind::Timer
        } else if name.ends_with(".path") {
            UnitKind::Path
        } else {
            UnitKind::Service
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketListenSpec {
    Stream(String),
    Datagram(String),
    Fifo(String),
}

#[derive(Clone, Debug)]
pub struct SocketSpec {
    pub listen: Vec<SocketListenSpec>,
    pub service: Option<String>,
    pub socket_mode: u32,
    pub directory_mode: u32,
    pub accept: bool,
    pub backlog: i32,
    pub remove_on_stop: bool,
}

impl Default for SocketSpec {
    fn default() -> Self {
        SocketSpec {
            listen: Vec::new(),
            service: None,
            socket_mode: 0o666,
            directory_mode: 0o755,
            accept: false,
            backlog: 128,
            remove_on_stop: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TimerSpec {
    pub on_boot_sec_us: Vec<i64>,
    pub on_active_sec_us: Vec<i64>,
    pub on_unit_active_sec_us: Vec<i64>,
    pub on_unit_inactive_sec_us: Vec<i64>,
    pub on_calendar: Vec<String>,
    pub unit: Option<String>,
    pub persistent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathWatchKind {
    Exists(String),
    ExistsGlob(String),
    Changed(String),
    Modified(String),
    DirectoryNotEmpty(String),
}

impl PathWatchKind {
    pub fn path(&self) -> &str {
        match self {
            PathWatchKind::Exists(p)
            | PathWatchKind::ExistsGlob(p)
            | PathWatchKind::Changed(p)
            | PathWatchKind::Modified(p)
            | PathWatchKind::DirectoryNotEmpty(p) => p,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PathSpec {
    pub watches: Vec<PathWatchKind>,
    pub unit: Option<String>,
    pub make_directory: bool,
    pub directory_mode: u32,
}

impl Default for PathSpec {
    fn default() -> Self {
        PathSpec {
            watches: Vec::new(),
            unit: None,
            make_directory: false,
            directory_mode: 0o755,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UnitSpec {
    pub name: String,
    pub kind: UnitKind,
    pub is_target: bool,
    pub load_state: LoadState,
    pub description: String,
    pub source_path: String,
    pub dropin_paths: Vec<String>,
    pub aliases: Vec<String>,

    // [Unit]
    pub after: Vec<String>,
    pub before: Vec<String>,
    pub wants: Vec<String>,
    pub requires: Vec<String>,
    pub binds_to: Vec<String>,
    pub part_of: Vec<String>,
    pub conflicts: Vec<String>,
    pub allow_isolate: bool,
    pub default_dependencies: bool,
    pub on_failure: Vec<String>,
    pub refuse_manual_start: bool,
    pub refuse_manual_stop: bool,
    pub start_limit_interval_ms: i64,
    pub start_limit_burst: u32,

    // [Service]
    pub unit_type: UnitType,
    pub exec_condition: Vec<CmdSpec>,
    pub exec_start_pre: Vec<CmdSpec>,
    pub exec_start: Vec<CmdSpec>,
    pub exec_start_post: Vec<CmdSpec>,
    pub exec_reload: Vec<CmdSpec>,
    pub exec_stop: Vec<CmdSpec>,
    pub exec_stop_post: Vec<CmdSpec>,
    pub restart: RestartPolicy,
    pub restart_sec_ms: i64,
    pub restart_prevent_exit_status: Vec<i32>,
    pub success_exit_status: Vec<i32>,
    pub watchdog_sec_ms: i64,
    pub timeout_start_ms: i64,
    pub timeout_stop_ms: i64,
    pub remain_after_exit: bool,
    pub kill_mode: KillMode,
    pub kill_signal: String,
    pub send_sigkill: bool,
    pub user: Option<String>,
    pub group: Option<String>,
    pub login_class: Option<String>,
    pub working_dir: Option<String>,
    pub working_dir_optional: bool,
    pub root_dir: Option<String>,
    pub env: Vec<(String, String)>,
    pub env_files: Vec<(String, bool)>,
    pub pid_file: Option<String>,
    pub std_in_tty: bool,
    pub tty_path: Option<String>,
    pub tty_reset: bool,
    pub nice: Option<i32>,
    pub umask: Option<u32>,
    pub rlimits: Vec<RlimitSpec>,
    pub cpu_affinity: Vec<i32>,
    pub runtime_dirs: Vec<String>,
    pub state_dirs: Vec<String>,
    pub logs_dirs: Vec<String>,
    pub notify_access: bool,

    // [Socket] / [Timer] / [Path]
    pub socket: SocketSpec,
    pub timer: TimerSpec,
    pub path: PathSpec,
}

impl UnitSpec {
    pub fn new(name: String, source_path: String) -> Self {
        let kind = UnitKind::from_name(&name);
        let is_target = kind == UnitKind::Target;
        UnitSpec {
            name,
            kind,
            is_target,
            load_state: LoadState::Loaded,
            description: String::new(),
            source_path,
            dropin_paths: Vec::new(),
            aliases: Vec::new(),
            after: Vec::new(),
            before: Vec::new(),
            wants: Vec::new(),
            requires: Vec::new(),
            binds_to: Vec::new(),
            part_of: Vec::new(),
            conflicts: Vec::new(),
            allow_isolate: is_target,
            default_dependencies: true,
            on_failure: Vec::new(),
            refuse_manual_start: false,
            refuse_manual_stop: false,
            start_limit_interval_ms: 10_000,
            start_limit_burst: 5,
            unit_type: UnitType::Simple,
            exec_condition: Vec::new(),
            exec_start_pre: Vec::new(),
            exec_start: Vec::new(),
            exec_start_post: Vec::new(),
            exec_reload: Vec::new(),
            exec_stop: Vec::new(),
            exec_stop_post: Vec::new(),
            restart: RestartPolicy::No,
            restart_sec_ms: 1000,
            restart_prevent_exit_status: Vec::new(),
            success_exit_status: Vec::new(),
            watchdog_sec_ms: 0,
            timeout_start_ms: 90_000,
            timeout_stop_ms: 10_000,
            remain_after_exit: false,
            kill_mode: KillMode::ControlGroup,
            kill_signal: "SIGTERM".to_string(),
            send_sigkill: true,
            user: None,
            group: None,
            login_class: None,
            working_dir: None,
            working_dir_optional: false,
            root_dir: None,
            env: Vec::new(),
            env_files: Vec::new(),
            pid_file: None,
            std_in_tty: false,
            tty_path: None,
            tty_reset: false,
            nice: None,
            umask: None,
            rlimits: Vec::new(),
            cpu_affinity: Vec::new(),
            runtime_dirs: Vec::new(),
            state_dirs: Vec::new(),
            logs_dirs: Vec::new(),
            notify_access: false,
            socket: SocketSpec::default(),
            timer: TimerSpec::default(),
            path: PathSpec::default(),
        }
    }

    pub fn masked(name: String, path: String) -> Self {
        let mut s = Self::new(name.clone(), path);
        s.load_state = LoadState::Masked;
        s.description = name;
        s
    }
}
