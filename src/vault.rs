//! The encrypted store: the only place where Ruche keeps a secret on disk.
//!
//! It holds what the operator entered or what a GitHub connection produced (the App identity,
//! its client secret, the user's access and refresh tokens). One file in the data directory, mode
//! 0600, written atomically (temporary file, `fsync`, rename), sealed with ChaCha20-Poly1305 under
//! a 32-byte key kept in its own file (mode 0600, 64 hexadecimal digits). The key comes from
//! `RUCHE_TOKEN_STORE_KEY_FILE`; without it Ruche creates one next to the data, which protects
//! against a copy of the store file alone, not against someone who can read the data directory.
//!
//! Nothing here prints, logs or returns a secret in an error. A wrong key, a damaged file or a
//! file of another version is a plain error: the store is never silently reset.

use crate::secret::Secret;
use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Start of every store file: format and version.
const MAGIC: &[u8; 4] = b"RGV1";
/// Associated data of the seal: the file cannot be replaced by another kind of sealed data.
const AAD: &[u8] = b"ruche vault v1";
/// File name of the store inside the data directory (fixed internal name).
pub const STORE_FILE: &str = "vault.bin";
/// File name of the generated key inside the data directory (fixed internal name).
pub const KEY_FILE: &str = "vault.key";
/// Bytes of the key.
const KEY_LEN: usize = 32;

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

/// The sealing key. Never printed.
pub struct Key([u8; KEY_LEN]);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted key]")
    }
}

impl Key {
    /// Reads a key file: 64 hexadecimal digits, mode 0600 (nobody else may read it).
    pub fn load(path: &Path) -> Result<Key, Error> {
        let meta = fs::metadata(path)
            .map_err(|e| Error(format!("cannot read the store key file: {e}")))?;
        if meta.permissions().mode() & 0o077 != 0 {
            return err("the store key file must not be readable by others (mode 0600)");
        }
        let text = fs::read_to_string(path)
            .map_err(|e| Error(format!("cannot read the store key file: {e}")))?;
        Key::from_hex(text.trim())
    }

    /// Reads the key file, creating it (exclusively, mode 0600) when it does not exist yet.
    pub fn load_or_create(path: &Path) -> Result<(Key, bool), Error> {
        if path.exists() {
            return Ok((Key::load(path)?, false));
        }
        let mut bytes = [0u8; KEY_LEN];
        getrandom::fill(&mut bytes)
            .map_err(|_| Error("no secure random source for the store key".to_string()))?;
        let key = Key(bytes);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| Error(format!("cannot create the store key file: {e}")))?;
        file.write_all(key.to_hex().as_bytes())
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .map_err(|e| Error(format!("cannot write the store key file: {e}")))?;
        Ok((key, true))
    }

    /// A fresh random key as the text of a key file (for `ruche generate-key`).
    pub fn generate_hex() -> Result<String, Error> {
        let mut bytes = [0u8; KEY_LEN];
        getrandom::fill(&mut bytes).map_err(|_| Error("no secure random source".to_string()))?;
        Ok(Key(bytes).to_hex())
    }

    fn from_hex(text: &str) -> Result<Key, Error> {
        if text.len() != KEY_LEN * 2 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
            return err("the store key must be 64 hexadecimal digits (see `ruche generate-key`)");
        }
        let mut bytes = [0u8; KEY_LEN];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&text[2 * i..2 * i + 2], 16)
                .map_err(|_| Error("the store key is not hexadecimal".to_string()))?;
        }
        Ok(Key(bytes))
    }

    fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn sealing_key(&self) -> Result<LessSafeKey, Error> {
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &self.0)
            .map_err(|_| Error("the store key cannot be used".to_string()))?;
        Ok(LessSafeKey::new(unbound))
    }
}

/// The GitHub App Ruche works with (created from the UI, or given by hand).
#[derive(Clone)]
pub struct AppIdentity {
    pub client_id: String,
    pub client_secret: Secret,
    pub slug: String,
}

