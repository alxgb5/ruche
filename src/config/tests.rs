use super::*;
use crate::testutil::TempDir;
use std::os::unix::fs::{PermissionsExt, symlink};

type Env = HashMap<String, String>;

fn set(env: &mut Env, k: &str, v: impl Into<String>) {
    env.insert(k.to_string(), v.into());
}

/// Smallest valid configuration: persistent mode, no sandbox, no UI.
fn base(t: &TempDir) -> Env {
    let mut e = Env::new();
    let data = t.dir("data");
    let runner = t.dir("runner");
    t.file("runner/run.sh", "");
    t.file("runner/.runner", "{}");
    set(&mut e, vars::DATA_DIR, data.to_str().unwrap());
    set(&mut e, vars::MODE, "persistent");
    set(&mut e, vars::LOG_LEVEL, "info");
    set(&mut e, vars::SHUTDOWN_GRACE_SECS, "30");
    set(&mut e, vars::RESTART_BACKOFF_MIN_SECS, "2");
    set(&mut e, vars::RESTART_BACKOFF_MAX_SECS, "300");
    set(&mut e, vars::RUNNER_DIR, runner.to_str().unwrap());
    set(&mut e, vars::RUNNER_ENTRYPOINT, "run.sh");
    set(&mut e, vars::SANDBOX, "none");
    e
}

fn with_ui(t: &TempDir, e: &mut Env) {
    set(e, vars::BIND_ADDR, "127.0.0.1:0");
    set(e, vars::UI_PASSWORD, "pw-for-tests");
    set(e, vars::UI_SESSION_TTL_SECS, "3600");
    set(e, vars::UI_LOGIN_MAX_FAILURES, "5");
    set(e, vars::UI_LOGIN_LOCK_SECS, "60");
    set(e, vars::UI_SSE_KEEPALIVE_SECS, "15");
    set(e, vars::UI_SSE_MAX_STREAMS, "8");
    set(e, vars::LOG_BUFFER_LINES, "200");
    set(e, vars::GITHUB_API_URL, "https://api.example.test");
    set(e, vars::GITHUB_API_VERSION, "2022-11-28");
    set(e, vars::GITHUB_AUTH, "token");
    set(e, vars::GITHUB_TOKEN, "tok-for-tests");
    set(e, vars::GITHUB_HTTP_TIMEOUT_SECS, "20");
    set(e, vars::GITHUB_REPO_LIST_TTL_SECS, "300");
    let _ = t;
}

fn with_bwrap(t: &TempDir, e: &mut Env) {
    let bwrap = t.file("bin/bwrap", "");
    let ro = t.dir("ro");
    set(e, vars::SANDBOX, "bwrap");
    set(e, vars::BWRAP_PATH, bwrap.to_str().unwrap());
    set(e, vars::SANDBOX_NET, "host");
    set(e, vars::SANDBOX_RO_BINDS, ro.to_str().unwrap());
    set(e, vars::SANDBOX_PATH, ro.to_str().unwrap());
    set(e, vars::RUNNER_CHECK_ARGS, "--version");
}

fn vars_in(errors: &[ConfigError]) -> Vec<&str> {
    errors.iter().map(|e| e.var.as_str()).collect()
}

#[test]
fn persistent_mode_needs_a_runner_configured_by_hand() {
    let t = TempDir::new();
    let e = base(&t);
    std::fs::remove_file(t.path().join("runner/.runner")).unwrap();
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(vars_in(&errors), vec![vars::RUNNER_DIR]);
    assert!(
        errors[0].to_string().contains("already configured"),
        "{}",
        errors[0]
    );
}

#[test]
fn jit_mode_does_not_need_a_registration_file() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    std::fs::remove_file(t.path().join("runner/.runner")).unwrap();
    set(&mut e, vars::MODE, "jit");
    set(&mut e, vars::RUNNER_NAME_PREFIX, "test-");
    set(&mut e, vars::RUNNER_LABELS, "a");
    set(&mut e, vars::GITHUB_RUNNER_GROUP_ID, "1");
    set(&mut e, vars::POLL_INTERVAL_SECS, "10");
    set(&mut e, vars::IDLE_RUNNERS, "0");
    set(&mut e, vars::MAX_CONCURRENT_JOBS, "2");
    assert!(Config::load(&e).is_ok());
}

#[test]
fn minimal_valid_config_loads() {
    let t = TempDir::new();
    let loaded = Config::load(&base(&t)).unwrap();
    assert_eq!(loaded.config.core.mode, Mode::Persistent);
    assert!(loaded.config.ui.is_none());
    assert_eq!(loaded.config.core.backoff_max, Duration::from_secs(300));
}

#[test]
fn empty_environment_lists_every_always_required_variable() {
    let errors = Config::load(&Env::new()).unwrap_err();
    let v = vars_in(&errors);
    for name in [
        vars::DATA_DIR,
        vars::MODE,
        vars::LOG_LEVEL,
        vars::SHUTDOWN_GRACE_SECS,
        vars::RESTART_BACKOFF_MIN_SECS,
        vars::RESTART_BACKOFF_MAX_SECS,
        vars::RUNNER_DIR,
        vars::RUNNER_ENTRYPOINT,
        vars::SANDBOX,
    ] {
        assert!(v.contains(&name), "{name} should be reported");
    }
}

#[test]
fn error_message_names_the_variable() {
    let t = TempDir::new();
    let mut e = base(&t);
    e.remove(vars::LOG_LEVEL);
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].to_string().starts_with(vars::LOG_LEVEL));
}

#[test]
fn empty_value_counts_as_unset() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::LOG_LEVEL, "   ");
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(vars_in(&errors), vec![vars::LOG_LEVEL]);
}

#[test]
fn unknown_variable_is_refused_but_test_variables_are_ignored() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, "RUCHE_MODEE", "jit");
    set(&mut e, "RUCHE_TEST_GITHUB_REPO", "owner/name");
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(vars_in(&errors), vec!["RUCHE_MODEE"]);
}

#[test]
fn invalid_values_are_reported_without_echoing_them() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::SHUTDOWN_GRACE_SECS, "soon-secret-looking");
    set(&mut e, vars::MODE, "weird-value");
    let errors = Config::load(&e).unwrap_err();
    let text: String = errors.iter().map(|e| e.to_string()).collect();
    assert!(!text.contains("soon-secret-looking"));
    assert!(!text.contains("weird-value"));
    assert!(vars_in(&errors).contains(&vars::SHUTDOWN_GRACE_SECS));
    assert!(vars_in(&errors).contains(&vars::MODE));
}

