//! Runners: one disposable runner per job, for every connected repository.
//!
//! For each connected repository the pool keeps `idle` runners waiting (more when jobs are
//! queued), within the global cap, which the repositories share: a queued job is served before
//! any runner is kept waiting, and takes the slot of another repository's idle runner when none
//! is free. A runner is created on GitHub as a just-in-time runner, started
//! in the sandbox in its own slot, and, as soon as it ends (one job done, or stopped), deleted on
//! GitHub and its slot directories are wiped. Disconnecting a repository does the same at once.
//!
//! What survives a restart is `state.json`: the connected repositories. At start Ruche removes
//! the runners and slots of the previous run (their processes are gone) and starts new ones.

use crate::config::{Config, Mode, NO_LIMIT, Sandbox, SandboxKind};
use crate::github::Client;
use crate::proc::{self, Signal};
use crate::procfs::{self, Proc, ProcInfo};
use crate::repos::RepoCache;
use crate::sandbox::{self, SlotDirs};
use crate::secret::{Redactor, Secret};
use crate::selftest;
use crate::store::{PendingCleanup, SlotRecord, State, Store};
use crate::updater;
use crate::watchdog::{Action, Resume, Watchdog};
use crate::{log_debug, log_info, log_warn};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Notify;

/// Variable through which the official runner receives its just-in-time configuration.
const JIT_ENV: &str = "ACTIONS_RUNNER_INPUT_JITCONFIG";
/// Lines of the official runner's output that say what it is doing.
const LINE_LISTENING: &str = "Listening for Jobs";
const LINE_RUNNING: &str = "Running job:";
/// The official runner prints this when a job is over (`Job <name> completed with result: <result>`).
const LINE_DONE: &str = "completed with result:";
/// Directory of the slots inside the data directory (fixed internal name).
const SLOTS_DIR: &str = "slots";
/// Directory of the one runner of `persistent` mode: it is kept between starts (its work
/// directory holds caches), unlike the slots of just-in-time runners.
const PERSISTENT_DIR: &str = "persistent";
/// Name of that runner as slot and as repository key (fixed internal name).
pub const PERSISTENT_ID: &str = "persistent";
/// Longest runner output line kept (the rest is cut).
const LINE_MAX_CHARS: usize = 2000;

/// What the pool needs from the configuration.
#[derive(Clone)]
pub struct Settings {
    /// `persistent` mode: supervise one runner prepared by hand, no GitHub call to create it.
    pub persistent: bool,
    pub data_dir: PathBuf,
    pub runner_dir: PathBuf,
    pub entrypoint: PathBuf,
    pub args: Vec<String>,
    pub check_args: Vec<String>,
    /// API address (the start-up network check connects to its host).
    pub api_url: Option<String>,
    pub name_prefix: String,
    pub labels: Vec<String>,
    pub group_id: u64,
    pub idle: u32,
    pub max_jobs: u32,
    pub poll_interval: Duration,
    pub grace: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Time allowed to the GitHub calls that end a slot.
    pub http_timeout: Duration,
    /// Lines of runner output kept per slot.
    pub log_lines: usize,
    /// Finished jobs remembered for the recent activity (0: none).
    pub recent_jobs: usize,
    /// Limits given to every runner (and, by inheritance, to its jobs).
    pub limits: proc::Limits,
    /// Exact process name of the job process, for the memory guard.
    pub worker_name: Option<String>,
    /// The `proc` file system, for the memory guard.
    pub proc_dir: Option<PathBuf>,
    /// Memory guard thresholds in MB: pause under the first, resume at the second.
    pub ram: Option<(u64, u64)>,
    pub watchdog_interval: Option<Duration>,
    pub pause_max: Option<Duration>,
    /// A job running longer than this is stopped.
    pub job_max: Option<Duration>,
    pub sandbox: Sandbox,
    /// Ruche's own environment, for the variables named in `sandbox.pass_env`.
    pub host_env: HashMap<String, String>,
    /// The runner updater, when it is on (not changed by a reload).
    pub auto_update: Option<updater::Settings>,
}

/// A pool setting: required in just-in-time mode, replaced by an unused value otherwise.
fn pool<T>(persistent: bool, value: Option<T>, unused: T) -> Option<T> {
    if persistent { Some(unused) } else { value }
}

impl Settings {
    /// These settings with the ones that can change while Ruche runs taken from `new`: runner
    /// labels and group, polling period, idle runners, cap, shutdown grace, restart backoff, job
    /// time limit, limits and memory thresholds. Everything else keeps its value: it needs a
    /// restart (the sandbox in particular, which is checked at start). The memory guard is started
    /// or not at launch, so its thresholds change only if it stays on or off.
    pub fn with_live_from(&self, new: &Settings) -> Settings {
        let mut s = self.clone();
        s.labels = new.labels.clone();
        s.group_id = new.group_id;
        s.poll_interval = new.poll_interval;
        s.idle = new.idle;
        s.max_jobs = new.max_jobs;
        s.grace = new.grace;
        s.backoff_min = new.backoff_min;
        s.backoff_max = new.backoff_max;
        s.job_max = new.job_max;
        s.limits = new.limits.clone();
        s.pause_max = new.pause_max;
        if s.ram.is_some() == new.ram.is_some() {
            s.ram = new.ram;
        }
        s
    }

