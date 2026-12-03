use ruche::config::{self, Config, GithubAuth, Loaded};
use ruche::ghauth;
use ruche::newrelease;
use ruche::reload::Reloader;
use ruche::repos::{Prefill, RepoCache};
use ruche::runners::{self, Manager};
use ruche::selftest;
use ruche::vault::{self, AppIdentity, Key, Shared, Vault};
use ruche::web::{self, AppState, Settings};
use ruche::{log, log_debug, log_error, log_info, log_warn};
use std::os::unix::fs::DirBuilderExt;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "usage: ruche <command>\n\ncommands:\n  check-config  validate the RUCHE_* variables and print them (secrets hidden)\n  generate-key  print a new key for the encrypted store (save it in the file RUCHE_TOKEN_STORE_KEY_FILE names, mode 0600)\n  run           start Ruche\n  sandbox-exec  run a command in the configured sandbox (to check by hand what a job can do)\n";

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("check-config") => check_config(),
        Some("generate-key") => generate_key(),
        Some("run") => run(),
        Some("sandbox-exec") => sandbox_exec(),
        Some(selftest::PROBE_COMMAND) => net_probe(),
        _ => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn load() -> Result<Loaded, ExitCode> {
    Config::from_process_env().map_err(|errors| {
        eprintln!("ruche: invalid configuration, {} problem(s):", errors.len());
        for e in &errors {
            eprintln!("  {e}");
        }
        ExitCode::from(2)
    })
}