#[test]
fn backoff_min_must_not_exceed_max() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::RESTART_BACKOFF_MIN_SECS, "500");
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(vars_in(&errors), vec![vars::RESTART_BACKOFF_MIN_SECS]);
}

#[test]
fn entrypoint_cannot_escape_the_runner_dir() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::RUNNER_ENTRYPOINT, "../data/x");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_ENTRYPOINT]
    );
    set(&mut e, vars::RUNNER_ENTRYPOINT, "missing.sh");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_ENTRYPOINT]
    );
}

#[test]
fn jit_mode_requires_its_variables() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::MODE, "jit");
    let v = vars_in(&Config::load(&e).unwrap_err())
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    for name in [
        vars::RUNNER_NAME_PREFIX,
        vars::RUNNER_LABELS,
        vars::GITHUB_API_URL,
        vars::GITHUB_API_VERSION,
        vars::GITHUB_AUTH,
        vars::GITHUB_HTTP_TIMEOUT_SECS,
        vars::GITHUB_REPO_LIST_TTL_SECS,
        vars::GITHUB_RUNNER_GROUP_ID,
        vars::POLL_INTERVAL_SECS,
        vars::IDLE_RUNNERS,
        vars::MAX_CONCURRENT_JOBS,
    ] {
        assert!(
            v.iter().any(|x| x == name),
            "{name} should be required in jit mode"
        );
    }
}

#[test]
fn idle_runners_zero_is_allowed_in_jit_mode() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    set(&mut e, vars::MODE, "jit");
    set(&mut e, vars::RUNNER_NAME_PREFIX, "test-");
    set(&mut e, vars::RUNNER_LABELS, "a,b");
    set(&mut e, vars::GITHUB_RUNNER_GROUP_ID, "1");
    set(&mut e, vars::POLL_INTERVAL_SECS, "10");
    set(&mut e, vars::IDLE_RUNNERS, "0");
    set(&mut e, vars::MAX_CONCURRENT_JOBS, "2");
    let c = Config::load(&e).unwrap().config;
    assert_eq!(c.github.idle_runners, Some(0));
    assert_eq!(c.runner.labels, vec!["a", "b"]);
}

#[test]
fn the_number_of_jobs_can_be_left_without_a_limit() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    set(&mut e, vars::MODE, "jit");
    set(&mut e, vars::RUNNER_NAME_PREFIX, "test-");
    set(&mut e, vars::RUNNER_LABELS, "a");
    set(&mut e, vars::GITHUB_RUNNER_GROUP_ID, "1");
    set(&mut e, vars::POLL_INTERVAL_SECS, "10");
    set(&mut e, vars::IDLE_RUNNERS, "1");
    set(&mut e, vars::MAX_CONCURRENT_JOBS, "unlimited");
    let c = Config::load(&e).unwrap().config;
    assert_eq!(c.github.max_concurrent_jobs, Some(NO_LIMIT));
    // Zero would read as "no job at all": it is refused, and the message names the word.
    set(&mut e, vars::MAX_CONCURRENT_JOBS, "0");
    let errors = format!("{:?}", Config::load(&e).unwrap_err());
    assert!(
        errors.contains("a number of at least 1, or unlimited"),
        "{errors}"
    );
}

#[test]
fn bwrap_requires_its_variables() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::SANDBOX, "bwrap");
    let v = vars_in(&Config::load(&e).unwrap_err())
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    for name in [
        vars::BWRAP_PATH,
        vars::SANDBOX_NET,
        vars::SANDBOX_RO_BINDS,
        vars::SANDBOX_PATH,
        vars::RUNNER_CHECK_ARGS,
    ] {
        assert!(
            v.iter().any(|x| x == name),
            "{name} should be required with bwrap"
        );
    }
}

#[test]
fn pasta_network_requires_the_pasta_path() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    set(&mut e, vars::SANDBOX_NET, "pasta");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::PASTA_PATH]
    );
    let pasta = t.file("bin/pasta", "");
    set(&mut e, vars::PASTA_PATH, pasta.to_str().unwrap());
    assert_eq!(
        Config::load(&e).unwrap().config.sandbox.net,
        Some(SandboxNet::Pasta)
    );
}

#[test]
fn ram_thresholds_come_in_pairs_and_are_ordered() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::RAM_LOW_MB, "1200");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RAM_HIGH_MB]
    );
    set(&mut e, vars::RAM_HIGH_MB, "1000");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RAM_HIGH_MB]
    );
    set(&mut e, vars::RAM_HIGH_MB, "2000");
    // Watchdog on: worker name and interval become required.
    let v = vars_in(&Config::load(&e).unwrap_err())
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    assert!(v.iter().any(|x| x == vars::RUNNER_WORKER_NAME));
    assert!(v.iter().any(|x| x == vars::WATCHDOG_INTERVAL_SECS));
    assert!(vars_in(&Config::load(&e).unwrap_err()).contains(&vars::PROC_DIR));
    set(&mut e, vars::RUNNER_WORKER_NAME, "Worker");
    set(&mut e, vars::WATCHDOG_INTERVAL_SECS, "5");
    set(&mut e, vars::PROC_DIR, t.dir("fake-proc").to_str().unwrap());
    let c = Config::load(&e).unwrap().config;
    assert_eq!(
        c.limits.ram,
        Some(RamThresholds {
            low_mb: 1200,
            high_mb: 2000
        })
    );
}

#[test]
fn worker_name_is_limited_to_the_process_name_length() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(
        &mut e,
        vars::RUNNER_WORKER_NAME,
        "a-name-longer-than-fifteen",
    );
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_WORKER_NAME]
    );
}

#[test]
fn cpu_cores_nice_and_io_priority_parse() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::CPU_CORES, "3,0-1,1");
    set(&mut e, vars::NICE, "19");
    set(&mut e, vars::IO_PRIORITY, "best-effort:5");
    let l = Config::load(&e).unwrap().config.limits;
    assert_eq!(l.cpu_cores, Some(vec![0, 1, 3]));
    assert_eq!(l.nice, Some(19));
    assert_eq!(l.io_priority, Some(IoPriority::BestEffort(5)));
    set(&mut e, vars::NICE, "40");
    set(&mut e, vars::CPU_CORES, "a");
    set(&mut e, vars::IO_PRIORITY, "fast");
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(errors.len(), 3);
}

