//! The sandbox: a pure function from the configuration and a slot to the command line that starts
//! the runner. Nothing here touches the disk except `runner_entries` and `prepare_plain_root`.
//!
//! Model (see `SPEC.md` section 5):
//! - system directories read-only (from the configuration), new PID, IPC and UTS namespaces, the
//!   sandbox dies with its parent;
//! - the runner directory is replaced by a memory file system holding read-only views of the
//!   runner's own files, plus the slot's work and diagnostic directories. The files the runner
//!   writes at start (its registration) land in that memory file system and vanish with the job;
//! - only the slot's home and temporary directories and the configured extra paths are writable;
//! - the environment is built from scratch by the caller, secrets never go on the command line.

use crate::config::{Sandbox, SandboxKind, SandboxNet};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Name of the runner's work directory inside its root (a convention of the official runner).
pub const WORK_DIR: &str = "_work";
/// Files a configured runner keeps in its root: its registration and its environment. A runner
/// prepared by hand (`persistent` mode) needs them, read-only, in the sandbox.
pub const REGISTRATION_FILES: &[&str] = &[
    ".runner",
    ".credentials",
    ".credentials_rsaparams",
    ".env",
    ".path",
];
/// The file whose presence tells that a runner has been configured.
pub const RUNNER_REGISTRATION: &str = ".runner";
/// Name of the runner's diagnostic directory inside its root.
pub const DIAG_DIR: &str = "_diag";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The configuration asks for something not available yet.
    Unsupported(String),
    /// Something the sandbox needs is missing.
    Missing(String),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(m) | Error::Missing(m) | Error::Io(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

/// The writable directories of one slot, all inside the data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotDirs {
    pub home: PathBuf,
    pub tmp: PathBuf,
    pub work: PathBuf,
    pub diag: PathBuf,
    /// The resolver file Ruche writes for this slot when `RUCHE_SANDBOX_DNS_FORWARD` is set (not
    /// shown to the job as a path: only mounted over the resolver file).
    pub resolv: PathBuf,
    /// Root of the runner for a run without sandbox (tests only): a copy of the runner made of
    /// hard links.
    pub root: PathBuf,
}

impl SlotDirs {
    pub fn under(slot_dir: &Path) -> SlotDirs {
        SlotDirs {
            home: slot_dir.join("home"),
            tmp: slot_dir.join("tmp"),
            work: slot_dir.join("work"),
            diag: slot_dir.join("diag"),
            resolv: slot_dir.join("resolv.conf"),
            root: slot_dir.join("root"),
        }
    }

    /// Creates the directories (private to the user).
    pub fn create(&self) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        for d in [&self.home, &self.tmp, &self.work, &self.diag] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(d)?;
        }
        Ok(())
    }
}

/// Everything the command line depends on.
pub struct Spec<'a> {
    pub config: &'a Sandbox,
    pub runner_dir: &'a Path,
    /// Names of the entries of the runner directory shown read-only inside the sandbox.
    pub runner_entries: &'a [String],
    /// Start file of the runner, relative to the runner directory.
    pub entrypoint: &'a Path,
    pub args: &'a [String],
    pub slot: &'a SlotDirs,
    /// User and group Ruche runs as: the ones the job gets behind `pasta`.
    pub user: (u32, u32),
    /// More read-only paths shown at the same path (the self-test shows the Ruche program).
    pub extra_ro_binds: &'a [PathBuf],
}

/// A command to run: program, arguments and working directory. The environment is separate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
}

/// The registration files that exist in a runner directory.
pub fn registration_entries(dir: &Path) -> Vec<String> {
    REGISTRATION_FILES
        .iter()
        .filter(|n| dir.join(n).is_file())
        .map(|n| n.to_string())
        .collect()
}

/// Entries of the runner directory that the sandbox shows: everything except hidden files and
/// names starting with an underscore (registration files, work and diagnostic directories).
pub fn runner_entries(dir: &Path) -> Result<Vec<String>, Error> {
    let mut names = Vec::new();
    let read = fs::read_dir(dir)
        .map_err(|e| Error::Io(format!("cannot read the runner directory: {e}")))?;
    for entry in read {
        let entry =
            entry.map_err(|e| Error::Io(format!("cannot read the runner directory: {e}")))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with('.') && !name.starts_with('_') {
            names.push(name);
        }
    }
    names.sort();
    if names.is_empty() {
        return Err(Error::Missing("the runner directory is empty".to_string()));
    }
    Ok(names)
}

fn pair(flag: &str, a: &Path, b: &Path, out: &mut Vec<OsString>) {
    out.push(flag.into());
    out.push(a.as_os_str().to_owned());
    out.push(b.as_os_str().to_owned());
}

