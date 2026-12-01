//! Start-up self-test of the sandbox, and `sandbox-exec`: run a command in the configured sandbox.
//!
//! The self-test runs the runner's check command (`RUCHE_RUNNER_CHECK_ARGS`, `--version` for the
//! official listener) in a throwaway slot, exactly the way a real runner is started. If the
//! sandbox cannot be created (no user namespaces, wrong `bwrap` or `pasta` path, a mount that
//! does not exist) or the runner cannot run in it, Ruche refuses to start and says why.

use crate::config::{Config, SandboxKind};
use crate::proc::{self, Signal};
use crate::runners::{Settings, remove_tree};
use crate::sandbox::{self, SlotDirs};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;

/// Directory of the throwaway slot inside the data directory (fixed internal name).
const DIR_NAME: &str = "selftest";
/// Longest part of the command's error output put in a message.
const OUTPUT_MAX_CHARS: usize = 400;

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
    let result = run_in(
        &s.sandbox,
        &s.runner_dir,
        &s.entrypoint,
        &s.check_args,
        &dirs,
        &s.host_env,
        s.grace,
    )
    .await;
    let _ = remove_tree(&dir);
    result.map(|_| ())
}

/// Runs a command in the sandbox and returns what it printed on its error output.
async fn run_in(
    sandbox_cfg: &crate::config::Sandbox,
    runner_dir: &Path,
    entrypoint: &Path,
    args: &[String],
    dirs: &SlotDirs,
    host_env: &std::collections::HashMap<String, String>,
    limit: std::time::Duration,
) -> Result<String, String> {
    let entries = sandbox::runner_entries(runner_dir).map_err(|e| e.to_string())?;
    let plan = sandbox::build(&sandbox::Spec {
        config: sandbox_cfg,
        runner_dir,
        runner_entries: &entries,
        entrypoint,
        args,
        slot: dirs,
    })
    .map_err(|e| e.to_string())?;
    let mut command = Command::new(&plan.program);
    command
        .args(&plan.args)
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(sandbox::environment(sandbox_cfg, dirs, host_env))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.as_std_mut().process_group(0);
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start the sandbox program: {e}"))?;
    let pid = child.id();
    match tokio::time::timeout(limit, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let stderr: String = String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(OUTPUT_MAX_CHARS)
                .collect();
            if out.status.success() {
                Ok(stderr)
            } else {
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
                limit.as_secs()
            ))
        }
    }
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
    let env: std::collections::HashMap<String, String> = std::env::vars().collect();
    let entries = sandbox::runner_entries(&config.runner.dir).map_err(|e| e.to_string())?;
    if config.sandbox.kind == SandboxKind::None {
        sandbox::prepare_plain_root(&config.runner.dir, &entries, &dirs.root)
            .map_err(|e| e.to_string())?;
    }
    let plan = sandbox::build(&sandbox::Spec {
        config: &config.sandbox,
        runner_dir: &config.runner.dir,
        runner_entries: &entries,
        // An absolute program name replaces the runner directory in the path.
        entrypoint: Path::new(program),
        args,
        slot: &dirs,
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