#[test]
fn ui_requires_its_variables_and_a_loopback_address() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::BIND_ADDR, "127.0.0.1:0");
    let v = vars_in(&Config::load(&e).unwrap_err())
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    for name in [
        vars::PASSWORD_HASH_ITERATIONS,
        vars::UI_SESSION_TTL_SECS,
        vars::UI_LOGIN_MAX_FAILURES,
        vars::UI_LOGIN_LOCK_SECS,
        vars::UI_SSE_KEEPALIVE_SECS,
        vars::UI_SSE_MAX_STREAMS,
        vars::LOG_BUFFER_LINES,
        vars::GITHUB_API_URL,
        vars::GITHUB_AUTH,
    ] {
        assert!(
            v.iter().any(|x| x == name),
            "{name} should be required with the UI"
        );
    }
    let mut e = base(&t);
    with_ui(&t, &mut e);
    assert!(Config::load(&e).unwrap().config.ui.is_some());
    set(&mut e, vars::BIND_ADDR, "0.0.0.0:0");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::BIND_ADDR]
    );
    set(&mut e, vars::UI_ALLOW_NON_LOOPBACK, "true");
    assert!(Config::load(&e).is_ok());
}

#[test]
fn secret_file_is_read_and_must_be_private() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    e.remove(vars::UI_PASSWORD);
    let f = t.file("pw", "from-file\n");
    set(&mut e, vars::UI_PASSWORD_FILE, f.to_str().unwrap());
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::UI_PASSWORD_FILE]
    );
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    let c = Config::load(&e).unwrap().config;
    assert_eq!(c.ui.unwrap().password.unwrap().expose(), "from-file");
}

#[test]
fn secret_given_twice_is_refused() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let f = t.file("pw", "x\n");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    set(&mut e, vars::UI_PASSWORD_FILE, f.to_str().unwrap());
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::UI_PASSWORD]
    );
}

#[test]
fn env_file_is_merged_and_process_environment_wins() {
    let t = TempDir::new();
    let mut e = base(&t);
    e.remove(vars::LOG_LEVEL);
    e.remove(vars::SHUTDOWN_GRACE_SECS);
    let f = t.file(
        "ruche.env",
        "RUCHE_LOG_LEVEL=debug\nRUCHE_SHUTDOWN_GRACE_SECS=7\n",
    );
    set(&mut e, vars::ENV_FILE, f.to_str().unwrap());
    set(&mut e, vars::SHUTDOWN_GRACE_SECS, "9");
    let c = Config::load(&e).unwrap().config;
    assert_eq!(c.core.log_level, Level::Debug);
    assert_eq!(c.core.shutdown_grace, Duration::from_secs(9));
}

#[test]
fn env_file_problems_are_reported_without_content() {
    let t = TempDir::new();
    let mut e = base(&t);
    let f = t.file(
        "bad.env",
        "RUCHE_LOG_LEVEL=info\nnot a line with a secret\nOTHER=1\nRUCHE_NOPE=1\nRUCHE_ENV_FILE=x\n",
    );
    set(&mut e, vars::ENV_FILE, f.to_str().unwrap());
    let errors = Config::load(&e).unwrap_err();
    let text: String = errors.iter().map(|e| e.to_string()).collect();
    assert!(!text.contains("with a secret"));
    assert!(vars_in(&errors).contains(&vars::ENV_FILE));
}

#[test]
fn env_file_with_a_secret_must_be_private() {
    let t = TempDir::new();
    let mut e = base(&t);
    let f = t.file("ruche.env", "RUCHE_GITHUB_TOKEN=abc\n");
    set(&mut e, vars::ENV_FILE, f.to_str().unwrap());
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::ENV_FILE]
    );
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Config::load(&e).is_ok());
}

#[test]
fn writable_bind_cannot_cover_runner_data_env_file_or_secret_file() {
    let t = TempDir::new();
    let runner = t.path().join("runner");
    let data = t.path().join("data");
    let secret = t.file("secrets/token", "t\n");
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    let env_file = t.file("conf/ruche.env", "");
    let harmless = t.dir("scratch");

    let cases: Vec<(PathBuf, &str)> = vec![
        (runner.clone(), "runner dir itself"),
        (runner.join("bin"), "inside the runner dir"),
        (t.path().to_path_buf(), "parent of everything"),
        (data.clone(), "data dir itself"),
        (data.join("slots"), "inside the data dir"),
        (
            secret.parent().unwrap().to_path_buf(),
            "parent of the secret file",
        ),
        (secret.clone(), "the secret file"),
        (env_file.clone(), "the env file"),
    ];
    for (bind, label) in cases {
        let mut e = base(&t);
        with_bwrap(&t, &mut e);
        set(&mut e, vars::ENV_FILE, env_file.to_str().unwrap());
        set(&mut e, vars::GITHUB_API_URL, "https://api.example.test");
        set(&mut e, vars::GITHUB_API_VERSION, "2022-11-28");
        set(&mut e, vars::GITHUB_HTTP_TIMEOUT_SECS, "20");
        set(&mut e, vars::GITHUB_REPO_LIST_TTL_SECS, "300");
        e.remove(vars::GITHUB_TOKEN);
        set(&mut e, vars::GITHUB_TOKEN_FILE, secret.to_str().unwrap());
        set(&mut e, vars::SANDBOX_RW_BINDS, bind.to_str().unwrap());
        let errors = Config::load(&e).unwrap_err();
        assert!(
            vars_in(&errors).contains(&vars::SANDBOX_RW_BINDS),
            "{label} must be refused: {errors:?}"
        );
    }

    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    set(&mut e, vars::SANDBOX_RW_BINDS, harmless.to_str().unwrap());
    assert!(Config::load(&e).is_ok());
}

/// A configuration with a token file, an env file and a UI password file, for the overlap checks.
struct Protected {
    secret: PathBuf,
    password: PathBuf,
    env_file: PathBuf,
}

fn with_protected_files(t: &TempDir, e: &mut Env) -> Protected {
    use std::fs::{Permissions, set_permissions};
    with_ui(t, e);
    let secret = t.file("secrets/token", "t\n");
    let password = t.file("secrets/password", "p\n");
    let env_file = t.file("conf/ruche.env", "");
    for f in [&secret, &password, &env_file] {
        set_permissions(f, Permissions::from_mode(0o600)).unwrap();
    }
    e.remove(vars::GITHUB_TOKEN);
    e.remove(vars::UI_PASSWORD);
    set(e, vars::GITHUB_TOKEN_FILE, secret.to_str().unwrap());
    set(e, vars::UI_PASSWORD_FILE, password.to_str().unwrap());
    set(e, vars::ENV_FILE, env_file.to_str().unwrap());
    Protected {
        secret,
        password,
        env_file,
    }
}