fn generate_key() -> ExitCode {
    match Key::generate_hex() {
        Ok(hex) => {
            println!("{hex}");
            eprintln!(
                "Save it in a file of mode 0600 and give its path in RUCHE_TOKEN_STORE_KEY_FILE."
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ruche: {e}");
            ExitCode::FAILURE
        }
    }
}

fn check_config() -> ExitCode {
    let loaded = match load() {
        Ok(l) => l,
        Err(code) => return code,
    };
    print!("{}", config::describe(&loaded.values));
    for w in loaded.config.warnings() {
        eprintln!("warning: {w}");
    }
    eprintln!("configuration is valid");
    ExitCode::SUCCESS
}

/// `ruche net-probe <host> <port> <seconds>`: one TCP connection (used by the start-up check, run
/// inside the sandbox). Exit code 0 when it connects.
fn net_probe() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let parsed = match args.as_slice() {
        [host, port, secs] => port
            .parse::<u16>()
            .ok()
            .zip(secs.parse::<u64>().ok())
            .map(|(p, s)| (host.clone(), p, std::time::Duration::from_secs(s))),
        _ => None,
    };
    let Some((host, port, timeout)) = parsed else {
        eprintln!("usage: ruche net-probe <host> <port> <seconds>");
        return ExitCode::from(2);
    };
    match selftest::net_probe(&host, port, timeout) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// `ruche sandbox-exec <command> [args]`: the command runs in the configured sandbox.
fn sandbox_exec() -> ExitCode {
    let command: Vec<String> = std::env::args().skip(2).collect();
    let loaded = match load() {
        Ok(l) => l,
        Err(code) => return code,
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ruche: cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(selftest::exec(&loaded.config, &command)) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(e) => {
            eprintln!("ruche: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> ExitCode {
    let loaded = match load() {
        Ok(l) => l,
        Err(code) => return code,
    };
    let running_values = loaded.values.clone();
    let from_settings = loaded.from_settings.clone();
    let config = loaded.config;
    let process_env: std::collections::HashMap<String, String> = std::env::vars().collect();
    if let Err(e) = log::init(
        config.core.log_level,
        config.core.log_file.as_deref(),
        config.redactor(),
    ) {
        eprintln!("ruche: cannot open the log file: {e}");
        return ExitCode::FAILURE;
    }
    if let Err(e) = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.core.data_dir)
    {
        eprintln!("ruche: cannot create the data directory: {e}");
        return ExitCode::FAILURE;
    }
    // One Ruche per data directory: a second start (a cron line, a double click) leaves quietly.
    let _instance_lock = match ruche::store::lock_instance(&config.core.data_dir) {
        Ok(Some(file)) => file,
        Ok(None) => {
            log_debug!("another Ruche already uses this data directory, leaving");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("ruche: cannot take the lock of the data directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    for w in config.warnings() {
        log_warn!("{w}");
    }
    let runner_settings = runners::Settings::from_config(&config, std::env::vars().collect());

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ruche: cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let client = match ruche::github::client_from_config(&config.github) {
        Some(Ok(client)) => Some(Arc::new(client)),
        Some(Err(e)) => {
            eprintln!("ruche: {e}");
            return ExitCode::FAILURE;
        }
        None => None,
    };
    let repos = client.as_ref().map(|c| {
        Arc::new(RepoCache::new(
            c.clone(),
            config.github.repo_list_ttl.unwrap_or_default(),
        ))
    });
    // The encrypted store, when something can be kept in it: the GitHub connection made from the UI,
    // a token typed in the settings, the password set at the first setup.
    let ui_cfg = config.ui.as_ref();
    let app_mode = config.github.auth == Some(GithubAuth::App);
    let token_typed = config.github.auth == Some(GithubAuth::Token)
        && config.github.token.is_none()
        && ui_cfg.is_some();
    let password_stored = ui_cfg.is_some_and(|u| u.password.is_none());
    let store: Option<Arc<Shared>> = if app_mode || token_typed || password_stored {
        let key = match &config.github.key_file {
            Some(path) => Key::load(path).map_err(|e| e.to_string()),
            None => {
                let path = config.core.data_dir.join(vault::KEY_FILE);
                Key::load_or_create(&path)
                    .map(|(k, created)| {
                        if created {
                            log_warn!(
                                "created the key of the encrypted store next to the data (set RUCHE_TOKEN_STORE_KEY_FILE to keep it elsewhere): it protects against a copy of the store file, not against someone who can read this directory"
                            );
                        }
                        k
                    })
                    .map_err(|e| e.to_string())
            }
        };
        match key {
            Ok(k) => Some(Arc::new(Shared::new(Vault::new(
                config.core.data_dir.join(vault::STORE_FILE),
                k,
            )))),
            Err(e) => {
                eprintln!("ruche: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    // A token typed in the settings screen is used from the start.
    if token_typed && let (Some(store), Some(c)) = (&store, &client) {
        match store.read() {
            Ok(doc) => {
                if let Some(t) = doc.github_token {
                    ruche::log::register_secret(&t);
                    c.set_token(Some(t));
                }
            }
            Err(e) => {
                eprintln!("ruche: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    // The administrator's password: the environment, or the store (with a first-setup code).
    let admin = match ui_cfg {
        Some(u) => {
            match ruche::admin::Admin::new(ruche::admin::Settings {
                env: u.password.clone(),
                store: if u.password.is_none() {
                    store.clone()
                } else {
                    None
                },
                iterations: u
                    .password_hash_iterations
                    .and_then(std::num::NonZeroU32::new),
                min_chars: u.password_min_chars,
            }) {
                Ok(a) => Some(a),
                Err(e) => {
                    eprintln!("ruche: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        None => None,
    };
    if let Some(w) = admin.as_ref().and_then(|a| a.cost_warning()) {
        log_warn!("{w}");
    }
    if let Some(code) = admin.as_ref().and_then(|a| a.setup_code()) {
        // On the console only (never in the log file, never redacted away): it is how the
        // person who started Ruche proves it.
        eprintln!("ruche: FIRST SETUP. Open the web UI and enter this setup code: {code}");
    }
    let auth_parts = match (&config.github.auth, &config.github.app, &store) {
        (Some(GithubAuth::App), Some(app), Some(store)) => {
            let env_app = app.env_app.as_ref().map(|a| AppIdentity {
                client_id: a.client_id.clone(),
                client_secret: a.client_secret.clone(),
                slug: a.slug.clone(),
            });
            if let Some(c) = &client {
                c.use_installations();
            }
            Some((
                ghauth::Settings {
                    web_url: config.github.web_url.clone().unwrap_or_default(),
                    api_url: config.github.api_url.clone().unwrap_or_default(),
                    public_url: app.public_url.clone(),
                    flow_ttl: config.ui.as_ref().map_or(Duration::ZERO, |u| u.session_ttl),
                    timeout: config.github.http_timeout.unwrap_or_default(),
                    user_agent: format!("{}/{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
                    env_app,
                },
                store.clone(),
            ))
        }
        _ => None,
    };
    let token_from_env = config.github.token.is_some();
    let ui_client = client.clone();
    let seeds: Vec<String> = config
        .github
        .repos
        .iter()
        .map(|r| format!("{}/{}", r.owner, r.name))
        .collect();
    let ui = config.ui.clone();
    let core = config.core.clone();
    // Always set when the web page is on (the configuration requires it).
    let api_timeout = config.github.http_timeout.unwrap_or_default();
    let result = runtime.block_on(async move {
        // Without a runner Ruche has nothing to supervise. When the web page is configured it still
        // starts, with the runners off and the reason on the page (a container that exits restarts
        // in a loop and shows nobody anything); without a page there is nobody to tell, so it stops.
        let mut runtime_problem: Option<String> = None;
        if let Some(settings) = &runner_settings {
            let outcome: Result<(), String> = async {
                // A fresh container has no runner yet: install the official one (before the
                // self-test, which runs it).
                match runners::install_first_runner(settings).await {
                    Ok(Some(version)) => log_info!("first runner installed: {version}"),
                    Ok(None) => {}
                    Err(e) => {
                        return Err(format!("there is no runner and the first install failed: {e}"));
                    }
                }
                selftest::run(settings)
                    .await
                    .map_err(|e| format!("the sandbox self-test failed: {e}"))?;
                log_info!("sandbox self-test passed");
                Ok(())
            }
            .await;
            if let Err(mut message) = outcome {
                // The usual cause in a container, said where the reader will look.
                if let Some(hint) = settings
                    .proc_dir
                    .as_deref()
                    .and_then(selftest::proc_masking_hint)
                {
                    message = format!("{message}\n{hint}");
                }
                if ui.is_none() {
                    return Err(std::io::Error::other(message));
                }
                // One log line, whatever the program printed: a viewer or a search that shows the
                // first line only would otherwise show a warning and hide the reason.
                log_error!("{}", message.replace('\n', " | "));
                log_error!(
                    "the runners are off: Ruche keeps serving its page with the reason; fix the cause and restart it"
                );
                runtime_problem = Some(message);
            }
        }
        let auth = match auth_parts {
            Some((settings, store)) => {
                let a = ghauth::Auth::open(settings, store, client.clone())
                    .map_err(std::io::Error::other)?;
                a.start();
                Some(a)
            }
            None => None,
        };
        // Fill the list before the first visit, so that the first page does not wait for GitHub.
        // After `auth.start()`: that is what gives the stored credential to the client.
        if let Some(cache) = repos.clone() {
            tokio::spawn(async move {
                match cache.prefill().await {
                    Prefill::Loaded(n) => log_info!("loaded {n} repositories"),
                    Prefill::Waiting => {
                        log_info!("repository list: waiting for GitHub to be connected")
                    }
                    Prefill::Failed(e) => log_error!("cannot load the repository list: {e}"),
                }
            });
        }
        let manager = match runner_settings.filter(|_| runtime_problem.is_none()) {
            Some(settings) => {
                let m = Manager::start(settings, client.clone(), repos.clone())
                    .await
                    .map_err(std::io::Error::other)?;
                m.seed(&seeds);
                Some(m)
            }
            None => None,
        };
        // SIGHUP and the "Reload" button read the configuration again.
        let reloader = Arc::new(
            Reloader::new(process_env, manager.clone(), running_values)
                .with_settings_source(from_settings),
        );
        if let Ok(mut hangup) = signal(SignalKind::hangup()) {
            let reloader = reloader.clone();
            tokio::spawn(async move {
                while hangup.recv().await.is_some() {
                    reloader.reload();
                }
            });
        }
        let served = match ui {
            Some(ui) => {
                let Some(admin) = admin else {
                    return Err(std::io::Error::other("no administrator password setup"));
                };
                // Off unless an address is given. It reads one public page and changes nothing.
                let releases = match &ui.release_check {
                    Some(check) => {
                        let watch = newrelease::Watch::new(newrelease::Settings {
                            url: check.url.clone(),
                            interval: check.interval,
                            timeout: api_timeout,
                            user_agent: format!(
                                "{}/{}",
                                env!("CARGO_PKG_NAME"),
                                env!("CARGO_PKG_VERSION")
                            ),
                            current: env!("CARGO_PKG_VERSION").to_string(),
                        })
                        .map_err(std::io::Error::other)?;
                        watch.start();
                        Some(watch)
                    }
                    None => None,
                };
                let state = AppState::with_parts(
                    Settings::from_config(&ui, &core),
                    repos.clone(),
                    manager.clone(),
                    Some(reloader.clone()),
                    auth.clone(),
                    web::Parts {
                        admin,
                        store: store.clone(),
                        client: ui_client,
                        token_from_env,
                        runtime_problem,
                        releases,
                    },
                );
                let listener = web::bind(ui.bind).await?;
                log_info!("web UI listening on {}", listener.local_addr()?);
                web::serve(listener, state, shutdown_signal()).await
            }
            None => {
                shutdown_signal().await;
                Ok(())
            }
        };
        if let Some(m) = manager {
            m.shutdown().await;
        }
        served
    });
    match result {
        Ok(()) => {
            log_info!("stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ruche: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Completes on SIGTERM or SIGINT.
async fn shutdown_signal() {
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        // Without signal handlers we cannot stop cleanly: wait forever rather than exit early.
        std::future::pending::<()>().await;
        return;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    log_info!("shutdown requested");
}
