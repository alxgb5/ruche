use super::*;
use crate::config::vars;
use crate::github::{Client, Settings as GithubSettings};
use crate::repos::RepoCache;
use crate::secret::Secret;
use crate::testutil::TempDir;
use std::fs;
use std::path::Path;
use std::time::Duration;

const FILE_V1: &str = "RUCHE_LOG_LEVEL=info\nRUCHE_IDLE_RUNNERS=1\nRUCHE_GITHUB_TOKEN=tok-one\nRUCHE_SANDBOX_PATH=/usr/bin\n";

fn write_env_file(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

/// A just-in-time configuration without a sandbox: the settings that matter come from the env file.
fn env_for(t: &TempDir, file: &Path) -> HashMap<String, String> {
    let data = t.dir("data");
    let runner = t.dir("runner");
    t.file("runner/bin/run", "");
    let mut e = HashMap::new();
    for (k, v) in [
        (vars::DATA_DIR, data.to_str().unwrap()),
        (vars::MODE, "jit"),
        (vars::SHUTDOWN_GRACE_SECS, "30"),
        (vars::RESTART_BACKOFF_MIN_SECS, "2"),
        (vars::RESTART_BACKOFF_MAX_SECS, "300"),
        (vars::RUNNER_DIR, runner.to_str().unwrap()),
        (vars::RUNNER_ENTRYPOINT, "bin/run"),
        (vars::RUNNER_NAME_PREFIX, "rel-"),
        (vars::RUNNER_LABELS, "self-hosted"),
        (vars::SANDBOX, "none"),
        (vars::GITHUB_AUTH, "token"),
        (vars::GITHUB_API_URL, "https://api.example.test"),
        (vars::GITHUB_API_VERSION, "2022-11-28"),
        (vars::GITHUB_HTTP_TIMEOUT_SECS, "5"),
        (vars::GITHUB_REPO_LIST_TTL_SECS, "60"),
        (vars::GITHUB_RUNNER_GROUP_ID, "1"),
        (vars::POLL_INTERVAL_SECS, "30"),
        (vars::MAX_CONCURRENT_JOBS, "2"),
        (vars::ENV_FILE, file.to_str().unwrap()),
    ] {
        e.insert(k.to_string(), v.to_string());
    }
    e
}

async fn reloader(
    t: &TempDir,
    file: &Path,
    with_manager: bool,
) -> (Reloader, Option<Arc<Manager>>) {
    let env = env_for(t, file);
    let loaded = Config::load(&env).unwrap();
    let manager = if with_manager {
        let client = Arc::new(
            Client::new(GithubSettings {
                api_url: "https://api.example.test".to_string(),
                api_version: "2022-11-28".to_string(),
                token: Secret::new("x".to_string()),
                timeout: Duration::from_secs(1),
                user_agent: "ruche-test/0".to_string(),
            })
            .unwrap(),
        );
        let repos = Arc::new(RepoCache::new(client.clone(), Duration::from_secs(60)));
        let settings = Settings::from_config(&loaded.config, env.clone()).unwrap();
        Some(
            Manager::start(settings, Some(client), Some(repos))
                .await
                .unwrap(),
        )
    } else {
        None
    };
    (Reloader::new(env, manager.clone(), loaded.values), manager)
}

#[tokio::test]
async fn what_is_not_applied_live_is_reported_and_the_shown_configuration_stays_the_one_in_force() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, _) = reloader(&t, &file, false).await;
    // The token is renewed, the log level raised: the program uses the old ones until a restart.
    write_env_file(
        &file,
        &FILE_V1
            .replace("tok-one", "tok-two-new")
            .replace("=info", "=debug"),
    );
    match r.reload() {
        Outcome::Applied { restart_needed } => {
            assert_eq!(restart_needed, vec![vars::LOG_LEVEL, vars::GITHUB_TOKEN]);
        }
        other => panic!("{other:?}"),
    }
    let shown = r.config_text();
    assert!(
        shown.contains("RUCHE_LOG_LEVEL=info"),
        "the level in force is shown, not the file's"
    );
    assert!(shown.contains("RUCHE_GITHUB_TOKEN=set"));
    assert!(
        !shown.contains("tok-one") && !shown.contains("tok-two-new"),
        "no secret is ever shown"
    );
    // Asking again says the same: still waiting for a restart.
    assert!(
        matches!(r.reload(), Outcome::Applied { ref restart_needed } if restart_needed.len() == 2)
    );
}