#[test]
fn read_only_bind_cannot_expose_the_data_env_file_or_secret_files() {
    let t = TempDir::new();
    let data = t.path().join("data");
    t.dir("data/slots");
    let harmless = t.dir("toolchain");
    let mut probe = base(&t);
    let p = with_protected_files(&t, &mut probe);
    let cases: Vec<(PathBuf, &str, &str)> = vec![
        // (entry, what it is, variable that must be named)
        (
            t.path().to_path_buf(),
            "an ancestor of everything",
            vars::DATA_DIR,
        ),
        (
            p.secret.parent().unwrap().to_path_buf(),
            "the folder of the token file",
            vars::GITHUB_TOKEN_FILE,
        ),
        (
            p.secret.clone(),
            "the token file itself",
            vars::GITHUB_TOKEN_FILE,
        ),
        (
            p.password.clone(),
            "the UI password file itself",
            vars::UI_PASSWORD_FILE,
        ),
        (p.env_file.clone(), "the env file itself", vars::ENV_FILE),
        (data.clone(), "the data dir itself", vars::DATA_DIR),
        (
            data.join("slots"),
            "a descendant of the data dir",
            vars::DATA_DIR,
        ),
    ];
    for (entry, label, named) in cases {
        for var in [vars::SANDBOX_RO_BINDS, vars::SANDBOX_RO_MOUNTS] {
            let mut e = base(&t);
            with_bwrap(&t, &mut e);
            with_protected_files(&t, &mut e);
            let value = if var == vars::SANDBOX_RO_MOUNTS {
                format!("{}:/inside", entry.display())
            } else {
                entry.display().to_string()
            };
            set(&mut e, var, value);
            let errors = Config::load(&e).unwrap_err();
            let hit = errors.iter().find(|x| x.var == var);
            let hit = hit.unwrap_or_else(|| panic!("{label} must be refused in {var}: {errors:?}"));
            assert!(
                hit.to_string().contains(named),
                "{label}: the message must name {named}: {hit}"
            );
        }
    }
    // An unrelated path is accepted, and so is the runner directory (the read-only template).
    for entry in [harmless.clone(), t.path().join("runner")] {
        let mut e = base(&t);
        with_bwrap(&t, &mut e);
        with_protected_files(&t, &mut e);
        set(&mut e, vars::SANDBOX_RO_BINDS, entry.to_str().unwrap());
        set(
            &mut e,
            vars::SANDBOX_RO_MOUNTS,
            format!("{}:/inside", entry.display()),
        );
        assert!(
            Config::load(&e).is_ok(),
            "{}: {:?}",
            entry.display(),
            Config::load(&e).err()
        );
    }
    // The inside path of a mount is not a host path: only the host side is checked.
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    with_protected_files(&t, &mut e);
    set(
        &mut e,
        vars::SANDBOX_RO_MOUNTS,
        format!("{}:{}", harmless.display(), p.secret.display()),
    );
    assert!(Config::load(&e).is_ok());
}

#[test]
fn the_log_file_cannot_be_exposed_by_a_bind_either() {
    let t = TempDir::new();
    let log = t.file("logs/ruche.log", "");
    let other = t.dir("toolchain");
    for (var, entry, refused) in [
        (vars::SANDBOX_RO_BINDS, log.clone(), true),
        (
            vars::SANDBOX_RO_BINDS,
            log.parent().unwrap().to_path_buf(),
            true,
        ),
        (vars::SANDBOX_RW_BINDS, log.clone(), true),
        (
            vars::SANDBOX_RW_BINDS,
            log.parent().unwrap().to_path_buf(),
            true,
        ),
        (vars::SANDBOX_RO_BINDS, other.clone(), false),
    ] {
        let mut e = base(&t);
        with_bwrap(&t, &mut e);
        set(&mut e, vars::LOG_FILE, log.to_str().unwrap());
        set(&mut e, var, entry.to_str().unwrap());
        let result = Config::load(&e);
        if refused {
            let errors = result.unwrap_err();
            let hit = errors.iter().find(|x| x.var == var).expect("refused");
            assert!(hit.to_string().contains(vars::LOG_FILE), "{hit}");
        } else {
            assert!(result.is_ok(), "{:?}", result.err());
        }
    }
}

#[test]
fn read_only_bind_through_a_symlink_to_a_secret_is_refused() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    let p = with_protected_files(&t, &mut e);
    let link = t.path().join("innocent");
    symlink(p.secret.parent().unwrap(), &link).unwrap();
    set(&mut e, vars::SANDBOX_RO_BINDS, link.to_str().unwrap());
    let errors = Config::load(&e).unwrap_err();
    assert!(
        vars_in(&errors)
            .iter()
            .all(|v| *v == vars::SANDBOX_RO_BINDS),
        "{errors:?}"
    );
    assert!(!errors.is_empty());
}

#[test]
fn writable_bind_through_a_symlink_is_refused() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    let link = t.path().join("innocent");
    symlink(t.path().join("runner"), &link).unwrap();
    set(&mut e, vars::SANDBOX_RW_BINDS, link.to_str().unwrap());
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::SANDBOX_RW_BINDS]
    );
}

#[test]
fn extra_env_refuses_project_variables() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(
        &mut e,
        vars::SANDBOX_EXTRA_ENV,
        "LANG_X=1,RUCHE_GITHUB_TOKEN=abc",
    );
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::SANDBOX_EXTRA_ENV]
    );
}

#[test]
fn repos_are_validated() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::GITHUB_REPOS, "owner/name,other/repo.v2");
    assert_eq!(Config::load(&e).unwrap().config.github.repos.len(), 2);
    set(&mut e, vars::GITHUB_REPOS, "no-slash");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::GITHUB_REPOS]
    );
}

