//! Runner updater (opt-in, `RUCHE_RUNNER_AUTO_UPDATE`).
//!
//! The official runner is replaced by a newer official release, never by anything else:
//!
//! 1. The latest release is read from the configured address (no credential is sent there).
//! 2. The archive named by the configured pattern is downloaded, with a size limit, into the data
//!    directory, and its SHA-256 must be the one written in the release notes on the line of that
//!    archive. No checksum, two different ones, or a different hash: nothing is installed.
//! 3. It is unpacked into a staging directory next to the runner directory (same file system),
//!    entry by entry: no absolute path, no `..`, no link that leaves the directory, no device or
//!    hard link, bounded total size. The new program must run and report the expected version.
//! 4. The runner directory and the staging directory are exchanged by two renames; in `persistent`
//!    mode the registration files of the old runner are copied into the new directory first, and
//!    the runner is stopped (never while a job runs) for the exchange.
//!
//! Any doubt fails closed: the old runner stays, the reason is logged and shown, and the next try
//! comes at the next interval. Only the runner Ruche supervises is touched.
//!
//! The same checks install the **first** runner, when the runner directory is missing or empty
//! (a fresh container): [`Updater::install_first`], run once at start, before the sandbox
//! self-test. It never replaces anything: a directory that holds something else is refused.

use crate::log_info;
use crate::sandbox;
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// What the updater needs from the configuration.
#[derive(Clone, Debug)]
pub struct Settings {
    pub releases_api_url: String,
    pub asset_pattern: String,
    pub interval: Duration,
    pub max_download: u64,
    pub max_unpacked: u64,
    pub timeout: Duration,
    pub runner_dir: PathBuf,
    pub entrypoint: PathBuf,
    pub check_args: Vec<String>,
    pub data_dir: PathBuf,
    pub persistent: bool,
}

/// Directory of downloads inside the data directory (fixed internal name).
const UPDATES_DIR: &str = "updates";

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

// ------------------------------------------------------------------ versions

/// The numbers of a version: `v2.338.2` and `2.338.2` give `[2, 338, 2]`.
pub fn parse_version(text: &str) -> Option<Vec<u64>> {
    let t = text.trim().trim_start_matches('v');
    let numbers: Option<Vec<u64>> = t.split('.').map(|p| p.parse().ok()).collect();
    numbers.filter(|n| n.len() >= 2)
}

/// The first version-looking word of a program's output (`2.338.2`, `Version 2.338.2`).
pub fn version_in_output(output: &str) -> Option<Vec<u64>> {
    output
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .find_map(parse_version)
}

pub fn show_version(v: &[u64]) -> String {
    v.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}

