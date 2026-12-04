use super::*;
use crate::testutil::{MockResponse, MockServer, TempDir};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

// ---------------------------------------------------------------- pure parts

#[test]
fn versions_are_read_and_compared_by_number() {
    assert_eq!(parse_version("v2.338.2"), Some(vec![2, 338, 2]));
    assert_eq!(parse_version("2.338.2"), Some(vec![2, 338, 2]));
    assert_eq!(parse_version("2.338.2-beta"), None);
    assert_eq!(parse_version("latest"), None);
    assert_eq!(parse_version("7"), None, "a lone number is not a version");
    assert_eq!(version_in_output("2.338.2\n"), Some(vec![2, 338, 2]));
    assert_eq!(
        version_in_output("Version 2.9.0 (build x)"),
        Some(vec![2, 9, 0])
    );
    assert_eq!(version_in_output("nothing here"), None);
    assert!(newer(&[2, 339, 0], &[2, 338, 9]));
    assert!(newer(&[2, 10, 0], &[2, 9, 0]), "numbers, not text");
    assert!(!newer(&[2, 338, 2], &[2, 338, 2]));
    assert!(!newer(&[2, 338], &[2, 338, 0]));
    assert!(!newer(&[2, 337, 9], &[2, 338, 0]), "never a downgrade");
    assert_eq!(show_version(&[2, 338, 2]), "2.338.2");
}

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn the_checksum_comes_from_the_line_of_the_archive() {
    let notes = format!(
        "## Runner\n- actions-runner-linux-x64-2.9.0.tar.gz <!-- BEGIN SHA linux-x64 -->{SHA_A}<!-- END SHA linux-x64 -->\n- actions-runner-linux-arm64-2.9.0.tar.gz <!-- BEGIN SHA linux-arm64 -->{SHA_B}<!-- END SHA linux-arm64 -->\n"
    );
    assert_eq!(
        expected_sha(&notes, "actions-runner-linux-x64-2.9.0.tar.gz").unwrap(),
        SHA_A
    );
    assert_eq!(
        expected_sha(&notes, "actions-runner-linux-arm64-2.9.0.tar.gz").unwrap(),
        SHA_B
    );
    // Upper case is the same hash.
    let upper = format!("x.tar.gz {}", SHA_A.to_uppercase());
    assert_eq!(expected_sha(&upper, "x.tar.gz").unwrap(), SHA_A);
}

#[test]
fn a_missing_doubtful_or_ambiguous_checksum_is_refused() {
    let none = "- x.tar.gz has no hash\n- other.tar.gz ".to_string() + SHA_A;
    assert!(
        expected_sha(&none, "x.tar.gz")
            .unwrap_err()
            .0
            .contains("no SHA-256")
    );
    let two = format!("x.tar.gz {SHA_A}\nx.tar.gz again {SHA_B}");
    assert!(
        expected_sha(&two, "x.tar.gz")
            .unwrap_err()
            .0
            .contains("several")
    );
    // A longer run of digits is not a SHA-256.
    let long = format!("x.tar.gz {SHA_A}ab");
    assert!(expected_sha(&long, "x.tar.gz").is_err());
    let short = "x.tar.gz abcdef";
    assert!(expected_sha(short, "x.tar.gz").is_err());
    // The same hash given twice is fine.
    let same = format!("x.tar.gz {SHA_A}\nx.tar.gz {SHA_A}");
    assert_eq!(expected_sha(&same, "x.tar.gz").unwrap(), SHA_A);
}

#[test]
fn links_must_stay_inside_the_directory() {
    let p = Path::new;
    assert!(link_stays_inside(p("a/b/link"), p("../lib/x.js")));
    assert!(link_stays_inside(p("link"), p("a/b")));
    assert!(!link_stays_inside(p("link"), p("../outside")));
    assert!(!link_stays_inside(p("a/link"), p("../../outside")));
    assert!(!link_stays_inside(p("a/link"), p("/etc/passwd")));
}

#[test]
fn the_scheme_of_the_download_must_match() {
    assert!(same_scheme(
        "https://a.example.test/x",
        "https://b.example.test/y"
    ));
    assert!(!same_scheme(
        "https://a.example.test/x",
        "http://b.example.test/y"
    ));
}

// ---------------------------------------------------------------- archives

/// Fake runner program: prints its version, as the official one does for `--version`.
fn program(version: &str) -> String {
    format!("#!/bin/bash\necho {version}\n")
}