#[test]
fn auto_update_requires_its_variables() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::RUNNER_AUTO_UPDATE, "true");
    assert_eq!(Config::load(&e).unwrap_err().len(), 7);
    set(
        &mut e,
        vars::RUNNER_RELEASES_API_URL,
        "https://api.example.test/latest",
    );
    set(&mut e, vars::RUNNER_ASSET_PATTERN, "runner-{version}.tgz");
    set(&mut e, vars::RUNNER_UPDATE_INTERVAL_SECS, "86400");
    set(&mut e, vars::RUNNER_UPDATE_MAX_DOWNLOAD_MB, "400");
    set(&mut e, vars::RUNNER_UPDATE_MAX_UNPACKED_MB, "1500");
    set(&mut e, vars::RUNNER_UPDATE_TIMEOUT_SECS, "600");
    set(&mut e, vars::RUNNER_CHECK_ARGS, "--version");
    assert!(
        Config::load(&e)
            .unwrap()
            .config
            .runner
            .auto_update
            .is_some()
    );
    set(&mut e, vars::RUNNER_ASSET_PATTERN, "no-placeholder.tgz");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_ASSET_PATTERN]
    );
    // The program and its hash both come from this address: not over plain http.
    set(&mut e, vars::RUNNER_ASSET_PATTERN, "runner-{version}.tgz");
    set(
        &mut e,
        vars::RUNNER_RELEASES_API_URL,
        "http://api.example.test/latest",
    );
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_RELEASES_API_URL]
    );
}

#[test]
fn describe_hides_secrets_and_extra_env_values() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    set(&mut e, vars::SANDBOX_EXTRA_ENV, "SOME_KEY=hidden-value");
    let loaded = Config::load(&e).unwrap();
    let text = describe(&loaded.values);
    assert!(text.contains("RUCHE_UI_PASSWORD=set"));
    assert!(text.contains("RUCHE_GITHUB_TOKEN=set"));
    assert!(text.contains("RUCHE_BWRAP_PATH=unset"));
    assert!(text.contains("SOME_KEY"));
    for forbidden in ["pw-for-tests", "tok-for-tests", "hidden-value"] {
        assert!(!text.contains(forbidden), "{forbidden} leaked");
    }
    assert_eq!(text.lines().count(), vars::ALL.len());
}

#[test]
fn config_debug_output_never_contains_secrets() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let loaded = Config::load(&e).unwrap();
    let dump = format!("{:?}", loaded.config);
    assert!(!dump.contains("pw-for-tests"));
    assert!(!dump.contains("tok-for-tests"));
}

#[test]
fn redactor_covers_config_secrets() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let r = Config::load(&e).unwrap().config.redactor();
    let out = r.redact("login with pw-for-tests and tok-for-tests");
    assert!(!out.contains("pw-for-tests") && !out.contains("tok-for-tests"));
}

#[test]
fn every_documented_variable_is_known_and_unique() {
    let mut seen = std::collections::HashSet::new();
    for name in vars::ALL {
        assert!(name.starts_with(vars::PREFIX));
        assert!(seen.insert(*name), "{name} listed twice");
    }
}

#[test]
fn empty_env_file_entry_for_the_env_file_itself_is_ignored() {
    let t = TempDir::new();
    let mut e = base(&t);
    let f = t.file("ruche.env", "RUCHE_ENV_FILE=\nRUCHE_LOG_LEVEL=debug\n");
    set(&mut e, vars::ENV_FILE, f.to_str().unwrap());
    e.remove(vars::LOG_LEVEL);
    assert_eq!(
        Config::load(&e).unwrap().config.core.log_level,
        Level::Debug
    );
}

#[test]
fn binds_with_a_parent_component_are_refused() {
    let t = TempDir::new();
    // elsewhere/l -> data/slots: elsewhere/l/.. is the data dir.
    let data = t.dir("data");
    let slots = t.dir("data/slots");
    t.dir("elsewhere");
    let link = t.path().join("elsewhere").join("l");
    symlink(&slots, &link).unwrap();
    let sneaky = link.join("..");
    assert_eq!(sneaky.canonicalize().unwrap(), data);

    for name in [vars::SANDBOX_RW_BINDS, vars::SANDBOX_RO_BINDS] {
        let mut e = base(&t);
        with_bwrap(&t, &mut e);
        set(&mut e, name, sneaky.to_str().unwrap());
        let errors = Config::load(&e).unwrap_err();
        assert!(vars_in(&errors).contains(&name), "{name}: {errors:?}");
    }
}

#[test]
fn trusted_proxies_are_parsed_and_validated() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    assert!(
        Config::load(&e)
            .unwrap()
            .config
            .ui
            .unwrap()
            .trusted_proxies
            .is_empty()
    );
    set(&mut e, vars::UI_TRUSTED_PROXY, "127.0.0.1, ::1");
    let proxies = Config::load(&e).unwrap().config.ui.unwrap().trusted_proxies;
    assert_eq!(proxies.len(), 2);
    set(&mut e, vars::UI_TRUSTED_PROXY, "not-an-ip");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::UI_TRUSTED_PROXY]
    );
}

#[test]
fn api_url_must_be_https_except_for_a_loopback_address() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    for ok in [
        "https://api.example.test",
        "https://api.example.test/api/v3",
        "http://127.0.0.1:8080",
        "http://[::1]:8080/x",
    ] {
        set(&mut e, vars::GITHUB_API_URL, ok);
        assert!(Config::load(&e).is_ok(), "{ok} should be accepted");
    }
    for bad in [
        "http://api.example.test",
        "http://192.0.2.5",
        "http://localhost:8080",
        "ftp://127.0.0.1",
        "api.example.test",
    ] {
        set(&mut e, vars::GITHUB_API_URL, bad);
        let errors = Config::load(&e).unwrap_err();
        assert_eq!(
            vars_in(&errors),
            vec![vars::GITHUB_API_URL],
            "{bad} should be refused"
        );
    }
}

#[test]
fn runner_args_pass_env_and_refresh_are_optional_and_validated() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let c = Config::load(&e).unwrap().config;
    assert!(
        c.runner.args.is_empty()
            && c.sandbox.pass_env.is_empty()
            && c.ui.unwrap().refresh.is_none()
    );
    set(&mut e, vars::RUNNER_ARGS, "run, --once");
    set(&mut e, vars::SANDBOX_PASS_ENV, "HTTPS_PROXY,SSL_CERT_FILE");
    set(&mut e, vars::UI_REFRESH_SECS, "5");
    let c = Config::load(&e).unwrap().config;
    assert_eq!(c.runner.args, vec!["run", "--once"]);
    assert_eq!(c.sandbox.pass_env, vec!["HTTPS_PROXY", "SSL_CERT_FILE"]);
    assert_eq!(c.ui.unwrap().refresh, Some(Duration::from_secs(5)));
    for bad in ["RUCHE_GITHUB_TOKEN", "1BAD", "has space", "a-b"] {
        set(&mut e, vars::SANDBOX_PASS_ENV, bad);
        assert_eq!(
            vars_in(&Config::load(&e).unwrap_err()),
            vec![vars::SANDBOX_PASS_ENV],
            "{bad}"
        );
    }
}

