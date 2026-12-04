//! Start-up self-test of the sandbox, and `sandbox-exec`: run a command in the configured sandbox.
//!
//! The self-test runs the runner's check command (`RUCHE_RUNNER_CHECK_ARGS`, `--version` for the
//! official listener) in a throwaway slot, exactly the way a real runner is started. If the
//! sandbox cannot be created (no user namespaces, wrong `bwrap` or `pasta` path, a mount that
//! does not exist) or the runner cannot run in it, Ruche refuses to start and says why.
//!
//! With `pasta` a runner that starts proves nothing about the network, so two more programs run in
//! the sandbox: one must reach the GitHub API host by its name, one must not reach the host loopback.

use crate::config::{Config, Sandbox, SandboxKind, SandboxNet};
use crate::proc::{self, Signal};
use crate::runners::{Settings, remove_tree};
use crate::sandbox::{self, SlotDirs};
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Directory of the throwaway slot inside the data directory (fixed internal name).
const DIR_NAME: &str = "selftest";
/// Longest part of the command's output put in a message. A failure keeps the END of it: the
/// reason a program stops is what it says last, after its warnings.
const OUTPUT_MAX_CHARS: usize = 400;
/// File system types of the mounts a runtime puts over paths of the proc file system: an empty
/// `tmpfs` or the null device (of a `tmpfs` or `devtmpfs`) to mask, `proc` again to lock read-only.
const MASKING_FS_TYPES: [&str; 3] = ["tmpfs", "devtmpfs", "proc"];
/// Name of the hidden command that tries one TCP connection (run inside the sandbox).
pub const PROBE_COMMAND: &str = "net-probe";

/// One command to run in the sandbox.
struct Job<'a> {
    sandbox: &'a Sandbox,
    runner_dir: &'a Path,
    entrypoint: &'a Path,
    args: &'a [String],
    dirs: &'a SlotDirs,
    host_env: &'a HashMap<String, String>,
    limit: Duration,
    extra_ro: &'a [PathBuf],
    /// Return the standard output too (the version request), not only the error output.
    capture: bool,
}

/// Runs the check command in the sandbox. `Ok` when the sandbox is off (tests only) or when the
/// command exits with 0 in time (the shutdown grace period is the time limit).
pub async fn run(s: &Settings) -> Result<(), String> {
    if s.sandbox.kind == SandboxKind::None {
        return Ok(());
    }
    if s.check_args.is_empty() {
        return Err("RUCHE_RUNNER_CHECK_ARGS is empty".to_string());
    }
    let dir = s.data_dir.join(DIR_NAME);
    let _ = remove_tree(&dir);
    let dirs = SlotDirs::under(&dir);
    dirs.create()
        .map_err(|e| format!("cannot create the self-test directories: {e}"))?;
    let job = Job {
        sandbox: &s.sandbox,
        runner_dir: &s.runner_dir,
        entrypoint: &s.entrypoint,
        args: &s.check_args,
        dirs: &dirs,
        host_env: &s.host_env,
        limit: s.grace,
        extra_ro: &[],
        capture: false,
    };
    let mut result = run_in(&job).await.map(|_| ());
    if result.is_ok() && s.sandbox.net == Some(SandboxNet::Pasta) {
        result = check_network(s, &dirs).await;
    }
    let _ = remove_tree(&dir);
    result
}

/// One probe: the Ruche program, in the sandbox, tries a TCP connection.
async fn probe(
    s: &Settings,
    dirs: &SlotDirs,
    exe: &Path,
    host: &str,
    port: u16,
) -> Result<String, String> {
    let timeout = s.http_timeout.as_secs().max(1).to_string();
    let args = vec![
        PROBE_COMMAND.to_string(),
        host.to_string(),
        port.to_string(),
        timeout,
    ];
    let extra = [exe.to_path_buf()];
    run_in(&Job {
        sandbox: &s.sandbox,
        runner_dir: &s.runner_dir,
        entrypoint: exe,
        args: &args,
        dirs,
        host_env: &s.host_env,
        limit: s.grace,
        extra_ro: &extra,
        capture: false,
    })
    .await
}

