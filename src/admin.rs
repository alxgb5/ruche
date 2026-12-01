//! The administrator's password: given by the environment, or set in the web UI.
//!
//! - **From the environment** (`RUCHE_UI_PASSWORD`, `_FILE`): compared in constant time; the UI cannot
//!   change it.
//! - **Set in the UI**: stored only as a salted PBKDF2-HMAC-SHA256 hash in the encrypted store.
//!   At the very first start, with no password anywhere, Ruche prints a one-time setup code on its
//!   console; the "first setup" page asks for that code and the new password, and is the only page
//!   served until it is done. The code lives in memory, is single use, and changes at each start.
//!
//! The slow hash runs on a blocking thread: it must not stall the other requests.

use crate::secret::Secret;
use crate::vault::{PasswordRecord, Shared};
use crate::web::constant_time_eq;
use aws_lc_rs::pbkdf2;
use std::fmt;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, MutexGuard};

/// Bytes of the salt and of the derived hash.
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
/// Characters of the setup code, in two groups (letters and digits without look-alikes).
const CODE_GROUPS: usize = 2;
const CODE_GROUP_LEN: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn err<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error(msg.into()))
}

/// Where the password comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Environment,
    Store,
    /// Nobody set one yet: the first setup is needed.
    None,
}

/// What the module needs from the configuration.
pub struct Settings {
    /// The password given by the environment, if any.
    pub env: Option<Secret>,
    /// The encrypted store (present when the password may be stored).
    pub store: Option<Arc<Shared>>,
    /// Iterations of the slow hash for a new password (required when the password may be stored).
    pub iterations: Option<NonZeroU32>,
    /// Shortest password accepted for a new one, if the operator set a minimum.
    pub min_chars: Option<usize>,
}

pub struct Admin {
    settings: Settings,
    record: Mutex<Option<PasswordRecord>>,
    setup_code: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Salted hash of a password.
pub fn hash_password(password: &str, iterations: NonZeroU32) -> Result<PasswordRecord, Error> {
    let mut salt = vec![0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|_| Error("no secure random source".to_string()))?;
    let mut hash = vec![0u8; HASH_LEN];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        &mut hash,
    );
    Ok(PasswordRecord {
        salt,
        iterations: iterations.get(),
        hash,
    })
}

/// True when `password` gives the hash of `record` (constant time inside the library).
pub fn check_password(password: &str, record: &PasswordRecord) -> bool {
    let Some(iterations) = NonZeroU32::new(record.iterations) else {
        return false;
    };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &record.salt,
        password.as_bytes(),
        &record.hash,
    )
    .is_ok()
}

