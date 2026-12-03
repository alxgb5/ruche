use super::*;
use crate::testutil::TempDir;
use std::os::unix::fs::PermissionsExt;

fn sample() -> State {
    State {
        version: VERSION,
        repos: vec!["o/a".to_string(), "o/b".to_string()],
        slots: vec![SlotRecord {
            id: "s1".to_string(),
            repo: "o/a".to_string(),
            runner_id: 7,
            runner_name: "ruche-s1".to_string(),
        }],
        pending: vec![PendingCleanup {
            repo: "o/a".to_string(),
            runner_id: 3,
        }],
    }
}

#[test]
fn missing_file_is_an_empty_state() {
    let t = TempDir::new();
    assert_eq!(Store::new(t.path()).load().unwrap(), State::default());
}

#[test]
fn state_round_trips() {
    let t = TempDir::new();
    let s = Store::new(t.path());
    s.save(&sample()).unwrap();
    assert_eq!(s.load().unwrap(), sample());
}

#[test]
fn file_is_private_and_no_temporary_file_stays() {
    let t = TempDir::new();
    let s = Store::new(t.path());
    s.save(&sample()).unwrap();
    s.save(&State::default()).unwrap();
    assert_eq!(
        fs::metadata(s.path()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!t.path().join(TEMP_NAME).exists());
}

#[test]
fn corrupt_file_is_reported_and_left_alone() {
    let t = TempDir::new();
    let path = t.file(FILE_NAME, "{ this is not json");
    let err = Store::new(t.path()).load().unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)));
    assert!(
        !err.to_string().contains("this is not json"),
        "content is never echoed"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "{ this is not json");
}

#[test]
fn unknown_version_is_refused() {
    let t = TempDir::new();
    t.file(
        FILE_NAME,
        r#"{"version":99,"repos":[],"slots":[],"pending":[]}"#,
    );
    assert!(matches!(
        Store::new(t.path()).load().unwrap_err(),
        Error::Corrupt(_)
    ));
}

#[test]
fn failed_write_leaves_the_old_state() {
    let t = TempDir::new();
    let s = Store::new(t.path());
    s.save(&sample()).unwrap();
    let broken = Store::new(&t.path().join("does-not-exist"));
    assert!(broken.save(&sample()).is_err());
    assert_eq!(s.load().unwrap(), sample());
}

#[test]
fn a_second_instance_cannot_take_the_same_data_directory() {
    let t = TempDir::new();
    let first = lock_instance(t.path()).unwrap();
    assert!(first.is_some());
    assert!(
        lock_instance(t.path()).unwrap().is_none(),
        "refused while the first holds it"
    );
    let other = TempDir::new();
    assert!(
        lock_instance(other.path()).unwrap().is_some(),
        "another data directory is free"
    );
    drop(first);
    assert!(
        lock_instance(t.path()).unwrap().is_some(),
        "free again once released"
    );
    assert_eq!(
        fs::metadata(t.path().join(LOCK_NAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn state_holds_only_names_and_numbers() {
    let text = serde_json::to_string(&sample()).unwrap();
    for word in ["token", "password", "secret", "jit", "credential"] {
        assert!(!text.to_lowercase().contains(word), "{word}");
    }
}

/// One directory of `tests/formats` per published version of Ruche (`docs/state-formats.md`).
#[test]
fn the_state_files_of_every_version_are_read() {
    for (version, set) in crate::testutil::format_sets() {
        let t = TempDir::new();
        fs::copy(set.join(FILE_NAME), t.path().join(FILE_NAME)).unwrap();
        let state = Store::new(t.path())
            .load()
            .unwrap_or_else(|e| panic!("{version}: {e}"));
        assert_eq!(state.repos, ["example-owner/example-repo"], "{version}");
        assert_eq!(state.slots[0].runner_id, 7, "{version}");
        assert_eq!(state.pending[0].runner_id, 3, "{version}");
    }
}

/// A change of what is written must come with a new format number and a new set of files.
#[test]
fn what_is_written_matches_the_newest_set() {
    let (version, set) = crate::testutil::format_sets().pop().unwrap();
    let expected: serde_json::Value =
        serde_json::from_slice(&fs::read(set.join(FILE_NAME)).unwrap()).unwrap();
    let t = TempDir::new();
    fs::copy(set.join(FILE_NAME), t.path().join(FILE_NAME)).unwrap();
    let store = Store::new(t.path());
    store.save(&store.load().unwrap()).unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    assert_eq!(written, expected, "the format changed since {version}");
}
