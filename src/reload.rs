//! Reload: read the configuration again (the env file; the process environment cannot change)
//! and apply, from the next runner start, what can change while Ruche runs. A reload that is not
//! valid changes nothing: the running configuration stays, the problems are reported.
//!
//! What is applied is exactly [`LIVE_VARS`] (see `Settings::with_live_from`). Every other change is
//! reported as needing a restart and is NOT applied: the GitHub address and token, the interface,
//! the log, the mode, the runner program, the sandbox. The configuration shown is the one in
//! force, not the one in the file.

use crate::config::{self, Config, vars};
use crate::prefs::{self, Field};
use crate::runners::{Manager, Settings};
use crate::{log_error, log_info, log_warn};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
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
    /// The last valid configuration read, applied or not, and which of its values came from the
    /// settings saved by the web page (the others come from the environment).
    latest: Mutex<Latest>,
    /// One save at a time.
    saving: Mutex<()>,
}

#[derive(Default)]
struct Latest {
    values: BTreeMap<String, String>,
    from_settings: BTreeSet<String>,
}

/// Where the value of a setting comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The environment (variable or env file): read only on the web page.
    Environment,
    /// Saved by the web page.
    Settings,
    /// Nobody sets it.
    Unset,
}

/// One editable setting as the web page shows it.
#[derive(Debug, Clone)]
pub struct FieldView {
    pub field: &'static Field,
    /// The value in force (empty when unset).
    pub value: String,
    /// The value read at the last reload when it is not the one in force yet (a restart is needed
    /// to apply it); empty text means "unset".
    pub pending: Option<String>,
    pub source: Source,
    /// A change is applied without a restart.
    pub live: bool,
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
        let latest = Latest {
            values: running.clone(),
            from_settings: BTreeSet::new(),
        };
        Reloader {
            env,
            manager,
            running: Mutex::new(running),
            latest: Mutex::new(latest),
            saving: Mutex::new(()),
        }
    }

    /// Tells which of the starting values came from the saved settings (`Loaded::from_settings`).
    pub fn with_settings_source(self, from_settings: BTreeSet<String>) -> Reloader {
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .from_settings = from_settings;
        self
    }

    /// The settings the web page may change, with their value, where it comes from, and whether a
    /// restart is needed to apply what was last saved.
    pub fn fields(&self) -> Vec<FieldView> {
        let running = self
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let latest = self.latest.lock().unwrap_or_else(|p| p.into_inner());
        prefs::FIELDS
            .iter()
            .map(|field| {
                let now = value(&running, field.var);
                let last = value(&latest.values, field.var);
                let source = if latest.from_settings.contains(field.var) {
                    Source::Settings
                } else if last.is_some() {
                    Source::Environment
                } else {
                    Source::Unset
                };
                FieldView {
                    field,
                    value: now.unwrap_or_default().to_string(),
                    pending: (now != last).then(|| last.unwrap_or_default().to_string()),
                    source,
                    live: prefs::applies_live(field.var),
                }
            })
            .collect()
    }

    /// Saves changes of the settings the web page may change (`None`: forget the saved value), then
    /// reloads. Nothing is written unless the whole configuration, with the new values, is valid; a
    /// variable that the environment sets cannot be changed here. `Err`: every problem, naming its
    /// variable (never its value).
    pub fn save_settings(
        &self,
        changes: &BTreeMap<String, Option<String>>,
    ) -> Result<Outcome, Vec<String>> {
        let _one_at_a_time = self.saving.lock().unwrap_or_else(|p| p.into_inner());
        let (dir, env_set) = {
            let latest = self.latest.lock().unwrap_or_else(|p| p.into_inner());
            let dir = value(&latest.values, vars::DATA_DIR)
                .map(PathBuf::from)
                .ok_or_else(|| vec![format!("{} is not set", vars::DATA_DIR)])?;
            let env_set: BTreeSet<String> = latest
                .values
                .keys()
                .filter(|k| {
                    value(&latest.values, k).is_some() && !latest.from_settings.contains(*k)
                })
                .cloned()
                .collect();
            (dir, env_set)
        };
        let mut saved = prefs::read(&dir).map_err(|e| vec![e])?;
        let mut problems = Vec::new();
        for (name, new) in changes {
            if !prefs::editable(name) {
                problems.push(format!("{name} cannot be changed here"));
            } else if env_set.contains(name) {
                problems.push(format!("{name} is set by the environment: change it there"));
            } else {
                match new {
                    Some(v) => saved.insert(name.clone(), v.clone()),
                    None => saved.remove(name),
                };
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        if let Err(errors) = Config::load_with_settings(&self.env, &saved) {
            return Err(errors.iter().map(|e| e.to_string()).collect());
        }
        prefs::write(&dir, &saved).map_err(|e| vec![e])?;
        log_info!("settings saved from the web page");
        match self.reload() {
            Outcome::Rejected(lines) => Err(lines),
            applied => Ok(applied),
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
        {
            let mut latest = self.latest.lock().unwrap_or_else(|p| p.into_inner());
            latest.values = loaded.values.clone();
            latest.from_settings = loaded.from_settings.clone();
        }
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