/// The GitHub address a runner configured by hand is registered with (`gitHubUrl` of `.runner`).
pub fn registered_url(text: &str) -> Option<String> {
    let value: serde_json::Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    value.get("gitHubUrl")?.as_str().map(str::to_string)
}

fn registered_target(runner_dir: &Path) -> Result<(String, u16), String> {
    let file = runner_dir.join(sandbox::RUNNER_REGISTRATION);
    let fail = |why: &str| {
        format!(
            "cannot tell which GitHub the runner talks to ({why}), so the network of the sandbox cannot be checked"
        )
    };
    let text = std::fs::read_to_string(&file).map_err(|e| {
        fail(&format!(
            "cannot read {}: {e}",
            sandbox::RUNNER_REGISTRATION
        ))
    })?;
    registered_url(&text)
        .and_then(|u| url_target(&u))
        .ok_or_else(|| {
            fail(&format!(
                "no usable gitHubUrl in {}",
                sandbox::RUNNER_REGISTRATION
            ))
        })
}

/// With `pasta`: the GitHub host must be reachable by its name from inside (address, route and
/// resolver work), a listener opened here on the host loopback must not be (the isolation holds).
async fn check_network(s: &Settings, dirs: &SlotDirs) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the Ruche program: {e}"))?;
    let mut targets: Vec<(String, u16)> = Vec::new();
    if let Some(target) = s.api_url.as_deref().and_then(url_target) {
        targets.push(target);
    }
    if s.persistent {
        // Without the web UI there is no API address: the runner's own registration says which
        // GitHub it talks to, and that is the name that must resolve from inside.
        let target = registered_target(&s.runner_dir)?;
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    for (host, port) in targets {
        // A loopback address (a test) cannot be reached through a network namespace of its own.
        let loopback = host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
        if !loopback {
            probe(s, dirs, &exe, &host, port).await.map_err(|e| {
                format!(
                    "the sandbox has no working network (pasta): {host}:{port} cannot be reached from inside: {e}. \
                     On a host whose resolver file points to a local stub (systemd-resolved), show the real \
                     resolver list with RUCHE_SANDBOX_RO_MOUNTS"
                )
            })?;
        }
    }
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("cannot open the loopback probe: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot open the loopback probe: {e}"))?
        .port();
    let reached = probe(
        s,
        dirs,
        &exe,
        &std::net::Ipv4Addr::LOCALHOST.to_string(),
        port,
    )
    .await
    .is_ok();
    drop(listener);
    if reached {
        return Err("a program in the sandbox can reach a service on the host loopback: the network isolation does not hold".to_string());
    }
    Ok(())
}