#[test]
fn read_only_mounts_are_parsed_and_checked() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    let host = t.file("real-resolv", "nameserver x");
    set(
        &mut e,
        vars::SANDBOX_RO_MOUNTS,
        format!("{}:/inside/resolv", host.display()),
    );
    let m = Config::load(&e).unwrap().config.sandbox.ro_mounts;
    assert_eq!(m, vec![(host.clone(), PathBuf::from("/inside/resolv"))]);
    for bad in [
        "no-colon".to_string(),
        format!("{}:relative", host.display()),
        "relative:/inside".to_string(),
        format!("{}:/a/../b", host.display()),
        "/does/not/exist:/inside".to_string(),
    ] {
        set(&mut e, vars::SANDBOX_RO_MOUNTS, &bad);
        assert_eq!(
            vars_in(&Config::load(&e).unwrap_err()),
            vec![vars::SANDBOX_RO_MOUNTS],
            "{bad}"
        );
    }
}

// ---------------------------------------------------------------- GitHub connection from the UI

/// A configuration in `app` mode: UI on, public address, web address, no token.
fn app_env(t: &TempDir) -> Env {
    let mut e = base(t);
    with_ui(t, &mut e);
    e.remove(vars::GITHUB_TOKEN);
    set(&mut e, vars::GITHUB_AUTH, "app");
    set(&mut e, vars::PUBLIC_URL, "https://ruche.example.test");
    set(&mut e, vars::GITHUB_WEB_URL, "https://github.example.test");
    e
}

#[test]
fn app_mode_needs_no_token_but_its_own_addresses() {
    let t = TempDir::new();
    let e = app_env(&t);
    let c = Config::load(&e).unwrap().config;
    assert_eq!(c.github.auth, Some(GithubAuth::App));
    let app = c.github.app.unwrap();
    assert_eq!(app.public_url, "https://ruche.example.test");
    assert!(c.github.key_file.is_none() && app.env_app.is_none());
    assert!(c.github.token.is_none());
    for name in [vars::PUBLIC_URL, vars::GITHUB_WEB_URL] {
        let mut e = app_env(&t);
        e.remove(name);
        assert_eq!(
            vars_in(&Config::load(&e).unwrap_err()),
            vec![name],
            "{name}"
        );
    }
}

#[test]
fn app_mode_refuses_a_token_and_a_missing_ui() {
    let t = TempDir::new();
    let mut e = app_env(&t);
    set(&mut e, vars::GITHUB_TOKEN, "tok");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::GITHUB_TOKEN]
    );
    let mut e = app_env(&t);
    e.remove(vars::BIND_ADDR);
    let errors = Config::load(&e).unwrap_err();
    assert!(vars_in(&errors).contains(&vars::GITHUB_AUTH), "{errors:?}");
}

#[test]
fn token_mode_may_leave_the_token_to_the_settings_screen_and_a_choice_is_required() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    e.remove(vars::GITHUB_TOKEN);
    // With the UI the token can be typed in the settings screen.
    let c = Config::load(&e).unwrap().config;
    assert!(c.github.token.is_none());
    let mut e = base(&t);
    with_ui(&t, &mut e);
    e.remove(vars::GITHUB_AUTH);
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::GITHUB_AUTH]
    );
    let mut e = base(&t);
    with_ui(&t, &mut e);
    set(&mut e, vars::GITHUB_AUTH, "oauth");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::GITHUB_AUTH]
    );
}

#[test]
fn the_public_address_is_https_or_loopback_with_no_path() {
    let t = TempDir::new();
    for (value, ok) in [
        ("https://ruche.example.test", true),
        ("https://ruche.example.test:8443", true),
        ("http://127.0.0.1:8080", true),
        ("http://localhost:8080", false),
        ("http://[::1]:8080", true),
        ("http://ruche.example.test", false),
        ("http://192.0.2.5:8080", false),
        ("https://ruche.example.test/app", false),
        ("https://", false),
        ("ruche.example.test", false),
    ] {
        let mut e = app_env(&t);
        set(&mut e, vars::PUBLIC_URL, value);
        assert_eq!(Config::load(&e).is_ok(), ok, "{value}");
    }
}

#[test]
fn the_web_address_is_https_unless_loopback() {
    let t = TempDir::new();
    let mut e = app_env(&t);
    set(&mut e, vars::GITHUB_WEB_URL, "http://github.example.test");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::GITHUB_WEB_URL]
    );
    set(&mut e, vars::GITHUB_WEB_URL, "http://127.0.0.1:9000");
    assert!(Config::load(&e).is_ok());
}

#[test]
fn an_app_made_by_hand_is_given_whole_or_not_at_all() {
    let t = TempDir::new();
    let mut e = app_env(&t);
    set(&mut e, vars::GITHUB_APP_CLIENT_ID, "Iv1.fake");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::GITHUB_APP_CLIENT_ID]
    );
    set(&mut e, vars::GITHUB_APP_SLUG, "my-app");
    set(&mut e, vars::GITHUB_APP_CLIENT_SECRET, "secret-for-tests");
    let c = Config::load(&e).unwrap().config;
    let app = c.github.app.clone().unwrap().env_app.unwrap();
    assert_eq!(
        (app.client_id.as_str(), app.slug.as_str()),
        ("Iv1.fake", "my-app")
    );
    // The secret is hidden like the others.
    let text = describe(&Config::load(&e).unwrap().values);
    assert!(
        text.contains("RUCHE_GITHUB_APP_CLIENT_SECRET=set") && !text.contains("secret-for-tests")
    );
    assert_eq!(
        c.redactor().redact("x secret-for-tests y"),
        "x [redacted] y"
    );
}

#[test]
fn the_store_key_file_is_a_protected_path_for_binds() {
    let t = TempDir::new();
    let key = t.file("keys/store.key", "");
    let mut e = app_env(&t);
    with_bwrap(&t, &mut e);
    set(&mut e, vars::TOKEN_STORE_KEY_FILE, key.to_str().unwrap());
    set(
        &mut e,
        vars::SANDBOX_RO_BINDS,
        key.parent().unwrap().to_str().unwrap(),
    );
    let errors = Config::load(&e).unwrap_err();
    let hit = errors
        .iter()
        .find(|x| x.var == vars::SANDBOX_RO_BINDS)
        .expect("refused");
    assert!(
        hit.to_string().contains(vars::TOKEN_STORE_KEY_FILE),
        "{hit}"
    );
}

