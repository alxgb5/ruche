//! Runners: one disposable runner per job, for every connected repository.
//!
//! For each connected repository the pool keeps `idle` runners waiting (more when jobs are
//! queued, up to the global cap). A runner is created on GitHub as a just-in-time runner, started
//! in the sandbox in its own slot, and, as soon as it ends (one job done, or stopped), deleted on
//! GitHub and its slot directories are wiped. Disconnecting a repository does the same at once.
//!
//! What survives a restart is `state.json`: the connected repositories. At start Ruche removes
//! the runners and slots of the previous run (their processes are gone) and starts new ones.

use crate::config::{Config, Mode, Sandbox, SandboxKind};
use crate::github::Client;
use crate::proc::{self, Signal};
use crate::procfs::{self, Proc, ProcInfo};
use crate::repos::RepoCache;
use crate::sandbox::{self, SlotDirs};
use crate::secret::{Redactor, Secret};
use crate::store::{PendingCleanup, SlotRecord, State, Store};
use crate::watchdog::{Action, Resume, Watchdog};
use crate::{log_debug, log_info, log_warn};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// Directory of the slots inside the data directory (fixed internal name).
const SLOTS_DIR: &str = "slots";
/// Longest runner output line kept (the rest is cut).
const LINE_MAX_CHARS: usize = 2000;

