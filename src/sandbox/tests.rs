use super::*;
use crate::testutil::TempDir;

fn config(kind: SandboxKind) -> Sandbox {
    Sandbox {
        kind,
        bwrap_path: Some(PathBuf::from("/x/bwrap")),
        net: Some(SandboxNet::Host),
        pasta_path: None,
        ro_binds: vec![PathBuf::from("/s/usr"), PathBuf::from("/s/etc-ssl")],
        ro_mounts: vec![],
        rw_binds: vec![PathBuf::from("/s/cache")],
        symlinks: vec![("/s/bin".to_string(), "usr/bin".to_string())],
        path: Some("/s/usr/bin".to_string()),
        lang: Some("C.UTF-8".to_string()),
        pass_env: vec!["HTTPS_PROXY".to_string(), "ABSENT".to_string()],
        extra_env: vec![("EXTRA".to_string(), "1".to_string())],
    }
}

fn text(plan: &Plan) -> Vec<String> {
    plan.args
        .iter()
        .map(|a| a.to_string_lossy().to_string())
        .collect()
}

fn spec<'a>(
    cfg: &'a Sandbox,
    slot: &'a SlotDirs,
    entries: &'a [String],
    args: &'a [String],
) -> Spec<'a> {
    Spec {
        config: cfg,
        runner_dir: Path::new("/r/runner"),
        runner_entries: entries,
        entrypoint: Path::new("bin/Runner.Listener"),
        args,
        slot,
        extra_ro_binds: &[],
    }
}

#[test]
fn bwrap_command_line_snapshot() {
    let cfg = config(SandboxKind::Bwrap);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let entries = vec!["bin".to_string(), "externals".to_string()];
    let args = vec!["run".to_string()];
    let plan = build(&spec(&cfg, &slot, &entries, &args)).unwrap();
    assert_eq!(plan.program, PathBuf::from("/x/bwrap"));
    assert_eq!(plan.cwd, PathBuf::from("/r/runner"));
    let expected = "--unshare-pid --unshare-ipc --unshare-uts --die-with-parent --new-session \
        --ro-bind /s/usr /s/usr --ro-bind /s/etc-ssl /s/etc-ssl \
        --symlink usr/bin /s/bin \
        --proc /proc --dev /dev --tmpfs /dev/shm --tmpfs /tmp \
        --tmpfs /r/runner --ro-bind /r/runner/bin /r/runner/bin --ro-bind /r/runner/externals /r/runner/externals \
        --bind /d/slots/s1/work /r/runner/_work --bind /d/slots/s1/diag /r/runner/_diag \
        --bind /d/slots/s1/home /d/slots/s1/home --bind /d/slots/s1/tmp /d/slots/s1/tmp \
        --bind /s/cache /s/cache \
        --chdir /r/runner /r/runner/bin/Runner.Listener run";
    assert_eq!(text(&plan).join(" "), expected);
}

#[test]
fn runner_directory_is_a_memory_file_system_before_its_read_only_views() {
    let cfg = config(SandboxKind::Bwrap);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let entries = vec!["bin".to_string()];
    let a = text(&build(&spec(&cfg, &slot, &entries, &[])).unwrap());
    let tmpfs = a.iter().position(|x| x == "/r/runner").unwrap();
    assert_eq!(a[tmpfs - 1], "--tmpfs");
    let view = a.iter().position(|x| x == "/r/runner/bin").unwrap();
    let work = a.iter().position(|x| x == "/r/runner/_work").unwrap();
    assert!(tmpfs < view && tmpfs < work, "mount order matters");
    // Nothing writable covers the runner directory: the only binds into it are the two slot dirs.
    let into_runner: Vec<&String> = a
        .windows(3)
        .filter(|w| w[0] == "--bind" && w[2].starts_with("/r/runner"))
        .map(|w| &w[2])
        .collect();
    assert_eq!(into_runner, vec!["/r/runner/_work", "/r/runner/_diag"]);
}

#[test]
fn only_the_slot_and_configured_paths_are_writable() {
    let cfg = config(SandboxKind::Bwrap);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let a = text(&build(&spec(&cfg, &slot, &["bin".to_string()], &[])).unwrap());
    let writable: Vec<&String> = a
        .windows(3)
        .filter(|w| w[0] == "--bind")
        .map(|w| &w[2])
        .collect();
    assert_eq!(
        writable,
        vec![
            "/r/runner/_work",
            "/r/runner/_diag",
            "/d/slots/s1/home",
            "/d/slots/s1/tmp",
            "/s/cache"
        ]
    );
    assert!(
        !a.iter().any(|x| x == "/d/slots/s1/root"),
        "the plain copy is not part of the sandbox"
    );
    assert!(
        !a.iter().any(|x| x == "/d"),
        "the data directory is never mounted as a whole"
    );
}