#[tokio::test]
async fn live_settings_are_applied_to_the_runners_and_shown() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, manager) = reloader(&t, &file, true).await;
    let manager = manager.unwrap();
    assert_eq!(manager.current_settings().idle, 1);
    write_env_file(
        &file,
        &FILE_V1
            .replace("IDLE_RUNNERS=1", "IDLE_RUNNERS=3")
            .replace("=info", "=debug")
            .replace("SANDBOX_PATH=/usr/bin", "SANDBOX_PATH=/elsewhere"),
    );
    match r.reload() {
        // The idle count is live; the log level and the sandbox are not.
        Outcome::Applied { restart_needed } => {
            assert_eq!(restart_needed, vec![vars::LOG_LEVEL, vars::SANDBOX_PATH]);
        }
        other => panic!("{other:?}"),
    }
    let now = manager.current_settings();
    assert_eq!(now.idle, 3, "really applied, not only announced");
    assert_eq!(
        now.sandbox.path.as_deref(),
        Some("/usr/bin"),
        "the sandbox does not change live"
    );
    let shown = r.config_text();
    assert!(shown.contains("RUCHE_IDLE_RUNNERS=3") && shown.contains("RUCHE_LOG_LEVEL=info"));
    assert!(shown.contains("RUCHE_SANDBOX_PATH=/usr/bin"));
    manager.shutdown().await;
}

#[tokio::test]
async fn switching_the_memory_guard_on_needs_a_restart_but_its_thresholds_do_not() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    let proc_dir = t.dir("fake-proc");
    let guard = format!(
        "RUCHE_RAM_LOW_MB=1000\nRUCHE_RAM_HIGH_MB=2000\nRUCHE_RUNNER_WORKER_NAME=Worker\nRUCHE_WATCHDOG_INTERVAL_SECS=60\nRUCHE_PROC_DIR={}\n",
        proc_dir.display()
    );
    write_env_file(&file, FILE_V1);
    let (r, manager) = reloader(&t, &file, true).await;
    let manager = manager.unwrap();
    // Off at start: turning it on is a restart.
    write_env_file(&file, &format!("{FILE_V1}{guard}"));
    let Outcome::Applied { restart_needed } = r.reload() else {
        panic!()
    };
    assert!(
        restart_needed.contains(&vars::RAM_LOW_MB.to_string()),
        "{restart_needed:?}"
    );
    assert!(manager.current_settings().ram.is_none());
    manager.shutdown().await;

    // On at start: its thresholds can change live.
    let t2 = TempDir::new();
    let file2 = t2.path().join("ruche.env");
    let proc2 = t2.dir("fake-proc");
    let guard2 = |low: u32| {
        format!(
            "RUCHE_RAM_LOW_MB={low}\nRUCHE_RAM_HIGH_MB=2000\nRUCHE_RUNNER_WORKER_NAME=Worker\nRUCHE_WATCHDOG_INTERVAL_SECS=60\nRUCHE_PROC_DIR={}\n",
            proc2.display()
        )
    };
    write_env_file(&file2, &format!("{FILE_V1}{}", guard2(1000)));
    let (r2, m2) = reloader(&t2, &file2, true).await;
    let m2 = m2.unwrap();
    write_env_file(&file2, &format!("{FILE_V1}{}", guard2(1500)));
    assert_eq!(
        r2.reload(),
        Outcome::Applied {
            restart_needed: vec![]
        }
    );
    assert_eq!(m2.current_settings().ram, Some((1500, 2000)));
    m2.shutdown().await;
}