/// The command line for the configured sandbox.
pub fn build(spec: &Spec) -> Result<Plan, Error> {
    match spec.config.kind {
        SandboxKind::None => Ok(Plan {
            program: spec.slot.root.join(spec.entrypoint),
            args: spec.args.iter().map(OsString::from).collect(),
            cwd: spec.slot.root.clone(),
        }),
        SandboxKind::Bwrap => build_bwrap(spec),
    }
}

fn build_bwrap(spec: &Spec) -> Result<Plan, Error> {
    let cfg = spec.config;
    let bwrap = cfg
        .bwrap_path
        .clone()
        .ok_or_else(|| Error::Missing("the bwrap path is not configured".to_string()))?;
    let net = cfg
        .net
        .ok_or_else(|| Error::Missing("the sandbox network mode is not configured".to_string()))?;
    let mut a: Vec<OsString> = Vec::new();
    for flag in [
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--die-with-parent",
        "--new-session",
    ] {
        a.push(flag.into());
    }
    // A job holds no capability, whoever starts `bwrap` (as user 0 it would keep them all).
    a.extend(["--cap-drop".into(), "ALL".into()]);
    // `pasta` starts `bwrap` as user 0 of the user namespace it made (to configure the network).
    // Left like that, the job would be "root" there: it could change the sandbox's own mounts, and
    // tools such as `tar` would try to give files their owner, which fails for users that do not
    // exist in the namespace. One more user namespace gives the job Ruche's own identity back.
    if net == SandboxNet::Pasta {
        let (uid, gid) = spec.user;
        a.push("--unshare-user".into());
        a.push("--uid".into());
        a.push(uid.to_string().into());
        a.push("--gid".into());
        a.push(gid.to_string().into());
    }
    for p in &cfg.ro_binds {
        pair("--ro-bind", p, p, &mut a);
    }
    for p in spec.extra_ro_binds {
        pair("--ro-bind", p, p, &mut a);
    }
    for (host, inside) in &cfg.ro_mounts {
        pair("--ro-bind", host, inside, &mut a);
    }
    // With pasta and a forwarded resolver address: the job's resolver file names that address (pasta
    // answers there and asks the host's resolver, whatever it is: a loopback stub, Docker's embedded
    // resolver). Mounted last, so it wins over a bind of the whole etc directory.
    let dns = (net == SandboxNet::Pasta)
        .then_some(cfg.dns_forward)
        .flatten();
    if let Some(addr) = dns {
        fs::write(&spec.slot.resolv, format!("nameserver {addr}\n"))
            .map_err(|e| Error::Io(format!("cannot write the resolver file of the slot: {e}")))?;
        pair(
            "--ro-bind",
            &spec.slot.resolv,
            &mount_point_of(Path::new(RESOLVER_FILE), &cfg.ro_binds),
            &mut a,
        );
    }
    for (link, target) in &cfg.symlinks {
        a.push("--symlink".into());
        a.push(target.into());
        a.push(link.into());
    }
    // Structural mount points of every sandbox, not settings.
    a.extend(["--proc".into(), "/proc".into()]); // hardcode-ok: structural sandbox mount point
    a.extend(["--dev".into(), "/dev".into()]); // hardcode-ok: structural sandbox mount point
    a.extend(["--tmpfs".into(), "/dev/shm".into()]); // hardcode-ok: structural sandbox mount point
    a.extend(["--tmpfs".into(), "/tmp".into()]); // hardcode-ok: structural sandbox mount point
    // The runner directory: memory file system, then read-only views of the runner's own files.
    a.push("--tmpfs".into());
    a.push(spec.runner_dir.as_os_str().to_owned());
    for name in spec.runner_entries {
        let p = spec.runner_dir.join(name);
        pair("--ro-bind", &p, &p, &mut a);
    }
    pair(
        "--bind",
        &spec.slot.work,
        &spec.runner_dir.join(WORK_DIR),
        &mut a,
    );
    pair(
        "--bind",
        &spec.slot.diag,
        &spec.runner_dir.join(DIAG_DIR),
        &mut a,
    );
    pair("--bind", &spec.slot.home, &spec.slot.home, &mut a);
    pair("--bind", &spec.slot.tmp, &spec.slot.tmp, &mut a);
    for p in &cfg.rw_binds {
        pair("--bind", p, p, &mut a);
    }
    a.push("--chdir".into());
    a.push(spec.runner_dir.as_os_str().to_owned());
    a.push(spec.runner_dir.join(spec.entrypoint).into_os_string());
    a.extend(spec.args.iter().map(OsString::from));
    if net == SandboxNet::Host {
        return Ok(Plan {
            program: bwrap,
            args: a,
            cwd: spec.runner_dir.to_path_buf(),
        });
    }
    // `pasta` starts the command in new user and network namespaces, with Internet access through
    // a user-space gateway and a loopback of its own. Its options turn off every shortcut to the
    // host (the gateway address is not mapped to the host, no port is forwarded either way).
    // Checked by review on a host with pasta and user namespaces: with `--config-net` the loopback
    // and the public address of the host are refused and the Internet works. The start-up
    // self-test checks it again on every start.
    let pasta = cfg
        .pasta_path
        .clone()
        .ok_or_else(|| Error::Missing("the pasta path is not configured".to_string()))?;
    let mut wrapped: Vec<OsString> = PASTA_OPTIONS.iter().map(OsString::from).collect();
    if let Some(addr) = dns {
        wrapped.push("--dns-forward".into());
        wrapped.push(addr.to_string().into());
    }
    wrapped.push("--".into());
    wrapped.push(bwrap.into_os_string());
    wrapped.extend(a);
    Ok(Plan {
        program: pasta,
        args: wrapped,
        cwd: spec.runner_dir.to_path_buf(),
    })
}