/// Runs a command in the sandbox and returns what it printed on its error output.
async fn run_in(job: &Job<'_>) -> Result<String, String> {
    let entries = sandbox::runner_entries(job.runner_dir).map_err(|e| e.to_string())?;
    let plan = if job.sandbox.kind == SandboxKind::None {
        // Tests only: no sandbox, the program of the directory itself (never the host's own
        // environment: it is cleared below like in every other case).
        sandbox::Plan {
            program: job.runner_dir.join(job.entrypoint),
            args: job.args.iter().map(std::ffi::OsString::from).collect(),
            cwd: job.runner_dir.to_path_buf(),
        }
    } else {
        sandbox::build(&sandbox::Spec {
            config: job.sandbox,
            runner_dir: job.runner_dir,
            runner_entries: &entries,
            entrypoint: job.entrypoint,
            args: job.args,
            slot: job.dirs,
            user: crate::proc::user_ids(),
            extra_ro_binds: job.extra_ro,
        })
        .map_err(|e| e.to_string())?
    };
    let mut command = Command::new(&plan.program);
    command
        .args(&plan.args)
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(sandbox::environment(job.sandbox, job.dirs, job.host_env))
        .stdin(Stdio::null())
        .stdout(if job.capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.as_std_mut().process_group(0);
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start the sandbox program: {e}"))?;
    let pid = child.id();
    match tokio::time::timeout(job.limit, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).to_string();
            text.push(' ');
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            let text = text.trim();
            if out.status.success() {
                Ok(text.chars().take(OUTPUT_MAX_CHARS).collect())
            } else {
                let stderr = last_chars(text, OUTPUT_MAX_CHARS);
                let code = out
                    .status
                    .code()
                    .map_or("a signal".to_string(), |c| format!("code {c}"));
                Err(format!(
                    "the command failed in the sandbox (exit {code}): {stderr}"
                ))
            }
        }
        Ok(Err(e)) => Err(format!("cannot wait for the sandbox command: {e}")),
        Err(_) => {
            if let Some(pid) = pid {
                proc::signal_group(pid, Signal::Kill);
            }
            Err(format!(
                "the command did not finish within {} s",
                job.limit.as_secs()
            ))
        }
    }
}

/// The last `max` characters of `text`, marked when something was cut.
fn last_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    format!("...{}", text.chars().skip(count - max).collect::<String>())
}

/// What the runner program in `dir` prints for its check arguments (its version), run like a job:
/// in the configured sandbox, with a cleared environment, in a throwaway slot directory.
pub async fn version_output(s: &Settings, dir: &Path, limit: Duration) -> Result<String, String> {
    if s.check_args.is_empty() {
        return Err("RUCHE_RUNNER_CHECK_ARGS is empty".to_string());
    }
    let work = s.data_dir.join(DIR_NAME).join("version");
    let _ = remove_tree(&work);
    let dirs = SlotDirs::under(&work);
    dirs.create()
        .map_err(|e| format!("cannot create the throwaway directories: {e}"))?;
    let job = Job {
        sandbox: &s.sandbox,
        runner_dir: dir,
        entrypoint: &s.entrypoint,
        args: &s.check_args,
        dirs: &dirs,
        host_env: &s.host_env,
        limit,
        extra_ro: &[],
        capture: true,
    };
    let result = run_in(&job).await;
    let _ = remove_tree(&work);
    result
}

/// When the sandbox cannot start, whether the container hides parts of the proc file system: a
/// runtime such as Docker mounts over some of its paths (to mask or to lock them), and the kernel
/// then refuses the fresh proc file system that `pasta` and `bwrap` mount in their namespaces.
/// Reads the mounts of the process (`<proc_dir>/self/mountinfo`) and counts only the ones a runtime
/// makes ([`MASKING_FS_TYPES`]): an ordinary host also mounts file systems of their own under
/// `/proc` (`binfmt_misc` and its automount point), which mask nothing. `None` when there is no
/// such mount or the file cannot be read.
pub fn proc_masking_hint(proc_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(proc_dir.join("self/mountinfo")).ok()?;
    let under = format!("{}/", proc_dir.display());
    let mut covered: Vec<String> = text
        .lines()
        .filter_map(mount_point_and_type)
        .filter(|(mount_point, fs_type)| {
            mount_point.starts_with(&under) && MASKING_FS_TYPES.contains(fs_type)
        })
        .map(|(mount_point, _)| mount_point)
        .map(str::to_string)
        .collect();
    covered.sort();
    covered.dedup();
    if covered.is_empty() {
        return None;
    }
    let shown: Vec<&str> = covered.iter().take(3).map(String::as_str).collect();
    Some(format!(
        "Note: {n} path(s) under {proc} are mounted over ({list}{more}), which may be the cause. A container runtime can \
         mask or lock them, and the kernel might then refuse the fresh {proc} that pasta and bwrap need in their \
         namespaces. In Docker, security_opt systempaths=unconfined should remove the masking (docker inspect <container> --format \
         '{{{{.HostConfig.MaskedPaths}}}}' should then print an empty list); with the host network \
         (RUCHE_SANDBOX_NET=host) bwrap keeps the container's {proc} and should not need it.",
        n = covered.len(),
        proc = proc_dir.display(),
        list = shown.join(", "),
        more = if covered.len() > shown.len() {
            ", ..."
        } else {
            ""
        },
    ))
}