    /// `None` outside just-in-time mode.
    pub fn from_config(config: &Config, host_env: HashMap<String, String>) -> Option<Settings> {
        let persistent = config.core.mode == Mode::Persistent;
        // In persistent mode the pool settings do not exist: they take values that are never used
        // (the check period is the restart backoff, the wait at shutdown is the grace period).
        Some(Settings {
            persistent,
            data_dir: config.core.data_dir.clone(),
            runner_dir: config.runner.dir.clone(),
            entrypoint: config.runner.entrypoint.clone(),
            args: config.runner.args.clone(),
            check_args: config.runner.check_args.clone(),
            api_url: config.github.api_url.clone(),
            name_prefix: pool(persistent, config.runner.name_prefix.clone(), String::new())?,
            labels: config.runner.labels.clone(),
            group_id: pool(persistent, config.github.runner_group_id, 0)?,
            idle: pool(persistent, config.github.idle_runners, 0)?,
            max_jobs: pool(persistent, config.github.max_concurrent_jobs, 1)?,
            poll_interval: pool(
                persistent,
                config.github.poll_interval,
                config.core.backoff_min,
            )?,
            grace: config.core.shutdown_grace,
            backoff_min: config.core.backoff_min,
            backoff_max: config.core.backoff_max,
            http_timeout: pool(
                persistent,
                config.github.http_timeout,
                config.core.shutdown_grace,
            )?,
            log_lines: config.ui.as_ref().map_or(0, |u| u.log_buffer_lines),
            recent_jobs: config.ui.as_ref().and_then(|u| u.recent_jobs).unwrap_or(0),
            limits: proc::Limits {
                nice: config.limits.nice,
                io: config.limits.io_priority,
                cpus: config.limits.cpu_cores.clone(),
            },
            worker_name: config.runner.worker_name.clone(),
            proc_dir: config.limits.proc_dir.clone(),
            ram: config.limits.ram.map(|r| (r.low_mb, r.high_mb)),
            watchdog_interval: config.limits.watchdog_interval,
            pause_max: config.limits.pause_max,
            job_max: config.limits.job_max,
            sandbox: config.sandbox.clone(),
            host_env,
            auto_update: config
                .runner
                .auto_update
                .as_ref()
                .map(|a| updater::Settings {
                    releases_api_url: a.releases_api_url.clone(),
                    asset_pattern: a.asset_pattern.clone(),
                    interval: a.interval,
                    max_download: a.max_download_bytes,
                    max_unpacked: a.max_unpacked_bytes,
                    timeout: a.timeout,
                    runner_dir: config.runner.dir.clone(),
                    entrypoint: config.runner.entrypoint.clone(),
                    check_args: config.runner.check_args.clone(),
                    data_dir: config.core.data_dir.clone(),
                    persistent,
                }),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Created, not yet listening for jobs.
    Starting,
    /// Online and waiting for a job.
    Idle,
    /// Running a job.
    Busy,
    /// Being stopped.
    Stopping,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Starting => "starting",
            Phase::Idle => "idle",
            Phase::Busy => "busy",
            Phase::Stopping => "stopping",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

struct Slot {
    record: SlotRecord,
    phase: Phase,
    started: Instant,
    since: Instant,
    ever_idle: bool,
    pid: Option<u32>,
    /// Name of the job being run, as the runner printed it.
    job: Option<String>,
    /// When the job started, until its end is recorded.
    job_started: Option<Instant>,
    stop: Arc<Notify>,
    log: VecDeque<String>,
}

#[derive(Default)]
struct RepoRuntime {
    failures: u32,
    blocked_until: Option<Instant>,
    last_error: Option<String>,
    /// Jobs waiting for a runner, as last read from GitHub.
    queued: u32,
    /// Why they could not be read.
    queue_error: Option<String>,
}

/// State of the memory guard.
struct WatchState {
    dog: Option<Watchdog>,
    /// Processes paused by the guard.
    paused: Vec<u32>,
    available_mb: Option<u64>,
}

/// The memory guard as the UI shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchView {
    pub paused: bool,
    pub available_mb: Option<u64>,
    pub low_mb: Option<u64>,
}

struct Inner {
    state: State,
    slots: HashMap<String, Slot>,
    runtime: HashMap<String, RepoRuntime>,
    /// Finished jobs, newest first. In memory only.
    recent: VecDeque<Finished>,
}

struct Finished {
    slot: String,
    repo: String,
    job: String,
    result: Option<String>,
    took: Duration,
    at: Instant,
}

/// A job seen to its end, as the UI shows it.
#[derive(Clone, Debug)]
pub struct RecentJob {
    pub slot: String,
    pub repo: String,
    pub job: String,
    /// The word the runner printed (`Succeeded`, `Failed`, ...); `None` when it printed none.
    pub result: Option<String>,
    pub took: Duration,
    pub ago: Duration,
}

impl Inner {
    /// Records the end of the job of a slot, if it has one. True when something was recorded.
    fn close_job(&mut self, id: &str, result: Option<&str>, keep: usize) -> bool {
        let Some(slot) = self.slots.get_mut(id) else {
            return false;
        };
        let Some(started) = slot.job_started.take() else {
            return false;
        };
        if keep == 0 {
            return false;
        }
        self.recent.push_front(Finished {
            slot: id.to_string(),
            repo: slot.record.repo.clone(),
            job: slot.job.clone().unwrap_or_default(),
            result: result.map(str::to_string),
            took: started.elapsed(),
            at: Instant::now(),
        });
        self.recent.truncate(keep);
        true
    }
}

/// A slot as the UI shows it.
#[derive(Clone, Debug)]
pub struct SlotView {
    pub id: String,
    pub phase: Phase,
    pub age: Duration,
    pub pid: Option<u32>,
    /// The running job, when the phase is `Busy`.
    pub job: Option<String>,
}

/// Why a restart was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartError {
    Unknown,
    JobRunning,
    Stopping,
    Closing,
}

impl fmt::Display for RestartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RestartError::Unknown => "there is no such runner",
            RestartError::JobRunning => {
                "a job is running on this runner; force the restart to stop it"
            }
            RestartError::Stopping => "this runner is already stopping",
            RestartError::Closing => "Ruche is stopping",
        })
    }
}

/// What the monitoring route reports.
#[derive(Debug, Default, Clone)]
pub struct StatusView {
    pub repos: usize,
    pub starting: usize,
    pub idle: usize,
    pub busy: usize,
    pub stopping: usize,
    pub watch: Option<WatchView>,
}

/// The runner of `persistent` mode as the UI shows it.
#[derive(Clone, Debug)]
pub struct PersistentView {
    /// `None` while it is not running (waiting to be started again).
    pub phase: Option<Phase>,
    pub age: Duration,
    pub job: Option<String>,
    pub error: Option<String>,
    pub retry_in: Option<Duration>,
}

/// What the runner updater last did, as the UI shows it.
#[derive(Clone, Debug)]
pub struct UpdateView {
    /// When it looked, how long ago.
    pub age: Duration,
    /// What it found: up to date, updated, waiting, or why it failed.
    pub text: String,
    pub failed: bool,
}

/// A runner directory that an update replaced: removed once no slot started before the exchange
struct Retired {
    path: PathBuf,
    at: Instant,
}

struct UpdateState {
    at: Instant,
    text: String,
    failed: bool,
}

/// A connected repository as the UI shows it.
#[derive(Clone, Debug)]
pub struct RepoView {
    pub name: String,
    pub slots: Vec<SlotView>,
    pub error: Option<String>,
    /// Time before the next try after a failure.
    pub retry_in: Option<Duration>,
    /// Jobs waiting for a runner, as last read from GitHub.
    pub queued: u32,
    /// Why the queue could not be read: then Ruche cannot tell that a job waits.
    pub queue_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    UnknownRepository,
    Archived,
    NotAdmin,
    Closing,
    /// `persistent` mode supervises one runner, nothing is created per repository.
    Persistent,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConnectError::UnknownRepository => "this repository is not in the list GitHub gave",
            ConnectError::Archived => "an archived repository cannot have runners",
            ConnectError::NotAdmin => {
                "the token owner needs administrator rights on this repository"
            }
            ConnectError::Closing => "Ruche is stopping",
            ConnectError::Persistent => "runners are not created per repository in persistent mode",
        })
    }
}

impl std::error::Error for ConnectError {}

/// What a disconnection left behind (nothing, normally).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DisconnectReport {
    /// Slots that were still there when the time was up.
    pub slots_left: usize,
    /// Runners deleted by the final sweep of GitHub (not tied to a known slot).
    pub swept: usize,
    /// Runners that could not be deleted yet (retried later).
    pub pending: usize,
}

pub struct Manager {
    settings: RwLock<Arc<Settings>>,
    /// GitHub access: absent in persistent mode without a user interface.
    client: Option<Arc<Client>>,
    repos: Option<Arc<RepoCache>>,
    store: Store,
    inner: Mutex<Inner>,
    wake: Notify,
    changed: Notify,
    /// Counts the changes, so a stream cannot miss one between two waits.
    version: AtomicU64,
    /// Lines of output received: the panels that show them follow this one, not the pages.
    output: AtomicU64,
    closing: AtomicBool,
    /// The runner program is being replaced: nothing new is started meanwhile.
    held: AtomicBool,
    /// The last look found the memory too low to start a runner.
    memory_held: AtomicBool,
    /// What the updater last did, for the UI.
    update: Mutex<Option<UpdateState>>,
    /// Runner directories replaced by an update that running slots may still mount.
    retired: Mutex<Vec<Retired>>,
    watch: Mutex<WatchState>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What an exit code of the official runner means, for the operator.
fn exit_note(code: i32) -> String {
    match code {
        3 | 4 => format!(
            "the runner exited with code {code}: it wants to update itself, which its read-only directory does not allow; replace the runner directory with a newer official runner and keep its registration files"
        ),
        6 => format!(
            "the runner exited with code {code}: it refreshed its configuration and wants to restart, but the registration files are read-only for it, so the change cannot be saved; if this repeats, run the runner once by hand, outside Ruche, to save it, then start Ruche again"
        ),
        7 => format!(
            "the runner exited with code {code}: its version is no longer accepted by GitHub, replace the runner directory with a newer official runner"
        ),
        other => format!("the runner exited with code {other}"),
    }
}

fn random_id() -> String {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).expect("system random source");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Removes a directory tree, also when the job left read-only directories in it.
pub fn remove_tree(path: &Path) -> std::io::Result<()> {
    fn make_writable(path: &Path) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if meta.is_dir() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            if let Ok(read) = fs::read_dir(path) {
                for entry in read.flatten() {
                    make_writable(&entry.path());
                }
            }
        }
    }
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            make_writable(path);
            match fs::remove_dir_all(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }
}

