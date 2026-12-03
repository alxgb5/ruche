use super::*;
use crate::testutil::TempDir;

fn doc() -> Document {
    Document {
        app: Some(AppIdentity {
            client_id: "Iv1.fake-client-id".to_string(),
            client_secret: Secret::new("client-secret-xyz".to_string()),
            slug: "my-ruche".to_string(),
        }),
        tokens: Some(Tokens {
            access: Secret::new("ghu_access-token-abc".to_string()),
            access_expires: Some(1_000),
            refresh: Some(Secret::new("ghr_refresh-token-def".to_string())),
            refresh_expires: Some(2_000),
            login: Some("octo".to_string()),
        }),
        github_token: Some(Secret::new("ghp_typed-token".to_string())),
        password: Some(PasswordRecord {
            salt: vec![1, 2, 3, 4],
            iterations: 7,
            hash: vec![9, 8, 7],
        }),
    }
}

fn vault(t: &TempDir) -> (Vault, PathBuf) {
    let keyfile = t.path().join("key");
    let (key, created) = Key::load_or_create(&keyfile).unwrap();
    assert!(created);
    (Vault::new(t.path().join("vault.bin"), key), keyfile)
}

#[test]
fn what_is_written_is_read_back() {
    let t = TempDir::new();
    let (v, _) = vault(&t);
    assert!(v.read().unwrap().is_none(), "nothing stored yet");
    v.write(&doc()).unwrap();
    let back = v.read().unwrap().unwrap();
    let app = back.app.unwrap();
    assert_eq!(app.client_id, "Iv1.fake-client-id");
    assert_eq!(app.client_secret.expose(), "client-secret-xyz");
    assert_eq!(app.slug, "my-ruche");
    let tokens = back.tokens.unwrap();
    assert_eq!(tokens.access.expose(), "ghu_access-token-abc");
    assert_eq!(tokens.refresh.unwrap().expose(), "ghr_refresh-token-def");
    assert_eq!(
        (tokens.access_expires, tokens.refresh_expires),
        (Some(1_000), Some(2_000))
    );
    assert_eq!(tokens.login.as_deref(), Some("octo"));
    assert_eq!(back.github_token.unwrap().expose(), "ghp_typed-token");
    let p = back.password.unwrap();
    assert_eq!(
        (p.salt, p.iterations, p.hash),
        (vec![1, 2, 3, 4], 7, vec![9, 8, 7])
    );
}

#[test]
fn the_file_holds_no_clear_text_and_is_private() {
    let t = TempDir::new();
    let (v, _) = vault(&t);
    v.write(&doc()).unwrap();
    let raw = fs::read(t.path().join("vault.bin")).unwrap();
    for secret in [
        "client-secret-xyz",
        "ghu_access",
        "ghr_refresh",
        "Iv1.fake",
        "octo",
        "my-ruche",
    ] {
        assert!(
            !raw.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "{secret} must not appear in the file"
        );
    }
    assert!(raw.starts_with(MAGIC));
    let mode = fs::metadata(t.path().join("vault.bin"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert!(
        !t.path().join("vault.tmp").exists(),
        "no temporary file left"
    );
}

#[test]
fn two_writes_of_the_same_content_differ_on_disk() {
    let t = TempDir::new();
    let (v, _) = vault(&t);
    v.write(&doc()).unwrap();
    let first = fs::read(t.path().join("vault.bin")).unwrap();
    v.write(&doc()).unwrap();
    let second = fs::read(t.path().join("vault.bin")).unwrap();
    assert_ne!(first, second, "a fresh nonce each time");
}

#[test]
fn a_wrong_key_or_a_changed_file_is_an_error_and_nothing_is_reset() {
    let t = TempDir::new();
    let (v, _) = vault(&t);
    v.write(&doc()).unwrap();
    let path = t.path().join("vault.bin");
    // Another key.
    let other = Vault::new(
        path.clone(),
        Key::from_hex(&Key::generate_hex().unwrap()).unwrap(),
    );
    let e = other.read().unwrap_err();
    assert!(e.0.contains("wrong key or damaged"), "{e}");
    assert!(!e.0.contains("client-secret"), "no secret in the message");
    assert!(path.exists(), "the file is still there");
    // One flipped byte.
    let mut raw = fs::read(&path).unwrap();
    let last = raw.len() - 1;
    raw[last] ^= 1;
    fs::write(&path, &raw).unwrap();
    assert!(v.read().is_err());
    // Not a store at all, and too short.
    fs::write(&path, b"hello").unwrap();
    assert!(v.read().unwrap_err().0.contains("format"));
    fs::write(&path, b"RGV1").unwrap();
    assert!(v.read().is_err());
}

#[test]
fn a_store_cannot_be_moved_under_another_kind_of_sealed_data() {
    // The associated data is part of the seal: sealing with another one does not open.
    let t = TempDir::new();
    let (v, _) = vault(&t);
    let key = v.key.sealing_key().unwrap();
    let mut buf = b"{}".to_vec();
    let nonce = Nonce::assume_unique_for_key([7u8; NONCE_LEN]);
    key.seal_in_place_append_tag(nonce, Aad::from(b"another purpose"), &mut buf)
        .unwrap();
    let mut file = MAGIC.to_vec();
    file.extend_from_slice(&[7u8; NONCE_LEN]);
    file.extend_from_slice(&buf);
    fs::write(t.path().join("vault.bin"), file).unwrap();
    assert!(v.read().is_err());
}

#[test]
fn the_key_file_is_created_once_private_and_reused() {
    let t = TempDir::new();
    let path = t.path().join("key");
    let (_, created) = Key::load_or_create(&path).unwrap();
    assert!(created);
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text.trim().len(), 64);
    let (again, created) = Key::load_or_create(&path).unwrap();
    assert!(!created, "an existing key is never replaced");
    assert_eq!(again.to_hex(), text.trim());
}

#[test]
fn a_key_file_that_others_can_read_or_that_is_malformed_is_refused() {
    let t = TempDir::new();
    let path = t.path().join("key");
    fs::write(&path, Key::generate_hex().unwrap()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Key::load(&path).unwrap_err().0.contains("0600"));
    for bad in ["", "abc", &"z".repeat(64), &"a".repeat(63), &"a".repeat(65)] {
        fs::write(&path, bad).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Key::load(&path).is_err(), "{bad:?}");
    }
    assert!(Key::load(&t.path().join("missing")).is_err());
}

