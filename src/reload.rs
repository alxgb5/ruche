//! Reload: read the configuration again (the env file; the process environment cannot change)
//! and apply, from the next runner start, what can change while Ruche runs. A reload that is not
//! valid changes nothing: the running configuration stays, the problems are reported.
//!
//! What is applied is exactly [`LIVE_VARS`] (see `Settings::with_live_from`). Every other change is
//! reported as needing a restart and is NOT applied: the GitHub address and token, the interface,
//! the log, the mode, the runner program, the sandbox. The configuration shown is the one in
//! force, not the one in the file.

use crate::config::{self, Config, vars};
use crate::runners::{Manager, Settings};
use crate::{log_error, log_info, log_warn};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// The variables that a reload applies (to the runners started afterwards).
pub const LIVE_VARS: &[&str] = &[
    vars::RUNNER_LABELS,
    vars::GITHUB_RUNNER_GROUP_ID,
    vars::POLL_INTERVAL_SECS,
    vars::IDLE_RUNNERS,
    vars::MAX_CONCURRENT_JOBS,
    vars::SHUTDOWN_GRACE_SECS,
    vars::RESTART_BACKOFF_MIN_SECS,
    vars::RESTART_BACKOFF_MAX_SECS,
    vars::JOB_MAX_SECS,
    vars::NICE,
    vars::IO_PRIORITY,
    vars::CPU_CORES,
    vars::RAM_LOW_MB,
    vars::RAM_HIGH_MB,
    vars::PAUSE_MAX_SECS,
];

/// What a reload did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Valid. `restart_needed` names the variables whose new value was NOT applied.
    Applied { restart_needed: Vec<String> },
    /// Not applied: every problem found, each naming its variable (never its value).
    Rejected(Vec<String>),
}

pub struct Reloader {
    env: HashMap<String, String>,
    manager: Option<Arc<Manager>>,
    /// The values in force (secrets are only ever shown as set or unset).
    running: Mutex<BTreeMap<String, String>>,
}

fn value<'a>(map: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    map.get(name).map(|v| v.trim()).filter(|v| !v.is_empty())
}

fn ram_on(map: &BTreeMap<String, String>) -> bool {
    value(map, vars::RAM_LOW_MB).is_some() && value(map, vars::RAM_HIGH_MB).is_some()
}

impl Reloader {
    /// `env`: the process environment as it was at start. `running`: the values of the loaded
    /// configuration (`Loaded::values`).
    pub fn new(
        env: HashMap<String, String>,
        manager: Option<Arc<Manager>>,
        running: BTreeMap<String, String>,
    ) -> Reloader {
        Reloader {
            env,
            manager,
            running: Mutex::new(running),
        }
    }

    /// The configuration in force, secrets hidden.
    pub fn config_text(&self) -> String {
        config::describe(&self.running.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub fn reload(&self) -> Outcome {
        let loaded = match Config::load(&self.env) {
            Ok(l) => l,
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
                for l in &lines {
                    log_error!("reload refused, the running configuration is kept: {l}");
                }
                return Outcome::Rejected(lines);
            }
        };
        let new = &loaded.values;
        let mut running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        let live = self.manager.is_some();
        let ram_presence_changes = ram_on(&running) != ram_on(new);
        let mut restart_needed: Vec<String> = Vec::new();
        let mut applied = false;
        for name in vars::ALL.iter().filter(|n| **n != vars::ENV_FILE) {
            let (before, after) = (value(&running, name), value(new, name));
            if before == after {
                continue;
            }
            let ram_var = *name == vars::RAM_LOW_MB || *name == vars::RAM_HIGH_MB;
            if live && LIVE_VARS.contains(name) && !(ram_var && ram_presence_changes) {
                match after {
                    Some(v) => running.insert(name.to_string(), v.to_string()),
                    None => running.remove(*name),
                };
                applied = true;
            } else {
                restart_needed.push(name.to_string());
            }
        }
        if applied
            && let Some(manager) = &self.manager
            && let Some(settings) = Settings::from_config(&loaded.config, self.env.clone())
        {
            manager.reload(settings);
        }
        for name in &restart_needed {
            log_warn!(
                "reload: {name} changed in the configuration, it needs a restart and is not applied"
            );
        }
        log_info!(
            "configuration reloaded: {} setting(s) applied, {} need(s) a restart",
            if applied { "the runner" } else { "no" },
            restart_needed.len()
        );
        Outcome::Applied { restart_needed }
    }
}

#[cfg(test)]
mod tests;