impl Manager {
    /// Loads the state, removes what the previous run left, and starts the pool.
    pub async fn start(
        settings: Settings,
        client: Option<Arc<Client>>,
        repos: Option<Arc<RepoCache>>,
    ) -> Result<Arc<Manager>, String> {
        let store = Store::new(&settings.data_dir);
        let state = store.load().map_err(|e| e.to_string())?;
        let watch = Mutex::new(WatchState {
            dog: settings
                .ram
                .map(|(low, high)| Watchdog::new(low, high, settings.pause_max)),
            paused: Vec::new(),
            available_mb: None,
        });
        let manager = Arc::new(Manager {
            settings: RwLock::new(Arc::new(settings)),
            client,
            repos,
            store,
            inner: Mutex::new(Inner {
                state,
                slots: HashMap::new(),
                runtime: HashMap::new(),
                recent: VecDeque::new(),
            }),
            wake: Notify::new(),
            changed: Notify::new(),
            version: AtomicU64::new(0),
            output: AtomicU64::new(0),
            closing: AtomicBool::new(false),
            held: AtomicBool::new(false),
            memory_held: AtomicBool::new(false),
            update: Mutex::new(None),
            retired: Mutex::new(Vec::new()),
            watch,
        });
        let main_loop = manager.clone();
        if manager.cfg().persistent {
            tokio::spawn(async move { main_loop.persistent_loop().await });
        } else {
            manager.reconcile().await;
            tokio::spawn(async move { main_loop.pool_loop().await });
        }
        if let (Some(dir), Some(every), true) = (
            manager.cfg().proc_dir.clone(),
            manager.cfg().watchdog_interval,
            manager.cfg().ram.is_some() && manager.cfg().worker_name.is_some(),
        ) {
            let guard = manager.clone();
            tokio::spawn(async move { guard.watchdog_loop(Proc::new(&dir), every).await });
        }
        if let Some(u) = manager.cfg().auto_update.clone() {
            let agent = format!("{}/{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
            match updater::Updater::new(u, &agent) {
                Ok(updater) => {
                    let m = manager.clone();
                    tokio::spawn(async move { m.update_loop(updater).await });
                }
                Err(e) => log_warn!("the runner updater is off: {e}"),
            }
        }
        Ok(manager)
    }

    fn cfg(&self) -> Arc<Settings> {
        self.settings
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The settings in force now.
    pub fn current_settings(&self) -> Arc<Settings> {
        self.cfg()
    }

    /// Applies the settings that can change while Ruche runs (see [`Settings::with_live_from`]),
    /// from the next runner start on: a job that runs is never interrupted. Everything else in
    /// `new` is ignored, the caller reports it as needing a restart.
    pub fn reload(&self, new: Settings) {
        let old = self.cfg();
        let next = old.with_live_from(&new);
        if next.ram != old.ram || next.pause_max != old.pause_max {
            self.resume_paused(None);
            lock(&self.watch).dog = next
                .ram
                .map(|(low, high)| Watchdog::new(low, high, next.pause_max));
        }
        *self.settings.write().unwrap_or_else(|p| p.into_inner()) = Arc::new(next);
        self.wake.notify_one();
        log_info!("runner settings reloaded");
    }

    fn slots_dir(&self) -> PathBuf {
        self.cfg().data_dir.join(SLOTS_DIR)
    }

    fn save(&self, inner: &Inner) {
        if let Err(e) = self.store.save(&inner.state) {
            log_warn!("{e}");
        }
    }

    /// Removes the runners and the slot directories of the previous run.
    async fn reconcile(&self) {
        let (stale, connected) = {
            let mut inner = lock(&self.inner);
            let stale = std::mem::take(&mut inner.state.slots);
            (stale, inner.state.repos.clone())
        };
        for rec in &stale {
            if !self.delete_runner(&rec.repo, rec.runner_id).await {
                self.add_pending(&rec.repo, rec.runner_id);
            }
        }
        for repo in &connected {
            self.sweep(repo).await;
        }
        let dir = self.slots_dir();
        if let Err(e) = remove_tree(&dir) {
            log_warn!("cannot remove the slots of the previous run: {e}");
        }
        let _ = fs::create_dir_all(&dir);
        let inner = lock(&self.inner);
        self.save(&inner);
        if !stale.is_empty() {
            log_info!("cleaned up {} slot(s) of the previous run", stale.len());
        }
    }

    /// Deletes every runner of this instance (name prefix) registered on the repository.
    /// Returns how many were deleted.
    async fn sweep(&self, repo: &str) -> usize {
        let Some(client) = &self.client else {
            return 0;
        };
        let runners = match client.list_runners(repo).await {
            Ok(r) => r,
            Err(e) => {
                log_warn!("cannot list the runners of {repo}: {e}");
                return 0;
            }
        };
        let mut deleted = 0;
        for r in runners
            .iter()
            .filter(|r| r.name.starts_with(&self.cfg().name_prefix))
        {
            let known = lock(&self.inner)
                .slots
                .values()
                .any(|s| s.record.runner_id == r.id);
            if known {
                continue;
            }
            if self.delete_runner(repo, r.id).await {
                deleted += 1;
            } else {
                self.add_pending(repo, r.id);
            }
        }
        deleted
    }

    async fn delete_runner(&self, repo: &str, id: u64) -> bool {
        let Some(client) = &self.client else {
            return false;
        };
        for attempt in 0..2 {
            match client.delete_runner(repo, id).await {
                Ok(()) => return true,
                Err(e) => log_warn!(
                    "cannot delete runner {id} of {repo} (try {}): {e}",
                    attempt + 1
                ),
            }
        }
        false
    }

    fn add_pending(&self, repo: &str, runner_id: u64) {
        let mut inner = lock(&self.inner);
        let entry = PendingCleanup {
            repo: repo.to_string(),
            runner_id,
        };
        if !inner.state.pending.contains(&entry) {
            inner.state.pending.push(entry);
        }
        self.save(&inner);
    }

    async fn retry_pending(&self) {
        let Some(client) = &self.client else {
            return;
        };
        let todo: Vec<PendingCleanup> = lock(&self.inner).state.pending.clone();
        for p in todo {
            if client.delete_runner(&p.repo, p.runner_id).await.is_ok() {
                let mut inner = lock(&self.inner);
                inner.state.pending.retain(|x| *x != p);
                self.save(&inner);
            }
        }
    }

    /// Connects a repository: runners are created for it from now on.
    pub async fn connect(&self, repo: &str) -> Result<(), ConnectError> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(ConnectError::Closing);
        }
        if self.cfg().persistent {
            return Err(ConnectError::Persistent);
        }
        let known = self.repos.as_ref().map(|r| r.known()).unwrap_or_default();
        let found = known
            .iter()
            .find(|r| r.full_name == repo)
            .ok_or(ConnectError::UnknownRepository)?;
        if found.archived {
            return Err(ConnectError::Archived);
        }
        if !found.admin {
            return Err(ConnectError::NotAdmin);
        }
        {
            let mut inner = lock(&self.inner);
            if !inner.state.repos.iter().any(|r| r == repo) {
                inner.state.repos.push(repo.to_string());
                inner.runtime.remove(repo);
                self.save(&inner);
            }
        }
        log_info!("repository {repo} connected");
        self.touch();
        self.wake.notify_one();
        Ok(())
    }

    /// Connects the repositories named in the configuration (no check against GitHub's list: the
    /// operator wrote them on purpose).
    pub fn seed(&self, repos: &[String]) {
        if self.cfg().persistent {
            return;
        }
        let mut inner = lock(&self.inner);
        let mut added = false;
        for repo in repos {
            if !inner.state.repos.contains(repo) {
                inner.state.repos.push(repo.clone());
                added = true;
            }
        }
        if added {
            self.save(&inner);
            drop(inner);
            self.wake.notify_one();
        }
    }

    /// Disconnects a repository: its runners are stopped, deleted on GitHub, their directories
    /// wiped, and nothing new is created for it.
    pub async fn disconnect(&self, repo: &str) -> DisconnectReport {
        let ids: Vec<String> = {
            let mut inner = lock(&self.inner);
            inner.state.repos.retain(|r| r != repo);
            inner.runtime.remove(repo);
            self.save(&inner);
            inner
                .slots
                .iter()
                .filter(|(_, s)| s.record.repo == repo)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in &ids {
            self.stop_slot(id);
        }
        let deadline = Instant::now() + self.cfg().grace + self.cfg().http_timeout * 2;
        let slots_left = self.wait_slots(deadline, |s| s.record.repo == repo).await;
        let swept = self.sweep(repo).await;
        let pending = lock(&self.inner)
            .state
            .pending
            .iter()
            .filter(|p| p.repo == repo)
            .count();
        log_info!("repository {repo} disconnected");
        self.touch();
        DisconnectReport {
            slots_left,
            swept,
            pending,
        }
    }

    /// Waits until no slot matches, or the deadline. Returns how many still match.
    async fn wait_slots(&self, deadline: Instant, matches: impl Fn(&Slot) -> bool) -> usize {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let left = lock(&self.inner)
                .slots
                .values()
                .filter(|s| matches(s))
                .count();
            let now = Instant::now();
            if left == 0 || now >= deadline {
                return left;
            }
            let _ = tokio::time::timeout(deadline - now, changed).await;
        }
    }

