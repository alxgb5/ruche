//! The state file: which repositories are connected, which slots exist, which runners still have
//! to be deleted on GitHub. It never holds a secret. Written atomically with mode 0600.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Name of the state file inside the data directory (fixed internal name).
const FILE_NAME: &str = "state.json";
/// Name of the temporary file the new state is written to before it replaces the old one.
const TEMP_NAME: &str = "state.json.tmp";
/// Name of the lock file inside the data directory (fixed internal name).
const LOCK_NAME: &str = "ruche.lock";
/// Version of the file format.
const VERSION: u32 = 1;

#[derive(Debug)]
pub enum Error {
    /// The file exists but cannot be understood: it is never overwritten.
    Corrupt(String),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Corrupt(m) => write!(
                f,
                "the state file cannot be read ({m}); it was left untouched"
            ),
            Error::Io(m) => write!(f, "state file: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// A slot: one runner process for one repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotRecord {
    pub id: String,
    pub repo: String,
    pub runner_id: u64,
    pub runner_name: String,
}

/// A runner that could not be deleted on GitHub yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCleanup {
    pub repo: String,
    pub runner_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    /// Connected repositories, as `owner/name`.
    pub repos: Vec<String>,
    pub slots: Vec<SlotRecord>,
    pub pending: Vec<PendingCleanup>,
}

impl Default for State {
    fn default() -> State {
        State {
            version: VERSION,
            repos: Vec::new(),
            slots: Vec::new(),
            pending: Vec::new(),
        }
    }
}

/// Takes the instance lock of a data directory: `Ok(Some(file))` while this process is the only
/// Ruche using it (keep the file open), `Ok(None)` when another one holds it.
pub fn lock_instance(data_dir: &Path) -> std::io::Result<Option<fs::File>> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(data_dir.join(LOCK_NAME))?;
    Ok(crate::proc::try_lock(&file)?.then_some(file))
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(data_dir: &Path) -> Store {
        Store {
            dir: data_dir.to_path_buf(),
        }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    /// The saved state, or an empty one when there is no file yet.
    pub fn load(&self) -> Result<State, Error> {
        let text = match fs::read_to_string(self.path()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
            Err(e) => return Err(Error::Io(format!("cannot read it: {e}"))),
        };
        let state: State = serde_json::from_str(&text)
            .map_err(|_| Error::Corrupt("invalid content".to_string()))?;
        if state.version != VERSION {
            return Err(Error::Corrupt(format!(
                "format version {} is not supported",
                state.version
            )));
        }
        Ok(state)
    }

    /// Replaces the file by the new state: written next to it, flushed, then renamed.
    pub fn save(&self, state: &State) -> Result<(), Error> {
        let text = serde_json::to_vec_pretty(state)
            .map_err(|_| Error::Io("cannot encode the state".to_string()))?;
        let temp = self.dir.join(TEMP_NAME);
        let write = || -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&temp)?;
            f.write_all(&text)?;
            f.sync_all()?;
            fs::rename(&temp, self.path())
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&temp);
            Error::Io(format!("cannot write it: {e}"))
        })
    }
}

#[cfg(test)]
mod tests;