/// True when `a` is strictly newer than `b` (missing parts count as zero).
pub fn newer(a: &[u64], b: &[u64]) -> bool {
    let n = a.len().max(b.len());
    for i in 0..n {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

// ------------------------------------------------------------------ release

#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub assets: Vec<Asset>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

/// The SHA-256 the release notes give for `asset`: a 64-digit hexadecimal word on a line that
/// names the asset. All such words must agree, and there must be one.
pub fn expected_sha(notes: &str, asset: &str) -> Result<String, Error> {
    let mut found: HashSet<String> = HashSet::new();
    for line in notes.lines().filter(|l| l.contains(asset)) {
        // Hexadecimal runs of exactly 64 digits (a longer run is not a SHA-256).
        let mut run = String::new();
        let flush = |run: &mut String, found: &mut HashSet<String>| {
            if run.len() == 64 {
                found.insert(run.to_ascii_lowercase());
            }
            run.clear();
        };
        for c in line.chars() {
            if c.is_ascii_hexdigit() {
                run.push(c);
            } else {
                flush(&mut run, &mut found);
            }
        }
        flush(&mut run, &mut found);
    }
    match found.len() {
        1 => Ok(found.into_iter().next().unwrap_or_default()),
        0 => err("the release notes give no SHA-256 for the archive"),
        _ => err("the release notes give several different SHA-256 for the archive"),
    }
}

// ------------------------------------------------------------------ download

/// Streams `url` into `dest`, hashing as it goes. Refuses a size over `max` or different from the
/// declared one, and a redirect that leaves `https` when the release came over `https`.
async fn download(
    client: &reqwest::Client,
    scheme: &str,
    url: &str,
    declared: u64,
    max: u64,
    dest: &Path,
) -> Result<String, Error> {
    if declared == 0 || declared > max {
        return err(format!(
            "the archive is {declared} bytes, over the limit of {max} (RUCHE_RUNNER_UPDATE_MAX_DOWNLOAD_MB)"
        ));
    }
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| Error(format!("cannot download the archive: {}", short(&e))))?;
    if response.url().scheme() != scheme {
        return err("the download was redirected to another protocol");
    }
    if !response.status().is_success() {
        return err(format!(
            "the download answered {}",
            response.status().as_u16()
        ));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .map_err(|e| Error(format!("cannot write the archive: {e}")))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| Error(format!("the download broke: {}", short(&e))))?
    {
        total += chunk.len() as u64;
        if total > declared || total > max {
            return err("the download is bigger than announced");
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| Error(format!("cannot write the archive: {e}")))?;
    }
    if total != declared {
        return err(format!(
            "the download is {total} bytes, the release says {declared}"
        ));
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A network error without its URL (which can hold a signature).
fn short(e: &reqwest::Error) -> String {
    let mut text = redact_url(e.to_string());
    text.truncate(200);
    text
}

/// A message from the HTTP client holds the address between parentheses: cut it out.
fn redact_url(text: String) -> String {
    match (text.find(" for url ("), text.rfind(')')) {
        (Some(a), Some(b)) if b > a => format!("{}{}", &text[..a], &text[b + 1..]),
        _ => text,
    }
}

// ------------------------------------------------------------------ unpacking

/// A path inside the archive, checked: relative, no `..`, no root.
fn safe_relative(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// True when a link at `link` (relative to the root) pointing to `target` stays inside the root.
fn link_stays_inside(link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth: i64 = link.parent().map_or(0, |p| p.components().count() as i64);
    for c in target.components() {
        match c {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

/// Unpacks a `.tar.gz` into the new directory `dest`. Only regular files, directories and
/// relative links that stay inside; total size bounded.
pub fn unpack(archive: &Path, dest: &Path, max_unpacked: u64) -> Result<(), Error> {
    let file = File::open(archive).map_err(|e| Error(format!("cannot read the archive: {e}")))?;
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    fs::create_dir(dest).map_err(|e| Error(format!("cannot create {}: {e}", dest.display())))?;
    let entries = tar
        .entries()
        .map_err(|e| Error(format!("the archive is not readable: {e}")))?;
    let mut total: u64 = 0;
    let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in entries {
        let mut entry = entry.map_err(|e| Error(format!("the archive is damaged: {e}")))?;
        let raw = entry
            .path()
            .map_err(|e| Error(format!("a name in the archive is not valid: {e}")))?
            .into_owned();
        let Some(rel) = safe_relative(&raw) else {
            return err("the archive holds a path outside its directory");
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dest.join(&rel);
        let kind = entry.header().entry_type();
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
        if kind.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| Error(format!("cannot create a directory: {e}")))?;
            fs::set_permissions(&target, fs::Permissions::from_mode(mode | 0o700))
                .map_err(|e| Error(format!("cannot set a mode: {e}")))?;
        } else if kind.is_file() {
            total = total.saturating_add(entry.size());
            if total > max_unpacked {
                return err("the archive unpacks to more than RUCHE_RUNNER_UPDATE_MAX_UNPACKED_MB");
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| Error(format!("cannot create a directory: {e}")))?;
            }
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode | 0o200)
                .open(&target)
                .map_err(|e| Error(format!("cannot create a file: {e}")))?;
            let size = entry.size();
            let mut limited = (&mut entry).take(size);
            std::io::copy(&mut limited, &mut out)
                .map_err(|e| Error(format!("cannot unpack a file: {e}")))?;
            drop(out);
            fs::set_permissions(&target, fs::Permissions::from_mode(mode | 0o200))
                .map_err(|e| Error(format!("cannot set a mode: {e}")))?;
        } else if kind.is_symlink() {
            let Some(to) = entry
                .link_name()
                .map_err(|e| Error(format!("a link in the archive is not valid: {e}")))?
            else {
                return err("a link of the archive has no target");
            };
            if !link_stays_inside(&rel, &to) {
                return err("the archive holds a link that leaves its directory");
            }
            links.push((rel, to.into_owned()));
        } else {
            return err(
                "the archive holds an entry that is neither a file, a directory nor a link",
            );
        }
    }
    // Links last: a link never decides where a file is written.
    let mut created: Vec<PathBuf> = Vec::new();
    for (rel, to) in links {
        let at = dest.join(&rel);
        if let Some(parent) = at.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| Error(format!("cannot create a directory: {e}")))?;
        }
        symlink(&to, &at).map_err(|e| Error(format!("cannot create a link: {e}")))?;
        created.push(at);
    }
    // The lexical check above does not see links that go through other links (`a -> ..` then
    // `b -> a/..`): resolve every link for real, and refuse any that ends outside the directory
    // or nowhere.
    let root = fs::canonicalize(dest)
        .map_err(|e| Error(format!("cannot resolve the new directory: {e}")))?;
    for at in created {
        match fs::canonicalize(&at) {
            Ok(real) if real.starts_with(&root) => {}
            Ok(_) => return err("the archive holds a link that leaves its directory"),
            Err(_) => return err("the archive holds a link that points nowhere"),
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ exchange

/// Hidden sibling of the runner directory used for staging and for the old copy.
fn sibling(dir: &Path, tag: &str) -> PathBuf {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    dir.with_file_name(format!(".{name}.ruche-{tag}"))
}

/// Exchanges `dir` and `staged`; the old directory is returned for removal. In `persistent` mode
/// the registration files of the old runner are copied into the staged directory first.
pub fn exchange(dir: &Path, staged: &Path, persistent: bool) -> Result<PathBuf, Error> {
    if persistent {
        for name in sandbox::registration_entries(dir) {
            copy_registration_file(&dir.join(&name), &staged.join(&name))
                .map_err(|e| Error(format!("cannot keep the registration file {name}: {e}")))?;
        }
    }
    let old = sibling(dir, &format!("old-{}", std::process::id()));
    let _ = remove_all(&old);
    fs::rename(dir, &old).map_err(|e| {
        Error(format!(
            "cannot move the runner directory aside (its parent must be writable): {e}"
        ))
    })?;
    if let Err(e) = fs::rename(staged, dir) {
        // Put the old one back: the runner must never be left without its directory.
        let back = fs::rename(&old, dir);
        return err(format!(
            "cannot put the new runner in place: {e}{}",
            if back.is_err() {
                " (and the old one could not be put back: restore it by hand)"
            } else {
                ""
            }
        ));
    }
    Ok(old)
}

/// At start: removes what an earlier run left next to the runner directory (staging or old
/// copies), but only when the runner directory itself is there (otherwise the old copy may be the
/// only one left, see `docs/operations.md`). Nothing is running from them: their processes are gone.
pub fn remove_leftovers(dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    let Some(name) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else {
        return;
    };
    let prefix = format!(".{name}.ruche-");
    let Ok(read) = fs::read_dir(dir.parent().unwrap_or(Path::new("."))) else {
        return;
    };
    for entry in read.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = remove_all(&entry.path());
        }
    }
}

/// Copies one registration file into the new directory without ever following a link: whatever
/// the archive put at that name is removed first (the link itself, not its target) and the file
/// is created exclusively, with the same mode as the original.
fn copy_registration_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let data = fs::read(from)?;
    let mode = fs::metadata(from)?.permissions().mode() & 0o777;
    if fs::symlink_metadata(to).is_ok() {
        fs::remove_file(to)?;
    }
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(mode)
        .open(to)?;
    out.write_all(&data)?;
    drop(out);
    fs::set_permissions(to, fs::Permissions::from_mode(mode))
}

/// Removes a tree, also when it holds read-only directories.
pub fn remove_all(path: &Path) -> std::io::Result<()> {
    crate::runners::remove_tree(path)
}

/// `Ok` when `dir` is missing or an empty directory: the only place a first runner may go.
fn check_empty_dir(dir: &Path) -> Result<(), Error> {
    match fs::read_dir(dir) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return err(format!(
                    "{} is not empty and holds no runner: empty it, or fix the runner program name",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => err(format!("cannot read {}: {e}", dir.display())),
    }
}

/// Puts the staged runner at `dir` (missing or empty): the empty directory is removed, then the
/// staging directory, which sits next to it on the same file system, is renamed to its name.
fn place_first(dir: &Path, staged: &Path) -> Result<(), Error> {
    check_empty_dir(dir)?;
    if dir.is_dir()
        && let Err(e) = fs::remove_dir(dir)
    {
        return err(format!(
            "cannot replace the empty directory {} ({e}): it must not be a mount point, mount the \
             volume on its parent instead",
            dir.display()
        ));
    }
    fs::rename(staged, dir).map_err(|e| {
        Error(format!(
            "cannot put the new runner in place at {}: {e}",
            dir.display()
        ))
    })
}

// ------------------------------------------------------------------ one attempt

/// What one attempt found or did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The installed runner is the latest.
    UpToDate(String),
    /// A newer runner was installed.
    Updated { from: String, to: String },
    /// A job is running; the update waits for the next check.
    Postponed(String),
}

/// The moments where the supervisor must take part.
pub trait Hooks: Send + Sync {
    /// True when a job runs on the runner that would be replaced (`persistent` mode only: in
    /// just-in-time mode running slots keep their own copy).
    fn job_running(&self) -> bool;
    /// Stops what must not run during the exchange (in `persistent` mode: the runner, which must
    /// be idle; never while a job runs). `Err` when it cannot be done now.
    fn hold(&self) -> impl std::future::Future<Output = Result<(), String>> + Send;
    /// Lets runners start again, after the exchange or after a failure.
    fn release(&self);
    /// The program the runner directory `dir` holds reports this version. Run like a job (in the
    /// sandbox, with a cleared environment), never as Ruche itself.
    fn read_version(
        &self,
        dir: &Path,
    ) -> impl std::future::Future<Output = Result<Vec<u64>, String>> + Send;
    /// The exchange is done and `old` is the previous directory: remove it when nothing runs
    /// from it any more (just-in-time slots mount it for as long as they live), and restart the
    /// idle runners so that they use the new program.
    fn installed(&self, old: PathBuf);
}

pub struct Updater {
    pub settings: Settings,
    client: reqwest::Client,
}

impl Updater {
    pub fn new(settings: Settings, user_agent: &str) -> Result<Updater, Error> {
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .timeout(settings.timeout)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| Error(format!("cannot build the HTTP client: {e}")))?;
        Ok(Updater { settings, client })
    }

    /// One check, and the update when a newer runner exists.
    pub async fn run_once(&self, hooks: &impl Hooks) -> Result<Outcome, Error> {
        let s = &self.settings;
        let current = hooks
            .read_version(&s.runner_dir)
            .await
            .map_err(|e| Error(format!("cannot read the installed version: {e}")))?;
        let release = self.latest().await?;
        if release.draft || release.prerelease {
            return Ok(Outcome::UpToDate(show_version(&current)));
        }
        let Some(latest) = parse_version(&release.tag_name) else {
            return err("the release has no usable version in its name");
        };
        if !newer(&latest, &current) {
            return Ok(Outcome::UpToDate(show_version(&current)));
        }
        let version = show_version(&latest);
        if s.persistent && hooks.job_running() {
            return Ok(Outcome::Postponed(version));
        }
        let (asset_name, asset, want) = self.select(&release, &version)?;
        let staged = sibling(&s.runner_dir, "new");
        self.fetch_and_stage(hooks, &asset_name, asset, &want, &latest, &staged)
            .await?;

        // From here the old runner is replaced.
        if let Err(e) = hooks.hold().await {
            let _ = remove_all(&staged);
            return Ok(Outcome::Postponed(format!("{version} ({e})")));
        }
        match exchange(&s.runner_dir, &staged, s.persistent) {
            Ok(old) => {
                hooks.release();
                hooks.installed(old);
                log_info!(
                    "runner updated from {} to {version}",
                    show_version(&current)
                );
                Ok(Outcome::Updated {
                    from: show_version(&current),
                    to: version,
                })
            }
            Err(e) => {
                hooks.release();
                let _ = remove_all(&staged);
                Err(e)
            }
        }
    }

    /// The archive to take in a release, and the SHA-256 its notes give for it.
    fn select<'a>(
        &self,
        release: &'a Release,
        version: &str,
    ) -> Result<(String, &'a Asset, String), Error> {
        let s = &self.settings;
        let asset_name = s.asset_pattern.replace("{version}", version);
        let Some(asset) = release.assets.iter().find(|a| a.name == asset_name) else {
            return err(format!("the release has no archive named {asset_name}"));
        };
        let want = expected_sha(release.body.as_deref().unwrap_or(""), &asset_name)?;
        if !same_scheme(&s.releases_api_url, &asset.browser_download_url) {
            return err("the archive is not offered over the same protocol as the release");
        }
        Ok((asset_name, asset, want))
    }

    /// Downloads the archive, checks it and unpacks it into `staged`. On any failure nothing is
    /// left behind (no download, no staging directory).
    async fn fetch_and_stage(
        &self,
        hooks: &impl Hooks,
        asset_name: &str,
        asset: &Asset,
        want: &str,
        latest: &[u64],
        staged: &Path,
    ) -> Result<(), Error> {
        let s = &self.settings;
        let downloads = s.data_dir.join(UPDATES_DIR);
        fs::create_dir_all(&downloads)
            .map_err(|e| Error(format!("cannot create the download directory: {e}")))?;
        let archive = downloads.join(format!("{asset_name}.part"));
        let _ = fs::remove_file(&archive);
        let _ = remove_all(staged);
        let result = self
            .prepare(hooks, &archive, staged, asset, want, latest)
            .await;
        let _ = fs::remove_file(&archive);
        if result.is_err() {
            let _ = remove_all(staged);
        }
        result
    }

    /// The first runner: for a runner directory that is missing or empty, installs the latest
    /// official release there, with every check of an update (hash from the release notes, safe
    /// unpacking, the program must run and report the version). Returns the version installed.
    /// A directory that holds anything is refused, and nothing is ever replaced.
    pub async fn install_first(&self, hooks: &impl Hooks) -> Result<String, Error> {
        let s = &self.settings;
        check_empty_dir(&s.runner_dir)?;
        let release = self.latest().await?;
        if release.draft || release.prerelease {
            return err("the latest release is a draft or a pre-release");
        }
        let Some(latest) = parse_version(&release.tag_name) else {
            return err("the release has no usable version in its name");
        };
        let version = show_version(&latest);
        let (asset_name, asset, want) = self.select(&release, &version)?;
        log_info!("installing the official runner {version}");
        let staged = sibling(&s.runner_dir, "new");
        self.fetch_and_stage(hooks, &asset_name, asset, &want, &latest, &staged)
            .await?;
        if let Err(e) = place_first(&s.runner_dir, &staged) {
            let _ = remove_all(&staged);
            return Err(e);
        }
        log_info!("runner {version} installed");
        Ok(version)
    }

    async fn latest(&self) -> Result<Release, Error> {
        let response = self
            .client
            .get(&self.settings.releases_api_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| Error(format!("cannot read the latest release: {}", short(&e))))?;
        if response.url().scheme() != scheme_of(&self.settings.releases_api_url) {
            return err("the release address was redirected to another protocol");
        }
        if !response.status().is_success() {
            return err(format!(
                "the release address answered {}",
                response.status().as_u16()
            ));
        }
        // The notes of a release are small: the archive limit bounds what is read.
        let bytes = read_limited(response, self.settings.max_download).await?;
        serde_json::from_slice(&bytes).map_err(|_| Error("the release answer is not valid".into()))
    }

    /// Download, verify, unpack and try the new program.
    async fn prepare(
        &self,
        hooks: &impl Hooks,
        archive: &Path,
        staged: &Path,
        asset: &Asset,
        want: &str,
        latest: &[u64],
    ) -> Result<(), Error> {
        let s = &self.settings;
        let got = download(
            &self.client,
            scheme_of(&s.releases_api_url),
            &asset.browser_download_url,
            asset.size,
            s.max_download,
            archive,
        )
        .await?;
        if got != want {
            return err(
                "the archive does not match the SHA-256 of the release notes, nothing was installed",
            );
        }
        let (archive, staged_dir, max) =
            (archive.to_path_buf(), staged.to_path_buf(), s.max_unpacked);
        tokio::task::spawn_blocking(move || unpack(&archive, &staged_dir, max))
            .await
            .map_err(|e| Error(format!("the unpacking stopped: {e}")))??;
        let found = hooks
            .read_version(staged)
            .await
            .map_err(|e| Error(format!("the new runner does not start: {e}")))?;
        if found != latest {
            return err(format!(
                "the new runner reports {} instead of {}",
                show_version(&found),
                show_version(latest)
            ));
        }
        Ok(())
    }
}

/// The part of an address before `://`.
fn scheme_of(url: &str) -> &str {
    url.split_once("://").map_or("", |(s, _)| s)
}

/// The body of an answer, refused as soon as it is over `max` (not read to the end first).
async fn read_limited(mut response: reqwest::Response, max: u64) -> Result<Vec<u8>, Error> {
    if response.content_length().is_some_and(|n| n > max) {
        return err("the release answer is too big");
    }
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| Error(format!("cannot read the latest release: {}", short(&e))))?
    {
        out.extend_from_slice(&chunk);
        if out.len() as u64 > max {
            return err("the release answer is too big");
        }
    }
    Ok(out)
}

/// Both addresses start with the same scheme (`https` must not become `http`).
fn same_scheme(a: &str, b: &str) -> bool {
    a.split_once("://").map(|(s, _)| s) == b.split_once("://").map(|(s, _)| s)
}

#[cfg(test)]
mod tests;
