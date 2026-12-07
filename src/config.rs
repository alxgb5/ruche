//! Configuration: every setting comes from `RUCHE_*` variables (and an optional env file).
//! Nothing has a built-in default. See `SPEC.md` section 6 for the rules implemented here.

pub mod envfile;
pub mod paths;
mod reader;
pub mod vars;

pub use reader::{ConfigError, Need, Reader, read_secret_file};

use crate::log::Level;
use crate::prefs;
use crate::secret::{Redactor, Secret};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The word that lifts the limit of `RUCHE_MAX_CONCURRENT_JOBS`.
const UNLIMITED: &str = "unlimited";
/// The number of slots that stands for no limit.
pub const NO_LIMIT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Persistent,
    Jit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxKind {
    Bwrap,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxNet {
    Pasta,
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoPriority {
    Idle,
    BestEffort(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoName {
    pub owner: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Core {
    pub env_file: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub mode: Mode,
    pub log_level: Level,
    pub log_file: Option<PathBuf>,
    pub shutdown_grace: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
}

#[derive(Clone, Debug)]
pub struct AutoUpdate {
    pub releases_api_url: String,
    pub asset_pattern: String,
    pub interval: Duration,
    pub max_download_bytes: u64,
    pub max_unpacked_bytes: u64,
    pub timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct Runner {
    pub dir: PathBuf,
    pub entrypoint: PathBuf,
    pub args: Vec<String>,
    /// Arguments that make the runner start, print and exit: the sandbox self-test.
    pub check_args: Vec<String>,
    pub name_prefix: Option<String>,
    pub labels: Vec<String>,
    pub worker_name: Option<String>,
    pub auto_update: Option<AutoUpdate>,
}

/// How Ruche gets its GitHub credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GithubAuth {
    /// A token given by the operator (`RUCHE_GITHUB_TOKEN`).
    Token,
    /// A GitHub App connected from the web UI.
    App,
}

/// An App given by the operator instead of created from the UI.
#[derive(Clone, Debug)]
pub struct EnvApp {
    pub client_id: String,
    pub slug: String,
    pub client_secret: Secret,
    pub client_secret_file: Option<PathBuf>,
}

/// Settings of the connection made from the UI (`GithubAuth::App`).
#[derive(Clone, Debug)]
pub struct AppAuth {
    /// Address at which the administrator's browser reaches this Ruche.
    pub public_url: String,
    pub env_app: Option<EnvApp>,
}

#[derive(Clone, Debug)]
pub struct Github {
    pub auth: Option<GithubAuth>,
    pub app: Option<AppAuth>,
    /// Key of the encrypted store; when unset Ruche creates one in the data directory.
    pub key_file: Option<PathBuf>,
    pub api_url: Option<String>,
    pub web_url: Option<String>,
    pub api_version: Option<String>,
    pub token: Option<Secret>,
    pub token_file: Option<PathBuf>,
    pub http_timeout: Option<Duration>,
    pub repo_list_ttl: Option<Duration>,
    pub repos: Vec<RepoName>,
    pub runner_group_id: Option<u64>,
    pub poll_interval: Option<Duration>,
    pub idle_runners: Option<u32>,
    pub max_concurrent_jobs: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Sandbox {
    pub kind: SandboxKind,
    pub bwrap_path: Option<PathBuf>,
    pub net: Option<SandboxNet>,
    pub pasta_path: Option<PathBuf>,
    /// With pasta: the address inside the sandbox that pasta turns into the host's resolver (the
    /// sandbox's resolver file then names it). `None`: the resolver file of the host is used.
    pub dns_forward: Option<IpAddr>,
    pub ro_binds: Vec<PathBuf>,
    /// Host file shown at another path inside the sandbox (host path, path inside).
    pub ro_mounts: Vec<(PathBuf, PathBuf)>,
    pub rw_binds: Vec<PathBuf>,
    pub symlinks: Vec<(String, String)>,
    pub path: Option<String>,
    pub lang: Option<String>,
    /// Names of variables copied from Ruche's own environment to the runner (proxies, CA bundle).
    pub pass_env: Vec<String>,
    pub extra_env: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamThresholds {
    pub low_mb: u64,
    pub high_mb: u64,
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub cpu_cores: Option<Vec<u32>>,
    pub nice: Option<i32>,
    pub io_priority: Option<IoPriority>,
    pub job_max: Option<Duration>,
    pub ram: Option<RamThresholds>,
    pub watchdog_interval: Option<Duration>,
    /// Where the kernel shows processes and memory (the `proc` file system).
    pub proc_dir: Option<PathBuf>,
    pub pause_max: Option<Duration>,
}

#[derive(Clone, Debug)]
pub struct Ui {
    pub bind: SocketAddr,
    /// The password given by the environment. `None`: it is set in the UI (first setup).
    pub password: Option<Secret>,
    pub password_file: Option<PathBuf>,
    /// Iterations of the slow hash of a password set in the UI (when `password` is `None`).
    pub password_hash_iterations: Option<u32>,
    /// Shortest password accepted when one is set in the UI.
    pub password_min_chars: Option<usize>,
    pub cookie_secure: bool,
    pub trusted_proxies: Vec<IpAddr>,
    pub refresh: Option<Duration>,
    pub session_ttl: Duration,
    pub login_max_failures: u32,
    pub login_lock: Duration,
    pub sse_keepalive: Duration,
    pub sse_max_streams: usize,
    pub log_buffer_lines: usize,
    /// Finished jobs kept in memory for the recent activity. `None`: none.
    pub recent_jobs: Option<usize>,
    /// Looking for a newer release of Ruche. `None`: off.
    pub release_check: Option<ReleaseCheck>,
}

#[derive(Clone, Debug)]
pub struct ReleaseCheck {
    pub url: String,
    pub interval: Duration,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub core: Core,
    pub runner: Runner,
    pub github: Github,
    pub sandbox: Sandbox,
    pub limits: Limits,
    pub ui: Option<Ui>,
}

/// A valid configuration and the merged variables it was built from.
#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    pub values: BTreeMap<String, String>,
    /// The variables whose value comes from the settings saved by the web page (`settings.json`),
    /// because the environment does not set them. Every other value comes from the environment.
    pub from_settings: std::collections::BTreeSet<String>,
}

impl Config {
    /// What is valid but worth a second look: said at start and by `check-config`.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.sandbox.kind == SandboxKind::None {
            out.push(format!(
                "{}=none: jobs run without a sandbox (tests only)",
                vars::SANDBOX
            ));
        }
        if self.sandbox.net == Some(SandboxNet::Host) {
            out.push(format!(
                "{}=host: jobs can reach every service listening on the host loopback",
                vars::SANDBOX_NET
            ));
        }
        if let Some(ui) = &self.ui
            && !ui.bind.ip().is_loopback()
            && ui.trusted_proxies.is_empty()
        {
            out.push(format!(
                "{} is empty while the page listens on a non-loopback address: behind a reverse proxy every \
                 visitor looks like the proxy, so the login lockout is shared by everybody (set it to the \
                 proxy's address)",
                vars::UI_TRUSTED_PROXY
            ));
        }
        out
    }

    /// Every secret value of this configuration, for log redaction.
    pub fn redactor(&self) -> Redactor {
        let mut r = Redactor::new();
        if let Some(t) = &self.github.token {
            r.add(t);
        }
        if let Some(app) = self.github.app.as_ref().and_then(|a| a.env_app.as_ref()) {
            r.add(&app.client_secret);
        }
        if let Some(p) = self.ui.as_ref().and_then(|u| u.password.as_ref()) {
            r.add(p);
        }
        r
    }

    /// Reads the process environment, the optional env file, and validates everything.
    pub fn from_process_env() -> Result<Loaded, Vec<ConfigError>> {
        let env: HashMap<String, String> = std::env::vars().collect();
        Config::load(&env)
    }

    /// `process_env` wins over the env file, and both win over the settings saved by the web page
    /// (`settings.json` in the data directory: see `prefs`). All problems are reported together.
    pub fn load(process_env: &HashMap<String, String>) -> Result<Loaded, Vec<ConfigError>> {
        Config::load_inner(process_env, None)
    }

    /// The same, as it would be with `settings` saved instead of the file: what the web page checks
    /// before it writes anything.
    pub fn load_with_settings(
        process_env: &HashMap<String, String>,
        settings: &BTreeMap<String, String>,
    ) -> Result<Loaded, Vec<ConfigError>> {
        Config::load_inner(process_env, Some(settings))
    }

    fn load_inner(
        process_env: &HashMap<String, String>,
        settings: Option<&BTreeMap<String, String>>,
    ) -> Result<Loaded, Vec<ConfigError>> {
        let mut errors: Vec<ConfigError> = Vec::new();

        // Unknown RUCHE_* variables are refused: a typo must not silently disable a setting.
        for key in process_env.keys() {
            if is_unknown(key) {
                errors.push(ConfigError {
                    var: key.clone(),
                    message: "unknown variable".to_string(),
                });
            }
        }

        let mut values: BTreeMap<String, String> = BTreeMap::new();
        if let Some(file) = process_env
            .get(vars::ENV_FILE)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            read_env_file(file, &mut values, &mut errors);
        }
        for (k, v) in process_env {
            if k.starts_with(vars::PREFIX) {
                values.insert(k.clone(), v.clone());
            }
        }

        // The saved settings fill in what the environment leaves unset, never more.
        let mut from_settings = std::collections::BTreeSet::new();
        let saved = match settings {
            Some(map) => prefs::check_names(map).map(|()| map.clone()),
            None => match values
                .get(vars::DATA_DIR)
                .map(|d| d.trim())
                .filter(|d| !d.is_empty())
            {
                Some(dir) => prefs::read(Path::new(dir)),
                None => Ok(BTreeMap::new()),
            },
        };
        match saved {
            Ok(saved) => {
                for (name, value) in saved {
                    if values.get(&name).is_none_or(|v| v.trim().is_empty()) {
                        values.insert(name.clone(), value);
                        from_settings.insert(name);
                    }
                }
            }
            Err(message) => errors.push(ConfigError {
                var: prefs::FILE.to_string(),
                message,
            }),
        }

        let mut r = Reader::new(&values);
        let config = build(&mut r);
        errors.extend(r.errors);
        match config {
            Some(config) if errors.is_empty() => Ok(Loaded {
                config,
                values,
                from_settings,
            }),
            _ => {
                if errors.is_empty() {
                    errors.push(ConfigError {
                        var: "configuration".to_string(),
                        message: "invalid".to_string(),
                    });
                }
                Err(errors)
            }
        }
    }
}

fn is_unknown(key: &str) -> bool {
    key.starts_with(vars::PREFIX)
        && !key.starts_with(vars::TEST_PREFIX)
        && !vars::ALL.contains(&key)
}

fn read_env_file(file: &str, values: &mut BTreeMap<String, String>, errors: &mut Vec<ConfigError>) {
    let fail = |errors: &mut Vec<ConfigError>, msg: String| {
        errors.push(ConfigError {
            var: vars::ENV_FILE.to_string(),
            message: msg,
        })
    };
    let path = PathBuf::from(file);
    if !path.is_absolute() {
        return fail(errors, "must be an absolute path".to_string());
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        return fail(errors, "cannot read the file".to_string());
    };
    let entries = match envfile::parse(&text) {
        Ok(e) => e,
        Err(lines) => {
            let list: Vec<String> = lines.iter().map(|n| n.to_string()).collect();
            return fail(
                errors,
                format!("invalid syntax at line(s) {}", list.join(", ")),
            );
        }
    };
    let holds_secret = entries
        .iter()
        .any(|(k, v)| vars::SECRETS.contains(&k.as_str()) && !v.trim().is_empty());
    if holds_secret {
        let mode = std::fs::metadata(&path)
            .map(|m| m.permissions().mode())
            .unwrap_or(0);
        if mode & 0o077 != 0 {
            fail(
                errors,
                "contains a secret, so it must not be accessible by group or others (use mode 0600)"
                    .to_string(),
            );
        }
    }
    for (k, v) in entries {
        if k == vars::ENV_FILE && v.trim().is_empty() {
            // An empty line in the sample file means "not set".
        } else if k == vars::ENV_FILE {
            errors.push(ConfigError {
                var: k,
                message: "can only be set in the process environment, not in the env file"
                    .to_string(),
            });
        } else if !k.starts_with(vars::PREFIX) || is_unknown(&k) {
            errors.push(ConfigError {
                var: k,
                message: "not a Ruche variable (unknown, refused in the env file)".to_string(),
            });
        } else {
            values.insert(k, v);
        }
    }
}

fn build(r: &mut Reader) -> Option<Config> {
    let env_file = r.raw(vars::ENV_FILE).map(PathBuf::from);

    // Core
    let mode = r.choice(
        vars::MODE,
        Need::Always,
        &[("persistent", Mode::Persistent), ("jit", Mode::Jit)],
    );
    let jit = mode == Some(Mode::Jit);
    let data_dir = r.creatable_dir(vars::DATA_DIR, Need::Always);
    let log_level = r.choice(
        vars::LOG_LEVEL,
        Need::Always,
        &[
            ("error", Level::Error),
            ("warn", Level::Warn),
            ("info", Level::Info),
            ("debug", Level::Debug),
        ],
    );
    let log_file = r.path(vars::LOG_FILE, Need::Optional);
    let shutdown_grace = r.seconds(vars::SHUTDOWN_GRACE_SECS, Need::Always);
    let backoff_min = r.seconds(vars::RESTART_BACKOFF_MIN_SECS, Need::Always);
    let backoff_max = r.seconds(vars::RESTART_BACKOFF_MAX_SECS, Need::Always);
    if let (Some(min), Some(max)) = (backoff_min, backoff_max)
        && min > max
    {
        r.error(
            vars::RESTART_BACKOFF_MIN_SECS,
            format!(
                "must not be greater than {}",
                vars::RESTART_BACKOFF_MAX_SECS
            ),
        );
    }

    // Limits first: the watchdog switch drives other requirements.
    let limits = build_limits(r);
    let watchdog_on = limits.ram.is_some();

    // UI switch
    let ui_on = r.is_set(vars::BIND_ADDR);
    let api_use = jit || ui_on;

    // Runner
    let runner_dir = r.existing_dir(vars::RUNNER_DIR, Need::Always);
    let entrypoint = r.relative(vars::RUNNER_ENTRYPOINT, Need::Always);
    let updates = r.raw(vars::RUNNER_AUTO_UPDATE) == Some("true");
    // An EMPTY runner directory is accepted when Ruche will install the official runner there at
    // its first start (just-in-time mode with the updater on): a fresh container has none yet.
    let first_install = jit
        && updates
        && runner_dir
            .as_ref()
            .is_some_and(|d| std::fs::read_dir(d).is_ok_and(|mut e| e.next().is_none()));
    if let (Some(dir), Some(ep)) = (&runner_dir, &entrypoint)
        && !first_install
        && !dir.join(ep).is_file()
    {
        r.error(
            vars::RUNNER_ENTRYPOINT,
            "must be an existing file inside the runner directory",
        );
    }
    let args = r
        .list(vars::RUNNER_ARGS, Need::Optional)
        .unwrap_or_default();
    let bwrap = r.raw(vars::SANDBOX) == Some("bwrap");
    let check_args = r
        .list(
            vars::RUNNER_CHECK_ARGS,
            Need::When(
                bwrap || updates,
                "when the sandbox is bwrap (start-up self-test) or the runner auto update is on (it reads the version)",
            ),
        )
        .unwrap_or_default();
    if let (Some(dir), Some(Mode::Persistent)) = (&runner_dir, mode)
        && !dir.join(crate::sandbox::RUNNER_REGISTRATION).is_file()
    {
        r.error(
            vars::RUNNER_DIR,
            "persistent mode needs a runner that is already configured (no registration file here): run its configuration script first, or use jit mode",
        );
    }
    let name_prefix = r.text(vars::RUNNER_NAME_PREFIX, Need::When(jit, "in jit mode"));
    let labels = r
        .list(vars::RUNNER_LABELS, Need::When(jit, "in jit mode"))
        .unwrap_or_default();
    let worker_name = r.text(
        vars::RUNNER_WORKER_NAME,
        Need::When(watchdog_on, "when the RAM watchdog is on"),
    );
    if let Some(w) = &worker_name
        && w.chars().count() > 15
    {
        r.error(
            vars::RUNNER_WORKER_NAME,
            "must be 15 characters at most (process name)",
        );
    }
    let auto_update = build_auto_update(r);

    // GitHub
    let github = build_github(r, jit, api_use, ui_on);

    // Sandbox
    let sandbox = build_sandbox(r);

    // UI
    let ui = if ui_on { build_ui(r) } else { None };

    // Nothing mounted in the sandbox may expose what jobs must not read: the data directory (the
    // work directories of the other slots), the env file and the secret files. Read-only binds
    // are checked as well as writable ones, and the host side of read-only mounts. The runner
    // directory itself may be bound read-only (it is the template), but never writable.
    if let Some(sb) = &sandbox {
        let mut secret: Vec<(&str, PathBuf)> = Vec::new();
        if let Some(p) = &data_dir {
            secret.push((vars::DATA_DIR, p.clone()));
        }
        if let Some(p) = &env_file {
            secret.push((vars::ENV_FILE, p.clone()));
        }
        // The log holds the output of the runners of every slot.
        if let Some(p) = &log_file {
            secret.push((vars::LOG_FILE, p.clone()));
        }
        if let Some(p) = &github.token_file {
            secret.push((vars::GITHUB_TOKEN_FILE, p.clone()));
        }
        if let Some(p) = ui.as_ref().and_then(|u| u.password_file.clone()) {
            secret.push((vars::UI_PASSWORD_FILE, p));
        }
        if let Some(p) = &github.key_file {
            secret.push((vars::TOKEN_STORE_KEY_FILE, p.clone()));
        }
        if let Some(p) = github
            .app
            .as_ref()
            .and_then(|a| a.env_app.as_ref())
            .and_then(|a| a.client_secret_file.clone())
        {
            secret.push((vars::GITHUB_APP_CLIENT_SECRET_FILE, p));
        }
        let mut writable = secret.clone();
        if let Some(p) = &runner_dir {
            writable.push((vars::RUNNER_DIR, p.clone()));
        }
        check_overlaps(
            r,
            vars::SANDBOX_RW_BINDS,
            &sb.rw_binds,
            &writable,
            "a writable mount there would break the sandbox or expose it",
        );
        check_overlaps(
            r,
            vars::SANDBOX_RO_BINDS,
            &sb.ro_binds,
            &secret,
            "every job could read it through that mount",
        );
        let hosts: Vec<PathBuf> = sb.ro_mounts.iter().map(|(host, _)| host.clone()).collect();
        check_overlaps(
            r,
            vars::SANDBOX_RO_MOUNTS,
            &hosts,
            &secret,
            "every job could read it through that mount (host side)",
        );
    }

    Some(Config {
        core: Core {
            env_file,
            data_dir: data_dir?,
            mode: mode?,
            log_level: log_level?,
            log_file,
            shutdown_grace: shutdown_grace?,
            backoff_min: backoff_min?,
            backoff_max: backoff_max?,
        },
        runner: Runner {
            dir: runner_dir?,
            entrypoint: entrypoint?,
            args,
            check_args,
            name_prefix,
            labels,
            worker_name,
            auto_update,
        },
        github,
        sandbox: sandbox?,
        limits,
        ui: if ui_on { Some(ui?) } else { None },
    })
}

/// One error per entry and protected path it overlaps (either way: parent, same or child).
fn check_overlaps(
    r: &mut Reader,
    var: &str,
    entries: &[PathBuf],
    protected: &[(&str, PathBuf)],
    why: &str,
) {
    for entry in entries {
        for (name, path) in protected {
            if paths::overlaps(entry, path) {
                r.error(var, format!("an entry overlaps {name}: {why}"));
            }
        }
    }
}

/// On when an address is given; `off` says no where a platform cannot leave a variable unset.
fn build_release_check(r: &mut Reader) -> Option<ReleaseCheck> {
    let url = r
        .raw(vars::RELEASES_API_URL)
        .filter(|u| *u != "off")?
        .to_string();
    let interval = r.seconds(
        vars::UPDATE_CHECK_INTERVAL_SECS,
        Need::When(true, "when the release check is on"),
    );
    check_url(r, vars::RELEASES_API_URL, &url);
    check_secure_url(
        r,
        vars::RELEASES_API_URL,
        &url,
        "what is shown comes from there",
    );
    Some(ReleaseCheck {
        url,
        interval: interval?,
    })
}

fn build_auto_update(r: &mut Reader) -> Option<AutoUpdate> {
    let on = r.boolean(vars::RUNNER_AUTO_UPDATE).unwrap_or(false);
    let why = "when the runner auto update is on";
    let url = r.text(vars::RUNNER_RELEASES_API_URL, Need::When(on, why));
    let pattern = r.text(vars::RUNNER_ASSET_PATTERN, Need::When(on, why));
    let interval = r.seconds(vars::RUNNER_UPDATE_INTERVAL_SECS, Need::When(on, why));
    let max_download = r.uint(vars::RUNNER_UPDATE_MAX_DOWNLOAD_MB, Need::When(on, why), 1);
    let max_unpacked = r.uint(vars::RUNNER_UPDATE_MAX_UNPACKED_MB, Need::When(on, why), 1);
    let timeout = r.seconds(vars::RUNNER_UPDATE_TIMEOUT_SECS, Need::When(on, why));
    if let Some(u) = &url {
        check_url(r, vars::RUNNER_RELEASES_API_URL, u);
        check_secure_url(
            r,
            vars::RUNNER_RELEASES_API_URL,
            u,
            "the program to run and its hash come from there",
        );
    }
    if let Some(p) = &pattern
        && !p.contains("{version}")
    {
        r.error(
            vars::RUNNER_ASSET_PATTERN,
            "must contain the {version} placeholder",
        );
    }
    if on {
        Some(AutoUpdate {
            releases_api_url: url?,
            asset_pattern: pattern?,
            interval: interval?,
            max_download_bytes: max_download?.saturating_mul(1024 * 1024),
            max_unpacked_bytes: max_unpacked?.saturating_mul(1024 * 1024),
            timeout: timeout?,
        })
    } else {
        None
    }
}

fn check_url(r: &mut Reader, name: &str, value: &str) {
    let ok = value
        .split_once("://")
        .map(|(scheme, rest)| {
            !scheme.is_empty()
                && scheme.chars().all(|c| c.is_ascii_alphabetic())
                && !rest.is_empty()
                && !value.chars().any(|c| c.is_whitespace())
        })
        .unwrap_or(false);
    if !ok {
        r.error(name, "must be a URL with a scheme");
    }
}

/// The token travels to this address: it must be https, except for a loopback address (tests,
/// a local proxy).
fn check_secure_url(r: &mut Reader, name: &str, value: &str, why: &str) {
    let Some((scheme, rest)) = value.split_once("://") else {
        return;
    };
    if scheme == "https" {
        return;
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host = match authority.strip_prefix('[') {
        Some(inner) => inner.split(']').next().unwrap_or(""),
        None => authority.rsplit_once(':').map_or(authority, |(h, _)| h),
    };
    let loopback = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !(scheme == "http" && loopback) {
        r.error(
            name,
            format!("{why}: use https (http is only accepted for a loopback address)"),
        );
    }
}

fn build_github(r: &mut Reader, jit: bool, api_use: bool, ui_on: bool) -> Github {
    let why_api = "in jit mode or when the UI is on";
    let api_url = r.text(vars::GITHUB_API_URL, Need::When(api_use, why_api));
    if let Some(u) = &api_url {
        check_url(r, vars::GITHUB_API_URL, u);
        check_secure_url(r, vars::GITHUB_API_URL, u, "the token is sent there");
    }
    let auth = r.choice(
        vars::GITHUB_AUTH,
        Need::When(api_use, why_api),
        &[("token", GithubAuth::Token), ("app", GithubAuth::App)],
    );
    let app_mode = auth == Some(GithubAuth::App);
    let token_mode = auth == Some(GithubAuth::Token);
    if app_mode && !ui_on {
        r.error(
            vars::GITHUB_AUTH,
            "app needs the web UI (set RUCHE_BIND_ADDR): the connection is made there",
        );
    }
    let web_url = r.text(
        vars::GITHUB_WEB_URL,
        Need::When(app_mode, "when GitHub is connected from the UI"),
    );
    if let Some(u) = &web_url {
        check_url(r, vars::GITHUB_WEB_URL, u);
        if app_mode {
            check_secure_url(r, vars::GITHUB_WEB_URL, u, "the sign-in goes there");
        }
    }
    let app = if app_mode { build_app_auth(r) } else { None };
    let key_file = r.existing_file(vars::TOKEN_STORE_KEY_FILE, Need::Optional);
    let api_version = r.text(vars::GITHUB_API_VERSION, Need::When(api_use, why_api));
    if app_mode && (r.is_set(vars::GITHUB_TOKEN) || r.is_set(vars::GITHUB_TOKEN_FILE)) {
        r.error(
            vars::GITHUB_TOKEN,
            "not used when RUCHE_GITHUB_AUTH is app (the token comes from the connection made in the UI)",
        );
    }
    let (token, token_file) = match r.secret(
        vars::GITHUB_TOKEN,
        vars::GITHUB_TOKEN_FILE,
        Need::When(
            token_mode && !ui_on,
            "when RUCHE_GITHUB_AUTH is token and there is no web UI to type it in",
        ),
    ) {
        Some((s, f)) => (Some(s), f),
        None => (None, None),
    };
    let http_timeout = r.seconds(vars::GITHUB_HTTP_TIMEOUT_SECS, Need::When(api_use, why_api));
    let repo_list_ttl = r.seconds(
        vars::GITHUB_REPO_LIST_TTL_SECS,
        Need::When(api_use, why_api),
    );
    let repos = build_repos(r);
    let why_jit = "in jit mode";
    let runner_group_id = r.uint(vars::GITHUB_RUNNER_GROUP_ID, Need::When(jit, why_jit), 0);
    let poll_interval = r.seconds(vars::POLL_INTERVAL_SECS, Need::When(jit, why_jit));
    let idle_runners = r
        .uint(vars::IDLE_RUNNERS, Need::When(jit, why_jit), 0)
        .and_then(|n| u32::try_from(n).ok());
    let max_concurrent_jobs = r
        .count_or(
            vars::MAX_CONCURRENT_JOBS,
            Need::When(jit, why_jit),
            UNLIMITED,
            u64::from(NO_LIMIT),
        )
        .and_then(|n| u32::try_from(n).ok());
    Github {
        auth,
        app,
        key_file,
        api_url,
        web_url,
        api_version,
        token,
        token_file,
        http_timeout,
        repo_list_ttl,
        repos,
        runner_group_id,
        poll_interval,
        idle_runners,
        max_concurrent_jobs,
    }
}

/// The address at which the browser reaches Ruche: `https`, or `http` for a loopback address, with
/// no path (the return addresses are added to it).
fn check_public_url(r: &mut Reader, name: &str, value: &str) {
    let Some((scheme, rest)) = value.split_once("://") else {
        r.error(
            name,
            "must be a web address: the scheme, then ://, then the host and an optional port",
        );
        return;
    };
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        r.error(
            name,
            "must be an address without a path (scheme, host, optional port)",
        );
        return;
    }
    let host = match rest.strip_prefix('[') {
        Some(inner) => inner.split(']').next().unwrap_or(""),
        None => rest.rsplit_once(':').map_or(rest, |(h, _)| h),
    };
    let loopback = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !(scheme == "https" || (scheme == "http" && loopback)) {
        r.error(
            name,
            "must be https (http is only accepted for a loopback IP address): secrets are typed and sent through it",
        );
    }
}

fn build_app_auth(r: &mut Reader) -> Option<AppAuth> {
    let why = "when GitHub is connected from the UI";
    let public_url = r.text(vars::PUBLIC_URL, Need::When(true, why));
    if let Some(u) = &public_url {
        check_public_url(r, vars::PUBLIC_URL, u);
    }
    // An App made by hand: its identity is given whole or not at all.
    let id = r.text(vars::GITHUB_APP_CLIENT_ID, Need::Optional);
    let slug = r.text(vars::GITHUB_APP_SLUG, Need::Optional);
    let secret = r.secret(
        vars::GITHUB_APP_CLIENT_SECRET,
        vars::GITHUB_APP_CLIENT_SECRET_FILE,
        Need::Optional,
    );
    let given = [id.is_some(), slug.is_some(), secret.is_some()];
    let env_app = if given.iter().all(|g| *g) {
        let (client_secret, client_secret_file) = secret?;
        Some(EnvApp {
            client_id: id?,
            slug: slug?,
            client_secret,
            client_secret_file,
        })
    } else {
        if given.iter().any(|g| *g) {
            r.error(
                vars::GITHUB_APP_CLIENT_ID,
                "an App made by hand needs RUCHE_GITHUB_APP_CLIENT_ID, RUCHE_GITHUB_APP_SLUG and RUCHE_GITHUB_APP_CLIENT_SECRET (or _FILE) together",
            );
        }
        None
    };
    Some(AppAuth {
        public_url: public_url?,
        env_app,
    })
}

fn build_repos(r: &mut Reader) -> Vec<RepoName> {
    let Some(items) = r.list(vars::GITHUB_REPOS, Need::Optional) else {
        return Vec::new();
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    let mut out = Vec::new();
    for item in items {
        match item.split_once('/') {
            Some((o, n)) if valid_part(o) && valid_part(n) => out.push(RepoName {
                owner: o.to_string(),
                name: n.to_string(),
            }),
            _ => r.error(vars::GITHUB_REPOS, "each item must look like owner/name"),
        }
    }
    out
}

fn build_sandbox(r: &mut Reader) -> Option<Sandbox> {
    let kind = r.choice(
        vars::SANDBOX,
        Need::Always,
        &[("bwrap", SandboxKind::Bwrap), ("none", SandboxKind::None)],
    );
    let bwrap = kind == Some(SandboxKind::Bwrap);
    let why = "when the sandbox is bwrap";
    let bwrap_path = r.existing_file(vars::BWRAP_PATH, Need::When(bwrap, why));
    let net = r.choice(
        vars::SANDBOX_NET,
        Need::When(bwrap, why),
        &[("pasta", SandboxNet::Pasta), ("host", SandboxNet::Host)],
    );
    let pasta_path = r.existing_file(
        vars::PASTA_PATH,
        Need::When(
            net == Some(SandboxNet::Pasta),
            "when the sandbox network is pasta",
        ),
    );
    // Read whatever the network, so that a wrong value is always reported; it only matters with pasta.
    let dns_forward = r
        .text(vars::SANDBOX_DNS_FORWARD, Need::Optional)
        .and_then(|t| match t.parse::<IpAddr>() {
            Ok(ip) => Some(ip),
            Err(_) => {
                r.error(vars::SANDBOX_DNS_FORWARD, "must be an IP address");
                None
            }
        });
    let ro_binds = bind_list(r, vars::SANDBOX_RO_BINDS, Need::When(bwrap, why), true);
    let ro_mounts = build_mounts(r);
    let rw_binds = bind_list(r, vars::SANDBOX_RW_BINDS, Need::Optional, false);
    let symlinks = build_symlinks(r);
    let path = r.text(vars::SANDBOX_PATH, Need::When(bwrap, why));
    let lang = r.text(vars::SANDBOX_LANG, Need::Optional);
    let pass_env = build_pass_env(r);
    let extra_env = build_extra_env(r);
    Some(Sandbox {
        kind: kind?,
        bwrap_path,
        net,
        pasta_path,
        dns_forward,
        ro_binds,
        ro_mounts,
        rw_binds,
        symlinks,
        path,
        lang,
        pass_env,
        extra_env,
    })
}

fn bind_list(r: &mut Reader, name: &str, need: Need, must_exist: bool) -> Vec<PathBuf> {
    let Some(items) = r.list(name, need) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(p) = r.absolute(name, &item) {
            if paths::has_parent_component(&p) {
                r.error(name, "entries must not contain '..'");
            } else if must_exist && !p.exists() {
                r.error(name, "every entry must exist");
            } else {
                out.push(p);
            }
        }
    }
    out
}

fn build_mounts(r: &mut Reader) -> Vec<(PathBuf, PathBuf)> {
    let Some(items) = r.list(vars::SANDBOX_RO_MOUNTS, Need::Optional) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let parsed = item.split_once(':').and_then(|(host, inside)| {
            let (host, inside) = (PathBuf::from(host), PathBuf::from(inside));
            let ok = host.is_absolute()
                && inside.is_absolute()
                && !paths::has_parent_component(&host)
                && !paths::has_parent_component(&inside)
                && host.exists();
            ok.then_some((host, inside))
        });
        match parsed {
            Some(pair) => out.push(pair),
            None => r.error(
                vars::SANDBOX_RO_MOUNTS,
                "each item must look like /host/path:/path/inside, both absolute without '..', the host path must exist",
            ),
        }
    }
    out
}

fn build_symlinks(r: &mut Reader) -> Vec<(String, String)> {
    let Some(items) = r.list(vars::SANDBOX_SYMLINKS, Need::Optional) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        match item.split_once(':') {
            Some((link, target)) if link.starts_with('/') && !target.is_empty() => {
                out.push((link.to_string(), target.to_string()))
            }
            _ => r.error(
                vars::SANDBOX_SYMLINKS,
                "each item must look like /link:target",
            ),
        }
    }
    out
}

fn build_pass_env(r: &mut Reader) -> Vec<String> {
    let Some(items) = r.list(vars::SANDBOX_PASS_ENV, Need::Optional) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let valid = !item.is_empty()
            && !item.starts_with(|c: char| c.is_ascii_digit())
            && !item.starts_with(vars::PREFIX)
            && item.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid {
            out.push(item);
        } else {
            r.error(
                vars::SANDBOX_PASS_ENV,
                "each item must be a variable name that does not start with the project prefix",
            );
        }
    }
    out
}