// ---------------------------------------------------------------- password set in the UI

#[test]
fn without_a_password_variable_the_password_is_set_in_the_ui_and_the_hash_cost_is_required() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    e.remove(vars::UI_PASSWORD);
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::PASSWORD_HASH_ITERATIONS]
    );
    set(&mut e, vars::PASSWORD_HASH_ITERATIONS, "1000");
    let ui = Config::load(&e).unwrap().config.ui.unwrap();
    assert!(ui.password.is_none());
    assert_eq!(ui.password_hash_iterations, Some(1000));
    set(&mut e, vars::PASSWORD_HASH_ITERATIONS, "0");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::PASSWORD_HASH_ITERATIONS]
    );
    // With a password variable the cost is not needed.
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let ui = Config::load(&e).unwrap().config.ui.unwrap();
    assert!(ui.password.is_some() && ui.password_hash_iterations.is_none());
}

#[test]
fn the_shortest_password_is_an_optional_setting() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    set(&mut e, vars::UI_PASSWORD_MIN_CHARS, "12");
    assert_eq!(
        Config::load(&e)
            .unwrap()
            .config
            .ui
            .unwrap()
            .password_min_chars,
        Some(12)
    );
    set(&mut e, vars::UI_PASSWORD_MIN_CHARS, "zero");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::UI_PASSWORD_MIN_CHARS]
    );
}

/// Just-in-time mode with the runner updater on (what a container uses).
fn jit_with_updates(t: &TempDir, e: &mut Env) {
    with_ui(t, e);
    set(e, vars::MODE, "jit");
    set(e, vars::RUNNER_NAME_PREFIX, "test-");
    set(e, vars::RUNNER_LABELS, "self-hosted");
    set(e, vars::GITHUB_RUNNER_GROUP_ID, "1");
    set(e, vars::POLL_INTERVAL_SECS, "20");
    set(e, vars::IDLE_RUNNERS, "1");
    set(e, vars::MAX_CONCURRENT_JOBS, "1");
    set(e, vars::RUNNER_AUTO_UPDATE, "true");
    set(
        e,
        vars::RUNNER_RELEASES_API_URL,
        "https://api.example.test/latest",
    );
    set(e, vars::RUNNER_ASSET_PATTERN, "runner-{version}.tgz");
    set(e, vars::RUNNER_UPDATE_INTERVAL_SECS, "86400");
    set(e, vars::RUNNER_UPDATE_MAX_DOWNLOAD_MB, "400");
    set(e, vars::RUNNER_UPDATE_MAX_UNPACKED_MB, "1500");
    set(e, vars::RUNNER_UPDATE_TIMEOUT_SECS, "600");
    set(e, vars::RUNNER_CHECK_ARGS, "--version");
}

#[test]
fn an_empty_runner_directory_is_accepted_when_ruche_installs_the_runner() {
    let t = TempDir::new();
    let mut e = base(&t);
    jit_with_updates(&t, &mut e);
    let empty = t.dir("fresh-runner");
    set(&mut e, vars::RUNNER_DIR, empty.to_str().unwrap());
    set(&mut e, vars::RUNNER_ENTRYPOINT, "bin/Runner.Listener");
    assert!(Config::load(&e).is_ok(), "{:?}", Config::load(&e).err());
}

#[test]
fn an_empty_runner_directory_is_still_refused_without_the_installer() {
    let t = TempDir::new();
    let empty = t.dir("fresh-runner");
    // Updater off.
    let mut e = base(&t);
    jit_with_updates(&t, &mut e);
    e.remove(vars::RUNNER_AUTO_UPDATE);
    set(&mut e, vars::RUNNER_DIR, empty.to_str().unwrap());
    set(&mut e, vars::RUNNER_ENTRYPOINT, "bin/Runner.Listener");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_ENTRYPOINT]
    );
    // Persistent mode: a runner configured by hand is needed anyway.
    let mut e = base(&t);
    set(&mut e, vars::RUNNER_DIR, empty.to_str().unwrap());
    set(&mut e, vars::RUNNER_AUTO_UPDATE, "true");
    assert!(Config::load(&e).is_err());
}

#[test]
fn a_runner_directory_with_something_else_in_it_keeps_the_entrypoint_check() {
    let t = TempDir::new();
    let mut e = base(&t);
    jit_with_updates(&t, &mut e);
    let dir = t.dir("odd-runner");
    t.file("odd-runner/readme", "x");
    set(&mut e, vars::RUNNER_DIR, dir.to_str().unwrap());
    set(&mut e, vars::RUNNER_ENTRYPOINT, "bin/Runner.Listener");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::RUNNER_ENTRYPOINT]
    );
}

// ---------------------------------------------------------------- the resolver of a pasta sandbox

#[test]
fn the_forwarded_resolver_is_an_address_and_optional() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    set(&mut e, vars::SANDBOX_NET, "pasta");
    let pasta = t.file("bin/pasta", "");
    set(&mut e, vars::PASTA_PATH, pasta.to_str().unwrap());
    assert_eq!(Config::load(&e).unwrap().config.sandbox.dns_forward, None);
    set(&mut e, vars::SANDBOX_DNS_FORWARD, "169.254.1.1");
    assert_eq!(
        Config::load(&e).unwrap().config.sandbox.dns_forward,
        Some("169.254.1.1".parse().unwrap())
    );
    set(&mut e, vars::SANDBOX_DNS_FORWARD, "not-an-address");
    assert_eq!(
        vars_in(&Config::load(&e).unwrap_err()),
        vec![vars::SANDBOX_DNS_FORWARD]
    );
    // The message does not echo the value.
    let text: String = Config::load(&e)
        .unwrap_err()
        .iter()
        .map(|x| x.to_string())
        .collect();
    assert!(!text.contains("not-an-address"));
}

// ---------------------------------------------------------------- warnings

