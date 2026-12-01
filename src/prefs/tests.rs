use super::*;
use crate::testutil::TempDir;

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn a_missing_file_is_no_saved_value() {
    let t = TempDir::new();
    assert!(read(&t.dir("data")).unwrap().is_empty());
}

#[test]
fn values_are_written_atomically_with_mode_600_and_read_back() {
    let t = TempDir::new();
    let dir = t.dir("data");
    let v = map(&[(vars::IDLE_RUNNERS, "3"), (vars::LOG_LEVEL, "debug")]);
    write(&dir, &v).unwrap();
    assert_eq!(read(&dir).unwrap(), v);
    let mode = fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != FILE)
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // A second write replaces the first.
    write(&dir, &map(&[(vars::IDLE_RUNNERS, "5")])).unwrap();
    assert_eq!(read(&dir).unwrap(), map(&[(vars::IDLE_RUNNERS, "5")]));
}

#[test]
fn the_list_is_closed() {
    let t = TempDir::new();
    let dir = t.dir("data");
    // Writing a name outside the list is refused, and nothing is written.
    let e = write(&dir, &map(&[(vars::BIND_ADDR, "0.0.0.0:80")])).unwrap_err();
    assert!(e.contains(vars::BIND_ADDR), "{e}");
    assert!(!dir.join(FILE).exists());
    // A file that names one is refused at read, not ignored.
    t.file(
        "data/settings.json",
        &format!(r#"{{"values":{{"{}":"x"}}}}"#, vars::SANDBOX_RW_BINDS),
    );
    let e = read(&dir).unwrap_err();
    assert!(e.contains(vars::SANDBOX_RW_BINDS), "{e}");
}

#[test]
fn a_broken_file_is_an_error_that_says_what_to_do() {
    let t = TempDir::new();
    let dir = t.dir("data");
    t.file("data/settings.json", "not json");
    assert!(read(&dir).unwrap_err().contains("delete it"));
    t.file("data/settings.json", r#"{"values":{},"extra":1}"#);
    assert!(
        read(&dir).is_err(),
        "unknown keys of the document are refused"
    );
}

#[test]
fn nothing_that_decides_what_is_run_mounted_opened_or_trusted_is_on_the_list() {
    // The reasons are in SPEC section 4.6: a stolen session must not be able to change these.
    let forbidden = [
        vars::MODE,
        vars::DATA_DIR,
        vars::RUNNER_DIR,
        vars::RUNNER_ENTRYPOINT,
        vars::RUNNER_ARGS,
        vars::RUNNER_CHECK_ARGS,
        vars::RUNNER_WORKER_NAME,
        vars::RUNNER_NAME_PREFIX,
        vars::RUNNER_RELEASES_API_URL,
        vars::RUNNER_ASSET_PATTERN,
        vars::RUNNER_UPDATE_MAX_DOWNLOAD_MB,
        vars::RUNNER_UPDATE_MAX_UNPACKED_MB,
        vars::RUNNER_UPDATE_TIMEOUT_SECS,
        vars::GITHUB_AUTH,
        vars::PUBLIC_URL,
        vars::GITHUB_WEB_URL,
        vars::GITHUB_API_URL,
        vars::GITHUB_API_VERSION,
        vars::TOKEN_STORE_KEY_FILE,
        vars::SANDBOX,
        vars::BWRAP_PATH,
        vars::SANDBOX_NET,
        vars::PASTA_PATH,
        vars::SANDBOX_RO_BINDS,
        vars::SANDBOX_RO_MOUNTS,
        vars::SANDBOX_RW_BINDS,
        vars::SANDBOX_SYMLINKS,
        vars::SANDBOX_PATH,
        vars::SANDBOX_LANG,
        vars::SANDBOX_PASS_ENV,
        vars::SANDBOX_EXTRA_ENV,
        vars::PROC_DIR,
        vars::BIND_ADDR,
        vars::UI_ALLOW_NON_LOOPBACK,
        vars::UI_COOKIE_SECURE,
        vars::UI_TRUSTED_PROXY,
        vars::UI_PASSWORD,
        vars::UI_PASSWORD_FILE,
        vars::PASSWORD_HASH_ITERATIONS,
        vars::UI_LOGIN_MAX_FAILURES,
        vars::UI_LOGIN_LOCK_SECS,
        vars::LOG_FILE,
        vars::ENV_FILE,
        vars::GITHUB_TOKEN,
        vars::GITHUB_TOKEN_FILE,
        vars::GITHUB_APP_CLIENT_SECRET,
    ];
    for name in forbidden {
        assert!(!editable(name), "{name} must stay in the environment");
    }
    // Nothing secret either, by name.
    for f in FIELDS {
        assert!(!vars::SECRETS.contains(&f.var), "{}", f.var);
        assert!(!f.var.ends_with("_FILE") && !f.var.contains("PATH") && !f.var.contains("DIR"));
    }
}

#[test]
fn every_field_is_a_known_variable_listed_once() {
    let mut seen = std::collections::HashSet::new();
    for f in FIELDS {
        assert!(
            vars::ALL.contains(&f.var),
            "{} is not a known variable",
            f.var
        );
        assert!(seen.insert(f.var), "{} is listed twice", f.var);
        assert!(!f.label.is_empty() && !f.help.is_empty() && !f.group.is_empty());
    }
}

#[test]
fn live_and_restart_variables_are_told_apart() {
    assert!(applies_live(vars::IDLE_RUNNERS));
    assert!(applies_live(vars::RUNNER_LABELS));
    assert!(!applies_live(vars::UI_SESSION_TTL_SECS));
    assert!(!applies_live(vars::LOG_LEVEL));
    assert!(!applies_live(vars::RUNNER_AUTO_UPDATE));
}

#[test]
fn the_help_texts_are_plain_text() {
    // The page shows them as they are: no markup characters to look wrong on screen.
    for f in FIELDS {
        assert!(!f.help.contains('`') && !f.label.contains('`'), "{}", f.var);
    }
    let labels = FIELDS
        .iter()
        .find(|f| f.var == vars::RUNNER_LABELS)
        .unwrap();
    assert!(labels.help.contains("GitHub's own runners"));
}
