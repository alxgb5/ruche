//! Minimal leveled logger. Every line goes through the secret redactor.

use crate::secret::Redactor;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    pub fn parse(text: &str) -> Option<Level> {
        match text {
            "error" => Some(Level::Error),
            "warn" => Some(Level::Warn),
            "info" => Some(Level::Info),
            "debug" => Some(Level::Debug),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        }
    }
}

enum Sink {
    Stderr,
    File(File),
}

struct Logger {
    level: Level,
    /// What the log hides. Grows while Ruche runs: tokens obtained from GitHub are added.
    redactor: Mutex<Redactor>,
    sink: Mutex<Sink>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Starts the logger. `file` of `None` means standard error. Returns false when already started.
pub fn init(level: Level, file: Option<&Path>, redactor: Redactor) -> std::io::Result<bool> {
    let sink = match file {
        Some(path) => {
            let f = OpenOptions::new().create(true).append(true).open(path)?;
            Sink::File(f)
        }
        None => Sink::Stderr,
    };
    Ok(LOGGER
        .set(Logger {
            level,
            redactor: Mutex::new(redactor),
            sink: Mutex::new(sink),
        })
        .is_ok())
}

/// Adds a secret learned while running (a token) to what every log line hides.
pub fn register_secret(secret: &crate::secret::Secret) {
    if let Some(logger) = LOGGER.get() {
        logger
            .redactor
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .add(secret);
    }
}

/// Formats seconds since the Unix epoch as an UTC timestamp.
pub fn format_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from day count (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

#[doc(hidden)]
pub fn log(level: Level, args: fmt::Arguments<'_>) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    if level > logger.level {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let text = logger
        .redactor
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .redact(&args.to_string());
    let line = format!("{} {} {}\n", format_timestamp(now), level.label(), text);
    if let Ok(mut sink) = logger.sink.lock() {
        let _ = match &mut *sink {
            Sink::Stderr => std::io::stderr().write_all(line.as_bytes()),
            Sink::File(f) => f.write_all(line.as_bytes()),
        };
    }
}

#[macro_export]
macro_rules! log_error { ($($arg:tt)*) => { $crate::log::log($crate::log::Level::Error, format_args!($($arg)*)) }; }
#[macro_export]
macro_rules! log_warn { ($($arg:tt)*) => { $crate::log::log($crate::log::Level::Warn, format_args!($($arg)*)) }; }
#[macro_export]
macro_rules! log_info { ($($arg:tt)*) => { $crate::log::log($crate::log::Level::Info, format_args!($($arg)*)) }; }
#[macro_export]
macro_rules! log_debug { ($($arg:tt)*) => { $crate::log::log($crate::log::Level::Debug, format_args!($($arg)*)) }; }

#[cfg(test)]
mod tests;