    fn stop_slot(&self, id: &str) {
        let mut inner = lock(&self.inner);
        if let Some(slot) = inner.slots.get_mut(id) {
            slot.phase = Phase::Stopping;
            slot.since = Instant::now();
            slot.stop.notify_one();
        }
    }

    /// Stops everything cleanly. The connected repositories stay in the state file.
    pub async fn shutdown(&self) {
        self.closing.store(true, Ordering::SeqCst);
        self.resume_paused(None);
        self.wake.notify_one();
        let ids: Vec<String> = lock(&self.inner).slots.keys().cloned().collect();
        for id in &ids {
            self.stop_slot(id);
        }
        let deadline = Instant::now() + self.cfg().grace + self.cfg().http_timeout * 2;
        let left = self.wait_slots(deadline, |_| true).await;
        if left > 0 {
            log_warn!(
                "{left} slot(s) were still there at shutdown, they are cleaned at the next start"
            );
        }
    }

    /// Processes of the slots that are not being stopped: the memory guard pauses jobs of these
    /// only (pausing a job of a slot that was just resumed to stop would delay its stop).
    fn guarded_slot_pids(&self) -> Vec<u32> {
        lock(&self.inner)
            .slots
            .values()
            .filter(|s| s.phase != Phase::Stopping)
            .filter_map(|s| s.pid)
            .collect()
    }

    fn slot_pids(&self) -> Vec<u32> {
        lock(&self.inner)
            .slots
            .values()
            .filter_map(|s| s.pid)
            .collect()
    }

    /// The memory guard, for the UI.
    pub fn watch_view(&self) -> Option<WatchView> {
        let w = lock(&self.watch);
        w.dog.as_ref().map(|d| WatchView {
            paused: d.is_paused(),
            available_mb: w.available_mb,
            low_mb: self.cfg().ram.map(|(low, _)| low),
        })
    }

    async fn watchdog_loop(self: Arc<Self>, proc: Proc, every: Duration) {
        loop {
            tokio::time::sleep(every).await;
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            match proc.available_mb() {
                Ok(available) => self.watchdog_tick(available, &proc.snapshot()),
                Err(e) => log_warn!("memory guard: cannot read the available memory: {e}"),
            }
        }
    }

    /// One step of the memory guard, with the memory and the process table it is given. Only the
    /// job processes below the slots Ruche started are ever paused.
    pub fn watchdog_tick(&self, available_mb: u64, snapshot: &HashMap<u32, ProcInfo>) {
        let cfg = self.cfg();
        let Some(worker) = cfg.worker_name.as_deref() else {
            return;
        };
        let slots = self.slot_pids();
        let targets = procfs::worker_targets(snapshot, &self.guarded_slot_pids(), worker);
        let mut w = lock(&self.watch);
        w.available_mb = Some(available_mb);
        let Some(dog) = w.dog.as_mut() else {
            return;
        };
        let action = dog.step(available_mb, targets.len(), Instant::now());
        let paused_now = dog.is_paused();
        match action {
            Action::Pause => {
                log_warn!(
                    "memory guard: {available_mb} MB available, pausing {} job process(es)",
                    targets.len()
                );
                for pid in targets {
                    if proc::signal_process(pid, Signal::Stop) {
                        w.paused.push(pid);
                    }
                }
            }
            Action::Resume(reason) => {
                let below = procfs::descendants(snapshot, &slots);
                let todo: Vec<u32> = std::mem::take(&mut w.paused);
                let mut resumed = 0;
                for pid in todo {
                    // Only a process that is still below one of our slots.
                    if below.contains(&pid) && proc::signal_process(pid, Signal::Continue) {
                        resumed += 1;
                    }
                }
                let why = match reason {
                    Resume::MemoryRecovered => "memory recovered",
                    Resume::NothingLeft => "nothing left to resume",
                    Resume::PausedTooLong => "paused for too long, resumed anyway",
                };
                log_info!(
                    "memory guard: {resumed} process(es) resumed ({why}, {available_mb} MB available)"
                );
            }
            Action::Nothing if paused_now => {
                // A job that started during the pause is paused too.
                for pid in targets {
                    if !w.paused.contains(&pid) && proc::signal_process(pid, Signal::Stop) {
                        w.paused.push(pid);
                    }
                }
            }
            Action::Nothing => {}
        }
    }

    /// Resumes what the guard paused, only the processes that are still below a slot (a process
    /// that is gone, its number reused, is never woken). `slot`: only the processes below that one
    /// slot (it is about to stop: a paused process cannot stop); the others stay paused. `None`:
    /// every slot (shutdown, new thresholds).
    fn resume_paused(&self, slot: Option<u32>) {
        let cfg = self.cfg();
        let Some(dir) = cfg.proc_dir.as_ref() else {
            return;
        };
        if lock(&self.watch).paused.is_empty() {
            return;
        }
        let snapshot = Proc::new(dir).snapshot();
        let scope = match slot {
            Some(pid) => vec![pid],
            None => self.slot_pids(),
        };
        let below = procfs::descendants(&snapshot, &scope);
        lock(&self.watch).paused.retain(|pid| {
            if below.contains(pid) {
                proc::signal_process(*pid, Signal::Continue);
                false
            } else {
                // Another slot's job stays paused when only one slot stops; a stale number is
                // dropped when everything is resumed.
                slot.is_some()
            }
        });
    }

    /// Stops the jobs that run longer than the configured limit.
    fn enforce_job_limit(&self) {
        let Some(limit) = self.cfg().job_max else {
            return;
        };
        let late: Vec<String> = lock(&self.inner)
            .slots
            .iter()
            .filter(|(_, s)| s.phase == Phase::Busy && s.since.elapsed() >= limit)
            .map(|(id, _)| id.clone())
            .collect();
        for id in late {
            log_warn!(
                "slot {id}: the job ran longer than {} s, stopping it",
                limit.as_secs()
            );
            self.stop_slot(&id);
        }
    }

    /// Process of the persistent runner while it runs.
    pub fn persistent_pid(&self) -> Option<u32> {
        lock(&self.inner)
            .slots
            .get(PERSISTENT_ID)
            .and_then(|s| s.pid)
    }

    pub fn is_persistent(&self) -> bool {
        self.cfg().persistent
    }

    /// The one runner of `persistent` mode, for the UI.
    pub fn persistent_view(&self) -> Option<PersistentView> {
        if !self.cfg().persistent {
            return None;
        }
        let inner = lock(&self.inner);
        let slot = inner.slots.get(PERSISTENT_ID);
        let rt = inner.runtime.get(PERSISTENT_ID);
        Some(PersistentView {
            phase: slot.map(|s| s.phase),
            age: slot.map(|s| s.since.elapsed()).unwrap_or_default(),
            job: slot.and_then(|s| s.job.clone()),
            error: rt.and_then(|r| r.last_error.clone()),
            retry_in: rt
                .and_then(|r| r.blocked_until)
                .and_then(|t| t.checked_duration_since(Instant::now())),
        })
    }