/// What the pool needs from the configuration.
#[derive(Clone)]
pub struct Settings {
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
        if config.core.mode != Mode::Jit {
            return None;
        }
        Some(Settings {
            data_dir: config.core.data_dir.clone(),
            runner_dir: config.runner.dir.clone(),
            entrypoint: config.runner.entrypoint.clone(),
            args: config.runner.args.clone(),
            check_args: config.runner.check_args.clone(),
            api_url: config.github.api_url.clone(),
            name_prefix: config.runner.name_prefix.clone()?,
            labels: config.runner.labels.clone(),
            group_id: config.github.runner_group_id?,
            idle: config.github.idle_runners?,
            max_jobs: config.github.max_concurrent_jobs?,
            poll_interval: config.github.poll_interval?,
            grace: config.core.shutdown_grace,
            backoff_min: config.core.backoff_min,
            backoff_max: config.core.backoff_max,
            http_timeout: config.github.http_timeout?,
            log_lines: config.ui.as_ref().map_or(0, |u| u.log_buffer_lines),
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
    since: Instant,
    ever_idle: bool,
    pid: Option<u32>,
    stop: Arc<Notify>,
    log: VecDeque<String>,
}

#[derive(Default)]
struct RepoRuntime {
    failures: u32,
    blocked_until: Option<Instant>,
    last_error: Option<String>,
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
}

/// A slot as the UI shows it.
#[derive(Clone, Debug)]
pub struct SlotView {
    pub id: String,
    pub phase: Phase,
    pub age: Duration,
    pub pid: Option<u32>,
}

/// A connected repository as the UI shows it.
#[derive(Clone, Debug)]
pub struct RepoView {
    pub name: String,
    pub slots: Vec<SlotView>,
    pub error: Option<String>,
    /// Time before the next try after a failure.
    pub retry_in: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    UnknownRepository,
    Archived,
    NotAdmin,
    Closing,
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
    client: Arc<Client>,
    repos: Arc<RepoCache>,
    store: Store,
    inner: Mutex<Inner>,
    wake: Notify,
    changed: Notify,
    closing: AtomicBool,
    watch: Mutex<WatchState>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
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
        client: Arc<Client>,
        repos: Arc<RepoCache>,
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
            }),
            wake: Notify::new(),
            changed: Notify::new(),
            closing: AtomicBool::new(false),
            watch,
        });
        manager.reconcile().await;
        let pool = manager.clone();
        tokio::spawn(async move { pool.pool_loop().await });
        if let (Some(dir), Some(every), true) = (
            manager.cfg().proc_dir.clone(),
            manager.cfg().watchdog_interval,
            manager.cfg().ram.is_some() && manager.cfg().worker_name.is_some(),
        ) {
            let guard = manager.clone();
            tokio::spawn(async move { guard.watchdog_loop(Proc::new(&dir), every).await });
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
        let runners = match self.client.list_runners(repo).await {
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
        for attempt in 0..2 {
            match self.client.delete_runner(repo, id).await {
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
        let todo: Vec<PendingCleanup> = lock(&self.inner).state.pending.clone();
        for p in todo {
            if self
                .client
                .delete_runner(&p.repo, p.runner_id)
                .await
                .is_ok()
            {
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
        let known = self.repos.known();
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
        self.wake.notify_one();
        Ok(())
    }

    /// Connects the repositories named in the configuration (no check against GitHub's list: the
    /// operator wrote them on purpose).
    pub fn seed(&self, repos: &[String]) {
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
                }
            })
            .collect()
    }

    pub fn is_connected(&self, repo: &str) -> bool {
        lock(&self.inner).state.repos.iter().any(|r| r == repo)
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
            self.enforce_job_limit();
            let repos: Vec<String> = lock(&self.inner).state.repos.clone();
            for repo in repos {
                self.tick_repo(&repo).await;
            }
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(self.cfg().poll_interval) => {}
            }
        }
    }

    async fn tick_repo(self: &Arc<Self>, repo: &str) {
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        let (supply, total) = {
            let inner = lock(&self.inner);
            if !inner.state.repos.iter().any(|r| r == repo) {
                return;
            }
            if inner
                .runtime
                .get(repo)
                .and_then(|r| r.blocked_until)
                .is_some_and(|t| t > Instant::now())
            {
                return;
            }
            let supply = inner
                .slots
                .values()
                .filter(|s| {
                    s.record.repo == repo && matches!(s.phase, Phase::Starting | Phase::Idle)
                })
                .count();
            (supply as u32, inner.slots.len() as u32)
        };
        let queued = match self.client.queued_jobs(repo, &self.cfg().labels).await {
            Ok(n) => n,
            Err(e) => {
                log_debug!("cannot read the queue of {repo}: {e}");
                0
            }
        };
        let wanted = self.cfg().idle.max(queued).saturating_sub(supply);
        let room = self.cfg().max_jobs.saturating_sub(total);
        for _ in 0..wanted.min(room) {
            if self.closing.load(Ordering::SeqCst) || !self.spawn_slot(repo).await {
                break;
            }
        }
    }

    /// Creates a runner on GitHub and starts it. Returns false when it failed.
    async fn spawn_slot(self: &Arc<Self>, repo: &str) -> bool {
        let id = random_id();
        let name = format!("{}{id}", self.cfg().name_prefix);
        let jit = match self
            .client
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
                    since: Instant::now(),
                    ever_idle: false,
                    pid: None,
                    stop: stop.clone(),
                    log: VecDeque::new(),
                },
            );
            self.save(&inner);
        }
        match self.launch(&id, &jit.config, stop) {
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
        config: &Secret,
        stop: Arc<Notify>,
    ) -> Result<(), String> {
        let cfg = self.cfg();
        let s = &*cfg;
        let dirs = SlotDirs::under(&self.slots_dir().join(id));
        dirs.create()
            .map_err(|e| format!("cannot create the slot directories: {e}"))?;
        let entries = sandbox::runner_entries(&s.runner_dir).map_err(|e| e.to_string())?;
        if s.sandbox.kind == SandboxKind::None {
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
            extra_ro_binds: &[],
        })
        .map_err(|e| e.to_string())?;
        let mut command = Command::new(&plan.program);
        command
            .args(&plan.args)
            .current_dir(&plan.cwd)
            .env_clear()
            .envs(sandbox::environment(&s.sandbox, &dirs, &s.host_env))
            .env(JIT_ENV, config.expose())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);
        // Its own process group: a group signal reaches the runner and what it started, nothing else.
        command.as_std_mut().process_group(0);
        proc::apply_limits(command.as_std_mut(), &s.limits);
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start the runner: {e}"))?;
        let pid = child.id();
        let mut redactor = Redactor::new();
        redactor.add(config);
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
            Ok(s) => s.code().map(|c| format!("the runner exited with code {c}")),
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
        if line.contains(LINE_LISTENING) && slot.phase == Phase::Starting {
            slot.phase = Phase::Idle;
            slot.since = Instant::now();
            slot.ever_idle = true;
            let rt = inner.runtime.entry(repo).or_default();
            rt.failures = 0;
            rt.blocked_until = None;
            rt.last_error = None;
        } else if line.contains(LINE_RUNNING) && slot.phase != Phase::Stopping {
            slot.phase = Phase::Busy;
            slot.since = Instant::now();
        }
        drop(inner);
        self.changed.notify_waiters();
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
        let deleted = self.delete_runner(&record.repo, record.runner_id).await;
        let dir = self.slots_dir().join(id);
        let wiped = tokio::task::spawn_blocking(move || remove_tree(&dir)).await;
        if let Ok(Err(e)) | Err(e) = wiped.map_err(std::io::Error::other) {
            log_warn!("cannot wipe the directories of slot {id}: {e}");
        }
        let mut failure = None;
        {
            let mut inner = lock(&self.inner);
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
        self.changed.notify_waiters();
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

#[cfg(test)]
mod tests;