/// The resolver file of every Linux system: where the job reads its name servers (structural, like
/// the mount points above).
const RESOLVER_FILE: &str = "/etc/resolv.conf"; // hardcode-ok: structural sandbox mount point

/// Where to mount over `file`, the resolver file of the host. When the host's is a link (systemd-
/// resolved: a link to a file under the run directory) **and a read-only bind brings it into the
/// sandbox**, `bwrap` cannot mount over the link ("Can't create file") because the target does not
/// exist there, but it can mount on the link's real path, which is what the job then reads through the
/// link. Without such a bind the sandbox has no link at all: the file is mounted at its own path.
pub fn mount_point_of(file: &Path, ro_binds: &[PathBuf]) -> PathBuf {
    let brought_in = ro_binds.iter().any(|bind| file.starts_with(bind));
    if brought_in {
        fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
    } else {
        file.to_path_buf()
    }
}

/// Options of `pasta` (passt): quiet, network configured in the namespace (without it the
/// namespace has no address and no route), no mapping of the gateway to the host, no forwarded
/// port in any direction.
const PASTA_OPTIONS: &[&str] = &[
    "--quiet",
    "--config-net",
    "--no-map-gw",
    "-t",
    "none",
    "-u",
    "none",
    "-T",
    "none",
    "-U",
    "none",
];

/// The environment of the sandboxed command, built from scratch: nothing of Ruche's own
/// environment gets in except the variables named in the configuration.
pub fn environment(
    cfg: &Sandbox,
    slot: &SlotDirs,
    host_env: &HashMap<String, String>,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| {
        env.retain(|(key, _)| key != k);
        env.push((k.to_string(), v));
    };
    if let Some(path) = &cfg.path {
        put("PATH", path.clone());
    }
    if let Some(lang) = &cfg.lang {
        put("LANG", lang.clone());
    }
    put("HOME", slot.home.to_string_lossy().to_string());
    put("TMPDIR", slot.tmp.to_string_lossy().to_string());
    for name in &cfg.pass_env {
        if let Some(v) = host_env.get(name) {
            put(name, v.clone());
        }
    }
    for (k, v) in &cfg.extra_env {
        put(k, v.clone());
    }
    env
}

/// Makes the slot's own copy of the runner for a run without sandbox (tests only): every entry
/// of the runner directory hard linked, so that the registration files written at start do not
/// touch the shared directory.
pub fn prepare_plain_root(runner_dir: &Path, entries: &[String], root: &Path) -> Result<(), Error> {
    fn link_tree(from: &Path, to: &Path) -> std::io::Result<()> {
        let meta = fs::symlink_metadata(from)?;
        if meta.is_dir() {
            fs::create_dir_all(to)?;
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                link_tree(&entry.path(), &to.join(entry.file_name()))?;
            }
            Ok(())
        } else if meta.file_type().is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(from)?, to)
        } else {
            fs::hard_link(from, to)
        }
    }
    fs::create_dir_all(root)
        .map_err(|e| Error::Io(format!("cannot create the runner copy: {e}")))?;
    for name in entries {
        link_tree(&runner_dir.join(name), &root.join(name)).map_err(|e| {
            Error::Io(format!(
                "cannot link the runner files (the data directory must be on the same file system as the runner directory): {e}"
            ))
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