    /// `persistent` mode: keeps the one runner running. A runner that ends is started again,
    /// after a delay that grows while it keeps ending quickly.
    async fn persistent_loop(self: Arc<Self>) {
        loop {
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            self.enforce_job_limit();
            self.start_persistent_runner();
            // The check period is the shortest restart delay; a runner that ends wakes the loop.
            let period = self.cfg().backoff_min;
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(period) => {}
            }
        }
    }

    fn start_persistent_runner(self: &Arc<Self>) {
        let stop = Arc::new(Notify::new());
        if self.held.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut inner = lock(&self.inner);
            if inner.slots.contains_key(PERSISTENT_ID) {
                return;
            }
            if inner
                .runtime
                .get(PERSISTENT_ID)
                .and_then(|r| r.blocked_until)
                .is_some_and(|t| t > Instant::now())
            {
                return;
            }
            let record = SlotRecord {
                id: PERSISTENT_ID.to_string(),
                repo: PERSISTENT_ID.to_string(),
                runner_id: 0,
                runner_name: String::new(),
            };
            inner.slots.insert(
                PERSISTENT_ID.to_string(),
                Slot {
                    record,
                    phase: Phase::Starting,
                    started: Instant::now(),
                    since: Instant::now(),
                    ever_idle: false,
                    job: None,
                    job_started: None,
                    pid: None,
                    stop: stop.clone(),
                    log: VecDeque::new(),
                },
            );
        }
        if let Err(message) = self.launch(PERSISTENT_ID, None, stop) {
            lock(&self.inner).slots.remove(PERSISTENT_ID);
            self.record_failure(PERSISTENT_ID, message);
        } else {
            log_info!("persistent runner started");
        }
    }

    /// The runner of `persistent` mode ended: nothing to delete on GitHub, nothing to wipe (its
    /// registration is the operator's, its directories are kept).
    fn finish_persistent(&self, note: Option<String>) {
        let (ran, stopping) = {
            let mut inner = lock(&self.inner);
            inner.close_job(PERSISTENT_ID, None, self.cfg().recent_jobs);
            match inner.slots.remove(PERSISTENT_ID) {
                Some(slot) => (slot.started.elapsed(), slot.phase == Phase::Stopping),
                None => return,
            }
        };
        if !stopping && !self.closing.load(Ordering::SeqCst) {
            let message = note.unwrap_or_else(|| "the runner ended".to_string());
            let cfg = self.cfg();
            if ran >= cfg.backoff_max {
                // It ran for a long time: not a loop of failures, a short pause is enough.
                let mut inner = lock(&self.inner);
                let rt = inner.runtime.entry(PERSISTENT_ID.to_string()).or_default();
                rt.failures = 0;
                rt.blocked_until = Some(Instant::now() + cfg.backoff_min);
                rt.last_error = Some(message.clone());
                log_warn!("the persistent runner ended: {message}");
            } else {
                self.record_failure(PERSISTENT_ID, message);
            }
        }
        self.touch();
        self.wake.notify_one();
    }

    /// Finished jobs, newest first; `None` when none are kept.
    pub fn recent_jobs(&self) -> Option<Vec<RecentJob>> {
        if self.cfg().recent_jobs == 0 {
            return None;
        }
        let now = Instant::now();
        Some(
            lock(&self.inner)
                .recent
                .iter()
                .map(|f| RecentJob {
                    slot: f.slot.clone(),
                    repo: f.repo.clone(),
                    job: f.job.clone(),
                    result: f.result.clone(),
                    took: f.took,
                    ago: now.duration_since(f.at),
                })
                .collect(),
        )
    }

    /// Most jobs run at the same time, the number of runner slots; `None`: no limit.
    pub fn max_jobs(&self) -> Option<u32> {
        Some(self.cfg().max_jobs).filter(|max| *max != NO_LIMIT)
    }

    /// Why no runner is started now, when it is the memory: what is free and the threshold, in MB.
    /// The guard pauses jobs under that threshold; starting more of them would undo it.
    pub fn memory_hold(&self) -> Option<(u64, u64)> {
        let cfg = self.cfg();
        let (low, _) = cfg.ram?;
        let available = Proc::new(cfg.proc_dir.as_ref()?).available_mb().ok()?;
        let paused = lock(&self.watch)
            .dog
            .as_ref()
            .is_some_and(|d| d.is_paused());
        (paused || available < low).then_some((available, low))
    }

    /// `memory_hold`, saying in the log when it begins or ends.
    fn held_for_memory(&self) -> bool {
        let hold = self.memory_hold();
        if self.memory_held.swap(hold.is_some(), Ordering::SeqCst) != hold.is_some() {
            match hold {
                Some((available, low)) => log_warn!(
                    "no new runner: {available} MB of memory available, the guard acts under {low} MB"
                ),
                None => log_info!("memory is back: runners are started again"),
            }
            self.touch();
        }
        hold.is_some()
    }

    /// Runners each repository keeps waiting while slots are free.
    pub fn idle_runners(&self) -> u32 {
        self.cfg().idle
    }

    /// Connected repositories with their slots, for the UI.
    pub fn overview(&self) -> Vec<RepoView> {
        let inner = lock(&self.inner);
        let now = Instant::now();
        inner
            .state
            .repos
            .iter()
            .map(|name| {
                let mut slots: Vec<SlotView> = inner
                    .slots
                    .iter()
                    .filter(|(_, s)| s.record.repo == *name)
                    .map(|(id, s)| SlotView {
                        id: id.clone(),
                        phase: s.phase,
                        age: now.duration_since(s.since),
                        pid: s.pid,
                        job: s.job.clone(),
                    })
                    .collect();
                slots.sort_by(|a, b| a.id.cmp(&b.id));
                let rt = inner.runtime.get(name);
                RepoView {
                    name: name.clone(),
                    slots,
                    error: rt.and_then(|r| r.last_error.clone()),
                    retry_in: rt
                        .and_then(|r| r.blocked_until)
                        .and_then(|t| t.checked_duration_since(now)),
                    queued: rt.map_or(0, |r| r.queued),
                    queue_error: rt.and_then(|r| r.queue_error.clone()),
                }
            })
            .collect()
    }

    /// What the runner updater last did (`None` when it is off or has not looked yet).
    pub fn update_view(&self) -> Option<UpdateView> {
        lock(&self.update).as_ref().map(|u| UpdateView {
            age: u.at.elapsed(),
            text: u.text.clone(),
            failed: u.failed,
        })
    }

    pub(crate) fn set_update(&self, text: String, failed: bool) {
        *lock(&self.update) = Some(UpdateState {
            at: Instant::now(),
            text,
            failed,
        });
        self.changed.notify_waiters();
    }

    /// Removes the retired runner directories that no running slot can still use: a slot started
    /// before the exchange mounts files of the old directory (`bwrap` binds them from the host),
    /// so it must outlive them.
    fn sweep_retired(&self) {
        let starts: Vec<Instant> = lock(&self.inner)
            .slots
            .values()
            .map(|s| s.started)
            .collect();
        let due: Vec<PathBuf> = {
            let mut retired = lock(&self.retired);
            let (done, keep): (Vec<Retired>, Vec<Retired>) = std::mem::take(&mut *retired)
                .into_iter()
                .partition(|r| !starts.iter().any(|s| *s < r.at));
            *retired = keep;
            done.into_iter().map(|r| r.path).collect()
        };
        for path in due {
            tokio::task::spawn_blocking(move || {
                if let Err(e) = updater::remove_all(&path) {
                    log_warn!("cannot remove the old runner directory: {e}");
                }
            });
        }
    }

    /// Looks for a newer runner now, then at every interval, until Ruche stops.
    async fn update_loop(self: Arc<Self>, updater: updater::Updater) {
        updater::remove_leftovers(&updater.settings.runner_dir);
        let hooks = UpdateHooks(self.clone());
        loop {
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            match updater.run_once(&hooks).await {
                Ok(updater::Outcome::UpToDate(v)) => {
                    log_debug!("runner {v} is the latest");
                    self.set_update(format!("runner {v} is the latest"), false);
                }
                Ok(updater::Outcome::Updated { from, to }) => {
                    self.set_update(format!("updated from {from} to {to}"), false);
                }
                Ok(updater::Outcome::Postponed(v)) => {
                    log_info!("runner update to {v} waits: a job is running");
                    self.set_update(
                        format!("update to {v} waits for the next check (a job is running)"),
                        false,
                    );
                }
                Err(e) => {
                    log_warn!("runner update failed: {e}");
                    self.set_update(format!("update failed: {e}"), true);
                }
            }
            tokio::time::sleep(updater.settings.interval).await;
        }
    }

    /// Something changed (a slot, a phase, the repositories): wakes the waiters and bumps the version.
    fn touch(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    /// How many changes happened so far. A live stream keeps the last value it announced.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    /// A runner printed a line that changed no state.
    fn wrote(&self) {
        self.output.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    /// How many such lines so far.
    pub fn output_version(&self) -> u64 {
        self.output.load(Ordering::SeqCst)
    }

    /// Waits until the version or the output version differs from what was `seen` or `limit`
    /// passes; returns both then.
    pub async fn wait_news(&self, seen: (u64, u64), limit: Duration) -> (u64, u64) {
        let notified = self.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        // Checked after the registration: a change in between is not lost.
        if (self.version(), self.output_version()) == seen {
            let _ = tokio::time::timeout(limit, notified).await;
        }
        (self.version(), self.output_version())
    }

    /// True while Ruche is stopping.
    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Restarts one runner: it is stopped (its job included) and the pool, or the supervisor in
    /// `persistent` mode, starts another. Refused while a job runs unless `force`.
    pub fn restart_slot(&self, id: &str, force: bool) -> Result<(), RestartError> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(RestartError::Closing);
        }
        {
            let inner = lock(&self.inner);
            let slot = inner.slots.get(id).ok_or(RestartError::Unknown)?;
            match slot.phase {
                Phase::Stopping => return Err(RestartError::Stopping),
                Phase::Busy if !force => return Err(RestartError::JobRunning),
                _ => {}
            }
        }
        log_info!(
            "slot {id}: restart requested{}",
            if force { " (forced)" } else { "" }
        );
        self.stop_slot(id);
        self.touch();
        Ok(())
    }

    /// Counts for the status page and the monitoring route.
    pub fn status(&self) -> StatusView {
        let inner = lock(&self.inner);
        let mut v = StatusView {
            repos: inner.state.repos.len(),
            ..StatusView::default()
        };
        for slot in inner.slots.values() {
            match slot.phase {
                Phase::Starting => v.starting += 1,
                Phase::Idle => v.idle += 1,
                Phase::Busy => v.busy += 1,
                Phase::Stopping => v.stopping += 1,
            }
        }
        drop(inner);
        v.watch = self.watch_view();
        v
    }

    /// The labels given to the runners.
    pub fn labels(&self) -> Vec<String> {
        self.cfg().labels.clone()
    }

    pub fn is_connected(&self, repo: &str) -> bool {
        lock(&self.inner).state.repos.iter().any(|r| r == repo)
    }

    /// A slot and the repository it works for.
    pub fn slot_view(&self, id: &str) -> Option<(String, SlotView)> {
        lock(&self.inner).slots.get(id).map(|s| {
            let view = SlotView {
                id: id.to_string(),
                phase: s.phase,
                age: s.since.elapsed(),
                pid: s.pid,
                job: s.job.clone(),
            };
            (s.record.repo.clone(), view)
        })
    }

    /// Last lines of a slot's output, `None` when there is no such slot.
    pub fn slot_lines(&self, id: &str) -> Option<Vec<String>> {
        lock(&self.inner)
            .slots
            .get(id)
            .map(|s| s.log.iter().cloned().collect())
    }

    /// Last lines of a slot's output (already redacted).
    pub fn slot_log(&self, id: &str) -> Vec<String> {
        lock(&self.inner)
            .slots
            .get(id)
            .map(|s| s.log.iter().cloned().collect())
            .unwrap_or_default()
    }

    async fn pool_loop(self: Arc<Self>) {
        loop {
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            self.retry_pending().await;
            self.sweep_retired();
            self.enforce_job_limit();
            self.fill_slots().await;
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(self.cfg().poll_interval) => {}
            }
        }
    }

    /// One pass of the pool over all the repositories at once, since they share the slots: the
    /// jobs that wait are served first, then the runners kept waiting; when jobs still wait,
    /// idle runners that others do not need are given back.
    async fn fill_slots(self: &Arc<Self>) {
        if self.closing.load(Ordering::SeqCst) || self.held.load(Ordering::SeqCst) {
            return;
        }
        let repos: Vec<String> = lock(&self.inner).state.repos.clone();
        let mut queued = Vec::with_capacity(repos.len());
        for repo in repos {
            let jobs = self.read_queue(&repo).await;
            queued.push((repo, jobs));
        }
        self.start_up_to(&queued).await;
        let idle = self.cfg().idle;
        let warm: Vec<(String, u32)> = queued.iter().map(|(r, _)| (r.clone(), idle)).collect();
        self.start_up_to(&warm).await;
        self.give_back_idle(&queued).await;
    }

    /// The jobs of a repository that wait for a runner (0 when they cannot be read).
    async fn read_queue(&self, repo: &str) -> u32 {
        let Some(client) = &self.client else {
            return 0;
        };
        // Looking inside the started runs costs requests: only for a repository that has no
        // runner waiting.
        let deep = supply(&lock(&self.inner), repo) == 0;
        let (queued, error) = match client.queued_jobs(repo, &self.cfg().labels, deep).await {
            Ok(n) => (n, None),
            Err(e) => {
                log_debug!("cannot read the queue of {repo}: {e}");
                (0, Some(e.to_string()))
            }
        };
        let changed = {
            let mut inner = lock(&self.inner);
            if !inner.state.repos.iter().any(|r| r == repo) {
                return 0;
            }
            let rt = inner.runtime.entry(repo.to_string()).or_default();
            let changed = (rt.queued, &rt.queue_error) != (queued, &error);
            rt.queued = queued;
            rt.queue_error = error;
            changed
        };
        if changed {
            self.touch();
        }
        queued
    }

    /// Starts runners until each repository has its target of them starting or waiting, or every
    /// slot is taken. One at a time, each to the repository that has the fewest runners.
    async fn start_up_to(self: &Arc<Self>, targets: &[(String, u32)]) {
        let mut wanted: Vec<(&str, u32)> = {
            let inner = lock(&self.inner);
            targets
                .iter()
                .map(|(r, target)| (r.as_str(), target.saturating_sub(supply(&inner, r))))
                .collect()
        };
        while !self.closing.load(Ordering::SeqCst) {
            // Read before each start: without a limit on the jobs, this is what stops a long
            // queue from filling the memory.
            if wanted.iter().all(|(_, n)| *n == 0) || self.held_for_memory() {
                return;
            }
            let next = {
                let inner = lock(&self.inner);
                if inner.slots.len() >= self.cfg().max_jobs as usize {
                    return;
                }
                wanted
                    .iter()
                    .enumerate()
                    .filter(|(_, (repo, n))| *n > 0 && may_start(&inner, repo))
                    .min_by_key(|(_, (repo, _))| {
                        inner
                            .slots
                            .values()
                            .filter(|s| s.record.repo == *repo)
                            .count()
                    })
                    .map(|(i, _)| i)
            };
            let Some(i) = next else {
                return;
            };
            wanted[i].1 -= 1;
            if !self.spawn_slot(wanted[i].0).await {
                wanted[i].1 = 0;
            }
        }
    }

    /// Jobs wait and every slot is taken: idle runners of repositories that do not need them are
    /// removed, and the next pass gives their slots to the waiting jobs. A runner with a job is
    /// never touched.
    async fn give_back_idle(&self, queued: &[(String, u32)]) {
        // The slot could not be used: nothing to take.
        if self.memory_hold().is_some() {
            return;
        }
        let (mut needed, spare) = {
            let inner = lock(&self.inner);
            let waiting: u32 = queued
                .iter()
                .filter(|(repo, _)| may_start(&inner, repo))
                .map(|(repo, n)| n.saturating_sub(supply(&inner, repo)))
                .sum();
            // Slots that are free, or about to be.
            let stopping = inner
                .slots
                .values()
                .filter(|s| s.phase == Phase::Stopping)
                .count() as u32;
            let free = self.cfg().max_jobs.saturating_sub(inner.slots.len() as u32);
            let coming = free.saturating_add(stopping);
            let mut spare: Vec<(usize, Instant, SlotRecord)> = Vec::new();
            for (repo, jobs) in queued {
                let mut idle: Vec<(Instant, &Slot)> = inner
                    .slots
                    .values()
                    .filter(|s| s.record.repo == *repo && s.phase == Phase::Idle)
                    .map(|s| (s.since, s))
                    .collect();
                idle.sort_by_key(|(since, _)| *since);
                // Its own waiting jobs keep as many of its runners.
                let extra = idle.len().saturating_sub(*jobs as usize);
                spare.extend(
                    idle.into_iter()
                        .take(extra)
                        .map(|(since, s)| (extra, since, s.record.clone())),
                );
            }
            // From the repository that has the most to spare, the longest idle first.
            spare.sort_by_key(|(extra, since, _)| (std::cmp::Reverse(*extra), *since));
            (waiting.saturating_sub(coming), spare)
        };
        for (_, _, record) in spare {
            if needed == 0 || self.closing.load(Ordering::SeqCst) {
                return;
            }
            if self.take_back(&record).await {
                needed -= 1;
            }
        }
    }

    /// Removes one idle runner. GitHub is asked first: a job may have reached the runner before
    /// its output says so.
    async fn take_back(&self, record: &SlotRecord) -> bool {
        let Some(client) = &self.client else {
            return false;
        };
        let free = match client.list_runners(&record.repo).await {
            Ok(all) => all.iter().any(|r| r.id == record.runner_id && !r.busy),
            Err(e) => {
                log_debug!("cannot list the runners of {}: {e}", record.repo);
                false
            }
        };
        let still_idle = lock(&self.inner)
            .slots
            .get(&record.id)
            .is_some_and(|s| s.phase == Phase::Idle);
        if !free || !still_idle {
            return false;
        }
        // The process is stopped only once GitHub removed the runner: no job can reach it then.
        if let Err(e) = client.delete_runner(&record.repo, record.runner_id).await {
            log_debug!("runner of slot {} not removed: {e}", record.id);
            return false;
        }
        log_info!(
            "slot {} ({}): idle runner stopped, a job of another repository waits for its slot",
            record.id,
            record.repo
        );
        self.stop_slot(&record.id);
        self.touch();
        true
    }

    /// Creates a runner on GitHub and starts it. Returns false when it failed.
    async fn spawn_slot(self: &Arc<Self>, repo: &str) -> bool {
        let id = random_id();
        let name = format!("{}{id}", self.cfg().name_prefix);
        let Some(client) = self.client.clone() else {
            self.record_failure(repo, "GitHub access is not configured".to_string());
            return false;
        };
        let jit = match client
            .generate_jit(repo, &name, &self.cfg().labels, self.cfg().group_id)
            .await
        {
            Ok(j) => j,
            Err(e) => {
                self.record_failure(repo, format!("cannot create a runner: {e}"));
                return false;
            }
        };
        let stop = Arc::new(Notify::new());
        {
            // Written before the process starts: a crash now leaves a record to clean up.
            let mut inner = lock(&self.inner);
            let record = SlotRecord {
                id: id.clone(),
                repo: repo.to_string(),
                runner_id: jit.id,
                runner_name: name,
            };
            inner.state.slots.push(record.clone());
            inner.slots.insert(
                id.clone(),
                Slot {
                    record,
                    phase: Phase::Starting,
                    started: Instant::now(),
                    since: Instant::now(),
                    ever_idle: false,
                    job: None,
                    job_started: None,
                    pid: None,
                    stop: stop.clone(),
                    log: VecDeque::new(),
                },
            );
            self.save(&inner);
        }
        match self.launch(&id, Some(&jit.config), stop) {
            Ok(()) => true,
            Err(message) => {
                self.finish_slot(&id, Some(message)).await;
                false
            }
        }
    }

    /// Prepares the slot directories and starts the runner process.
    fn launch(
        self: &Arc<Self>,
        id: &str,
        config: Option<&Secret>,
        stop: Arc<Notify>,
    ) -> Result<(), String> {
        let cfg = self.cfg();
        let s = &*cfg;
        let dir = if s.persistent {
            s.data_dir.join(PERSISTENT_DIR)
        } else {
            self.slots_dir().join(id)
        };
        let dirs = SlotDirs::under(&dir);
        dirs.create()
            .map_err(|e| format!("cannot create the slot directories: {e}"))?;
        let mut entries = sandbox::runner_entries(&s.runner_dir).map_err(|e| e.to_string())?;
        if s.persistent {
            // A runner prepared by hand needs its registration, read-only.
            entries.extend(sandbox::registration_entries(&s.runner_dir));
            entries.sort();
        }
        if s.sandbox.kind == SandboxKind::None {
            // Rebuilt at each start (the directory is kept between starts in persistent mode).
            let _ = remove_tree(&dirs.root);
            sandbox::prepare_plain_root(&s.runner_dir, &entries, &dirs.root)
                .map_err(|e| e.to_string())?;
        }
        let plan = sandbox::build(&sandbox::Spec {
            config: &s.sandbox,
            runner_dir: &s.runner_dir,
            runner_entries: &entries,
            entrypoint: &s.entrypoint,
            args: &s.args,
            slot: &dirs,
            user: proc::user_ids(),
            extra_ro_binds: &[],
        })
        .map_err(|e| e.to_string())?;
        let mut command = Command::new(&plan.program);
        command
            .args(&plan.args)
            .current_dir(&plan.cwd)
            .env_clear()
            .envs(sandbox::environment(&s.sandbox, &dirs, &s.host_env))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);
        // Its own process group: a group signal reaches the runner and what it started, nothing else.
        command.as_std_mut().process_group(0);
        if let Some(config) = config {
            command.env(JIT_ENV, config.expose());
        }
        proc::apply_limits(command.as_std_mut(), &s.limits);
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start the runner: {e}"))?;
        let pid = child.id();
        let mut redactor = Redactor::new();
        if let Some(config) = config {
            redactor.add(config);
        }
        {
            let mut inner = lock(&self.inner);
            if let Some(slot) = inner.slots.get_mut(id) {
                slot.pid = pid;
            }
        }
        let readers: Vec<tokio::task::JoinHandle<()>> = [
            child
                .stdout
                .take()
                .map(|o| self.spawn_reader(id, o, redactor.clone())),
            child
                .stderr
                .take()
                .map(|e| self.spawn_reader(id, e, redactor.clone())),
        ]
        .into_iter()
        .flatten()
        .collect();
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move { me.supervise(id, child, stop, readers).await });
        Ok(())
    }

    fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(
        self: &Arc<Self>,
        id: &str,
        reader: R,
        redactor: Redactor,
    ) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                me.on_line(&id, &redactor.redact(&line));
            }
        })
    }

    /// Watches one runner process until it ends, then cleans its slot.
    async fn supervise(
        self: Arc<Self>,
        id: String,
        mut child: Child,
        stop: Arc<Notify>,
        readers: Vec<tokio::task::JoinHandle<()>>,
    ) {
        let pid = child.id();
        let status = tokio::select! {
            st = child.wait() => st,
            _ = stop.notified() => {
                // A paused runner cannot stop: it is resumed first.
                self.resume_paused(pid);
                if let Some(pid) = pid {
                    proc::signal_group(pid, Signal::Continue);
                    proc::signal_group(pid, Signal::Terminate);
                }
                match tokio::time::timeout(self.cfg().grace, child.wait()).await {
                    Ok(st) => st,
                    Err(_) => {
                        if let Some(pid) = pid {
                            proc::signal_group(pid, Signal::Kill);
                        }
                        child.wait().await
                    }
                }
            }
        };
        // Whatever the job left running goes away with the runner.
        if let Some(pid) = pid {
            proc::signal_group(pid, Signal::Kill);
        }
        for r in readers {
            let _ = r.await;
        }
        let note = match status {
            Ok(s) => s.code().map(exit_note),
            Err(e) => Some(format!("cannot wait for the runner: {e}")),
        };
        self.finish_slot(&id, note).await;
    }

    fn on_line(&self, id: &str, line: &str) {
        let line: String = line.chars().take(LINE_MAX_CHARS).collect();
        let mut inner = lock(&self.inner);
        let Some(slot) = inner.slots.get_mut(id) else {
            return;
        };
        if self.cfg().log_lines > 0 {
            if slot.log.len() >= self.cfg().log_lines {
                slot.log.pop_front();
            }
            slot.log.push_back(line.clone());
        }
        let repo = slot.record.repo.clone();
        let before = (slot.phase, slot.job.clone());
        let keep = self.cfg().recent_jobs;
        let mut closed = false;
        if let Some((_, result)) = line.split_once(LINE_DONE) {
            closed = inner.close_job(id, Some(result.trim()), keep);
        } else if line.contains(LINE_LISTENING) || line.contains(LINE_RUNNING) {
            // A job that never said how it ended.
            closed = inner.close_job(id, None, keep);
        }
        let Some(slot) = inner.slots.get_mut(id) else {
            return;
        };
        if line.contains(LINE_LISTENING) && slot.phase == Phase::Starting {
            slot.phase = Phase::Idle;
            slot.since = Instant::now();
            slot.ever_idle = true;
            slot.job = None;
            let rt = inner.runtime.entry(repo).or_default();
            rt.failures = 0;
            rt.blocked_until = None;
            rt.last_error = None;
        } else if (line.contains(LINE_LISTENING) || line.contains(LINE_DONE))
            && slot.phase == Phase::Busy
            && id == PERSISTENT_ID
        {
            // The runner of `persistent` mode does not end after a job: it is ready for the next.
            slot.phase = Phase::Idle;
            slot.since = Instant::now();
            slot.job = None;
        } else if let Some((_, job)) = line.split_once(LINE_RUNNING)
            && slot.phase != Phase::Stopping
        {
            slot.phase = Phase::Busy;
            slot.job = Some(job.trim().to_string()).filter(|j| !j.is_empty());
            slot.job_started = Some(Instant::now());
            slot.since = Instant::now();
        }
        let changed = closed
            || inner
                .slots
                .get(id)
                .is_some_and(|s| (s.phase, s.job.clone()) != before);
        drop(inner);
        if changed {
            self.touch();
        } else {
            self.wrote();
        }
    }

    /// Ends a slot: the runner is deleted on GitHub, the directories wiped, the record removed.
    /// `note` explains an end that was not a normal one.
    async fn finish_slot(&self, id: &str, note: Option<String>) {
        let info = {
            let inner = lock(&self.inner);
            inner
                .slots
                .get(id)
                .map(|s| (s.record.clone(), s.ever_idle, s.phase == Phase::Stopping))
        };
        let Some((record, ever_idle, stopping)) = info else {
            return;
        };
        if self.cfg().persistent {
            self.finish_persistent(note);
            return;
        }
        let deleted = self.delete_runner(&record.repo, record.runner_id).await;
        let dir = self.slots_dir().join(id);
        let wiped = tokio::task::spawn_blocking(move || remove_tree(&dir)).await;
        if let Ok(Err(e)) | Err(e) = wiped.map_err(std::io::Error::other) {
            log_warn!("cannot wipe the directories of slot {id}: {e}");
        }
        let mut failure = None;
        {
            let mut inner = lock(&self.inner);
            inner.close_job(id, None, self.cfg().recent_jobs);
            inner.slots.remove(id);
            inner.state.slots.retain(|s| s.id != id);
            if !deleted {
                let entry = PendingCleanup {
                    repo: record.repo.clone(),
                    runner_id: record.runner_id,
                };
                if !inner.state.pending.contains(&entry) {
                    inner.state.pending.push(entry);
                }
            }
            self.save(&inner);
            let connected = inner.state.repos.contains(&record.repo);
            if !ever_idle && !stopping && connected && !self.closing.load(Ordering::SeqCst) {
                failure = Some(
                    note.unwrap_or_else(|| "the runner ended before it was ready".to_string()),
                );
            }
        }
        if let Some(message) = failure {
            self.record_failure(&record.repo, message);
        }
        self.sweep_retired();
        self.touch();
        self.wake.notify_one();
    }

    /// A failure to get a runner ready: the next try waits longer each time.
    fn record_failure(&self, repo: &str, message: String) {
        let mut inner = lock(&self.inner);
        let cfg = self.cfg();
        let s = &*cfg;
        let rt = inner.runtime.entry(repo.to_string()).or_default();
        rt.failures = rt.failures.saturating_add(1);
        let factor = 1u32
            .checked_shl(rt.failures.saturating_sub(1))
            .unwrap_or(u32::MAX);
        let delay = s.backoff_min.saturating_mul(factor).min(s.backoff_max);
        rt.blocked_until = Some(Instant::now() + delay);
        log_warn!("{repo}: {message} (next try in {} s)", delay.as_secs());
        rt.last_error = Some(message);
    }
}