#[test]
fn no_secret_and_no_environment_on_the_command_line() {
    let cfg = config(SandboxKind::Bwrap);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let a = text(
        &build(&spec(
            &cfg,
            &slot,
            &["bin".to_string()],
            &["run".to_string()],
        ))
        .unwrap(),
    );
    assert!(
        !a.iter()
            .any(|x| x == "--setenv" || x == "--clearenv" || x.contains("JITCONFIG"))
    );
}

#[test]
fn pasta_wraps_the_whole_bwrap_command_and_turns_off_every_shortcut_to_the_host() {
    let mut cfg = config(SandboxKind::Bwrap);
    cfg.net = Some(SandboxNet::Pasta);
    cfg.pasta_path = Some(PathBuf::from("/x/pasta"));
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let entries = vec!["bin".to_string()];
    let host = {
        let mut c = cfg.clone();
        c.net = Some(SandboxNet::Host);
        build(&spec(&c, &slot, &entries, &[])).unwrap()
    };
    let plan = build(&spec(&cfg, &slot, &entries, &[])).unwrap();
    assert_eq!(plan.program, PathBuf::from("/x/pasta"));
    let a = text(&plan);
    let dash = a.iter().position(|x| x == "--").unwrap();
    // Options before the separator, then bwrap and exactly the arguments of the host mode.
    assert_eq!(&a[..dash], PASTA_OPTIONS);
    assert_eq!(a[dash + 1], "/x/bwrap");
    assert_eq!(a[dash + 2..], text(&host)[..]);
    assert!(
        a.contains(&"--no-map-gw".to_string()),
        "the gateway is not a way to the host loopback"
    );
    for flag in ["-t", "-u", "-T", "-U"] {
        let i = a.iter().position(|x| x == flag).unwrap();
        assert_eq!(a[i + 1], "none", "{flag}: no forwarded port");
    }
}

#[test]
fn pasta_without_its_path_is_reported() {
    let mut cfg = config(SandboxKind::Bwrap);
    cfg.net = Some(SandboxNet::Pasta);
    cfg.pasta_path = None;
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    assert!(matches!(
        build(&spec(&cfg, &slot, &["bin".to_string()], &[])),
        Err(Error::Missing(_))
    ));
}

#[test]
fn missing_settings_are_reported() {
    let mut cfg = config(SandboxKind::Bwrap);
    cfg.bwrap_path = None;
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    assert!(matches!(
        build(&spec(&cfg, &slot, &["bin".to_string()], &[])),
        Err(Error::Missing(_))
    ));
}

#[test]
fn plain_run_uses_the_slot_copy() {
    let cfg = config(SandboxKind::None);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let plan = build(&spec(
        &cfg,
        &slot,
        &["bin".to_string()],
        &["run".to_string()],
    ))
    .unwrap();
    assert_eq!(
        plan.program,
        PathBuf::from("/d/slots/s1/root/bin/Runner.Listener")
    );
    assert_eq!(plan.cwd, PathBuf::from("/d/slots/s1/root"));
    assert_eq!(text(&plan), vec!["run"]);
}

