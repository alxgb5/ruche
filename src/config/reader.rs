//! Typed access to the merged variables, collecting every error instead of stopping at the first.
//! Errors name the variable and the expectation, never the value (it may be a secret).

use crate::secret::Secret;
use std::collections::BTreeMap;
use std::fmt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub var: String,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.var, self.message)
    }
}

/// When a variable must be set.
#[derive(Clone, Copy)]
pub enum Need {
    Always,
    Optional,
    /// Required when the condition holds; the text says why.
    When(bool, &'static str),
}

pub struct Reader<'a> {
    values: &'a BTreeMap<String, String>,
    pub errors: Vec<ConfigError>,
}

impl<'a> Reader<'a> {
    pub fn new(values: &'a BTreeMap<String, String>) -> Self {
        Reader {
            values,
            errors: Vec::new(),
        }
    }

    pub fn error(&mut self, var: &str, message: impl Into<String>) {
        self.errors.push(ConfigError {
            var: var.to_string(),
            message: message.into(),
        });
    }

    /// The raw value, `None` when unset or empty.
    pub fn raw(&self, name: &str) -> Option<&'a str> {
        self.values
            .get(name)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.raw(name).is_some()
    }

    fn missing(&mut self, name: &str, need: Need) {
        match need {
            Need::Always => self.error(name, "required, not set"),
            Need::When(true, why) => self.error(name, format!("required {why}, not set")),
            _ => {}
        }
    }

    pub fn text(&mut self, name: &str, need: Need) -> Option<String> {
        match self.raw(name) {
            Some(v) => Some(v.to_string()),
            None => {
                self.missing(name, need);
                None
            }
        }
    }

    /// One of the listed words.
    pub fn choice<T: Copy>(&mut self, name: &str, need: Need, words: &[(&str, T)]) -> Option<T> {
        let v = self.raw(name);
        let Some(v) = v else {
            self.missing(name, need);
            return None;
        };
        match words.iter().find(|(w, _)| *w == v) {
            Some((_, t)) => Some(*t),
            None => {
                let list: Vec<&str> = words.iter().map(|(w, _)| *w).collect();
                self.error(name, format!("must be one of: {}", list.join(", ")));
                None
            }
        }
    }

    pub fn boolean(&mut self, name: &str) -> Option<bool> {
        match self.raw(name)? {
            "true" => Some(true),
            "false" => Some(false),
            _ => {
                self.error(name, "must be true or false");
                None
            }
        }
    }

    /// A number of at least 1, or the word `word`, which stands for `then`.
    pub fn count_or(&mut self, name: &str, need: Need, word: &str, then: u64) -> Option<u64> {
        let Some(v) = self.raw(name) else {
            self.missing(name, need);
            return None;
        };
        if v == word {
            return Some(then);
        }
        match v.parse::<u64>() {
            Ok(n) if n >= 1 => Some(n),
            _ => {
                self.error(name, format!("must be a number of at least 1, or {word}"));
                None
            }
        }
    }

    pub fn uint(&mut self, name: &str, need: Need, min: u64) -> Option<u64> {
        let Some(v) = self.raw(name) else {
            self.missing(name, need);
            return None;
        };
        match v.parse::<u64>() {
            Ok(n) if n >= min => Some(n),
            Ok(_) => {
                self.error(name, format!("must be at least {min}"));
                None
            }
            Err(_) => {
                self.error(name, "must be a whole number");
                None
            }
        }
    }

    pub fn seconds(&mut self, name: &str, need: Need) -> Option<Duration> {
        self.uint(name, need, 1).map(Duration::from_secs)
    }

    /// Comma separated list, empty items refused.
    pub fn list(&mut self, name: &str, need: Need) -> Option<Vec<String>> {
        let Some(v) = self.raw(name) else {
            self.missing(name, need);
            return None;
        };
        let items: Vec<String> = v.split(',').map(|s| s.trim().to_string()).collect();
        if items.iter().any(|s| s.is_empty()) {
            self.error(name, "contains an empty item");
            return None;
        }
        Some(items)
    }

    /// Absolute path, existence not checked.
    pub fn path(&mut self, name: &str, need: Need) -> Option<PathBuf> {
        let v = self.text(name, need)?;
        self.absolute(name, &v)
    }

    pub fn absolute(&mut self, name: &str, value: &str) -> Option<PathBuf> {
        let p = PathBuf::from(value);
        if !p.is_absolute() {
            self.error(name, "must be an absolute path");
            return None;
        }
        Some(p)
    }

    pub fn existing_dir(&mut self, name: &str, need: Need) -> Option<PathBuf> {
        let p = self.path(name, need)?;
        if !p.is_dir() {
            self.error(name, "must be an existing directory");
            return None;
        }
        Some(p)
    }

    pub fn existing_file(&mut self, name: &str, need: Need) -> Option<PathBuf> {
        let p = self.path(name, need)?;
        if !p.is_file() {
            self.error(name, "must be an existing file");
            return None;
        }
        Some(p)
    }

    /// Directory that exists or can be created (its parent exists).
    pub fn creatable_dir(&mut self, name: &str, need: Need) -> Option<PathBuf> {
        let p = self.path(name, need)?;
        if p.is_dir() {
            return Some(p);
        }
        if p.exists() {
            self.error(name, "exists and is not a directory");
            return None;
        }
        match p.parent() {
            Some(parent) if parent.is_dir() => Some(p),
            _ => {
                self.error(name, "parent directory does not exist");
                None
            }
        }
    }

    /// Relative path inside a directory: no root, no `..`.
    pub fn relative(&mut self, name: &str, need: Need) -> Option<PathBuf> {
        let v = self.text(name, need)?;
        let p = PathBuf::from(&v);
        if p.components().any(|c| !matches!(c, Component::Normal(_))) {
            self.error(name, "must be a relative path without '..'");
            return None;
        }
        Some(p)
    }

    /// A secret given directly or through a `*_FILE` variable (exactly one).
    /// Returns the secret and, when read from a file, the path of that file.
    pub fn secret(
        &mut self,
        name: &str,
        file_name: &str,
        need: Need,
    ) -> Option<(Secret, Option<PathBuf>)> {
        match (self.raw(name), self.raw(file_name)) {
            (Some(_), Some(_)) => {
                self.error(name, format!("set it or {file_name}, not both"));
                None
            }
            (Some(v), None) => Some((Secret::new(v.to_string()), None)),
            (None, Some(f)) => {
                let path = self.absolute(file_name, f)?;
                match read_secret_file(&path) {
                    Ok(s) => Some((s, Some(path))),
                    Err(msg) => {
                        self.error(file_name, msg);
                        None
                    }
                }
            }
            (None, None) => {
                match need {
                    Need::Always => self.error(name, format!("required, set it or {file_name}")),
                    Need::When(true, why) => {
                        self.error(name, format!("required {why}, set it or {file_name}"))
                    }
                    _ => {}
                }
                None
            }
        }
    }
}

/// Reads a secret file. Refuses a file readable by group or others.
pub fn read_secret_file(path: &Path) -> Result<Secret, String> {
    let meta = std::fs::metadata(path).map_err(|_| "cannot read the file".to_string())?;
    if !meta.is_file() {
        return Err("must be a regular file".to_string());
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err("file must not be accessible by group or others (use mode 0600)".to_string());
    }
    let text = std::fs::read_to_string(path).map_err(|_| "cannot read the file".to_string())?;
    let value = text.trim_end_matches(['\n', '\r']).to_string();
    if value.is_empty() {
        return Err("file is empty".to_string());
    }
    Ok(Secret::new(value))
}