#[test]
fn debug_output_never_shows_a_secret_or_the_key() {
    let (key, _) = {
        let t = TempDir::new();
        Key::load_or_create(&t.path().join("k")).unwrap()
    };
    assert_eq!(format!("{key:?}"), "[redacted key]");
    let text = format!("{:?}", doc());
    for secret in ["client-secret-xyz", "ghu_access", "ghr_refresh"] {
        assert!(!text.contains(secret), "{text}");
    }
}

#[test]
fn delete_removes_the_store_and_is_harmless_twice() {
    let t = TempDir::new();
    let (v, _) = vault(&t);
    v.write(&doc()).unwrap();
    v.delete().unwrap();
    assert!(v.read().unwrap().is_none());
    v.delete().unwrap();
}

#[test]
fn a_well_sealed_store_with_unreadable_content_is_refused() {
    let t = TempDir::new();
    let (v, _) = vault(&t);
    // Sealed with the right key and purpose, but not what Ruche writes.
    let key = v.key.sealing_key().unwrap();
    let mut buf = b"not json".to_vec();
    let nonce = Nonce::assume_unique_for_key([9u8; NONCE_LEN]);
    key.seal_in_place_append_tag(nonce, Aad::from(AAD), &mut buf)
        .unwrap();
    let mut file = MAGIC.to_vec();
    file.extend_from_slice(&[9u8; NONCE_LEN]);
    file.extend_from_slice(&buf);
    fs::write(t.path().join("vault.bin"), file).unwrap();
    let e = v.read().unwrap_err();
    assert!(e.0.contains("not valid"), "{e}");
}

#[test]
fn a_store_that_cannot_be_read_or_written_says_so_and_leaves_no_temporary_file() {
    let t = TempDir::new();
    let keyfile = t.path().join("key");
    let (key, _) = Key::load_or_create(&keyfile).unwrap();
    // A directory where the file should be.
    let there = Vault::new(t.dir("vault.bin"), key);
    assert!(there.read().unwrap_err().0.contains("cannot read"));
    let e = there.write(&doc()).unwrap_err();
    assert!(e.0.contains("cannot write"), "{e}");
    assert!(!t.path().join("vault.tmp").exists());
    assert!(there.delete().unwrap_err().0.contains("cannot remove"));
    // A parent directory that does not exist.
    let (key, _) = Key::load_or_create(&keyfile).unwrap();
    let nowhere = Vault::new(t.path().join("absent/vault.bin"), key);
    assert!(
        nowhere
            .write(&doc())
            .unwrap_err()
            .0
            .contains("cannot write")
    );
    assert!(nowhere.read().unwrap().is_none());
}

/// What `vault.bin` holds, sealed here with a key made for the test: no key is kept in the tree.
fn seal(path: &Path, keyfile: &Path, plain: &[u8]) {
    let key = Key::load(keyfile).unwrap();
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).unwrap();
    let mut buffer = plain.to_vec();
    key.sealing_key()
        .unwrap()
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(b"ruche vault v1"),
            &mut buffer,
        )
        .unwrap();
    let mut out = b"RGV1".to_vec();
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&buffer);
    fs::write(path, out).unwrap();
}

/// One directory of `tests/formats` per published version of Ruche (`docs/state-formats.md`).
/// The envelope (marker and associated data) is written out above on purpose: changing it in the
/// code makes this fail.
#[test]
fn the_stores_of_every_version_are_read() {
    for (version, set) in crate::testutil::format_sets() {
        let t = TempDir::new();
        let (v, keyfile) = vault(&t);
        let plain = fs::read(set.join("vault.json")).unwrap();
        seal(&t.path().join("vault.bin"), &keyfile, &plain);
        let doc = v
            .read()
            .unwrap_or_else(|e| panic!("{version}: {e}"))
            .unwrap();
        assert_eq!(doc.app.unwrap().slug, "example-app", "{version}");
        assert_eq!(doc.tokens.unwrap().access_expires, Some(1_000), "{version}");
        assert_eq!(doc.password.unwrap().iterations, 7, "{version}");
        assert!(doc.github_token.is_some(), "{version}");
    }
}

/// A change of what is written must come with a new format number and a new set of files.
#[test]
fn what_is_written_matches_the_newest_set() {
    let (version, set) = crate::testutil::format_sets().pop().unwrap();
    let plain = fs::read(set.join("vault.json")).unwrap();
    let expected: serde_json::Value = serde_json::from_slice(&plain).unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&Document::from_json(&plain).unwrap().to_json().unwrap()).unwrap();
    assert_eq!(written, expected, "the format changed since {version}");
}