fn targz(build: impl FnOnce(&mut tar::Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
    let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    build(&mut b);
    b.into_inner().unwrap().finish().unwrap()
}

fn add_file(b: &mut tar::Builder<GzEncoder<Vec<u8>>>, path: &str, mode: u32, data: &[u8]) {
    let mut h = tar::Header::new_gnu();
    h.set_size(data.len() as u64);
    h.set_mode(mode);
    h.set_cksum();
    b.append_data(&mut h, path, data).unwrap();
}

/// A header whose name is written raw, so that unsafe names can be tested.
fn add_raw(
    b: &mut tar::Builder<GzEncoder<Vec<u8>>>,
    name: &str,
    kind: tar::EntryType,
    link: Option<&str>,
    data: &[u8],
) {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(kind);
    h.set_size(data.len() as u64);
    h.set_mode(0o644);
    {
        let gnu = h.as_gnu_mut().unwrap();
        gnu.name[..name.len()].copy_from_slice(name.as_bytes());
        if let Some(l) = link {
            gnu.linkname[..l.len()].copy_from_slice(l.as_bytes());
        }
    }
    h.set_cksum();
    b.append(&h, data).unwrap();
}

fn runner_archive(version: &str) -> Vec<u8> {
    targz(|b| {
        add_file(b, "bin/Runner.Listener", 0o755, program(version).as_bytes());
        add_file(b, "externals/lib/tool.js", 0o644, b"js");
        add_raw(
            b,
            "externals/bin/tool",
            tar::EntryType::Symlink,
            Some("../lib/tool.js"),
            b"",
        );
        add_file(b, "run.sh", 0o755, b"#!/bin/bash\n");
    })
}

#[test]
fn a_good_archive_is_unpacked_with_modes_and_links() {
    let t = TempDir::new();
    let archive = t.path().join("a.tar.gz");
    fs::write(&archive, runner_archive("2.9.0")).unwrap();
    let dest = t.path().join("out");
    unpack(&archive, &dest, 1 << 20).unwrap();
    let mode = fs::metadata(dest.join("bin/Runner.Listener"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "executable");
    assert_eq!(
        fs::read_link(dest.join("externals/bin/tool")).unwrap(),
        Path::new("../lib/tool.js")
    );
    assert_eq!(
        fs::read_to_string(dest.join("externals/bin/tool")).unwrap(),
        "js"
    );
}

#[test]
fn unsafe_archives_are_refused_and_nothing_is_written_outside() {
    let t = TempDir::new();
    let outside = t.path().join("outside");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "parent path",
            targz(|b| add_raw(b, "../outside", tar::EntryType::Regular, None, b"x")),
        ),
        (
            "deep parent path",
            targz(|b| add_raw(b, "a/../../outside", tar::EntryType::Regular, None, b"x")),
        ),
        (
            "absolute path",
            targz(|b| {
                add_raw(
                    b,
                    "/tmp/ruche-test-absolute",
                    tar::EntryType::Regular,
                    None,
                    b"x",
                )
            }),
        ),
        (
            "link out",
            targz(|b| add_raw(b, "l", tar::EntryType::Symlink, Some("../outside"), b"")),
        ),
        (
            "absolute link",
            targz(|b| add_raw(b, "l", tar::EntryType::Symlink, Some("/etc"), b"")),
        ),
        (
            "hard link",
            targz(|b| {
                add_file(b, "f", 0o644, b"x");
                add_raw(b, "h", tar::EntryType::Link, Some("f"), b"");
            }),
        ),
        (
            "device",
            targz(|b| add_raw(b, "d", tar::EntryType::Char, None, b"")),
        ),
        (
            "fifo",
            targz(|b| add_raw(b, "p", tar::EntryType::Fifo, None, b"")),
        ),
    ];
    for (label, data) in cases {
        let archive = t.path().join("bad.tar.gz");
        fs::write(&archive, data).unwrap();
        let dest = t.path().join("dest");
        let _ = fs::remove_dir_all(&dest);
        assert!(
            unpack(&archive, &dest, 1 << 20).is_err(),
            "{label} must be refused"
        );
        assert!(!outside.exists(), "{label}: nothing outside");
    }
    assert!(!Path::new("/tmp/ruche-test-absolute").exists());
}

#[test]
fn a_link_cannot_be_used_to_write_elsewhere() {
    // `l` points inside, then a file is written "through" it: files are written first and links
    // last, and a link whose target leaves the directory is refused anyway.
    let t = TempDir::new();
    let archive = t.path().join("a.tar.gz");
    fs::write(
        &archive,
        targz(|b| {
            add_raw(b, "l", tar::EntryType::Symlink, Some("sub"), b"");
            add_file(b, "l/evil", 0o644, b"x");
        }),
    )
    .unwrap();
    let dest = t.path().join("dest");
    let _ = unpack(&archive, &dest, 1 << 20);
    assert!(!dest.join("sub/evil").exists() || !t.path().join("sub").exists());
    assert!(!t.path().join("evil").exists());
}

