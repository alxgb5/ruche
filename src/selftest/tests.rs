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
        persistent: false,
        data_dir: t.dir("data"),
        runner_dir: t.path().join("runner"),
        entrypoint: PathBuf::from("bin/Runner.Listener"),
        args: vec![],
        check_args: check.iter().map(|s| s.to_string()).collect(),
        api_url: None,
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
        recent_jobs: 0,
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
            dns_forward: None,
            ro_binds: vec![ro],
            ro_mounts: vec![],
            rw_binds: vec![],
            symlinks: vec![],
            path: Some("/usr/bin:/bin".to_string()),
            lang: None,
            pass_env: vec![],
            extra_env: vec![],
        },
        host_env: HashMap::new(),
        auto_update: None,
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

/// A stand-in for `pasta`: skips its options up to `--`, answers the network probes the way a
/// real host would (given as the three cases below) and runs everything else.
fn fake_pasta(internet: bool, loopback_refused: bool) -> String {
    format!(
        "#!/bin/bash\nwhile [ \"$1\" != \"--\" ]; do shift; done; shift\n\
         case \"$*\" in\n\
           *\"net-probe 127.0.0.1\"*) {loop_case} ;;\n\
           *\"net-probe \"*) {net_case} ;;\n\
         esac\nexec \"$@\"\n",
        loop_case = if loopback_refused {
            "echo \"cannot connect: Connection refused\" >&2; exit 1"
        } else {
            "exit 0"
        },
        net_case = if internet {
            "exit 0"
        } else {
            "echo \"cannot resolve: Temporary failure in name resolution\" >&2; exit 1"
        },
    )
}

fn pasta_settings(t: &TempDir, internet: bool, loopback_refused: bool) -> Settings {
    let bwrap = exe(t, "bin/bwrap", FAKE_BWRAP);
    let pasta = exe(t, "bin/pasta", &fake_pasta(internet, loopback_refused));
    let mut s = settings(t, RUNNER, bwrap, &["--version"]);
    s.sandbox.net = Some(SandboxNet::Pasta);
    s.sandbox.pasta_path = Some(pasta);
    s.api_url = Some("https://api.example.test".to_string());
    s
}

#[tokio::test]
async fn with_pasta_a_working_and_isolated_network_passes() {
    let t = TempDir::new();
    run(&pasta_settings(&t, true, true)).await.unwrap();
}

#[tokio::test]
async fn with_pasta_a_sandbox_without_network_is_refused_with_the_reason_and_the_fix() {
    let t = TempDir::new();
    let err = run(&pasta_settings(&t, false, true)).await.unwrap_err();
    assert!(
        err.contains("no working network") && err.contains("api.example.test:443"),
        "{err}"
    );
    assert!(
        err.contains("Temporary failure in name resolution"),
        "{err}"
    );
    assert!(
        err.contains("RUCHE_SANDBOX_RO_MOUNTS"),
        "the hint names the setting: {err}"
    );
}

fn persistent_pasta_settings(t: &TempDir, internet: bool, registration: &str) -> Settings {
    let mut s = pasta_settings(t, internet, true);
    s.persistent = true;
    s.api_url = None; // no web UI: no API address
    t.file("runner/.runner", registration);
    s
}

#[tokio::test]
async fn persistent_mode_without_ui_checks_the_host_of_the_registration() {
    let t = TempDir::new();
    // With a byte order mark, as the official configuration script writes it.
    let reg = "\u{feff}{\"agentName\":\"x\",\"gitHubUrl\":\"https://github.example.test/o/r\"}";
    run(&persistent_pasta_settings(&t, true, reg))
        .await
        .unwrap();
    let t = TempDir::new();
    let err = run(&persistent_pasta_settings(&t, false, reg))
        .await
        .unwrap_err();
    assert!(
        err.contains("no working network") && err.contains("github.example.test:443"),
        "a broken resolver is caught without the web UI: {err}"
    );
}

#[tokio::test]
async fn persistent_mode_with_pasta_refuses_a_registration_it_cannot_read() {
    for reg in [
        "not json",
        "{\"agentName\":\"x\"}",
        "{\"gitHubUrl\":\"ftp://x\"}",
    ] {
        let t = TempDir::new();
        let err = run(&persistent_pasta_settings(&t, true, reg))
            .await
            .unwrap_err();
        assert!(err.contains("cannot tell which GitHub"), "{reg}: {err}");
    }
}

#[test]
fn registered_url_is_read_from_the_registration_file() {
    assert_eq!(
        registered_url("{\"gitHubUrl\":\"https://github.com/o/r\",\"x\":1}").as_deref(),
        Some("https://github.com/o/r")
    );
    assert_eq!(registered_url("{}"), None);
    assert_eq!(registered_url("nope"), None);
}

