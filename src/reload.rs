//! Reload: read the configuration again (the env file; the process environment cannot change)
//! and apply the runner settings from the next runner start on. A reload that is not valid
//! changes nothing: the running configuration stays, the problems are reported.

use crate::config::{self, Config};
use crate::runners::{Manager, Settings};
use crate::{log_error, log_info, log_warn};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What a reload did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Applied. `restart_needed` names the settings that cannot change while Ruche runs.
    Applied { restart_needed: Vec<String> },
    /// Not applied: every problem found, each naming its variable (never its value).
    Rejected(Vec<String>),
}

pub struct Reloader {
    env: HashMap<String, String>,
    manager: Option<Arc<Manager>>,
    shown: Mutex<String>,
}

impl Reloader {
    /// `env`: the process environment as it was at start. `shown`: the effective configuration
    /// as text (secrets hidden), for the configuration page.
    pub fn new(
        env: HashMap<String, String>,
        manager: Option<Arc<Manager>>,
        shown: String,
    ) -> Reloader {
        Reloader {
            env,
            manager,
            shown: Mutex::new(shown),
        }
    }

    /// The effective configuration of the last successful (re)load, secrets hidden.
    pub fn config_text(&self) -> String {
        self.shown.lock().unwrap_or_else(|p| p.into_inner()).clone()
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
        let mut restart_needed: Vec<String> = Vec::new();
        if let Some(manager) = &self.manager
            && let Some(settings) = Settings::from_config(&loaded.config, self.env.clone())
        {
            restart_needed.extend(manager.reload(settings).into_iter().map(String::from));
        }
        for w in &restart_needed {
            log_warn!("reload: {w} changed, it needs a restart and was not applied");
        }
        *self.shown.lock().unwrap_or_else(|p| p.into_inner()) = config::describe(&loaded.values);
        log_info!("configuration reloaded");
        Outcome::Applied { restart_needed }
    }
}

#[cfg(test)]
mod tests;