#[test]
fn the_unpacked_size_is_limited() {
    let t = TempDir::new();
    let archive = t.path().join("a.tar.gz");
    fs::write(
        &archive,
        targz(|b| add_file(b, "big", 0o644, &vec![0u8; 5000])),
    )
    .unwrap();
    let err = unpack(&archive, &t.path().join("dest"), 1000).unwrap_err();
    assert!(err.0.contains("MAX_UNPACKED"), "{err}");
}

/// Runs a program directly to read its version (tests only: Ruche itself runs it like a job).
async fn program_version(
    dir: &Path,
    entrypoint: &Path,
    check_args: &[String],
    limit: Duration,
) -> Result<Vec<u64>, Error> {
    let mut command = tokio::process::Command::new(dir.join(entrypoint));
    command
        .args(check_args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| Error("no answer in time".to_string()))?
        .map_err(|e| Error(format!("cannot run the runner: {e}")))?;
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    version_in_output(&text).ok_or_else(|| Error("no version".to_string()))
}

// ---------------------------------------------------------------- one attempt

struct Fake {
    busy: AtomicBool,
    refuse_hold: AtomicBool,
    holds: AtomicUsize,
    releases: AtomicUsize,
    installed: AtomicUsize,
}

impl Fake {
    fn new() -> Fake {
        Fake {
            busy: AtomicBool::new(false),
            refuse_hold: AtomicBool::new(false),
            holds: AtomicUsize::new(0),
            releases: AtomicUsize::new(0),
            installed: AtomicUsize::new(0),
        }
    }
}

