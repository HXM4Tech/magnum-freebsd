//! Runtime state machine for supervised units.

use crate::unit::spec::UnitSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitState {
    Inactive,
    Activating,
    ActiveRunning,
    ActiveExited,
    Reloading,
    Stopping,
    Failed,
}

impl UnitState {
    pub fn is_active(self) -> bool {
        matches!(self, UnitState::ActiveRunning | UnitState::ActiveExited | UnitState::Reloading)
    }

    pub fn is_transitioning(self) -> bool {
        matches!(self, UnitState::Activating | UnitState::Stopping | UnitState::Reloading)
    }

    pub fn as_pair(self) -> (&'static str, &'static str) {
        match self {
            UnitState::Inactive => ("inactive", "dead"),
            UnitState::Activating => ("activating", "start"),
            UnitState::ActiveRunning => ("active", "running"),
            UnitState::ActiveExited => ("active", "exited"),
            UnitState::Reloading => ("reloading", "reload"),
            UnitState::Stopping => ("deactivating", "stop"),
            UnitState::Failed => ("failed", "failed"),
        }
    }
}

/// Exact step in a unit's command lifecycle so `main_pid` and auxiliary
/// commands (`ExecStartPre`, `ExecStartPost`, `ExecStop`, `ExecStopPost`,
/// `ExecReload`) never collide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecPhase {
    Idle,
    Condition(usize),
    StartPre(usize),
    StartOneshot(usize),
    WaitForking,
    WaitNotify,
    StartPost(usize),
    Running,
    Listening,
    WaitingTimer,
    WatchingPath,
    Reload(usize),
    StopCmd(usize),
    StopSignal,
    StopPost(usize),
    Exited,
    Failed,
}

/// Handle to a running per-service FreeBSD subreaper process.
#[derive(Clone, Debug)]
pub struct SubreaperHandle {
    pub pid: i32,
    pub pd_fd: i32,
    pub cmd_fd: i32,
}

/// Handle to an auxiliary command (`ExecStartPre`, `ExecStartPost`, `ExecStop`,
/// `ExecStopPost`, `ExecReload`, or sequential `Type=oneshot` `ExecStart`).
#[derive(Clone, Debug)]
pub struct AuxProc {
    pub pid: i32,
    pub pd_fd: Option<i32>,
    pub ignore_fail: bool,
}

pub struct UnitRt {
    pub spec: UnitSpec,
    pub state: UnitState,
    pub phase: ExecPhase,
    /// Main daemon PID (for Simple/Exec/Forking/Notify/Idle or active Oneshot step).
    pub main_pid: Option<i32>,
    /// Process group ID of the main process (fallback when subreaper isn't used).
    pub main_pgid: Option<i32>,
    /// Process descriptor of main process when not wrapped in a subreaper.
    pub main_pd: Option<i32>,
    /// Per-service FreeBSD `procctl(PROC_REAP_ACQUIRE)` subreaper handle.
    pub subreaper: Option<SubreaperHandle>,
    /// Currently running auxiliary command (StartPre, StartPost, Stop, StopPost, Reload).
    pub aux: Option<AuxProc>,
    /// Active `$NOTIFY_SOCKET` descriptor and path for `Type=notify`.
    pub notify_fd: Option<i32>,
    pub notify_path: Option<String>,
    pub want_start: bool,
    pub pending_restart: bool,
    pub pending_stop_fail: bool,
    pub last_exit: Option<(i32, i32)>,
    pub since_ts: Option<u64>,
    pub log_path: Option<String>,
    pub satisfied: bool,
    pub restart_count: u32,
    pub restart_window_start: Option<u64>,
    pub restart_window_hits: u32,
    pub status_text: Option<String>,
    pub tracked_pids: Vec<i32>,
    pub listen_fds: Vec<i32>,
    pub listen_paths: Vec<String>,
    pub pending_listen_fds: Vec<i32>,
    pub path_watch_fds: Vec<i32>,
    pub trigger_timer_ids: Vec<usize>,
    pub watchdog_timer_id: Option<usize>,
    pub start_timer_id: Option<usize>,
    pub stop_timer_id: Option<usize>,
    pub restart_timer_id: Option<usize>,
    pub phase_started_at: Option<std::time::Instant>,
}

impl UnitRt {
    pub fn new(spec: UnitSpec) -> Self {
        UnitRt {
            spec,
            state: UnitState::Inactive,
            phase: ExecPhase::Idle,
            main_pid: None,
            main_pgid: None,
            main_pd: None,
            subreaper: None,
            aux: None,
            notify_fd: None,
            notify_path: None,
            want_start: false,
            pending_restart: false,
            pending_stop_fail: false,
            last_exit: None,
            since_ts: None,
            log_path: None,
            satisfied: false,
            restart_count: 0,
            restart_window_start: None,
            restart_window_hits: 0,
            status_text: None,
            tracked_pids: Vec::new(),
            listen_fds: Vec::new(),
            listen_paths: Vec::new(),
            pending_listen_fds: Vec::new(),
            path_watch_fds: Vec::new(),
            trigger_timer_ids: Vec::new(),
            watchdog_timer_id: None,
            start_timer_id: None,
            stop_timer_id: None,
            restart_timer_id: None,
            phase_started_at: None,
        }
    }

    pub fn has_live_process(&self) -> bool {
        self.main_pid.is_some() || self.subreaper.is_some() || self.aux.is_some()
    }
}