#[test]
fn environment_is_built_from_scratch() {
    let cfg = config(SandboxKind::Bwrap);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let mut host = HashMap::new();
    host.insert("HTTPS_PROXY".to_string(), "proxy-value".to_string());
    host.insert("HOME".to_string(), "/host/home".to_string());
    host.insert(
        "RUCHE_GITHUB_TOKEN".to_string(),
        "must-not-pass".to_string(),
    );
    let env = environment(&cfg, &slot, &host);
    let get = |k: &str| {
        env.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(get("PATH"), Some("/s/usr/bin"));
    assert_eq!(get("LANG"), Some("C.UTF-8"));
    assert_eq!(
        get("HOME"),
        Some("/d/slots/s1/home"),
        "the host HOME never passes"
    );
    assert_eq!(get("TMPDIR"), Some("/d/slots/s1/tmp"));
    assert_eq!(get("HTTPS_PROXY"), Some("proxy-value"));
    assert_eq!(get("ABSENT"), None);
    assert_eq!(get("EXTRA"), Some("1"));
    assert!(
        !env.iter()
            .any(|(k, v)| k.starts_with("RUCHE_") || v == "must-not-pass")
    );
}

#[test]
fn extra_env_wins_over_pass_through() {
    let mut cfg = config(SandboxKind::Bwrap);
    cfg.extra_env
        .push(("HTTPS_PROXY".to_string(), "from-config".to_string()));
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let mut host = HashMap::new();
    host.insert("HTTPS_PROXY".to_string(), "from-host".to_string());
    let env = environment(&cfg, &slot, &host);
    assert_eq!(env.iter().filter(|(k, _)| k == "HTTPS_PROXY").count(), 1);
    assert!(env.contains(&("HTTPS_PROXY".to_string(), "from-config".to_string())));
}

#[test]
fn runner_entries_skip_hidden_and_underscore_names() {
    let t = TempDir::new();
    for f in [
        "bin/a",
        "externals/b",
        "run.sh",
        ".runner",
        ".credentials",
        "_work/x",
        "_diag/y",
        "_temp/z",
    ] {
        t.file(&format!("runner/{f}"), "");
    }
    let entries = runner_entries(&t.path().join("runner")).unwrap();
    assert_eq!(entries, vec!["bin", "externals", "run.sh"]);
    assert!(matches!(
        runner_entries(&t.dir("empty")),
        Err(Error::Missing(_))
    ));
    assert!(matches!(
        runner_entries(&t.path().join("nope")),
        Err(Error::Io(_))
    ));
}

#[test]
fn plain_root_is_a_private_copy_made_of_links() {
    use std::os::unix::fs::MetadataExt;
    let t = TempDir::new();
    t.file("runner/bin/tool", "binary");
    t.file("runner/run.sh", "script");
    let runner = t.path().join("runner");
    let root = t.path().join("slot/root");
    prepare_plain_root(&runner, &["bin".to_string(), "run.sh".to_string()], &root).unwrap();
    assert_eq!(fs::read_to_string(root.join("bin/tool")).unwrap(), "binary");
    assert_eq!(
        fs::metadata(root.join("bin/tool")).unwrap().ino(),
        fs::metadata(runner.join("bin/tool")).unwrap().ino(),
        "same file, no copy of the data"
    );
    // A file created in the copy does not appear in the shared directory.
    fs::write(root.join(".runner"), "registration").unwrap();
    assert!(!runner.join(".runner").exists());
}

#[test]
fn slot_dirs_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let t = TempDir::new();
    let slot = SlotDirs::under(&t.path().join("slots/s1"));
    slot.create().unwrap();
    for d in [&slot.home, &slot.tmp, &slot.work, &slot.diag] {
        assert_eq!(fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700);
    }
}

#[test]
fn pasta_always_configures_the_network_of_its_namespace() {
    assert!(
        PASTA_OPTIONS.contains(&"--config-net"),
        "without it the namespace has no address and no route"
    );
}

#[test]
fn a_host_file_can_be_shown_at_another_path_after_the_plain_read_only_binds() {
    let mut cfg = config(SandboxKind::Bwrap);
    cfg.ro_mounts = vec![(
        PathBuf::from("/real/resolv"),
        PathBuf::from("/s/etc-ssl/resolv"),
    )];
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let a = text(&build(&spec(&cfg, &slot, &["bin".to_string()], &[])).unwrap());
    let plain = a.iter().position(|x| x == "/s/etc-ssl").unwrap();
    let mount = a
        .windows(3)
        .position(|w| w[0] == "--ro-bind" && w[1] == "/real/resolv" && w[2] == "/s/etc-ssl/resolv")
        .unwrap();
    assert!(
        mount > plain,
        "a mount placed after the binds wins over them"
    );
}

#[test]
fn extra_read_only_paths_are_shown_at_their_own_path() {
    let cfg = config(SandboxKind::Bwrap);
    let slot = SlotDirs::under(Path::new("/d/slots/s1"));
    let extra = vec![PathBuf::from("/x/ruche")];
    let entries = vec!["bin".to_string()];
    let s = Spec {
        extra_ro_binds: &extra,
        ..spec(&cfg, &slot, &entries, &[])
    };
    let a = text(&build(&s).unwrap());
    assert!(
        a.windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1] == "/x/ruche" && w[2] == "/x/ruche")
    );
}