#[tokio::test]
async fn with_pasta_a_reachable_host_loopback_is_refused() {
    let t = TempDir::new();
    let err = run(&pasta_settings(&t, true, false)).await.unwrap_err();
    assert!(
        err.contains("reach a service on the host loopback"),
        "{err}"
    );
}

#[tokio::test]
async fn the_network_is_not_checked_when_the_network_is_shared() {
    let t = TempDir::new();
    // `host` mode: the fake pasta would fail every probe, but it is not even started.
    let mut s = pasta_settings(&t, false, false);
    s.sandbox.net = Some(SandboxNet::Host);
    run(&s).await.unwrap();
}

#[test]
fn net_probe_connects_or_says_why_not() {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let host = std::net::Ipv4Addr::LOCALHOST.to_string();
    assert!(net_probe(&host, port, Duration::from_secs(2)).is_ok());
    drop(listener);
    assert!(
        net_probe(&host, port, Duration::from_secs(2))
            .unwrap_err()
            .contains("cannot connect")
    );
    assert!(
        net_probe("not a host name", 443, Duration::from_secs(2))
            .unwrap_err()
            .contains("cannot resolve")
    );
}

#[test]
fn url_targets() {
    assert_eq!(
        url_target("https://api.example.test"),
        Some(("api.example.test".into(), 443))
    );
    assert_eq!(
        url_target("https://api.example.test/api/v3"),
        Some(("api.example.test".into(), 443))
    );
    assert_eq!(
        url_target("http://host.test:8080/x"),
        Some(("host.test".into(), 8080))
    );
    assert_eq!(
        url_target("http://host.test"),
        Some(("host.test".into(), 80))
    );
    assert_eq!(
        url_target("https://[::1]:9000/p"),
        Some(("::1".into(), 9000))
    );
    assert_eq!(url_target("ftp://host.test"), None);
    assert_eq!(url_target("not a url"), None);
    assert_eq!(url_target("https:///path"), None);
}

// ---------------------------------------------------------------- a container that masks /proc

/// A mountinfo as Docker leaves it: the proc mount, and paths of it mounted over.
const DOCKER_MOUNTINFO: &str = "\
22 1 0:21 / / rw,relatime - overlay overlay rw\n\
23 22 0:5 / PROC rw,nosuid,nodev,noexec,relatime - proc proc rw\n\
24 23 0:5 /bus PROC/bus ro,nosuid,nodev,noexec,relatime - proc proc rw\n\
25 23 0:5 /sys PROC/sys ro,nosuid,nodev,noexec,relatime - proc proc rw\n\
26 23 0:6 /null PROC/kcore rw,nosuid - tmpfs tmpfs rw\n\
27 23 0:6 /null PROC/keys rw,nosuid - tmpfs tmpfs rw\n";

fn fake_proc(t: &TempDir, mountinfo: &str) -> PathBuf {
    let dir = t.dir("fakeproc");
    t.dir("fakeproc/self");
    let proc = dir.display().to_string();
    t.file("fakeproc/self/mountinfo", &mountinfo.replace("PROC", &proc));
    dir
}

#[test]
fn a_masked_proc_is_named_with_the_way_out() {
    let t = TempDir::new();
    let proc = fake_proc(&t, DOCKER_MOUNTINFO);
    let hint = proc_masking_hint(&proc).expect("masked");
    assert!(hint.contains("4 path(s)"), "{hint}");
    assert!(hint.contains("/kcore") && hint.contains("/bus"), "{hint}");
    assert!(hint.contains("systempaths=unconfined"), "{hint}");
    assert!(hint.contains("RUCHE_SANDBOX_NET=host"), "{hint}");
    assert!(hint.contains("MaskedPaths"), "{hint}");
    // A hint, not a diagnosis: the failure can have another reason.
    assert!(hint.contains("may be the cause"), "{hint}");
}

#[test]
fn nothing_is_said_when_nothing_is_mounted_over_proc() {
    let t = TempDir::new();
    // Only the proc mount itself, and a mount that merely looks alike.
    let proc = fake_proc(
        &t,
        "22 1 0:21 / / rw - overlay overlay rw\n23 22 0:5 / PROC rw - proc proc rw\n24 22 0:6 / PROC2/other rw - tmpfs t rw\n",
    );
    assert!(proc_masking_hint(&proc).is_none());
}

/// What an ordinary systemd host mounts under proc: an automount point and `binfmt_misc` on it.
const HOST_MOUNTINFO: &str = "\
23 22 0:5 / PROC rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw\n\
31 23 0:28 / PROC/sys/fs/binfmt_misc rw,relatime shared:14 - autofs systemd-1 rw,direct\n\
97 31 0:42 / PROC/sys/fs/binfmt_misc rw,nosuid,nodev,noexec,relatime shared:50 - binfmt_misc binfmt_misc rw\n";

