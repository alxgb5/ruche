use super::*;
use crate::config::{Sandbox, SandboxNet};
use crate::testutil::TempDir;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

/// A stand-in for `bwrap`: skips its own options up to `--chdir <dir>` and runs the rest. It
/// stands for a sandbox that starts; the check is about what Ruche asks of it.
const FAKE_BWRAP: &str =
    "#!/bin/bash\nwhile [ \"$1\" != \"--chdir\" ]; do shift; done; shift 2; exec \"$@\"\n";

fn exe(t: &TempDir, name: &str, body: &str) -> PathBuf {
    let p = t.file(name, body);
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn settings(t: &TempDir, runner_script: &str, bwrap: PathBuf, check: &[&str]) -> Settings {
    exe(t, "runner/bin/Runner.Listener", runner_script);
    let ro = t.dir("ro");
    Settings {
        data_dir: t.dir("data"),
        runner_dir: t.path().join("runner"),
        entrypoint: PathBuf::from("bin/Runner.Listener"),
        args: vec![],
        check_args: check.iter().map(|s| s.to_string()).collect(),
        name_prefix: "x-".to_string(),
        labels: vec![],
        group_id: 1,
        idle: 0,
        max_jobs: 1,
        poll_interval: Duration::from_secs(1),
        grace: Duration::from_millis(1500),
        backoff_min: Duration::from_secs(1),
        backoff_max: Duration::from_secs(2),
        http_timeout: Duration::from_secs(1),
        log_lines: 0,
        limits: proc::Limits::default(),
        worker_name: None,
        proc_dir: None,
        ram: None,
        watchdog_interval: None,
        pause_max: None,
        job_max: None,
        sandbox: Sandbox {
            kind: SandboxKind::Bwrap,
            bwrap_path: Some(bwrap),
            net: Some(SandboxNet::Host),
            pasta_path: None,
            ro_binds: vec![ro],
            rw_binds: vec![],
            symlinks: vec![],
            path: Some("/usr/bin:/bin".to_string()),
            lang: None,
            pass_env: vec![],
            extra_env: vec![],
        },
        host_env: HashMap::new(),
    }
}

const RUNNER: &str = "#!/bin/bash\nif [ \"$1\" = \"--version\" ]; then echo 1.2.3; exit 0; fi\necho \"unexpected argument\" >&2; exit 4\n";

#[tokio::test]
async fn a_sandbox_that_runs_the_check_command_passes_and_leaves_nothing_behind() {
    let t = TempDir::new();
    let bwrap = exe(&t, "bin/bwrap", FAKE_BWRAP);
    let s = settings(&t, RUNNER, bwrap, &["--version"]);
    run(&s).await.unwrap();
    assert!(
        !s.data_dir.join(DIR_NAME).exists(),
        "the throwaway slot is removed"
    );
}

#[tokio::test]
async fn a_check_command_that_fails_is_reported_with_its_output() {
    let t = TempDir::new();
    let bwrap = exe(&t, "bin/bwrap", FAKE_BWRAP);
    let s = settings(&t, RUNNER, bwrap, &["--bogus"]);
    let err = run(&s).await.unwrap_err();
    assert!(
        err.contains("exit code 4") && err.contains("unexpected argument"),
        "{err}"
    );
    assert!(!s.data_dir.join(DIR_NAME).exists());
}

#[tokio::test]
async fn a_sandbox_program_that_cannot_start_is_reported() {
    let t = TempDir::new();
    let s = settings(&t, RUNNER, t.path().join("no-such-bwrap"), &["--version"]);
    let err = run(&s).await.unwrap_err();
    assert!(err.contains("cannot start the sandbox program"), "{err}");
}

#[tokio::test]
async fn a_sandbox_that_refuses_to_start_is_reported_with_its_message() {
    let t = TempDir::new();
    let bwrap = exe(
        &t,
        "bin/bwrap",
        "#!/bin/bash\necho \"bwrap: No permissions to create a new namespace\" >&2\nexit 1\n",
    );
    let s = settings(&t, RUNNER, bwrap, &["--version"]);
    let err = run(&s).await.unwrap_err();
    assert!(
        err.contains("No permissions to create a new namespace"),
        "{err}"
    );
}

#[tokio::test]
async fn a_command_that_hangs_is_stopped_after_the_time_limit() {
    let t = TempDir::new();
    let bwrap = exe(&t, "bin/bwrap", FAKE_BWRAP);
    let mut s = settings(&t, "#!/bin/bash\nsleep 30\n", bwrap, &["--version"]);
    s.grace = Duration::from_millis(300);
    let started = std::time::Instant::now();
    let err = run(&s).await.unwrap_err();
    assert!(err.contains("did not finish"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn without_a_sandbox_there_is_nothing_to_test_and_without_check_arguments_it_is_an_error() {
    let t = TempDir::new();
    let bwrap = exe(&t, "bin/bwrap", FAKE_BWRAP);
    let mut s = settings(&t, RUNNER, bwrap.clone(), &["--version"]);
    s.sandbox.kind = SandboxKind::None;
    run(&s).await.unwrap();
    let s = settings(&t, RUNNER, bwrap, &[]);
    assert!(
        run(&s)
            .await
            .unwrap_err()
            .contains("RUCHE_RUNNER_CHECK_ARGS")
    );
}