#[test]
fn a_public_page_without_a_trusted_proxy_is_warned_about() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let proxy_warnings = |e: &Env| -> Vec<String> {
        Config::load(e)
            .unwrap()
            .config
            .warnings()
            .into_iter()
            .filter(|w| w.contains(vars::UI_TRUSTED_PROXY))
            .collect()
    };
    // On the loopback address there is no proxy to speak of.
    assert!(proxy_warnings(&e).is_empty());
    // Open to a network, no proxy named: said, with the variable to set.
    set(&mut e, vars::BIND_ADDR, "0.0.0.0:8080");
    set(&mut e, vars::UI_ALLOW_NON_LOOPBACK, "true");
    assert_eq!(proxy_warnings(&e).len(), 1);
    // Named: nothing to say.
    set(&mut e, vars::UI_TRUSTED_PROXY, "192.0.2.10");
    assert!(proxy_warnings(&e).is_empty());
}

#[test]
fn the_sandbox_warnings_are_kept() {
    let t = TempDir::new();
    let e = base(&t);
    let w = Config::load(&e).unwrap().config.warnings();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains(vars::SANDBOX), "{w:?}");
    let mut e = base(&t);
    with_bwrap(&t, &mut e);
    let w = Config::load(&e).unwrap().config.warnings();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains(vars::SANDBOX_NET), "{w:?}");
}

// ---------------------------------------------------------------- settings saved by the web page

fn save_settings(t: &TempDir, pairs: &[(&str, &str)]) {
    let values: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    crate::prefs::write(&t.path().join("data"), &values).unwrap();
}

#[test]
fn a_saved_setting_fills_in_what_the_environment_leaves_unset() {
    let t = TempDir::new();
    let e = base(&t);
    save_settings(&t, &[(vars::JOB_MAX_SECS, "600")]);
    let loaded = Config::load(&e).unwrap();
    assert_eq!(
        loaded.values.get(vars::JOB_MAX_SECS).map(String::as_str),
        Some("600")
    );
    assert!(loaded.from_settings.contains(vars::JOB_MAX_SECS));
    assert_eq!(loaded.from_settings.len(), 1);
    // An empty variable is as good as none.
    let mut e = base(&t);
    set(&mut e, vars::JOB_MAX_SECS, " ");
    assert!(
        Config::load(&e)
            .unwrap()
            .from_settings
            .contains(vars::JOB_MAX_SECS)
    );
}

#[test]
fn the_environment_always_wins_over_a_saved_setting() {
    let t = TempDir::new();
    let mut e = base(&t);
    set(&mut e, vars::LOG_LEVEL, "warn");
    save_settings(&t, &[(vars::LOG_LEVEL, "debug")]);
    let loaded = Config::load(&e).unwrap();
    assert_eq!(
        loaded.values.get(vars::LOG_LEVEL).map(String::as_str),
        Some("warn")
    );
    assert!(loaded.from_settings.is_empty());
    // The env file counts as the environment too.
    let mut e = base(&t);
    e.remove(vars::LOG_LEVEL);
    let file = t.file("ruche.env", "RUCHE_LOG_LEVEL=error\n");
    set(&mut e, vars::ENV_FILE, file.to_str().unwrap());
    let loaded = Config::load(&e).unwrap();
    assert_eq!(
        loaded.values.get(vars::LOG_LEVEL).map(String::as_str),
        Some("error")
    );
    assert!(loaded.from_settings.is_empty());
}

#[test]
fn a_saved_value_is_checked_like_an_environment_value() {
    let t = TempDir::new();
    let e = base(&t);
    save_settings(&t, &[(vars::JOB_MAX_SECS, "soon")]);
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(vars_in(&errors), vec![vars::JOB_MAX_SECS]);
}

#[test]
fn a_settings_file_naming_something_else_is_refused() {
    let t = TempDir::new();
    let e = base(&t);
    t.file(
        "data/settings.json",
        &format!(r#"{{"values":{{"{}":"/tmp"}}}}"#, vars::SANDBOX_RW_BINDS),
    );
    let errors = Config::load(&e).unwrap_err();
    assert_eq!(vars_in(&errors), vec![crate::prefs::FILE]);
    assert!(errors[0].message.contains(vars::SANDBOX_RW_BINDS));
}

#[test]
fn a_candidate_replaces_the_file_when_the_page_checks_before_saving() {
    let t = TempDir::new();
    let e = base(&t);
    save_settings(&t, &[(vars::JOB_MAX_SECS, "600")]);
    let candidate: BTreeMap<String, String> = [(vars::JOB_MAX_SECS.to_string(), "900".to_string())]
        .into_iter()
        .collect();
    let loaded = Config::load_with_settings(&e, &candidate).unwrap();
    assert_eq!(
        loaded.values.get(vars::JOB_MAX_SECS).map(String::as_str),
        Some("900")
    );
    let empty = BTreeMap::new();
    assert!(
        Config::load_with_settings(&e, &empty)
            .unwrap()
            .from_settings
            .is_empty(),
        "the file is not read"
    );
    let bad: BTreeMap<String, String> = [(vars::BIND_ADDR.to_string(), "0.0.0.0:1".to_string())]
        .into_iter()
        .collect();
    assert_eq!(
        vars_in(&Config::load_with_settings(&e, &bad).unwrap_err()),
        vec![crate::prefs::FILE]
    );
}

#[test]
fn the_release_check_is_off_unless_an_address_is_given_and_then_needs_a_delay() {
    let t = TempDir::new();
    let mut e = base(&t);
    with_ui(&t, &mut e);
    let check = |e: &Env| Config::load(e).map(|l| l.config.ui.unwrap().release_check);
    assert!(check(&e).unwrap().is_none());
    set(&mut e, vars::RELEASES_API_URL, "off");
    assert!(check(&e).unwrap().is_none(), "off says no");
    set(
        &mut e,
        vars::RELEASES_API_URL,
        "https://api.example.test/latest",
    );
    assert_eq!(
        vars_in(&check(&e).unwrap_err()),
        [vars::UPDATE_CHECK_INTERVAL_SECS]
    );
    set(&mut e, vars::UPDATE_CHECK_INTERVAL_SECS, "86400");
    let on = check(&e).unwrap().unwrap();
    assert_eq!(on.interval, std::time::Duration::from_secs(86400));
    set(&mut e, vars::RELEASES_API_URL, "not an address");
    assert_eq!(vars_in(&check(&e).unwrap_err()), [vars::RELEASES_API_URL]);
    set(
        &mut e,
        vars::RELEASES_API_URL,
        "http://api.example.test/latest",
    );
    assert_eq!(vars_in(&check(&e).unwrap_err()), [vars::RELEASES_API_URL]);
    set(&mut e, vars::RELEASES_API_URL, "http://127.0.0.1:9/latest");
    assert!(check(&e).unwrap().is_some(), "plain http on the loopback");
}