#[tokio::test]
async fn an_invalid_reload_changes_nothing_and_names_the_variable_not_the_value() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, _) = reloader(&t, &file, false).await;
    let before = r.config_text();
    write_env_file(&file, "RUCHE_LOG_LEVEL=very-secret-looking-typo\n");
    match r.reload() {
        Outcome::Rejected(lines) => {
            assert!(lines.iter().any(|l| l.starts_with(vars::LOG_LEVEL)));
            assert!(!lines.join(" ").contains("very-secret-looking-typo"));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(r.config_text(), before);
    write_env_file(&file, FILE_V1);
    assert_eq!(
        r.reload(),
        Outcome::Applied {
            restart_needed: vec![]
        }
    );
}

#[tokio::test]
async fn a_missing_env_file_is_a_refusal_not_a_crash() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, _) = reloader(&t, &file, false).await;
    fs::remove_file(&file).unwrap();
    assert!(matches!(r.reload(), Outcome::Rejected(_)));
}

#[test]
fn every_live_variable_is_a_known_variable() {
    for name in LIVE_VARS {
        assert!(vars::ALL.contains(name), "{name}");
    }
}

// ---------------------------------------------------------------- settings saved from the web page

fn changes(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.map(str::to_string)))
        .collect()
}

fn settings_file(t: &TempDir) -> std::path::PathBuf {
    t.path().join("data").join(crate::prefs::FILE)
}

#[tokio::test]
async fn a_live_setting_saved_from_the_page_is_written_checked_and_applied() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, manager) = reloader(&t, &file, true).await;
    let manager = manager.unwrap();
    assert_eq!(manager.current_settings().job_max, None);
    let out = r
        .save_settings(&changes(&[(vars::JOB_MAX_SECS, Some("900"))]))
        .unwrap();
    assert!(matches!(out, Outcome::Applied { ref restart_needed } if restart_needed.is_empty()));
    assert_eq!(
        manager.current_settings().job_max,
        Some(Duration::from_secs(900)),
        "really applied, not only saved"
    );
    let saved = crate::prefs::read(&t.path().join("data")).unwrap();
    assert_eq!(
        saved.get(vars::JOB_MAX_SECS).map(String::as_str),
        Some("900")
    );
    let mode = fs::metadata(settings_file(&t)).unwrap().permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );
    let view = r
        .fields()
        .into_iter()
        .find(|f| f.field.var == vars::JOB_MAX_SECS)
        .unwrap();
    assert_eq!(
        (view.value.as_str(), view.source, view.pending, view.live),
        ("900", Source::Settings, None, true)
    );
    // The configuration page shows it too.
    assert!(r.config_text().contains("RUCHE_JOB_MAX_SECS=900"));
    // Forgetting it puts things back.
    r.save_settings(&changes(&[(vars::JOB_MAX_SECS, None)]))
        .unwrap();
    assert_eq!(manager.current_settings().job_max, None);
    assert!(
        crate::prefs::read(&t.path().join("data"))
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_setting_that_needs_a_restart_is_saved_and_said_so_without_being_applied() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, _) = reloader(&t, &file, false).await;
    let out = r
        .save_settings(&changes(&[(vars::UI_SESSION_TTL_SECS, Some("7200"))]))
        .unwrap();
    match out {
        Outcome::Applied { restart_needed } => {
            assert_eq!(restart_needed, vec![vars::UI_SESSION_TTL_SECS]);
        }
        other => panic!("{other:?}"),
    }
    let view = r
        .fields()
        .into_iter()
        .find(|f| f.field.var == vars::UI_SESSION_TTL_SECS)
        .unwrap();
    assert_eq!(view.value, "", "the value in force is still the old one");
    assert_eq!(view.pending.as_deref(), Some("7200"));
    assert_eq!(view.source, Source::Settings);
    assert!(!view.live);
}

