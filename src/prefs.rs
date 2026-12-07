//! Settings that can be edited from the web page and kept in `settings.json` (in the data directory).
//!
//! **A closed list.** [`FIELDS`] is every variable the page may change, and nothing else: they bound
//! the load, the limits and the behaviour of Ruche, they never decide what is run, mounted, opened or
//! where a credential is sent (those stay in the environment, see SPEC section 4.6). A name outside the
//! list in the file is an error, not an extension point.
//!
//! **The environment always wins.** A variable set in the process environment or in the env file is
//! shown as such and cannot be changed here; a saved value is used only for a variable that is unset
//! there. The values are checked by the very same code as the environment (`Config`) before they are
//! written, so the page cannot save what Ruche would refuse to start with.
//!
//! The file holds no secret (credentials stay in the encrypted store), is written atomically with
//! mode 600 and read again at start and at every reload.

use crate::config::vars;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Name of the file in the data directory (a fixed internal name).
pub const FILE: &str = "settings.json";
/// Version of the file format (`docs/state-formats.md`). A file without it is version 1.
const FORMAT: u32 = 1;

/// How a value is entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Free text (numbers, lists), checked by the configuration.
    Text,
    /// `true` or `false`.
    Bool,
    /// One of these.
    Choice(&'static [&'static str]),
}

/// One variable the page may change.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub var: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
}

const GROUP_RUNNERS: &str = "Runners";
const GROUP_LIMITS: &str = "Limits";
const GROUP_RESTART: &str = "Stopping and restarting";
const GROUP_UPDATES: &str = "Runner updates";
const GROUP_PAGE: &str = "Web page and log";

/// Every variable the page may change, in the order of the page.
pub const FIELDS: &[Field] = &[
    Field {
        var: vars::RUNNER_LABELS,
        group: GROUP_RUNNERS,
        label: "Labels",
        help: "Comma-separated labels of the runners (what runs-on asks for). Do not take the labels of GitHub's own runners (ubuntu-latest and the like): a job meant for those would run here.",
        kind: Kind::Text,
    },
    Field {
        var: vars::IDLE_RUNNERS,
        group: GROUP_RUNNERS,
        label: "Runners kept waiting",
        help: "How many idle runners each repository keeps while slots are free; a queued job of another repository can take one back.",
        kind: Kind::Text,
    },
    Field {
        var: vars::MAX_CONCURRENT_JOBS,
        group: GROUP_RUNNERS,
        label: "Jobs at the same time",
        help: "The most jobs running together on this machine, or unlimited (then set the memory guard).",
        kind: Kind::Text,
    },
    Field {
        var: vars::POLL_INTERVAL_SECS,
        group: GROUP_RUNNERS,
        label: "Poll interval (seconds)",
        help: "How often Ruche looks at the repositories for waiting jobs.",
        kind: Kind::Text,
    },
    Field {
        var: vars::GITHUB_RUNNER_GROUP_ID,
        group: GROUP_RUNNERS,
        label: "Runner group number",
        help: "The group the runners join (1 is the default group of an account).",
        kind: Kind::Text,
    },
    Field {
        var: vars::JOB_MAX_SECS,
        group: GROUP_LIMITS,
        label: "Longest job (seconds)",
        help: "A job running longer than this is stopped. Empty: no limit.",
        kind: Kind::Text,
    },
    Field {
        var: vars::CPU_CORES,
        group: GROUP_LIMITS,
        label: "CPU cores",
        help: "Cores the runners may use, for example 2,3. Empty: all.",
        kind: Kind::Text,
    },
    Field {
        var: vars::NICE,
        group: GROUP_LIMITS,
        label: "Niceness",
        help: "Added to Ruche's own, inherited by the jobs (higher is more polite).",
        kind: Kind::Text,
    },
    Field {
        var: vars::IO_PRIORITY,
        group: GROUP_LIMITS,
        label: "Disk priority",
        help: "idle, or best-effort:<0-7>. Empty: unchanged.",
        kind: Kind::Text,
    },
    Field {
        var: vars::RAM_LOW_MB,
        group: GROUP_LIMITS,
        label: "Pause jobs under (MB free)",
        help: "Set with the next one. Under it jobs are paused and no new runner starts. Needs RUCHE_PROC_DIR and RUCHE_WATCHDOG_INTERVAL_SECS in the environment.",
        kind: Kind::Text,
    },
    Field {
        var: vars::RAM_HIGH_MB,
        group: GROUP_LIMITS,
        label: "Resume jobs above (MB free)",
        help: "Must be greater than the previous one.",
        kind: Kind::Text,
    },
    Field {
        var: vars::PAUSE_MAX_SECS,
        group: GROUP_LIMITS,
        label: "Longest pause (seconds)",
        help: "Resume anyway after this long. Empty: no limit.",
        kind: Kind::Text,
    },
    Field {
        var: vars::SHUTDOWN_GRACE_SECS,
        group: GROUP_RESTART,
        label: "Time to stop (seconds)",
        help: "Given to a runner to exit before it is killed.",
        kind: Kind::Text,
    },
    Field {
        var: vars::RESTART_BACKOFF_MIN_SECS,
        group: GROUP_RESTART,
        label: "Shortest wait before a restart (seconds)",
        help: "After a failure the wait doubles up to the next value.",
        kind: Kind::Text,
    },
    Field {
        var: vars::RESTART_BACKOFF_MAX_SECS,
        group: GROUP_RESTART,
        label: "Longest wait before a restart (seconds)",
        help: "Must not be smaller than the previous one.",
        kind: Kind::Text,
    },
    Field {
        var: vars::RUNNER_AUTO_UPDATE,
        group: GROUP_UPDATES,
        label: "Keep the runner up to date",
        help: "Replaces the runner by a newer official release (every check is in SPEC section 4.4). Needs the update variables of the environment.",
        kind: Kind::Bool,
    },
    Field {
        var: vars::RUNNER_UPDATE_INTERVAL_SECS,
        group: GROUP_UPDATES,
        label: "Update check interval (seconds)",
        help: "How often a newer release is looked for.",
        kind: Kind::Text,
    },
    Field {
        var: vars::UI_REFRESH_SECS,
        group: GROUP_PAGE,
        label: "Page refresh (seconds)",
        help: "Reloads the dashboard on this period, for a browser without scripts. Empty: off.",
        kind: Kind::Text,
    },
    Field {
        var: vars::UI_SESSION_TTL_SECS,
        group: GROUP_PAGE,
        label: "Sign-in lifetime (seconds)",
        help: "How long a sign-in lasts.",
        kind: Kind::Text,
    },
    Field {
        var: vars::GITHUB_REPO_LIST_TTL_SECS,
        group: GROUP_PAGE,
        label: "Repository list kept for (seconds)",
        help: "How long the list of repositories is kept before GitHub is asked again.",
        kind: Kind::Text,
    },
    Field {
        var: vars::LOG_LEVEL,
        group: GROUP_PAGE,
        label: "Log level",
        help: "How much Ruche writes in its log.",
        kind: Kind::Choice(&["error", "warn", "info", "debug"]),
    },
];