/// Runners of a repository that are starting or waiting for a job.
fn supply(inner: &Inner, repo: &str) -> u32 {
    inner
        .slots
        .values()
        .filter(|s| s.record.repo == repo && matches!(s.phase, Phase::Starting | Phase::Idle))
        .count() as u32
}

/// Connected, and not waiting after a failure.
fn may_start(inner: &Inner, repo: &str) -> bool {
    inner.state.repos.iter().any(|r| r == repo)
        && inner
            .runtime
            .get(repo)
            .and_then(|r| r.blocked_until)
            .is_none_or(|t| t <= Instant::now())
}

/// The supervisor's part of a runner update.
/// At start, before the sandbox self-test: installs the first official runner when the updater is
/// on, the mode is just-in-time and the runner program is not there (a fresh container). `None`
/// when there was nothing to do. Anything but an empty or missing runner directory is refused.
pub async fn install_first_runner(settings: &Settings) -> Result<Option<String>, String> {
    let Some(u) = settings.auto_update.clone() else {
        return Ok(None);
    };
    if settings.persistent || settings.runner_dir.join(&settings.entrypoint).exists() {
        return Ok(None);
    }
    let agent = format!("{}/{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    let updater = updater::Updater::new(u, &agent).map_err(|e| e.to_string())?;
    updater
        .install_first(&StartHooks(settings))
        .await
        .map(Some)
        .map_err(|e| e.to_string())
}

/// The hooks of the first install: nothing runs yet, so nothing is held or retired; the new
/// program's version is read the way a job would run it.
struct StartHooks<'a>(&'a Settings);