#[tokio::test]
async fn the_environment_wins_and_the_page_cannot_change_what_it_sets() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, manager) = reloader(&t, &file, true).await;
    let manager = manager.unwrap();
    // Set by the env file, by the process environment: both refused, nothing written.
    for var in [vars::IDLE_RUNNERS, vars::RUNNER_LABELS] {
        let e = r.save_settings(&changes(&[(var, Some("5"))])).unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(
            e[0].contains(var) && e[0].contains("set by the environment"),
            "{e:?}"
        );
    }
    assert!(!settings_file(&t).exists());
    assert_eq!(manager.current_settings().idle, 1);
    let sources: Vec<(&str, Source)> = r
        .fields()
        .iter()
        .filter(|f| {
            [vars::IDLE_RUNNERS, vars::RUNNER_LABELS, vars::JOB_MAX_SECS].contains(&f.field.var)
        })
        .map(|f| (f.field.var, f.source))
        .collect();
    assert_eq!(
        sources,
        vec![
            (vars::RUNNER_LABELS, Source::Environment),
            (vars::IDLE_RUNNERS, Source::Environment),
            (vars::JOB_MAX_SECS, Source::Unset),
        ]
    );
}

#[tokio::test]
async fn nothing_is_saved_that_the_configuration_would_refuse_and_the_value_is_not_echoed() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, manager) = reloader(&t, &file, true).await;
    let e = r
        .save_settings(&changes(&[(
            vars::JOB_MAX_SECS,
            Some("soon-secret-looking"),
        )]))
        .unwrap_err();
    let text = e.join(" ");
    assert!(text.contains(vars::JOB_MAX_SECS), "{text}");
    assert!(!text.contains("soon-secret-looking"), "{text}");
    assert!(!settings_file(&t).exists(), "nothing was written");
    assert_eq!(manager.unwrap().current_settings().job_max, None);
    // A pair that is only valid together is checked together.
    let e = r
        .save_settings(&changes(&[(vars::RAM_LOW_MB, Some("100"))]))
        .unwrap_err();
    assert!(!e.is_empty());
    assert!(!settings_file(&t).exists());
}

#[tokio::test]
async fn a_variable_outside_the_list_cannot_be_saved_from_the_page() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, _) = reloader(&t, &file, false).await;
    for var in [
        vars::BIND_ADDR,
        vars::SANDBOX_RW_BINDS,
        vars::RUNNER_DIR,
        vars::GITHUB_API_URL,
        "RUCHE_NOT_A_VARIABLE",
    ] {
        let e = r.save_settings(&changes(&[(var, Some("x"))])).unwrap_err();
        assert!(e[0].contains("cannot be changed here"), "{var}: {e:?}");
    }
    assert!(!settings_file(&t).exists());
}

#[tokio::test]
async fn a_saved_value_survives_a_reload_and_a_restart_reads_it() {
    let t = TempDir::new();
    let file = t.path().join("ruche.env");
    write_env_file(&file, FILE_V1);
    let (r, manager) = reloader(&t, &file, true).await;
    r.save_settings(&changes(&[(vars::JOB_MAX_SECS, Some("600"))]))
        .unwrap();
    // The env file changes something else, and SIGHUP reads everything again: the saved value stays.
    write_env_file(&file, &FILE_V1.replace("IDLE_RUNNERS=1", "IDLE_RUNNERS=2"));
    r.reload();
    assert_eq!(
        manager.unwrap().current_settings().job_max,
        Some(Duration::from_secs(600))
    );
    // A new process (a start) reads the same value from the file.
    let loaded = Config::load(&env_for(&t, &file)).unwrap();
    assert_eq!(
        loaded.values.get(vars::JOB_MAX_SECS).map(String::as_str),
        Some("600")
    );
    assert!(loaded.from_settings.contains(vars::JOB_MAX_SECS));
}
