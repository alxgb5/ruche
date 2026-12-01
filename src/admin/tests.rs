use super::*;
use crate::testutil::TempDir;
use crate::vault::{Key, Vault};

fn store(t: &TempDir) -> Arc<Shared> {
    let (key, _) = Key::load_or_create(&t.path().join("key")).unwrap();
    Arc::new(Shared::new(Vault::new(t.path().join("vault.bin"), key)))
}

fn iterations() -> NonZeroU32 {
    NonZeroU32::new(1_000).unwrap()
}

fn stored_admin(t: &TempDir, min: Option<usize>) -> Arc<Admin> {
    Admin::new(Settings {
        env: None,
        store: Some(store(t)),
        iterations: Some(iterations()),
        min_chars: min,
    })
    .unwrap()
}

#[test]
fn a_hash_checks_the_right_password_only_and_never_holds_it() {
    let r = hash_password("correct horse", iterations()).unwrap();
    assert!(check_password("correct horse", &r));
    assert!(!check_password("correct horsf", &r));
    assert!(!check_password("", &r));
    assert_eq!(r.iterations, 1_000);
    assert!(!r.hash.windows(5).any(|w| w == b"horse"));
    // Two hashes of the same password differ (salt).
    let r2 = hash_password("correct horse", iterations()).unwrap();
    assert_ne!(r.salt, r2.salt);
    assert_ne!(r.hash, r2.hash);
    let broken = PasswordRecord { iterations: 0, ..r };
    assert!(!check_password("correct horse", &broken));
}

#[test]
fn the_setup_code_has_the_expected_shape() {
    for _ in 0..50 {
        let c = new_setup_code().unwrap();
        assert_eq!(c.len(), 9, "{c}");
        assert_eq!(c.chars().nth(4), Some('-'));
        assert!(
            c.chars()
                .filter(|c| *c != '-')
                .all(|c| c.is_ascii_uppercase() || ('2'..='9').contains(&c))
        );
        assert!(!c.contains(['I', 'O', '0', '1']));
    }
    assert_ne!(new_setup_code().unwrap(), new_setup_code().unwrap());
}

#[tokio::test]
async fn an_environment_password_is_used_as_it_is_and_cannot_be_changed_here() {
    let a = Admin::new(Settings {
        env: Some(Secret::new("from-env".to_string())),
        store: None,
        iterations: None,
        min_chars: None,
    })
    .unwrap();
    assert_eq!(a.source(), Source::Environment);
    assert!(!a.setup_needed() && a.setup_code().is_none() && !a.changeable());
    assert!(a.verify("from-env").await);
    assert!(!a.verify("from-env ").await && !a.verify("").await);
    assert!(
        a.change("from-env", "new", "new")
            .await
            .unwrap_err()
            .0
            .contains("environment")
    );
}

#[tokio::test]
async fn without_any_password_a_setup_code_exists_and_nothing_logs_in() {
    let t = TempDir::new();
    let a = stored_admin(&t, None);
    assert_eq!(a.source(), Source::None);
    assert!(a.setup_needed() && a.setup_code().is_some());
    assert!(!a.verify("").await && !a.verify("anything").await);
}

#[tokio::test]
async fn the_first_setup_needs_the_code_then_the_password_is_stored_hashed() {
    let t = TempDir::new();
    let a = stored_admin(&t, Some(8));
    let code = a.setup_code().unwrap();
    assert!(
        a.complete_setup("WRONG-CODE", "long enough pw", "long enough pw")
            .await
            .unwrap_err()
            .0
            .contains("code is wrong")
    );
    assert!(a.setup_needed(), "a wrong code changes nothing");
    assert!(
        a.complete_setup(&code, "long enough pw", "another one!!")
            .await
            .unwrap_err()
            .0
            .contains("not the same")
    );
    assert!(
        a.complete_setup(&code, "short", "short")
            .await
            .unwrap_err()
            .0
            .contains("at least 8")
    );
    assert!(a.complete_setup(&code, "", "").await.is_err());
    // The code is typed from a terminal: case and spaces do not matter.
    let sloppy = format!(" {} ", code.to_lowercase());
    a.complete_setup(&sloppy, "long enough pw", "long enough pw")
        .await
        .unwrap();
    assert_eq!(a.source(), Source::Store);
    assert!(a.setup_code().is_none(), "single use");
    assert!(a.verify("long enough pw").await && !a.verify("long enough pX").await);
    assert!(
        a.complete_setup(&code, "x", "x")
            .await
            .unwrap_err()
            .0
            .contains("already done")
    );
    // On disk: a hash, not the password.
    let doc = store(&t).read().unwrap();
    let rec = doc.password.unwrap();
    assert!(!format!("{rec:?}").contains("long enough"));
    let raw = std::fs::read(t.path().join("vault.bin")).unwrap();
    assert!(!raw.windows(11).any(|w| w == b"long enough"));
}

#[tokio::test]
async fn a_stored_password_survives_a_restart_and_there_is_no_setup_code_then() {
    let t = TempDir::new();
    let a = stored_admin(&t, None);
    let code = a.setup_code().unwrap();
    a.complete_setup(&code, "pw-one", "pw-one").await.unwrap();
    let again = stored_admin(&t, None);
    assert_eq!(again.source(), Source::Store);
    assert!(again.setup_code().is_none() && !again.setup_needed());
    assert!(again.verify("pw-one").await);
}

#[tokio::test]
async fn changing_the_password_asks_for_the_current_one() {
    let t = TempDir::new();
    let a = stored_admin(&t, Some(4));
    let code = a.setup_code().unwrap();
    a.complete_setup(&code, "pw-one", "pw-one").await.unwrap();
    assert!(
        a.change("nope", "pw-two", "pw-two")
            .await
            .unwrap_err()
            .0
            .contains("current password is wrong")
    );
    assert!(a.verify("pw-one").await, "unchanged");
    assert!(a.change("pw-one", "pw-two", "pw-three").await.is_err());
    assert!(a.change("pw-one", "xy", "xy").await.is_err(), "too short");
    a.change("pw-one", "pw-two", "pw-two").await.unwrap();
    assert!(a.verify("pw-two").await && !a.verify("pw-one").await);
    assert!(stored_admin(&t, None).verify("pw-two").await, "stored");
}

#[tokio::test]
async fn a_store_with_no_room_for_a_password_is_refused_at_start() {
    let e = Admin::new(Settings {
        env: None,
        store: None,
        iterations: None,
        min_chars: None,
    })
    .err()
    .unwrap();
    assert!(e.0.contains("no store"));
}