fn build_extra_env(r: &mut Reader) -> Vec<(String, String)> {
    let Some(items) = r.list(vars::SANDBOX_EXTRA_ENV, Need::Optional) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        match item.split_once('=') {
            Some((k, v))
                if !k.is_empty()
                    && !k.starts_with(vars::PREFIX)
                    && !k.starts_with(|c: char| c.is_ascii_digit())
                    && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
            {
                out.push((k.to_string(), v.to_string()))
            }
            _ => r.error(
                vars::SANDBOX_EXTRA_ENV,
                "each item must look like KEY=VALUE, and the key must not start with the project prefix",
            ),
        }
    }
    out
}

fn build_limits(r: &mut Reader) -> Limits {
    let cpu_cores = build_cores(r);
    let nice = match r.raw(vars::NICE) {
        None => None,
        Some(v) => match v.parse::<i32>() {
            Ok(n) if (-20..=19).contains(&n) => Some(n),
            _ => {
                r.error(vars::NICE, "must be a whole number between -20 and 19");
                None
            }
        },
    };
    let io_priority = match r.raw(vars::IO_PRIORITY) {
        None => None,
        Some("idle") => Some(IoPriority::Idle),
        Some(v) => match v
            .strip_prefix("best-effort:")
            .and_then(|n| n.parse::<u8>().ok())
        {
            Some(n) if n <= 7 => Some(IoPriority::BestEffort(n)),
            _ => {
                r.error(vars::IO_PRIORITY, "must be idle or best-effort:<0-7>");
                None
            }
        },
    };
    let job_max = r.seconds(vars::JOB_MAX_SECS, Need::Optional);
    let low = r.uint(vars::RAM_LOW_MB, Need::Optional, 1);
    let high = r.uint(vars::RAM_HIGH_MB, Need::Optional, 1);
    let ram = match (low, high) {
        (Some(low_mb), Some(high_mb)) if low_mb < high_mb => {
            Some(RamThresholds { low_mb, high_mb })
        }
        (Some(_), Some(_)) => {
            r.error(
                vars::RAM_HIGH_MB,
                format!("must be greater than {}", vars::RAM_LOW_MB),
            );
            None
        }
        (None, None) => None,
        (Some(_), None) => {
            r.error(
                vars::RAM_HIGH_MB,
                format!("required when {} is set", vars::RAM_LOW_MB),
            );
            None
        }
        (None, Some(_)) => {
            r.error(
                vars::RAM_LOW_MB,
                format!("required when {} is set", vars::RAM_HIGH_MB),
            );
            None
        }
    };
    let watchdog_interval = r.seconds(
        vars::WATCHDOG_INTERVAL_SECS,
        Need::When(ram.is_some(), "when the RAM watchdog is on"),
    );
    let proc_dir = r.existing_dir(
        vars::PROC_DIR,
        Need::When(ram.is_some(), "when the RAM watchdog is on"),
    );
    let pause_max = r.seconds(vars::PAUSE_MAX_SECS, Need::Optional);
    Limits {
        cpu_cores,
        nice,
        io_priority,
        job_max,
        ram,
        watchdog_interval,
        proc_dir,
        pause_max,
    }
}