impl updater::Hooks for StartHooks<'_> {
    fn job_running(&self) -> bool {
        false
    }

    async fn hold(&self) -> Result<(), String> {
        Ok(())
    }

    fn release(&self) {}

    async fn read_version(&self, dir: &Path) -> Result<Vec<u64>, String> {
        let s = self.0;
        let limit = s.auto_update.as_ref().map_or(s.grace, |u| u.timeout);
        let text = selftest::version_output(s, dir, limit).await?;
        updater::version_in_output(&text).ok_or_else(|| "the runner printed no version".to_string())
    }

    fn installed(&self, _old: PathBuf) {}
}

struct UpdateHooks(Arc<Manager>);

impl updater::Hooks for UpdateHooks {
    fn job_running(&self) -> bool {
        let m = &self.0;
        m.cfg().persistent
            && lock(&m.inner)
                .slots
                .get(PERSISTENT_ID)
                .is_some_and(|s| s.phase == Phase::Busy)
    }

    async fn hold(&self) -> Result<(), String> {
        let m = &self.0;
        m.held.store(true, Ordering::SeqCst);
        if !m.cfg().persistent {
            // Running slots keep their own copy of the program; only new ones wait.
            return Ok(());
        }
        // The runner of `persistent` mode is replaced in place: it must be idle, and stops.
        let busy = lock(&m.inner)
            .slots
            .get(PERSISTENT_ID)
            .is_some_and(|s| s.phase == Phase::Busy);
        if busy {
            self.release();
            return Err("a job is running".to_string());
        }
        m.stop_slot(PERSISTENT_ID);
        let deadline = Instant::now() + m.cfg().grace + Duration::from_secs(1);
        if m.wait_slots(deadline, |_| true).await > 0 {
            self.release();
            return Err("the runner did not stop in time".to_string());
        }
        Ok(())
    }