impl Hooks for Fake {
    fn job_running(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    async fn hold(&self) -> Result<(), String> {
        if self.refuse_hold.load(Ordering::SeqCst) {
            return Err("a job is running".to_string());
        }
        self.holds.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn release(&self) {
        self.releases.fetch_add(1, Ordering::SeqCst);
    }
    async fn read_version(&self, dir: &Path) -> Result<Vec<u64>, String> {
        program_version(
            dir,
            Path::new("bin/Runner.Listener"),
            &["--version".to_string()],
            Duration::from_secs(10),
        )
        .await
        .map_err(|e| e.0)
    }
    fn installed(&self, old: PathBuf) {
        let _ = remove_all(&old);
        self.installed.fetch_add(1, Ordering::SeqCst);
    }
}

fn sha_of(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

struct Scene {
    t: TempDir,
    server: MockServer,
    updater: Updater,
    runner: PathBuf,
    parent_files: Mutex<()>,
}

/// A runner directory at `version`, and a server offering the release `offered`. `tweak` changes
/// what the server says: (archive bytes, notes hash, declared size).
async fn scene(
    version: &str,
    offered: &str,
    persistent: bool,
    tweak: impl FnOnce(&mut Vec<u8>, &mut String, &mut Option<u64>) + Send + 'static,
) -> Scene {
    let t = TempDir::new();
    let runner = t.dir("home/runner");
    t.file("home/runner/bin/Runner.Listener", &program(version));
    fs::set_permissions(
        runner.join("bin/Runner.Listener"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    t.file("home/runner/.runner", "{\"registration\":1}");
    t.file("home/runner/.credentials", "{\"secret\":1}");
    fs::set_permissions(
        runner.join(".credentials"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let mut archive = runner_archive(offered);
    let mut hash = String::new();
    let mut declared = None;
    let asset = format!("runner-linux-x64-{offered}.tar.gz");
    // The hash is of the real bytes unless the test changes it.
    hash.push_str(&sha_of(&archive));
    tweak(&mut archive, &mut hash, &mut declared);
    let size = declared.unwrap_or(archive.len() as u64);
    let served = archive.clone();
    let server = MockServer::start_with_url(move |base| {
        let asset = asset.clone();
        let hash = hash.clone();
        let tag = format!("v{offered}");
        move |r| {
            if r.request_line.starts_with("GET /release") {
                let body = serde_json::json!({
                    "tag_name": tag,
                    "body": format!("- {asset} <!-- BEGIN SHA x -->{hash}<!-- END SHA x -->"),
                    "assets": [{"name": asset, "browser_download_url": format!("{base}/download/{asset}"), "size": size}],
                });
                MockResponse::json(200, &body.to_string())
            } else if r.request_line.starts_with("GET /download/") {
                MockResponse::bytes(200, served.clone())
            } else {
                MockResponse::json(404, "{}")
            }
        }
    })
    .await;
    let settings = Settings {
        releases_api_url: format!("{}/release", server.url()),
        asset_pattern: "runner-linux-x64-{version}.tar.gz".to_string(),
        interval: Duration::from_secs(3600),
        max_download: 1 << 20,
        max_unpacked: 1 << 20,
        timeout: Duration::from_secs(10),
        runner_dir: runner.clone(),
        entrypoint: PathBuf::from("bin/Runner.Listener"),
        check_args: vec!["--version".to_string()],
        data_dir: t.dir("data"),
        persistent,
    };
    let updater = Updater::new(settings, "ruche-test/0").unwrap();
    Scene {
        t,
        server,
        updater,
        runner,
        parent_files: Mutex::new(()),
    }
}

fn leftovers(s: &Scene) -> Vec<String> {
    let _ = &s.parent_files;
    let mut v: Vec<String> = fs::read_dir(s.runner.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with('.'))
        .collect();
    v.extend(
        fs::read_dir(s.t.path().join("data/updates"))
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    );
    v
}

async fn installed_version(s: &Scene) -> Vec<u64> {
    program_version(
        &s.runner,
        Path::new("bin/Runner.Listener"),
        &["--version".to_string()],
        Duration::from_secs(5),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_newer_runner_is_downloaded_checked_and_installed() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    let hooks = Fake::new();
    let out = s.updater.run_once(&hooks).await.unwrap();
    assert_eq!(
        out,
        Outcome::Updated {
            from: "2.8.0".into(),
            to: "2.9.0".into()
        }
    );
    assert_eq!(installed_version(&s).await, vec![2, 9, 0]);
    assert_eq!(
        (
            hooks.holds.load(Ordering::SeqCst),
            hooks.releases.load(Ordering::SeqCst),
            hooks.installed.load(Ordering::SeqCst)
        ),
        (1, 1, 1)
    );
    assert!(
        leftovers(&s).is_empty(),
        "no staging, old copy or download left: {:?}",
        leftovers(&s)
    );
    assert!(s.runner.join("externals/bin/tool").exists());
}

#[tokio::test]
async fn the_credentials_of_the_release_request_are_never_sent() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    s.updater.run_once(&Fake::new()).await.unwrap();
    for r in s.server.recorded() {
        assert!(!r.headers.contains_key("authorization"), "{r:?}");
    }
}

#[tokio::test]
async fn the_same_or_an_older_release_changes_nothing() {
    for offered in ["2.8.0", "2.7.0"] {
        let s = scene("2.8.0", offered, false, |_, _, _| {}).await;
        let hooks = Fake::new();
        assert_eq!(
            s.updater.run_once(&hooks).await.unwrap(),
            Outcome::UpToDate("2.8.0".into())
        );
        assert_eq!(hooks.holds.load(Ordering::SeqCst), 0);
        assert!(
            !s.server
                .recorded()
                .iter()
                .any(|r| r.request_line.contains("/download/")),
            "no download"
        );
    }
}

#[tokio::test]
async fn a_checksum_that_does_not_match_installs_nothing() {
    let s = scene("2.8.0", "2.9.0", false, |_, hash, _| {
        *hash = SHA_A.to_string()
    })
    .await;
    let hooks = Fake::new();
    let e = s.updater.run_once(&hooks).await.unwrap_err();
    assert!(e.0.contains("SHA-256"), "{e}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    assert_eq!(
        hooks.holds.load(Ordering::SeqCst),
        0,
        "the runner was not even touched"
    );
    assert!(leftovers(&s).is_empty(), "{:?}", leftovers(&s));
}

#[tokio::test]
async fn release_notes_without_a_checksum_install_nothing() {
    let s = scene("2.8.0", "2.9.0", false, |_, hash, _| hash.clear()).await;
    let e = s.updater.run_once(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("SHA-256"), "{e}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    assert!(
        !s.server
            .recorded()
            .iter()
            .any(|r| r.request_line.contains("/download/")),
        "nothing downloaded without a checksum"
    );
}

#[tokio::test]
async fn an_archive_over_the_limit_or_different_from_its_announcement_is_refused() {
    // Announced bigger than the limit.
    let s = scene("2.8.0", "2.9.0", false, |_, _, d| *d = Some(5 << 20)).await;
    assert!(
        s.updater
            .run_once(&Fake::new())
            .await
            .unwrap_err()
            .0
            .contains("MAX_DOWNLOAD")
    );
    assert!(
        !s.server
            .recorded()
            .iter()
            .any(|r| r.request_line.contains("/download/"))
    );
    // Announced smaller than what comes.
    let s = scene("2.8.0", "2.9.0", false, |_, _, d| *d = Some(10)).await;
    let e = s.updater.run_once(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("bigger than announced"), "{e}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    // Announced bigger than what comes (cut download).
    let s = scene("2.8.0", "2.9.0", false, |a, _, d| {
        *d = Some(a.len() as u64 + 100)
    })
    .await;
    let e = s.updater.run_once(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("the release says"), "{e}");
    assert!(leftovers(&s).is_empty());
}

#[tokio::test]
async fn a_new_runner_that_reports_another_version_is_not_installed() {
    // The archive holds 2.7.5 but the release is named 2.9.0 (and the hash is right).
    let s = scene("2.8.0", "2.9.0", false, |a, hash, _| {
        *a = runner_archive("2.7.5");
        *hash = sha_of(a);
    })
    .await;
    let hooks = Fake::new();
    let e = s.updater.run_once(&hooks).await.unwrap_err();
    assert!(e.0.contains("reports 2.7.5 instead of 2.9.0"), "{e}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    assert_eq!(hooks.holds.load(Ordering::SeqCst), 0);
    assert!(leftovers(&s).is_empty());
}

#[tokio::test]
async fn an_unsafe_archive_with_the_right_checksum_is_still_refused() {
    let s = scene("2.8.0", "2.9.0", false, |a, hash, _| {
        *a = targz(|b| add_raw(b, "../escape", tar::EntryType::Regular, None, b"x"));
        *hash = sha_of(a);
    })
    .await;
    let e = s.updater.run_once(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("outside"), "{e}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    assert!(!s.runner.parent().unwrap().join("escape").exists());
}

#[tokio::test]
async fn persistent_mode_waits_while_a_job_runs_and_keeps_the_registration() {
    let s = scene("2.8.0", "2.9.0", true, |_, _, _| {}).await;
    let hooks = Fake::new();
    hooks.busy.store(true, Ordering::SeqCst);
    assert_eq!(
        s.updater.run_once(&hooks).await.unwrap(),
        Outcome::Postponed("2.9.0".into())
    );
    assert!(
        !s.server
            .recorded()
            .iter()
            .any(|r| r.request_line.contains("/download/")),
        "nothing downloaded while a job runs"
    );
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    // A job that starts while the archive is prepared: the hold is refused, nothing is installed.
    hooks.busy.store(false, Ordering::SeqCst);
    hooks.refuse_hold.store(true, Ordering::SeqCst);
    let out = s.updater.run_once(&hooks).await.unwrap();
    assert!(matches!(out, Outcome::Postponed(_)), "{out:?}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    assert!(leftovers(&s).is_empty(), "{:?}", leftovers(&s));
    // Idle: updated, with the registration files copied (same content, same mode).
    hooks.refuse_hold.store(false, Ordering::SeqCst);
    s.updater.run_once(&hooks).await.unwrap();
    assert_eq!(installed_version(&s).await, vec![2, 9, 0]);
    assert_eq!(
        fs::read_to_string(s.runner.join(".runner")).unwrap(),
        "{\"registration\":1}"
    );
    assert_eq!(
        fs::read_to_string(s.runner.join(".credentials")).unwrap(),
        "{\"secret\":1}"
    );
    let mode = fs::metadata(s.runner.join(".credentials"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[tokio::test]
async fn the_just_in_time_mode_does_not_copy_registration_files() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    s.updater.run_once(&Fake::new()).await.unwrap();
    assert!(!s.runner.join(".credentials").exists());
}

#[tokio::test]
async fn a_failed_exchange_puts_the_old_runner_back() {
    let t = TempDir::new();
    let dir = t.dir("home/runner");
    t.file("home/runner/marker", "old");
    let staged = t.path().join("home/does-not-exist");
    let e = exchange(&dir, &staged, false).unwrap_err();
    assert!(e.0.contains("cannot put the new runner in place"), "{e}");
    assert_eq!(
        fs::read_to_string(dir.join("marker")).unwrap(),
        "old",
        "the old runner is back"
    );
}

#[tokio::test]
async fn an_unreachable_release_address_is_a_plain_error() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    let mut settings = s.updater.settings.clone();
    settings.releases_api_url = "http://127.0.0.1:9/release".to_string();
    let u = Updater::new(settings, "ruche-test/0").unwrap();
    let e = u.run_once(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("cannot read the latest release"), "{e}");
    assert!(!e.0.contains("127.0.0.1"), "no address in the message: {e}");
}

// ---------------------------------------------------------------- review points of #11

#[test]
fn a_chain_of_links_that_climbs_out_is_refused_after_unpacking() {
    // `x -> ../..` is inside (the root), `q -> x/../..` looks fine lexically but resolves two
    // levels above the new directory.
    let t = TempDir::new();
    let archive = t.path().join("a.tar.gz");
    fs::write(
        &archive,
        targz(|b| {
            add_raw(b, "d1/d2/x", tar::EntryType::Symlink, Some("../.."), b"");
            add_raw(b, "d1/d2/q", tar::EntryType::Symlink, Some("x/../.."), b"");
        }),
    )
    .unwrap();
    let e = unpack(&archive, &t.path().join("dest"), 1 << 20).unwrap_err();
    assert!(e.0.contains("leaves its directory"), "{e}");
}

#[test]
fn a_link_to_nothing_is_refused() {
    let t = TempDir::new();
    let archive = t.path().join("a.tar.gz");
    fs::write(
        &archive,
        targz(|b| add_raw(b, "l", tar::EntryType::Symlink, Some("missing"), b"")),
    )
    .unwrap();
    let e = unpack(&archive, &t.path().join("dest"), 1 << 20).unwrap_err();
    assert!(e.0.contains("points nowhere"), "{e}");
}

#[tokio::test]
async fn a_registration_name_planted_as_a_link_in_the_archive_cannot_redirect_the_copy() {
    // The archive makes `.credentials` a link to the runner script; copying the registration
    // over it must replace the link, not write through it.
    let s = scene("2.8.0", "2.9.0", true, |a, hash, _| {
        *a = targz(|b| {
            add_file(b, "bin/Runner.Listener", 0o755, program("2.9.0").as_bytes());
            add_raw(
                b,
                ".credentials",
                tar::EntryType::Symlink,
                Some("bin/Runner.Listener"),
                b"",
            );
            add_raw(
                b,
                ".runner",
                tar::EntryType::Symlink,
                Some("bin/Runner.Listener"),
                b"",
            );
        });
        *hash = sha_of(a);
    })
    .await;
    s.updater.run_once(&Fake::new()).await.unwrap();
    let meta = fs::symlink_metadata(s.runner.join(".credentials")).unwrap();
    assert!(meta.file_type().is_file(), "a regular file, not a link");
    assert_eq!(
        fs::read_to_string(s.runner.join(".credentials")).unwrap(),
        "{\"secret\":1}"
    );
    assert_eq!(
        fs::read_to_string(s.runner.join(".runner")).unwrap(),
        "{\"registration\":1}"
    );
    assert_eq!(
        fs::read_to_string(s.runner.join("bin/Runner.Listener")).unwrap(),
        program("2.9.0"),
        "the program was not overwritten"
    );
}

#[tokio::test]
async fn a_release_answer_over_the_limit_is_refused() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    let mut settings = s.updater.settings.clone();
    settings.max_download = 10; // smaller than any release answer
    let u = Updater::new(settings, "ruche-test/0").unwrap();
    let e = u.run_once(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("too big"), "{e}");
}

#[test]
fn leftovers_are_removed_only_when_the_runner_directory_is_there() {
    let t = TempDir::new();
    let dir = t.dir("home/runner");
    let stale_new = t.dir("home/.runner.ruche-new");
    let stale_old = t.dir("home/.runner.ruche-old-123");
    let unrelated = t.dir("home/.other.ruche-new");
    remove_leftovers(&dir);
    assert!(!stale_new.exists() && !stale_old.exists());
    assert!(unrelated.exists(), "other names are left alone");
    // The runner directory is missing: the old copy may be the only one, keep it.
    let t = TempDir::new();
    let old = t.dir("home/.runner.ruche-old-123");
    remove_leftovers(&t.path().join("home/runner"));
    assert!(old.exists());
}

// ---------------------------------------------------------------- the first runner

#[tokio::test]
async fn the_first_runner_is_installed_where_there_is_none() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    fs::remove_dir_all(&s.runner).unwrap();
    let hooks = Fake::new();
    assert_eq!(s.updater.install_first(&hooks).await.unwrap(), "2.9.0");
    assert_eq!(installed_version(&s).await, vec![2, 9, 0]);
    assert!(s.runner.join("externals/bin/tool").exists());
    assert_eq!(
        (
            hooks.holds.load(Ordering::SeqCst),
            hooks.installed.load(Ordering::SeqCst)
        ),
        (0, 0),
        "there is no runner to hold or to retire"
    );
    assert!(leftovers(&s).is_empty(), "{:?}", leftovers(&s));
}

#[tokio::test]
async fn the_first_runner_goes_into_an_empty_directory() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    fs::remove_dir_all(&s.runner).unwrap();
    fs::create_dir_all(&s.runner).unwrap();
    s.updater.install_first(&Fake::new()).await.unwrap();
    assert_eq!(installed_version(&s).await, vec![2, 9, 0]);
    assert!(leftovers(&s).is_empty(), "{:?}", leftovers(&s));
}

#[tokio::test]
async fn nothing_is_ever_replaced_by_the_first_install() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("is not empty"), "{e}");
    assert_eq!(installed_version(&s).await, vec![2, 8, 0]);
    assert_eq!(s.server.count(), 0, "GitHub was not even asked");
    assert!(fs::read_to_string(s.runner.join(".credentials")).is_ok());
}

#[tokio::test]
async fn a_file_where_the_runner_directory_should_be_is_refused() {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    fs::remove_dir_all(&s.runner).unwrap();
    fs::write(&s.runner, "x").unwrap();
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("cannot read"), "{e}");
    assert_eq!(fs::read_to_string(&s.runner).unwrap(), "x");
}

#[tokio::test]
async fn a_wrong_checksum_leaves_the_first_install_undone() {
    let s = scene("2.8.0", "2.9.0", false, |_, hash, _| {
        *hash = SHA_A.to_string()
    })
    .await;
    fs::remove_dir_all(&s.runner).unwrap();
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("SHA-256"), "{e}");
    assert!(!s.runner.exists(), "no runner, and not a half one");
    assert!(leftovers(&s).is_empty(), "{:?}", leftovers(&s));
}

#[tokio::test]
async fn release_notes_without_a_checksum_install_no_first_runner() {
    let s = scene("2.8.0", "2.9.0", false, |_, hash, _| hash.clear()).await;
    fs::remove_dir_all(&s.runner).unwrap();
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("SHA-256"), "{e}");
    assert!(!s.runner.exists());
    assert!(
        !s.server
            .recorded()
            .iter()
            .any(|r| r.request_line.contains("/download/")),
        "nothing downloaded without a checksum"
    );
}

#[tokio::test]
async fn an_unsafe_archive_with_the_right_checksum_is_no_first_runner_either() {
    let s = scene("2.8.0", "2.9.0", false, |a, hash, _| {
        *a = targz(|b| add_raw(b, "../escape", tar::EntryType::Regular, None, b"x"));
        *hash = sha_of(a);
    })
    .await;
    fs::remove_dir_all(&s.runner).unwrap();
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("outside"), "{e}");
    assert!(!s.runner.exists());
    assert!(!s.runner.parent().unwrap().join("escape").exists());
}

#[tokio::test]
async fn a_first_runner_that_reports_another_version_is_not_installed() {
    let s = scene("2.8.0", "2.9.0", false, |a, hash, _| {
        *a = runner_archive("2.7.5");
        *hash = sha_of(a);
    })
    .await;
    fs::remove_dir_all(&s.runner).unwrap();
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("reports 2.7.5 instead of 2.9.0"), "{e}");
    assert!(!s.runner.exists());
}

#[tokio::test]
async fn an_unreachable_release_address_stops_the_first_install_plainly() {
    let mut s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    fs::remove_dir_all(&s.runner).unwrap();
    s.updater.settings.releases_api_url = "http://127.0.0.1:9/release".to_string();
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains("cannot read the latest release"), "{e}");
    assert!(!s.runner.exists());
}

// ---------------------------------------------------------------- what a release can get wrong

/// Points the updater of `s` at a release address whose answers the test chooses: the status and
/// JSON of the release (made from the address of the server), and the status of the download.
async fn answer_with(
    s: &mut Scene,
    status: u16,
    release: impl Fn(&str) -> serde_json::Value + Send + Sync + 'static,
    download: u16,
) -> MockServer {
    let server = MockServer::start_with_url(move |base| {
        move |r: &crate::testutil::Recorded| {
            if r.request_line.starts_with("GET /release") {
                MockResponse::json(status, &release(&base).to_string())
            } else {
                MockResponse::bytes(download, vec![1, 2, 3])
            }
        }
    })
    .await;
    s.updater.settings.releases_api_url = format!("{}/release", server.url());
    server
}

const ASSET: &str = "runner-linux-x64-2.9.0.tar.gz";

/// A release 2.9.0 with the archive of this platform, three bytes at `url`.
fn release_at(url: String) -> serde_json::Value {
    serde_json::json!({
        "tag_name": "v2.9.0",
        "body": format!("- {ASSET} {SHA_A}"),
        "assets": [{"name": ASSET, "browser_download_url": url, "size": 3}],
    })
}

/// The first install fails with `expected`, and leaves neither a runner nor a leftover.
async fn first_install_fails(s: &Scene, expected: &str) {
    let e = s.updater.install_first(&Fake::new()).await.unwrap_err();
    assert!(e.0.contains(expected), "{expected}: {e}");
    assert!(!s.runner.exists(), "{expected}: no runner");
    assert!(leftovers(s).is_empty(), "{expected}: {:?}", leftovers(s));
}

async fn empty_scene() -> Scene {
    let s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
    fs::remove_dir_all(&s.runner).unwrap();
    s
}

#[tokio::test]
async fn a_release_address_that_answers_an_error_installs_nothing() {
    let mut s = empty_scene().await;
    let _server = answer_with(&mut s, 503, |_| serde_json::json!({}), 200).await;
    first_install_fails(&s, "the release address answered 503").await;
}

#[tokio::test]
async fn a_release_answer_that_is_not_a_release_installs_nothing() {
    let mut s = empty_scene().await;
    let _server = answer_with(&mut s, 200, |_| serde_json::json!([1]), 200).await;
    first_install_fails(&s, "the release answer is not valid").await;
}

#[tokio::test]
async fn a_draft_or_a_pre_release_is_never_installed() {
    for flag in ["draft", "prerelease"] {
        let mut s = empty_scene().await;
        let _server = answer_with(
            &mut s,
            200,
            move |base| {
                let mut r = release_at(format!("{base}/a"));
                r[flag] = true.into();
                r
            },
            200,
        )
        .await;
        first_install_fails(&s, "draft or a pre-release").await;

        // An installed runner is simply left as it is.
        let mut s = scene("2.8.0", "2.9.0", false, |_, _, _| {}).await;
        let _server = answer_with(
            &mut s,
            200,
            move |base| {
                let mut r = release_at(format!("{base}/a"));
                r[flag] = true.into();
                r
            },
            200,
        )
        .await;
        assert_eq!(
            s.updater.run_once(&Fake::new()).await.unwrap(),
            Outcome::UpToDate("2.8.0".into()),
            "{flag}"
        );
    }
}

#[tokio::test]
async fn a_release_without_a_version_or_without_this_archive_installs_nothing() {
    let mut s = empty_scene().await;
    let _server = answer_with(
        &mut s,
        200,
        |base| {
            let mut r = release_at(format!("{base}/a"));
            r["tag_name"] = "nightly".into();
            r
        },
        200,
    )
    .await;
    first_install_fails(&s, "no usable version").await;

    let mut s = empty_scene().await;
    let _server = answer_with(
        &mut s,
        200,
        |base| {
            let mut r = release_at(format!("{base}/a"));
            r["assets"][0]["name"] = "runner-for-another-platform.tar.gz".into();
            r
        },
        200,
    )
    .await;
    first_install_fails(&s, &format!("no archive named {ASSET}")).await;
}

#[tokio::test]
async fn an_archive_offered_over_another_protocol_is_not_asked_for() {
    let mut s = empty_scene().await;
    let server = answer_with(
        &mut s,
        200,
        |base| release_at(format!("{}/a", base.replacen("http", "https", 1))),
        200,
    )
    .await;
    first_install_fails(&s, "same protocol").await;
    assert_eq!(server.count(), 1, "only the release was asked for");
}

#[tokio::test]
async fn a_download_that_github_refuses_installs_nothing() {
    let mut s = empty_scene().await;
    let _server = answer_with(&mut s, 200, |base| release_at(format!("{base}/a")), 404).await;
    first_install_fails(&s, "the download answered 404").await;
}

#[tokio::test]
async fn a_new_runner_that_does_not_start_is_not_installed() {
    let s = scene("2.8.0", "2.9.0", false, |a, hash, _| {
        // The program is not executable.
        *a = targz(|b| add_file(b, "bin/Runner.Listener", 0o644, b"#!/bin/bash\n"));
        *hash = sha_of(a);
    })
    .await;
    fs::remove_dir_all(&s.runner).unwrap();
    first_install_fails(&s, "does not start").await;
}

#[tokio::test]
async fn a_redirect_to_another_protocol_is_not_followed() {
    // Nothing listens at the target: had the hop been tried, the error would be a failed connection.
    const ELSEWHERE: &str = "https://127.0.0.1:1/moved";
    for from in ["/release", "/archive"] {
        let mut s = empty_scene().await;
        let server = MockServer::start_with_url(move |base| {
            move |r: &crate::testutil::Recorded| {
                if r.request_line.starts_with(&format!("GET {from} ")) {
                    MockResponse::bytes(302, Vec::new()).header("location", ELSEWHERE)
                } else {
                    let archive = format!("{base}/archive");
                    MockResponse::json(200, &release_at(archive).to_string())
                }
            }
        })
        .await;
        s.updater.settings.releases_api_url = format!("{}/release", server.url());
        // The client is built for the address it was given.
        let u = Updater::new(s.updater.settings.clone(), "ruche-test/0").unwrap();
        s.updater = u;
        first_install_fails(&s, "redirected to another protocol").await;
    }
}