fn build_cores(r: &mut Reader) -> Option<Vec<u32>> {
    let items = r.list(vars::CPU_CORES, Need::Optional)?;
    let mut cores = Vec::new();
    for item in items {
        let parsed = match item.split_once('-') {
            Some((a, b)) => match (a.parse::<u32>(), b.parse::<u32>()) {
                (Ok(a), Ok(b)) if a <= b => Some((a, b)),
                _ => None,
            },
            None => item.parse::<u32>().ok().map(|n| (n, n)),
        };
        match parsed {
            Some((a, b)) => cores.extend(a..=b),
            None => {
                r.error(vars::CPU_CORES, "must look like 2,3 or 0-1");
                return None;
            }
        }
    }
    cores.sort_unstable();
    cores.dedup();
    Some(cores)
}

fn build_trusted_proxies(r: &mut Reader) -> Vec<IpAddr> {
    let Some(items) = r.list(vars::UI_TRUSTED_PROXY, Need::Optional) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        match item.parse::<IpAddr>() {
            Ok(ip) => out.push(ip),
            Err(_) => r.error(vars::UI_TRUSTED_PROXY, "each item must be an IP address"),
        }
    }
    out
}

fn build_ui(r: &mut Reader) -> Option<Ui> {
    let why = "when the UI is on";
    let bind = match r.raw(vars::BIND_ADDR)?.parse::<SocketAddr>() {
        Ok(a) => Some(a),
        Err(_) => {
            r.error(
                vars::BIND_ADDR,
                "must look like host:port (IP address and port)",
            );
            None
        }
    };
    let allow_non_loopback = r.boolean(vars::UI_ALLOW_NON_LOOPBACK).unwrap_or(false);
    if let Some(a) = &bind
        && !a.ip().is_loopback()
        && !allow_non_loopback
    {
        r.error(
            vars::BIND_ADDR,
            format!(
                "non-loopback address refused unless {} is true",
                vars::UI_ALLOW_NON_LOOPBACK
            ),
        );
    }
    // The password comes from the environment, or is set in the UI at the first start.
    let secret = r.secret(vars::UI_PASSWORD, vars::UI_PASSWORD_FILE, Need::Optional);
    let stored_password =
        secret.is_none() && !r.is_set(vars::UI_PASSWORD) && !r.is_set(vars::UI_PASSWORD_FILE);
    let password_hash_iterations = r
        .uint(
            vars::PASSWORD_HASH_ITERATIONS,
            Need::When(
                stored_password,
                "when the password is set in the UI (no RUCHE_UI_PASSWORD)",
            ),
            1,
        )
        .and_then(|n| u32::try_from(n).ok());
    let password_min_chars = r
        .uint(vars::UI_PASSWORD_MIN_CHARS, Need::Optional, 1)
        .and_then(|n| usize::try_from(n).ok());
    let cookie_secure = r.boolean(vars::UI_COOKIE_SECURE).unwrap_or(false);
    let trusted_proxies = build_trusted_proxies(r);
    let refresh = r.seconds(vars::UI_REFRESH_SECS, Need::Optional);
    let session_ttl = r.seconds(vars::UI_SESSION_TTL_SECS, Need::When(true, why));
    let login_max_failures = r
        .uint(vars::UI_LOGIN_MAX_FAILURES, Need::When(true, why), 1)
        .and_then(|n| u32::try_from(n).ok());
    let login_lock = r.seconds(vars::UI_LOGIN_LOCK_SECS, Need::When(true, why));
    let sse_keepalive = r.seconds(vars::UI_SSE_KEEPALIVE_SECS, Need::When(true, why));
    let sse_max_streams = r
        .uint(vars::UI_SSE_MAX_STREAMS, Need::When(true, why), 1)
        .and_then(|n| usize::try_from(n).ok());
    let log_buffer_lines = r
        .uint(vars::LOG_BUFFER_LINES, Need::When(true, why), 1)
        .and_then(|n| usize::try_from(n).ok());
    let recent_jobs = r
        .uint(vars::UI_RECENT_JOBS, Need::Optional, 1)
        .and_then(|n| usize::try_from(n).ok());
    let (password, password_file) = match secret {
        Some((p, f)) => (Some(p), f),
        None => (None, None),
    };
    let release_check = build_release_check(r);
    Some(Ui {
        bind: bind?,
        password,
        password_file,
        password_hash_iterations,
        password_min_chars,
        cookie_secure,
        trusted_proxies,
        refresh,
        session_ttl: session_ttl?,
        login_max_failures: login_max_failures?,
        login_lock: login_lock?,
        sse_keepalive: sse_keepalive?,
        sse_max_streams: sse_max_streams?,
        log_buffer_lines: log_buffer_lines?,
        recent_jobs,
        release_check,
    })
}

/// The effective configuration as text for `check-config`: one line per variable, secrets shown
/// as `set` or `unset`, lists of `KEY=VALUE` shown by key only.
pub fn describe(values: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for name in vars::ALL {
        let raw = values
            .get(*name)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty());
        let shown = match raw {
            None => "unset".to_string(),
            Some(_) if vars::SECRETS.contains(name) => "set".to_string(),
            Some(v) if vars::KEY_VALUE_LISTS.contains(name) => {
                v.split(',')
                    .map(|item| {
                        item.split_once('=')
                            .map(|(k, _)| k)
                            .unwrap_or("?")
                            .trim()
                            .to_string()
                    })
                    .collect::<Vec<_>>()
                    .join(",")
                    + " (values hidden)"
            }
            Some(v) => v.to_string(),
        };
        out.push_str(&format!("{name}={shown}\n"));
    }
    out
}

#[cfg(test)]
mod tests;