/// True when `name` is on the list.
pub fn editable(name: &str) -> bool {
    FIELDS.iter().any(|f| f.var == name)
}

/// True when a change of this variable is applied without a restart (the reload applies it).
pub fn applies_live(name: &str) -> bool {
    crate::reload::LIVE_VARS.contains(&name)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default = "first_format")]
    format: u32,
    values: BTreeMap<String, String>,
}

fn first_format() -> u32 {
    1
}

/// The saved values. A missing file is no value at all; a file that is not valid, or that names a
/// variable outside the list, is an error (it is not silently ignored).
pub fn read(data_dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = data_dir.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("cannot read {FILE}: {e}")),
    };
    let invalid = || format!("{FILE} is not valid (delete it to forget the saved settings)");
    // The format first: a newer file must be reported as such, not as a broken one.
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    if let Some(format) = value.get("format").and_then(serde_json::Value::as_u64)
        && format != u64::from(FORMAT)
    {
        return Err(format!(
            "{FILE} has format {format}, which this Ruche cannot read: it was written by another version"
        ));
    }
    let doc: Document = serde_json::from_value(value).map_err(|_| invalid())?;
    check_names(&doc.values)?;
    Ok(doc.values)
}

/// Refuses a name outside the list.
pub fn check_names(values: &BTreeMap<String, String>) -> Result<(), String> {
    for name in values.keys() {
        if !editable(name) {
            return Err(format!("{FILE} names {name}, which cannot be set there"));
        }
    }
    Ok(())
}

/// Writes the values atomically, mode 600: a temporary file in the same directory, synced, then
/// renamed over the old one.
pub fn write(data_dir: &Path, values: &BTreeMap<String, String>) -> Result<(), String> {
    check_names(values)?;
    let text = serde_json::to_string_pretty(&Document {
        format: FORMAT,
        values: values.clone(),
    })
    .map_err(|e| format!("cannot encode {FILE}: {e}"))?;
    let tmp = data_dir.join(format!(".{FILE}.{}.part", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let result = (|| -> std::io::Result<()> {
        let mut f: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp, data_dir.join(FILE))
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write {FILE}: {e}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
