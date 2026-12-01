use super::*;
use crate::config::vars;
use crate::testutil::TempDir;
use std::fs;

fn env_for(t: &TempDir, file: &std::path::Path) -> HashMap<String, String> {
    let data = t.dir("data");
    let runner = t.dir("runner");
    t.file("runner/run.sh", "");
    let mut e = HashMap::new();
    for (k, v) in [
        (vars::DATA_DIR, data.to_str().unwrap()),
        (vars::MODE, "persistent"),
        (vars::SHUTDOWN_GRACE_SECS, "30"),
        (vars::RESTART_BACKOFF_MIN_SECS, "2"),
        (vars::RESTART_BACKOFF_MAX_SECS, "300"),
        (vars::RUNNER_DIR, runner.to_str().unwrap()),
        (vars::RUNNER_ENTRYPOINT, "run.sh"),
        (vars::SANDBOX, "none"),
        (vars::ENV_FILE, file.to_str().unwrap()),
    ] {
        e.insert(k.to_string(), v.to_string());
    }
    e
}

fn reloader(t: &TempDir, file: &std::path::Path) -> Reloader {
    let env = env_for(t, file);
    let loaded = Config::load(&env).unwrap();
    Reloader::new(env, None, config::describe(&loaded.values))
}

#[test]
fn a_valid_change_in_the_env_file_is_applied_and_shown() {
    let t = TempDir::new();
    let file = t.file("ruche.env", "RUCHE_LOG_LEVEL=info\n");
    let r = reloader(&t, &file);
    assert!(r.config_text().contains("RUCHE_LOG_LEVEL=info"));
    fs::write(&file, "RUCHE_LOG_LEVEL=debug\n").unwrap();
    assert_eq!(
        r.reload(),
        Outcome::Applied {
            restart_needed: vec![]
        }
    );
    assert!(r.config_text().contains("RUCHE_LOG_LEVEL=debug"));
}

#[test]
fn an_invalid_reload_changes_nothing_and_names_the_variable_not_the_value() {
    let t = TempDir::new();
    let file = t.file("ruche.env", "RUCHE_LOG_LEVEL=info\n");
    let r = reloader(&t, &file);
    let before = r.config_text();
    fs::write(&file, "RUCHE_LOG_LEVEL=very-secret-looking-typo\n").unwrap();
    match r.reload() {
        Outcome::Rejected(lines) => {
            assert!(lines.iter().any(|l| l.starts_with(vars::LOG_LEVEL)));
            assert!(!lines.join(" ").contains("very-secret-looking-typo"));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        r.config_text(),
        before,
        "the shown configuration is the running one"
    );
    // Fixed again: applied.
    fs::write(&file, "RUCHE_LOG_LEVEL=warn\n").unwrap();
    assert!(matches!(r.reload(), Outcome::Applied { .. }));
}

#[test]
fn a_missing_env_file_is_a_refusal_not_a_crash() {
    let t = TempDir::new();
    let file = t.file("ruche.env", "RUCHE_LOG_LEVEL=info\n");
    let r = reloader(&t, &file);
    fs::remove_file(&file).unwrap();
    assert!(matches!(r.reload(), Outcome::Rejected(_)));
}

#[test]
fn the_shown_configuration_never_holds_a_secret() {
    let t = TempDir::new();
    let file = t.file(
        "ruche.env",
        "RUCHE_LOG_LEVEL=info\nRUCHE_GITHUB_TOKEN=tok-in-the-env-file\n",
    );
    fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let r = reloader(&t, &file);
    assert!(r.config_text().contains("RUCHE_GITHUB_TOKEN=set"));
    assert!(!r.config_text().contains("tok-in-the-env-file"));
}