/// Mount point and file system type of one `mountinfo` line.
fn mount_point_and_type(line: &str) -> Option<(&str, &str)> {
    // The type comes first after the separator that ends the optional fields.
    let (mount, filesystem) = line.split_once(" - ")?;
    // Fifth field: the mount point, with spaces and the like written as octal escapes.
    Some((mount.split(' ').nth(4)?, filesystem.split(' ').next()?))
}

/// Tries a TCP connection to `host:port` (the name is resolved) within `timeout`.
pub fn net_probe(host: &str, port: u16, timeout: Duration) -> Result<(), String> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no address for {host}"));
    }
    let mut last = String::new();
    for addr in addrs {
        match std::net::TcpStream::connect_timeout(&addr, timeout) {
            Ok(_) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("cannot connect: {last}"))
}

/// Host and port of an `http(s)` address.
pub fn url_target(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let default = match scheme {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let authority = rest.split('/').next()?;
    let (host, port) = match authority.strip_prefix('[') {
        Some(inner) => {
            let (h, after) = inner.split_once(']')?;
            (h, after.strip_prefix(':').and_then(|p| p.parse().ok()))
        }
        None => match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()),
            None => (authority, None),
        },
    };
    (!host.is_empty()).then(|| (host.to_string(), port.unwrap_or(default)))
}

/// `ruche sandbox-exec <command> [args]`: runs a command in the configured sandbox, with the
/// standard output of the command as Ruche's, and returns its exit code. To check by hand what a
/// job can and cannot do (files, network).
pub async fn exec(config: &Config, command: &[String]) -> Result<i32, String> {
    let Some((program, args)) = command.split_first() else {
        return Err("give the command to run".to_string());
    };
    let dir = config.core.data_dir.join(DIR_NAME);
    let _ = remove_tree(&dir);
    let dirs = SlotDirs::under(&dir);
    dirs.create()
        .map_err(|e| format!("cannot create the directories: {e}"))?;
    let env: HashMap<String, String> = std::env::vars().collect();
    let entries = sandbox::runner_entries(&config.runner.dir).map_err(|e| e.to_string())?;
    if config.sandbox.kind == SandboxKind::None {
        sandbox::prepare_plain_root(&config.runner.dir, &entries, &dirs.root)
            .map_err(|e| e.to_string())?;
    }
    // The Ruche program itself can be the command (the network probe): show it inside.
    let extra: Vec<PathBuf> = std::env::current_exe().into_iter().collect();
    let plan = sandbox::build(&sandbox::Spec {
        config: &config.sandbox,
        runner_dir: &config.runner.dir,
        runner_entries: &entries,
        // An absolute program name replaces the runner directory in the path.
        entrypoint: Path::new(program),
        args,
        slot: &dirs,
        user: crate::proc::user_ids(),
        extra_ro_binds: &extra,
    })
    .map_err(|e| e.to_string());
    let result = match plan {
        Ok(plan) => {
            let mut c = Command::new(&plan.program);
            c.args(&plan.args)
                .current_dir(&plan.cwd)
                .env_clear()
                .envs(sandbox::environment(&config.sandbox, &dirs, &env));
            c.as_std_mut().process_group(0);
            match c.status().await {
                Ok(st) => Ok(st.code().unwrap_or(1)),
                Err(e) => Err(format!("cannot start the sandbox program: {e}")),
            }
        }
        Err(e) => Err(e),
    };
    let _ = remove_tree(&dir);
    result
}

#[cfg(test)]
mod tests;