/// Only the letters and digits of a text, in capitals.
fn letters_and_digits(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Iterations below which Ruche warns at start (a recommendation for PBKDF2-HMAC-SHA256, shown in
/// `.env.example` and the docs: lower is accepted, only slower to guess for nobody).
pub const RECOMMENDED_MIN_ITERATIONS: u32 = 600_000;

/// A fresh setup code like `K7QM-2XPD`: no 0/O or 1/I, 8 characters (about 40 bits), for a code that
/// is used once, in minutes, behind the login throttle.
fn new_setup_code() -> Result<String, Error> {
    // Digits 2-9 and capitals without the look-alikes I and O.
    let alphabet: Vec<char> = ('2'..='9')
        .chain('A'..='Z')
        .filter(|c| *c != 'I' && *c != 'O')
        .collect();
    let mut bytes = [0u8; CODE_GROUPS * CODE_GROUP_LEN];
    getrandom::fill(&mut bytes).map_err(|_| Error("no secure random source".to_string()))?;
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| alphabet[usize::from(*b) % alphabet.len()])
        .collect();
    Ok(chars
        .chunks(CODE_GROUP_LEN)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-"))
}

impl Admin {
    /// Reads the store. With no password anywhere a setup code is made (see [`Admin::setup_code`]).
    pub fn new(settings: Settings) -> Result<Arc<Admin>, Error> {
        let record = match (&settings.env, &settings.store) {
            (None, Some(store)) => store.read().map_err(|e| Error(e.0))?.password,
            _ => None,
        };
        let code = if settings.env.is_none() && record.is_none() {
            if settings.store.is_none() {
                return err("no password is set and there is no store to keep one");
            }
            Some(new_setup_code()?)
        } else {
            None
        };
        Ok(Arc::new(Admin {
            settings,
            record: Mutex::new(record),
            setup_code: Mutex::new(code),
        }))
    }

    pub fn source(&self) -> Source {
        if self.settings.env.is_some() {
            Source::Environment
        } else if lock(&self.record).is_some() {
            Source::Store
        } else {
            Source::None
        }
    }

    /// True until a password exists: only the first setup page is served.
    pub fn setup_needed(&self) -> bool {
        self.source() == Source::None
    }

    /// The code to show on the console (`None` once the setup is done, or when not needed).
    pub fn setup_code(&self) -> Option<String> {
        lock(&self.setup_code).clone()
    }

    /// True when the password can be changed from the UI.
    pub fn changeable(&self) -> bool {
        self.settings.env.is_none() && self.settings.store.is_some()
    }

    /// A warning when the hash of a password set here is cheaper than the recommendation.
    pub fn cost_warning(&self) -> Option<String> {
        let n = self.settings.iterations?.get();
        (self.settings.env.is_none() && n < RECOMMENDED_MIN_ITERATIONS).then(|| {
            format!(
                "RUCHE_PASSWORD_HASH_ITERATIONS is {n}, under the recommended {RECOMMENDED_MIN_ITERATIONS}: a stolen store is cheaper to guess against"
            )
        })
    }

    pub fn min_chars(&self) -> Option<usize> {
        self.settings.min_chars
    }

    /// Is `candidate` the password?
    pub async fn verify(self: &Arc<Self>, candidate: &str) -> bool {
        if let Some(env) = &self.settings.env {
            return constant_time_eq(candidate.as_bytes(), env.expose().as_bytes());
        }
        let Some(record) = lock(&self.record).clone() else {
            return false;
        };
        let candidate = candidate.to_string();
        tokio::task::spawn_blocking(move || check_password(&candidate, &record))
            .await
            .unwrap_or(false)
    }

    fn check_new(&self, new: &str, again: &str) -> Result<(), Error> {
        if new != again {
            return err("the two passwords are not the same");
        }
        if new.is_empty() {
            return err("the password cannot be empty");
        }
        if let Some(min) = self.settings.min_chars
            && new.chars().count() < min
        {
            return err(format!("the password must have at least {min} characters"));
        }
        Ok(())
    }

    async fn store_new(self: &Arc<Self>, new: &str) -> Result<(), Error> {
        let (Some(store), Some(iterations)) = (&self.settings.store, self.settings.iterations)
        else {
            return err("the password cannot be stored here");
        };
        let password = new.to_string();
        let record = tokio::task::spawn_blocking(move || hash_password(&password, iterations))
            .await
            .map_err(|_| Error("the hashing stopped".to_string()))??;
        store
            .update(|doc| doc.password = Some(record.clone()))
            .map_err(|e| Error(e.0))?;
        *lock(&self.record) = Some(record);
        Ok(())
    }

    /// The first setup: the console code and the new password (twice).
    pub async fn complete_setup(
        self: &Arc<Self>,
        code: &str,
        new: &str,
        again: &str,
    ) -> Result<(), Error> {
        let expected = lock(&self.setup_code).clone();
        let Some(expected) = expected else {
            return err("the first setup is already done");
        };
        // Spaces, hyphens and case do not matter when copying a code from a terminal.
        if !constant_time_eq(
            letters_and_digits(code).as_bytes(),
            letters_and_digits(&expected).as_bytes(),
        ) {
            return err("the setup code is wrong");
        }
        self.check_new(new, again)?;
        self.store_new(new).await?;
        *lock(&self.setup_code) = None;
        Ok(())
    }

    /// Changes the password from the settings screen: the current one is asked again.
    pub async fn change(
        self: &Arc<Self>,
        current: &str,
        new: &str,
        again: &str,
    ) -> Result<(), Error> {
        if !self.changeable() {
            return err("the password is set by the environment: change it there");
        }
        if !self.verify(current).await {
            return err("the current password is wrong");
        }
        self.check_new(new, again)?;
        self.store_new(new).await
    }
}

#[cfg(test)]
mod tests;