impl fmt::Debug for AppIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppIdentity")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret)
            .field("slug", &self.slug)
            .finish()
    }
}

/// The user's tokens. Expiry times are seconds since the Unix epoch.
#[derive(Clone)]
pub struct Tokens {
    pub access: Secret,
    pub access_expires: Option<u64>,
    pub refresh: Option<Secret>,
    pub refresh_expires: Option<u64>,
    /// Name of the GitHub account, for the UI.
    pub login: Option<String>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("access", &self.access)
            .field("access_expires", &self.access_expires)
            .field("refresh", &self.refresh)
            .field("refresh_expires", &self.refresh_expires)
            .field("login", &self.login)
            .finish()
    }
}

/// The administrator's password as a salted, slow hash (never the password).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasswordRecord {
    pub salt: Vec<u8>,
    pub iterations: u32,
    pub hash: Vec<u8>,
}

/// What the store holds.
#[derive(Clone, Default)]
pub struct Document {
    pub app: Option<AppIdentity>,
    pub tokens: Option<Tokens>,
    /// A GitHub token typed in the settings screen (`RUCHE_GITHUB_AUTH=token` without the variable).
    pub github_token: Option<Secret>,
    /// The administrator's password, set at the first setup or changed in the settings screen.
    pub password: Option<PasswordRecord>,
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("app", &self.app)
            .field("tokens", &self.tokens)
            .field("github_token", &self.github_token)
            .field("password", &self.password.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct WireApp {
    client_id: String,
    client_secret: String,
    slug: String,
}

#[derive(Serialize, Deserialize, Default)]
struct WireTokens {
    access: String,
    access_expires: Option<u64>,
    refresh: Option<String>,
    refresh_expires: Option<u64>,
    login: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct WirePassword {
    salt: String,
    iterations: u32,
    hash: String,
}

#[derive(Serialize, Deserialize, Default)]
struct Wire {
    app: Option<WireApp>,
    tokens: Option<WireTokens>,
    #[serde(default)]
    github_token: Option<String>,
    #[serde(default)]
    password: Option<WirePassword>,
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

impl Document {
    fn to_json(&self) -> Result<Vec<u8>, Error> {
        let wire = Wire {
            app: self.app.as_ref().map(|a| WireApp {
                client_id: a.client_id.clone(),
                client_secret: a.client_secret.expose().to_string(),
                slug: a.slug.clone(),
            }),
            tokens: self.tokens.as_ref().map(|t| WireTokens {
                access: t.access.expose().to_string(),
                access_expires: t.access_expires,
                refresh: t.refresh.as_ref().map(|r| r.expose().to_string()),
                refresh_expires: t.refresh_expires,
                login: t.login.clone(),
            }),
            github_token: self.github_token.as_ref().map(|t| t.expose().to_string()),
            password: self.password.as_ref().map(|p| WirePassword {
                salt: to_hex(&p.salt),
                iterations: p.iterations,
                hash: to_hex(&p.hash),
            }),
        };
        serde_json::to_vec(&wire).map_err(|_| Error("cannot encode the store".to_string()))
    }

    fn from_json(bytes: &[u8]) -> Result<Document, Error> {
        let wire: Wire = serde_json::from_slice(bytes)
            .map_err(|_| Error("the stored settings are not valid".to_string()))?;
        Ok(Document {
            app: wire.app.map(|a| AppIdentity {
                client_id: a.client_id,
                client_secret: Secret::new(a.client_secret),
                slug: a.slug,
            }),
            tokens: wire.tokens.map(|t| Tokens {
                access: Secret::new(t.access),
                access_expires: t.access_expires,
                refresh: t.refresh.map(Secret::new),
                refresh_expires: t.refresh_expires,
                login: t.login,
            }),
            github_token: wire.github_token.filter(|t| !t.is_empty()).map(Secret::new),
            password: match wire.password {
                Some(p) => Some(PasswordRecord {
                    salt: from_hex(&p.salt)
                        .ok_or_else(|| Error("the stored settings are not valid".to_string()))?,
                    iterations: p.iterations,
                    hash: from_hex(&p.hash)
                        .ok_or_else(|| Error("the stored settings are not valid".to_string()))?,
                }),
                None => None,
            },
        })
    }
}

/// The store shared by everything that writes to it. Every read-modify-write is one step under one
/// lock, so a renewal of the GitHub token, a password change and a typed token never interleave.
pub struct Shared {
    vault: Vault,
    lock: std::sync::Mutex<()>,
}

impl Shared {
    pub fn new(vault: Vault) -> Shared {
        Shared {
            vault,
            lock: std::sync::Mutex::new(()),
        }
    }

    /// Takes the store lock. Hold it for a whole read-modify-write.
    pub fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The store itself; reading or writing it without holding `lock` is for a single step only.
    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// What the store holds now (empty when nothing was stored).
    pub fn read(&self) -> Result<Document, Error> {
        let _g = self.lock();
        Ok(self.vault.read()?.unwrap_or_default())
    }

    /// Reads, lets `change` modify, writes: one step.
    pub fn update<R>(&self, change: impl FnOnce(&mut Document) -> R) -> Result<R, Error> {
        let _g = self.lock();
        let mut doc = self.vault.read()?.unwrap_or_default();
        let out = change(&mut doc);
        self.vault.write(&doc)?;
        Ok(out)
    }
}

/// The store file with its key.
pub struct Vault {
    path: PathBuf,
    key: Key,
}

impl Vault {
    pub fn new(path: PathBuf, key: Key) -> Vault {
        Vault { path, key }
    }

    /// The store, or `None` when nothing was ever stored.
    pub fn read(&self) -> Result<Option<Document>, Error> {
        let mut file = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return err(format!("cannot read the stored settings: {e}")),
        };
        let mut data = Vec::new();
        file.read_to_end(&mut data)
            .map_err(|e| Error(format!("cannot read the stored settings: {e}")))?;
        if data.len() < MAGIC.len() + NONCE_LEN || &data[..MAGIC.len()] != MAGIC {
            return err("the stored settings are not in a format this Ruche knows");
        }
        let (nonce, sealed) = data[MAGIC.len()..].split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce)
            .map_err(|_| Error("the stored settings are damaged".to_string()))?;
        let mut buffer = sealed.to_vec();
        let plain = self
            .key
            .sealing_key()?
            .open_in_place(nonce, Aad::from(AAD), &mut buffer)
            .map_err(|_| {
                Error(
                    "the stored settings cannot be read: wrong key or damaged file (nothing was reset)"
                        .to_string(),
                )
            })?;
        Document::from_json(plain).map(Some)
    }

    /// Replaces the store. The new content is on disk (and flushed) before the old one goes.
    pub fn write(&self, doc: &Document) -> Result<(), Error> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce_bytes)
            .map_err(|_| Error("no secure random source".to_string()))?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut buffer = doc.to_json()?;
        self.key
            .sealing_key()?
            .seal_in_place_append_tag(nonce, Aad::from(AAD), &mut buffer)
            .map_err(|_| Error("cannot seal the stored settings".to_string()))?;
        let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + buffer.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&buffer);

        let tmp = self.path.with_extension("tmp");
        let _ = fs::remove_file(&tmp);
        let result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(&out)?;
            file.sync_all()?;
            fs::rename(&tmp, &self.path)?;
            if let Some(dir) = self.path.parent() {
                File::open(dir)?.sync_all()?;
            }
            Ok(())
        })();
        result.map_err(|e| {
            let _ = fs::remove_file(&tmp);
            Error(format!("cannot write the stored settings: {e}"))
        })
    }

    /// Removes the store (disconnecting GitHub removes the tokens, not the App identity: use
    /// `write` with the document you want to keep).
    pub fn delete(&self) -> Result<(), Error> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => err(format!("cannot remove the stored settings: {e}")),
        }
    }
}

#[cfg(test)]
mod tests;