#[test]
fn the_mounts_of_an_ordinary_host_are_not_masking() {
    let t = TempDir::new();
    let proc = fake_proc(&t, HOST_MOUNTINFO);
    assert!(proc_masking_hint(&proc).is_none());
}

#[test]
fn only_the_mounts_of_the_runtime_are_counted() {
    let t = TempDir::new();
    let proc = fake_proc(&t, &format!("{HOST_MOUNTINFO}{DOCKER_MOUNTINFO}"));
    let hint = proc_masking_hint(&proc).expect("masked");
    assert!(hint.contains("4 path(s)"), "{hint}");
    assert!(!hint.contains("binfmt_misc"), "{hint}");
}

#[test]
fn an_unreadable_mountinfo_says_nothing() {
    let t = TempDir::new();
    assert!(proc_masking_hint(&t.path().join("no-such-proc")).is_none());
    let proc = t.dir("empty-proc");
    assert!(proc_masking_hint(&proc).is_none());
}

#[tokio::test]
async fn a_long_failure_keeps_its_end_where_the_reason_is() {
    let t = TempDir::new();
    let bwrap = exe(&t, "fake-bwrap", FAKE_BWRAP);
    // Many warnings first, the reason last: as pasta and bwrap do in a container.
    let script = "#!/bin/sh\nfor i in $(seq 1 40); do echo \"warning number $i: something harmless\" >&2; done\necho 'THE REASON: open /proc/2/ns/ns failed' >&2\nexit 1\n";
    let s = settings(&t, script, bwrap, &["--version"]);
    let e = run(&s).await.unwrap_err();
    assert!(e.contains("THE REASON: open /proc/2/ns/ns failed"), "{e}");
    assert!(e.contains("..."), "cut at the start, and said: {e}");
    assert!(!e.contains("warning number 1:"), "{e}");
}

#[test]
fn a_short_output_is_not_cut() {
    assert_eq!(last_chars("abc", 10), "abc");
    assert_eq!(last_chars("abcdef", 3), "...def");
    // Characters, not bytes.
    assert_eq!(last_chars("ééééé", 2), "...éé");
}

// ---------------------------------------------------------------- `ruche sandbox-exec`

/// A configuration without sandbox, as `sandbox-exec` receives it.
fn plain_config(t: &TempDir) -> crate::config::Config {
    use crate::config::vars;
    t.file("runner/run.sh", "");
    t.file("runner/.runner", "{}");
    let env: HashMap<String, String> = [
        (vars::DATA_DIR, t.dir("data").display().to_string()),
        (vars::MODE, "persistent".to_string()),
        (vars::LOG_LEVEL, "info".to_string()),
        (vars::SHUTDOWN_GRACE_SECS, "3".to_string()),
        (vars::RESTART_BACKOFF_MIN_SECS, "1".to_string()),
        (vars::RESTART_BACKOFF_MAX_SECS, "2".to_string()),
        (vars::RUNNER_DIR, t.dir("runner").display().to_string()),
        (vars::RUNNER_ENTRYPOINT, "run.sh".to_string()),
        (vars::SANDBOX, "none".to_string()),
        (vars::SANDBOX_PATH, "/usr/bin:/bin".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    crate::config::Config::load(&env).unwrap().config
}

fn shell(script: &str) -> Vec<String> {
    ["/bin/sh", "-c", script]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[tokio::test]
async fn sandbox_exec_gives_back_the_exit_code_and_removes_its_directories() {
    let t = TempDir::new();
    let config = plain_config(&t);
    assert_eq!(exec(&config, &shell("exit 0")).await, Ok(0));
    assert_eq!(exec(&config, &shell(": > made-here; exit 7")).await, Ok(7));
    assert!(!config.core.data_dir.join(DIR_NAME).exists());
}

#[tokio::test]
async fn sandbox_exec_builds_the_environment_from_scratch() {
    let t = TempDir::new();
    let config = plain_config(&t);
    // Cargo sets this variable for the tests: a job must not see it, and its home is its own.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let script =
        "test -z \"$CARGO_MANIFEST_DIR\" && case \"$HOME\" in *selftest*) ;; *) exit 3 ;; esac";
    assert_eq!(exec(&config, &shell(script)).await, Ok(0));
}

#[tokio::test]
async fn sandbox_exec_says_what_is_wrong_with_the_command() {
    let t = TempDir::new();
    let config = plain_config(&t);
    assert!(
        exec(&config, &[])
            .await
            .unwrap_err()
            .contains("give the command")
    );
    let missing = t.path().join("no-such-program").display().to_string();
    let e = exec(&config, &[missing]).await.unwrap_err();
    assert!(e.contains("cannot start"), "{e}");
    assert!(!config.core.data_dir.join(DIR_NAME).exists());
}