    fn release(&self) {
        self.0.held.store(false, Ordering::SeqCst);
        self.0.wake.notify_one();
    }

    async fn read_version(&self, dir: &Path) -> Result<Vec<u64>, String> {
        let cfg = self.0.cfg();
        let limit = cfg.auto_update.as_ref().map_or(cfg.grace, |u| u.timeout);
        let text = selftest::version_output(&cfg, dir, limit).await?;
        updater::version_in_output(&text).ok_or_else(|| "the runner printed no version".to_string())
    }

    fn installed(&self, old: PathBuf) {
        let m = &self.0;
        if m.cfg().persistent {
            // The runner was stopped for the exchange: nothing mounts the old directory.
            if let Err(e) = updater::remove_all(&old) {
                log_warn!("cannot remove the old runner directory: {e}");
            }
            return;
        }
        // Just-in-time mode: running slots keep mounting the old directory until they end.
        lock(&m.retired).push(Retired {
            path: old,
            at: Instant::now(),
        });
        // Idle runners are replaced so that they use the new program.
        let idle: Vec<String> = lock(&m.inner)
            .slots
            .iter()
            .filter(|(_, s)| s.phase == Phase::Idle)
            .map(|(id, _)| id.clone())
            .collect();
        for id in idle {
            m.stop_slot(&id);
        }
    }
}

#[cfg(test)]
mod tests;
