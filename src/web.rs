//! Web UI server: login with a shared password, sessions, CSRF protection, security headers.
//! Pages are rendered on the server (maud). Everything is embedded in the binary.

mod auth;
mod pages;
mod prepare;

pub use auth::{Sessions, Throttle, constant_time_eq};

use crate::admin::{Admin, Source};
use crate::config::{Core, Mode, Ui};
use crate::ghauth::Auth;
use crate::github::Client;
use crate::reload::{Outcome, Reloader};
use crate::repos::RepoCache;
use crate::runners::{ConnectError, Manager, RestartError};
use crate::secret::Secret;
use crate::vault::Shared as Store;
use axum::Router;
use axum::extract::{ConnectInfo, Form, Path, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, ORIGIN, REFERRER_POLICY,
    RETRY_AFTER, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Name of the session cookie (fixed internal name).
const SESSION_COOKIE: &str = "ruche_session";

/// Policy sent with every response: nothing from outside, no framing, no inline script or style.
const CSP: &str = "default-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Embedded files (vendored htmx, see `assets/README.md`).
const STYLESHEET: &str = include_str!("../assets/app.css");
const HTMX: &str = include_str!("../assets/htmx.min.js");
const APP_SCRIPT: &str = include_str!("../assets/app.js");
const COPY_SCRIPT: &str = include_str!("../assets/copy.js");
const THEME_SCRIPT: &str = include_str!("../assets/theme.js");

/// What the web part needs from the configuration.
#[derive(Clone)]
pub struct Settings {
    /// The password given by the environment (`None`: it is set in the UI).
    pub password: Option<Secret>,
    pub cookie_secure: bool,
    /// The UI listens on a loopback address (a plain-HTTP warning is shown otherwise).
    pub bind_loopback: bool,
    pub trusted_proxies: Vec<IpAddr>,
    pub session_ttl: Duration,
    pub login_max_failures: u32,
    pub login_lock: Duration,
    pub refresh: Option<Duration>,
    pub sse_keepalive: Duration,
    pub sse_max_streams: usize,
    pub mode: Mode,
}

impl Settings {
    pub fn from_config(ui: &Ui, core: &Core) -> Settings {
        Settings {
            password: ui.password.clone(),
            cookie_secure: ui.cookie_secure,
            bind_loopback: ui.bind.ip().is_loopback(),
            trusted_proxies: ui.trusted_proxies.clone(),
            session_ttl: ui.session_ttl,
            login_max_failures: ui.login_max_failures,
            login_lock: ui.login_lock,
            refresh: ui.refresh,
            sse_keepalive: ui.sse_keepalive,
            sse_max_streams: ui.sse_max_streams,
            mode: core.mode,
        }
    }
}

pub struct AppState {
    settings: Settings,
    repos: Option<Arc<RepoCache>>,
    runners: Option<Arc<Manager>>,
    reloader: Option<Arc<Reloader>>,
    /// The GitHub connection made from the UI (`RUCHE_GITHUB_AUTH=app`).
    auth: Option<Arc<Auth>>,
    /// The administrator's password (environment or stored) and the first setup.
    admin: Arc<Admin>,
    /// The encrypted store, when settings can be kept there.
    store: Option<Arc<Store>>,
    /// The GitHub client, for a token typed in the settings screen.
    client: Option<Arc<Client>>,
    /// The GitHub token comes from the environment: the settings screen cannot change it.
    token_from_env: bool,
    /// Why the runners are off, when Ruche started without them (the first install or the sandbox
    /// self-test failed): shown on the dashboard, and in the status.
    runtime_problem: Option<String>,
    /// Looks for a newer release of Ruche, when asked to.
    releases: Option<Arc<crate::newrelease::Watch>>,
    /// One password check at a time: the slow hash cannot be used to flood the process.
    gate: tokio::sync::Mutex<()>,
    sessions: Mutex<Sessions>,
    throttle: Mutex<Throttle>,
    /// Live streams open now.
    streams: Arc<AtomicUsize>,
    /// Turns true when the server is asked to stop: the streams end (they would keep it up).
    closing: watch::Sender<bool>,
}

impl AppState {
    pub fn new(
        settings: Settings,
        repos: Option<Arc<RepoCache>>,
        runners: Option<Arc<Manager>>,
    ) -> Arc<AppState> {
        AppState::with_reloader(settings, repos, runners, None)
    }

    pub fn with_reloader(
        settings: Settings,
        repos: Option<Arc<RepoCache>>,
        runners: Option<Arc<Manager>>,
        reloader: Option<Arc<Reloader>>,
    ) -> Arc<AppState> {
        AppState::with_auth(settings, repos, runners, reloader, None)
    }

    pub fn with_auth(
        settings: Settings,
        repos: Option<Arc<RepoCache>>,
        runners: Option<Arc<Manager>>,
        reloader: Option<Arc<Reloader>>,
        auth: Option<Arc<Auth>>,
    ) -> Arc<AppState> {
        let admin = Admin::new(crate::admin::Settings {
            env: settings.password.clone(),
            store: None,
            iterations: None,
            min_chars: None,
        })
        .expect("a password is set by the environment");
        AppState::with_parts(
            settings,
            repos,
            runners,
            reloader,
            auth,
            Parts {
                admin,
                store: None,
                client: None,
                token_from_env: true,
                runtime_problem: None,
                releases: None,
            },
        )
    }

    pub fn with_parts(
        settings: Settings,
        repos: Option<Arc<RepoCache>>,
        runners: Option<Arc<Manager>>,
        reloader: Option<Arc<Reloader>>,
        auth: Option<Arc<Auth>>,
        parts: Parts,
    ) -> Arc<AppState> {
        let throttle = Throttle::new(settings.login_max_failures, settings.login_lock);
        Arc::new(AppState {
            settings,
            repos,
            runners,
            reloader,
            auth,
            admin: parts.admin,
            store: parts.store,
            client: parts.client,
            token_from_env: parts.token_from_env,
            runtime_problem: parts.runtime_problem,
            releases: parts.releases,
            gate: tokio::sync::Mutex::new(()),
            sessions: Mutex::new(Sessions::default()),
            throttle: Mutex::new(throttle),
            streams: Arc::new(AtomicUsize::new(0)),
            closing: watch::channel(false).0,
        })
    }
}

/// What the settings and the password need besides the rest.
pub struct Parts {
    pub admin: Arc<Admin>,
    pub store: Option<Arc<Store>>,
    pub client: Option<Arc<Client>>,
    pub token_from_env: bool,
    pub runtime_problem: Option<String>,
    pub releases: Option<Arc<crate::newrelease::Watch>>,
}

type Shared = Arc<AppState>;

/// Header added by a reverse proxy with the address of its client.
const FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// Set by browsers on every request, and not by scripts: where the request comes from.
const SEC_FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");

/// Locks a mutex. After a panic elsewhere the data is still used (it only holds counters and
/// sessions, never a half-written invariant that matters), so the login throttling can never be
/// skipped silently.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Address used to count failed logins. It is the peer address, except when the peer is a
/// configured trusted proxy: then it is the LAST address of the LAST `X-Forwarded-For` line, the one
/// that the proxy itself appended. Earlier entries are written by the client and never trusted.
/// Limit: with `RUCHE_SANDBOX_NET=host` a job can reach the port from the same loopback address as
/// a proxy running on this host, and then forge this header (see `SPEC.md` section 7).
fn source_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr {
    if !trusted.contains(&peer) {
        return peer;
    }
    // A proxy may add its own header line instead of extending the client's: the last line is
    // the proxy's, and inside it the last address.
    headers
        .get_all(FORWARDED_FOR)
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok())
        .unwrap_or(peer)
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/static/app.css", get(stylesheet))
        .route("/static/htmx.min.js", get(htmx_script))
        .route("/static/app.js", get(app_script))
        .route("/static/theme.js", get(theme_script))
        .route("/setup", get(setup_page).post(setup_submit))
        .route("/login", get(login_page).post(login_submit))
        .route("/settings", get(settings_page))
        .route("/settings/runtime", post(settings_runtime))
        .route("/settings/password", post(settings_password))
        .route("/settings/github-token", post(settings_token_set))
        .route("/settings/github-token/clear", post(settings_token_clear))
        .route("/settings/app", post(settings_app))
        .route("/logout", post(logout))
        .route("/config", get(config_page))
        .route("/reload", post(reload_config))
        .route("/repos/refresh", post(refresh_repos))
        .route("/static/copy.js", get(copy_script))
        .route("/repos/{owner}/{name}/ci", get(prepare::show))
        .route(
            "/repos/{owner}/{name}/ci/pull-request",
            post(prepare::open_pull_request),
        )
        .route("/repos/{owner}/{name}/connect", post(connect_repo))
        .route("/repos/{owner}/{name}/disconnect", post(disconnect_repo))
        .route("/github/app/new", post(github_app_new))
        .route("/github/app/callback", get(github_app_callback))
        .route("/github/app/forget", post(github_app_forget))
        .route("/github/connect", post(github_connect))
        .route("/github/callback", get(github_callback))
        .route("/github/disconnect", post(github_disconnect))
        .route("/live", get(live_fragment))
        .route("/events", get(events))
        .route("/slots/{id}/logs", get(slot_logs))
        .route("/slots/{id}/restart", post(restart_slot))
        .route("/api/v1/status", get(status_json))
        .route("/jobs", get(jobs_page))
        .route("/repositories", get(repositories_page))
        .route("/", get(index))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Binds the listening socket.
pub async fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr).await
}

/// Serves until `shutdown` completes, then finishes the requests in flight.
pub async fn serve(
    listener: TcpListener,
    state: Shared,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let closing = state.closing.clone();
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        // The live streams never end by themselves: tell them, or the server waits for them.
        closing.send_replace(true);
    })
    .await
}

/// Security headers on every response, and Origin check on every request that changes state.
async fn guard(
    State(state): State<Shared>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let unsafe_method = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if unsafe_method && !same_origin(request.headers()) {
        let mut resp = (
            StatusCode::FORBIDDEN,
            pages::message("Forbidden", "Cross-site request refused."),
        )
            .into_response();
        add_security_headers(resp.headers_mut());
        return resp;
    }
    // The first setup: until a password exists nothing but the setup page is served.
    if state.admin.setup_needed() {
        let path = request.uri().path();
        let open = path == "/health" || path.starts_with("/static/") || path == "/setup";
        if !open {
            let mut resp = Redirect::to("/setup").into_response();
            add_security_headers(resp.headers_mut());
            return resp;
        }
    }
    let mut resp = next.run(request).await;
    add_security_headers(resp.headers_mut());
    resp
}

fn add_security_headers(h: &mut HeaderMap) {
    // A page that must post to GitHub sets its own policy (the same, plus GitHub as form target).
    h.entry(CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(CSP));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // `no-referrer` would make browsers send `Origin: null` with form posts, which the Origin check
    // refuses; `same-origin` sends the real Origin to this site and nothing to other sites.
    h.insert(REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    h.entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
}

/// The `Origin` header must be present and name the same host as the `Host` header. A browser
/// that sends no usable `Origin` (absent or `null`) but says the request comes from this very
/// site (`Sec-Fetch-Site: same-origin`, a header scripts cannot set) is accepted too.
fn same_origin(h: &HeaderMap) -> bool {
    let host = h.get(HOST).and_then(|v| v.to_str().ok());
    let origin = h.get(ORIGIN).and_then(|v| v.to_str().ok());
    match (origin, host) {
        (Some(origin), Some(host)) if origin != "null" => origin
            .split_once("://")
            .map(|(_, rest)| rest == host)
            .unwrap_or(false),
        _ => h
            .get(SEC_FETCH_SITE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == "same-origin"),
    }
}

fn cookie_value(h: &HeaderMap, name: &str) -> Option<String> {
    let raw = h.get(COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|part| {
        let (k, v) = part.trim().split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

/// Session id and CSRF token when the request carries a valid session.
fn current_session(state: &Shared, headers: &HeaderMap) -> Option<(String, String)> {
    let id = cookie_value(headers, SESSION_COOKIE)?;
    let mut sessions = lock(&state.sessions);
    let csrf = sessions.get(&id, Instant::now())?.to_string();
    Some((id, csrf))
}

fn session_cookie(state: &Shared, value: &str, max_age: Duration) -> String {
    let mut c = format!(
        "{SESSION_COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        max_age.as_secs()
    );
    if state.settings.cookie_secure {
        c.push_str("; Secure");
    }
    c
}

async fn health() -> impl IntoResponse {
    ([(CONTENT_TYPE, "text/plain; charset=utf-8")], "ok")
}

async fn stylesheet() -> impl IntoResponse {
    ([(CONTENT_TYPE, "text/css; charset=utf-8")], STYLESHEET)
}

async fn htmx_script() -> impl IntoResponse {
    ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], HTMX)
}

async fn app_script() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/javascript; charset=utf-8")],
        APP_SCRIPT,
    )
}

async fn copy_script() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/javascript; charset=utf-8")],
        COPY_SCRIPT,
    )
}

async fn theme_script() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/javascript; charset=utf-8")],
        THEME_SCRIPT,
    )
}

async fn login_page(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if current_session(&state, &headers).is_some() {
        return Redirect::to("/").into_response();
    }
    pages::login(None).into_response()
}

#[derive(Deserialize)]
struct LoginForm {
    password: String,
}

async fn login_submit(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let source = source_ip(peer.ip(), &headers, &state.settings.trusted_proxies);
    // One check at a time: the decision (throttle, comparison, record) is one step, and a slow hash
    // cannot be used to pile up work.
    let _one_at_a_time = state.gate.lock().await;
    let now = Instant::now();
    if let Err(wait) = lock(&state.throttle).check(source, now) {
        let secs = wait.as_secs().max(1).to_string();
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(RETRY_AFTER, secs)],
            pages::login(Some("Too many failed attempts. Try again later.")),
        )
            .into_response();
    }
    let ok = state.admin.verify(&form.password).await;
    {
        let mut throttle = lock(&state.throttle);
        if ok {
            throttle.record_success(source);
        } else {
            throttle.record_failure(source, Instant::now());
        }
    }
    if !ok {
        return (
            StatusCode::UNAUTHORIZED,
            pages::login(Some("Wrong password.")),
        )
            .into_response();
    }
    let now = Instant::now();
    let id = lock(&state.sessions).create(now, state.settings.session_ttl);
    let cookie = session_cookie(&state, &id, state.settings.session_ttl);
    ([(SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

#[derive(Deserialize)]
struct LogoutForm {
    csrf: String,
}

async fn logout(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<LogoutForm>,
) -> Response {
    let Some((id, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    if !constant_time_eq(form.csrf.as_bytes(), csrf.as_bytes()) {
        return (
            StatusCode::FORBIDDEN,
            pages::message("Forbidden", "Invalid CSRF token."),
        )
            .into_response();
    }
    lock(&state.sessions).remove(&id);
    let cookie = session_cookie(&state, "", Duration::ZERO);
    ([(SET_COOKIE, cookie)], Redirect::to("/login")).into_response()
}

/// The pages that show the live state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveView {
    Overview,
    Repositories,
    Jobs,
}

/// The part of a page that changes, built from the current state.
async fn live_part(state: &Shared, csrf: &str, which: LiveView) -> maud::Markup {
    let view = match &state.repos {
        Some(cache) => Some(cache.get().await),
        None => None,
    };
    // Repositories with runners (just-in-time mode) or the one runner (persistent mode).
    let runners = state
        .runners
        .as_ref()
        .filter(|m| !m.is_persistent())
        .map(|m| m.overview());
    let persistent = state.runners.as_ref().and_then(|m| m.persistent_view());
    let watch = state.runners.as_ref().and_then(|m| m.watch_view());
    let update = state.runners.as_ref().and_then(|m| m.update_view());
    let recent = state.runners.as_ref().and_then(|m| m.recent_jobs());
    let newer = state.releases.as_ref().and_then(|w| w.newer());
    let github = state.auth.as_ref().map(|a| a.view());
    let getting_started = crate::onboarding::steps(&crate::onboarding::Inputs {
        mode: state.settings.mode,
        app: github.as_ref().map(|g| crate::onboarding::AppState {
            slug: g.app_slug.as_deref(),
            connected: g.connected,
            login: g.login.as_deref(),
        }),
        repos_reachable: view
            .as_ref()
            .and_then(|v| v.snapshot.as_ref())
            .map(|s| s.repos.len()),
        repos_error: view.as_ref().and_then(|v| v.error.as_deref()),
        connected: runners.as_deref().unwrap_or(&[]),
        runtime_problem: state.runtime_problem.as_deref(),
    });
    let live = pages::Live {
        csrf,
        mode: state.settings.mode,
        repos: view.as_ref(),
        runners: runners.as_deref(),
        persistent: persistent.as_ref(),
        watch: watch.as_ref(),
        update: update.as_ref(),
        github: github.as_ref(),
        web_url: state.auth.as_ref().map(|a| a.web_url()),
        recent: recent.as_deref(),
        max_jobs: state.runners.as_ref().and_then(|m| m.max_jobs()),
        idle_runners: state.runners.as_ref().map_or(0, |m| m.idle_runners()),
        memory_hold: state.runners.as_ref().and_then(|m| m.memory_hold()),
        suggested_name: &suggested_app_name(),
        getting_started: &getting_started,
        runtime_problem: state.runtime_problem.as_deref(),
        newer: newer.as_ref(),
    };
    match which {
        LiveView::Overview => pages::overview(&live),
        LiveView::Repositories => pages::repositories(&live),
        LiveView::Jobs => pages::jobs(&live),
    }
}

async fn index(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let part = live_part(&state, &csrf, LiveView::Overview).await;
    let mut resp = pages::dashboard(&csrf, state.settings.refresh, part).into_response();
    // "Connect GitHub" posts to Ruche, which answers with a redirect to GitHub: browsers check that
    // redirect against the policy of the page that holds the form.
    if let Some(auth) = &state.auth {
        allow_forms_to_github(&mut resp, auth);
    }
    resp
}

async fn repositories_page(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let part = live_part(&state, &csrf, LiveView::Repositories).await;
    pages::repositories_page(&csrf, state.settings.refresh, part).into_response()
}

#[derive(Deserialize)]
struct JobsQuery {
    runner: Option<String>,
}

async fn jobs_page(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<JobsQuery>,
) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let part = live_part(&state, &csrf, LiveView::Jobs).await;
    // An address that names a runner that has ended says so in the panel.
    let selected = query
        .runner
        .map(|id| output_of(&state, &id).unwrap_or_else(|| pages::logs_gone(&id)));
    pages::jobs_page(&csrf, state.settings.refresh, part, selected).into_response()
}

/// The output of a runner that lives, as the panel shows it.
fn output_of(state: &Shared, id: &str) -> Option<maud::Markup> {
    let manager = state.runners.as_ref()?;
    let lines = manager.slot_lines(id)?;
    let slot = manager.slot_view(id);
    // The one runner of `persistent` mode has no repository to name.
    let repo = slot.as_ref().map(|(r, _)| r.as_str()).filter(|r| *r != id);
    Some(pages::logs_fragment(
        id,
        repo,
        slot.as_ref().map(|(_, s)| s),
        &lines,
    ))
}

/// Lets the forms of this one page lead to GitHub's web address (a post there, or a redirect to it
/// after a post to Ruche), and nowhere else; the rest of the policy is kept.
fn allow_forms_to_github(resp: &mut Response, auth: &Auth) {
    let policy = CSP.replace(
        "form-action 'self'",
        &format!("form-action 'self' {}", auth.web_origin()),
    );
    if let Ok(v) = HeaderValue::from_str(&policy) {
        resp.headers_mut().insert(CONTENT_SECURITY_POLICY, v);
    }
}

/// A fragment is never answered with the login page (the browser script would put it in the
/// page): without a session the answer is a plain 401.
fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "sign in again").into_response()
}

#[derive(Deserialize)]
struct LiveQuery {
    view: Option<String>,
}

/// The live part of a page, asked again by the browser when something changed.
async fn live_fragment(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<LiveQuery>,
) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return unauthorized();
    };
    let which = match query.view.as_deref() {
        None | Some("overview") => LiveView::Overview,
        Some("repositories") => LiveView::Repositories,
        Some("jobs") => LiveView::Jobs,
        Some(_) => return (StatusCode::NOT_FOUND, "there is no such view").into_response(),
    };
    live_part(&state, &csrf, which).await.into_response()
}

/// Output of one slot: a fragment for the page script; otherwise the Jobs page shows it.
async fn slot_logs(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if current_session(&state, &headers).is_none() {
        return unauthorized();
    }
    let fragment = headers.contains_key("hx-request");
    match output_of(&state, &id) {
        Some(output) if fragment => output.into_response(),
        // The identifier is one of a live slot, made by Ruche: safe in an address.
        Some(_) => Redirect::to(&format!("/jobs?runner={id}")).into_response(),
        // A panel left open on a runner that ended: say so once (it stops asking), no error.
        None if fragment => pages::logs_gone(&id).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            pages::message("Not found", "There is no such runner."),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct RestartForm {
    csrf: String,
    force: Option<String>,
    /// The page the button was on.
    back: Option<String>,
}

/// Restarts one runner. A running job is stopped only when the form says so.
async fn restart_slot(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<RestartForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(manager) = &state.runners else {
        return (
            StatusCode::CONFLICT,
            pages::message("Not available", "No runner is managed here."),
        )
            .into_response();
    };
    match manager.restart_slot(&id, form.force.is_some()) {
        // Only these two addresses: nothing of the form goes into the redirect.
        Ok(()) if form.back.as_deref() == Some("jobs") => Redirect::to("/jobs").into_response(),
        Ok(()) => Redirect::to("/").into_response(),
        Err(e) => {
            let status = match e {
                RestartError::Unknown => StatusCode::NOT_FOUND,
                RestartError::Closing => StatusCode::SERVICE_UNAVAILABLE,
                RestartError::JobRunning | RestartError::Stopping => StatusCode::CONFLICT,
            };
            (status, pages::message("Cannot restart", &e.to_string())).into_response()
        }
    }
}

/// Counts one live stream; the slot is given back when the stream is dropped.
struct StreamSlot(Arc<AtomicUsize>);

impl Drop for StreamSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Server-sent events: `changed` whenever a runner or a repository changed, `output` when a
/// runner only printed (the pages stay, the output panel follows), a comment as heartbeat. The stream ends when the session ends or Ruche stops.
async fn events(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((session, _)) = current_session(&state, &headers) else {
        return unauthorized();
    };
    let Some(manager) = state.runners.clone() else {
        return (StatusCode::NOT_FOUND, "no runner is managed here").into_response();
    };
    let open = state.streams.fetch_add(1, Ordering::SeqCst);
    let slot = StreamSlot(state.streams.clone());
    if open >= state.settings.sse_max_streams {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many live streams").into_response();
    }
    let keepalive = state.settings.sse_keepalive;
    let closing = state.closing.subscribe();
    let seen = (manager.version(), manager.output_version());
    let stream = futures_util::stream::unfold(
        (state, manager, session, seen, closing, slot),
        move |(state, manager, session, seen, mut closing, slot)| async move {
            if *closing.borrow() {
                return None;
            }
            let auth_change = async {
                match &state.auth {
                    Some(a) => a.changed().notified().await,
                    None => std::future::pending().await,
                }
            };
            let (now, from_auth) = tokio::select! {
                v = manager.wait_news(seen, keepalive) => (v, false),
                _ = auth_change => (seen, true),
                _ = closing.changed() => return None,
            };
            // The session may have ended (sign-out, time): the stream ends with it.
            let alive = lock(&state.sessions)
                .get(&session, Instant::now())
                .is_some();
            if !alive || manager.is_closing() {
                return None;
            }
            let event = if now.0 != seen.0 || from_auth {
                Event::default().event("changed").data("1")
            } else if now.1 != seen.1 {
                Event::default().event("output").data("1")
            } else {
                Event::default().comment("keepalive")
            };
            Some((
                Ok::<Event, Infallible>(event),
                (state, manager, session, now, closing, slot),
            ))
        },
    );
    Sse::new(stream).into_response()
}

// ------------------------------------------------------------------ first setup and settings

fn insecure_transport(state: &Shared) -> bool {
    !state.settings.cookie_secure && !state.settings.bind_loopback
}

async fn setup_page(State(state): State<Shared>) -> Response {
    if !state.admin.setup_needed() {
        return Redirect::to("/login").into_response();
    }
    pages::setup(None, state.admin.min_chars(), insecure_transport(&state)).into_response()
}

#[derive(Deserialize)]
struct SetupForm {
    code: String,
    password: String,
    again: String,
}

/// The first setup: the code shown on the console, then the new password (twice).
async fn setup_submit(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<SetupForm>,
) -> Response {
    if !state.admin.setup_needed() {
        return Redirect::to("/login").into_response();
    }
    let source = source_ip(peer.ip(), &headers, &state.settings.trusted_proxies);
    let _one_at_a_time = state.gate.lock().await;
    if let Err(wait) = lock(&state.throttle).check(source, Instant::now()) {
        let secs = wait.as_secs().max(1).to_string();
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(RETRY_AFTER, secs)],
            pages::setup(
                Some("Too many wrong codes. Try again later."),
                state.admin.min_chars(),
                insecure_transport(&state),
            ),
        )
            .into_response();
    }
    match state
        .admin
        .complete_setup(&form.code, &form.password, &form.again)
        .await
    {
        Ok(()) => {
            lock(&state.throttle).record_success(source);
            let id = lock(&state.sessions).create(Instant::now(), state.settings.session_ttl);
            let cookie = session_cookie(&state, &id, state.settings.session_ttl);
            ([(SET_COOKIE, cookie)], Redirect::to("/")).into_response()
        }
        Err(e) => {
            let wrong_code = e.0.contains("code is wrong");
            if wrong_code {
                lock(&state.throttle).record_failure(source, Instant::now());
            }
            let status = if wrong_code {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            (
                status,
                pages::setup(
                    Some(&e.0),
                    state.admin.min_chars(),
                    insecure_transport(&state),
                ),
            )
                .into_response()
        }
    }
}

/// What the settings screen shows about each credential.
fn settings_view(state: &Shared) -> pages::SettingsView {
    let token = if state.auth.is_some() {
        pages::TokenState::NotUsed
    } else if state.token_from_env {
        pages::TokenState::Environment
    } else if state.store.is_some()
        && state
            .store
            .as_ref()
            .and_then(|s| s.read().ok())
            .is_some_and(|d| d.github_token.is_some())
    {
        pages::TokenState::Stored
    } else if state.store.is_some() {
        pages::TokenState::Unset
    } else {
        pages::TokenState::NotUsed
    };
    pages::SettingsView {
        password_from_env: state.admin.source() == Source::Environment,
        password_changeable: state.admin.changeable(),
        min_chars: state.admin.min_chars(),
        token,
        app: state.auth.as_ref().map(|a| a.view()),
        insecure: insecure_transport(state),
        runtime: state
            .reloader
            .as_ref()
            .map(|r| r.fields())
            .unwrap_or_default(),
    }
}

async fn settings_page(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    pages::settings(&csrf, &settings_view(&state), None).into_response()
}

fn settings_result(state: &Shared, csrf: &str, result: Result<&str, String>) -> Response {
    match result {
        Ok(done) => {
            pages::settings(csrf, &settings_view(state), Some((done, true))).into_response()
        }
        Err(e) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            pages::settings(csrf, &settings_view(state), Some((&e, false))),
        )
            .into_response(),
    }
}

/// The settings of the runners and limits, kept in `settings.json`. Only the variables of the
/// closed list in `prefs` are read from the form; an empty value forgets the saved one.
async fn settings_runtime(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let csrf = form.get("csrf").cloned().unwrap_or_default();
    if let Err(resp) = authorize(&state, &headers, &csrf) {
        return *resp;
    }
    let Some(reloader) = &state.reloader else {
        return settings_result(
            &state,
            &csrf,
            Err("Nothing can be changed here.".to_string()),
        );
    };
    let changes: BTreeMap<String, Option<String>> = crate::prefs::FIELDS
        .iter()
        .filter_map(|f| {
            form.get(f.var).map(|v| {
                let v = v.trim();
                (f.var.to_string(), (!v.is_empty()).then(|| v.to_string()))
            })
        })
        .collect();
    match reloader.save_settings(&changes) {
        Ok(Outcome::Applied { restart_needed }) if restart_needed.is_empty() => settings_result(
            &state,
            &csrf,
            Ok("Saved. The new values apply to the runners started from now on."),
        ),
        Ok(Outcome::Applied { restart_needed }) => {
            let text = format!(
                "Saved. These apply when Ruche restarts: {}.",
                restart_needed.join(", ")
            );
            settings_result(&state, &csrf, Ok(&text))
        }
        Ok(Outcome::Rejected(lines)) | Err(lines) => settings_result(
            &state,
            &csrf,
            Err(format!("Not saved: {}", lines.join("; "))),
        ),
    }
}

#[derive(Deserialize)]
struct PasswordForm {
    csrf: String,
    current: String,
    new: String,
    again: String,
}

async fn settings_password(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<PasswordForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let _one_at_a_time = state.gate.lock().await;
    let result = state
        .admin
        .change(&form.current, &form.new, &form.again)
        .await
        .map_err(|e| e.0);
    if result.is_ok()
        && let Some((id, _)) = current_session(&state, &headers)
    {
        // The other sign-ins end with the old password.
        lock(&state.sessions).retain_only(&id);
    }
    settings_result(
        &state,
        &form.csrf,
        result.map(|()| "The password was changed."),
    )
}

#[derive(Deserialize)]
struct TokenForm {
    csrf: String,
    token: String,
}

async fn settings_token_set(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let result = set_github_token(&state, &form.token).await;
    settings_result(
        &state,
        &form.csrf,
        result.map(|()| "The GitHub token was saved."),
    )
}

async fn set_github_token(state: &Shared, token: &str) -> Result<(), String> {
    let (Some(store), Some(client)) = (&state.store, &state.client) else {
        return Err("a token cannot be kept here".to_string());
    };
    if state.auth.is_some() || state.token_from_env {
        return Err("the GitHub token is not set here (environment or App connection)".to_string());
    }
    let token = token.trim();
    if token.is_empty() || token.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the token is empty or holds invalid characters".to_string());
    }
    let secret = Secret::new(token.to_string());
    crate::log::register_secret(&secret);
    store
        .update(|doc| doc.github_token = Some(secret.clone()))
        .map_err(|e| e.0)?;
    client.set_token(Some(secret));
    if let Some(cache) = &state.repos {
        cache.refresh().await;
    }
    Ok(())
}

#[derive(Deserialize)]
struct CsrfOnly {
    csrf: String,
}

async fn settings_token_clear(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let result = match (&state.store, &state.client) {
        (Some(store), Some(client)) if state.auth.is_none() && !state.token_from_env => store
            .update(|doc| doc.github_token = None)
            .map(|()| client.set_token(None))
            .map(|()| "The stored GitHub token was removed.")
            .map_err(|e| e.0),
        _ => Err("there is no stored token to remove".to_string()),
    };
    settings_result(&state, &form.csrf, result)
}

#[derive(Deserialize)]
struct AppByHandForm {
    csrf: String,
    client_id: String,
    slug: String,
    client_secret: String,
}

async fn settings_app(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<AppByHandForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let result = match &state.auth {
        Some(auth) => auth
            .set_app_identity(&form.client_id, &form.slug, &form.client_secret)
            .map(|()| "The App was saved.")
            .map_err(|e| e.0),
        None => Err("GitHub is not connected through an App here".to_string()),
    };
    settings_result(&state, &form.csrf, result)
}

// ------------------------------------------------------------------ GitHub connection

fn no_auth() -> Response {
    (
        StatusCode::CONFLICT,
        pages::message(
            "Not available",
            "GitHub is not connected through the UI here.",
        ),
    )
        .into_response()
}

#[derive(Deserialize)]
struct AppForm {
    csrf: String,
    name: String,
    #[serde(default)]
    org: String,
    /// Checked: ask for the rights to open pull requests that change workflows.
    #[serde(default)]
    write: Option<String>,
}

/// Builds the manifest and shows the page that posts it to GitHub.
async fn github_app_new(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<AppForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(auth) = &state.auth else {
        return no_auth();
    };
    match auth.manifest_form(&form.name, Some(&form.org), form.write.is_some()) {
        Ok(f) => {
            let mut resp = pages::github_app_form(&f).into_response();
            allow_forms_to_github(&mut resp, auth);
            resp
        }
        Err(e) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            pages::message("Cannot create the App", &e.to_string()),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct Return {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// GitHub sends the browser back after the App was created. The `state` made by this Ruche is the
/// proof; no session cookie is needed (it is not sent on a cross-site return).
async fn github_app_callback(State(state): State<Shared>, Query(q): Query<Return>) -> Response {
    let Some(auth) = &state.auth else {
        return no_auth();
    };
    let (Some(code), Some(st)) = (q.code, q.state) else {
        return (
            StatusCode::BAD_REQUEST,
            pages::github_return(
                "GitHub App",
                "GitHub did not send what was expected.",
                false,
            ),
        )
            .into_response();
    };
    match auth.finish_manifest(&code, &st).await {
        Ok(()) => pages::github_return(
            "GitHub App created",
            "The App exists. Go back to the dashboard and press Connect GitHub.",
            true,
        )
        .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            pages::github_return("GitHub App", &e.to_string(), false),
        )
            .into_response(),
    }
}

/// Sends the administrator's browser to GitHub to sign in.
async fn github_connect(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<RefreshForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(auth) = &state.auth else {
        return no_auth();
    };
    match auth.authorize_url() {
        Ok(url) => Redirect::to(&url).into_response(),
        Err(e) => (
            StatusCode::CONFLICT,
            pages::message("Cannot connect", &e.to_string()),
        )
            .into_response(),
    }
}

/// GitHub sends the browser back after the sign-in.
async fn github_callback(State(state): State<Shared>, Query(q): Query<Return>) -> Response {
    let Some(auth) = &state.auth else {
        return no_auth();
    };
    if let Some(e) = q.error {
        // The user said no on GitHub's page (or GitHub refused): a short code, never more.
        let code: String = e
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        return pages::github_return(
            "GitHub",
            &format!("GitHub did not connect ({code})."),
            false,
        )
        .into_response();
    }
    let (Some(code), Some(st)) = (q.code, q.state) else {
        return (
            StatusCode::BAD_REQUEST,
            pages::github_return("GitHub", "GitHub did not send what was expected.", false),
        )
            .into_response();
    };
    match auth.finish_authorize(&code, &st).await {
        Ok(()) => {
            // The repository list belongs to the previous credential: ask again.
            if let Some(cache) = &state.repos {
                cache.refresh().await;
            }
            pages::github_return(
                "GitHub connected",
                "GitHub is connected. Go back to the dashboard.",
                true,
            )
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            pages::github_return("GitHub", &e.to_string(), false),
        )
            .into_response(),
    }
}

async fn github_disconnect(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<RefreshForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(auth) = &state.auth else {
        return no_auth();
    };
    match auth.disconnect().await {
        Ok(()) => Redirect::to("/").into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            pages::message("Cannot disconnect", &e.to_string()),
        )
            .into_response(),
    }
}

async fn github_app_forget(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<RefreshForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(auth) = &state.auth else {
        return no_auth();
    };
    match auth.forget_app().await {
        Ok(()) => Redirect::to("/").into_response(),
        Err(e) => (
            StatusCode::CONFLICT,
            pages::message("Cannot forget the App", &e.to_string()),
        )
            .into_response(),
    }
}

/// Counts for monitoring (read only, same session as the pages).
async fn status_json(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if current_session(&state, &headers).is_none() {
        return unauthorized();
    }
    let mode = match state.settings.mode {
        Mode::Persistent => "persistent",
        Mode::Jit => "jit",
    };
    let runners = state.runners.as_ref().map(|m| m.status());
    let body = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "mode": mode,
        "runtime_problem": state.runtime_problem,
        "newer_release": state.releases.as_ref().and_then(|w| w.newer()).map(|n| serde_json::json!({
            "version": n.version,
            "notes_url": n.notes_url,
        })),
        "runners": runners.as_ref().map(|r| serde_json::json!({
            "repositories": r.repos,
            "starting": r.starting,
            "idle": r.idle,
            "busy": r.busy,
            "stopping": r.stopping,
        })),
        "runner_update": state.runners.as_ref().and_then(|m| m.update_view()).map(|u| serde_json::json!({
            "text": u.text,
            "failed": u.failed,
            "checked_secs_ago": u.age.as_secs(),
        })),
        "memory": runners.as_ref().and_then(|r| r.watch.as_ref()).map(|w| serde_json::json!({
            "paused": w.paused,
            "available_mb": w.available_mb,
            "low_mb": w.low_mb,
        })),
    });
    (
        [(CONTENT_TYPE, "application/json; charset=utf-8")],
        body.to_string(),
    )
        .into_response()
}

/// A name for the App that is unlikely to be taken (GitHub App names are global).
fn suggested_app_name() -> String {
    let mut b = [0u8; 2];
    let _ = getrandom::fill(&mut b);
    format!("Ruche {:02x}{:02x}", b[0], b[1])
}

#[derive(Deserialize)]
struct RefreshForm {
    csrf: String,
}

/// Asks GitHub for the repository list again now.
async fn refresh_repos(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<RefreshForm>,
) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    if !constant_time_eq(form.csrf.as_bytes(), csrf.as_bytes()) {
        return (
            StatusCode::FORBIDDEN,
            pages::message("Forbidden", "Invalid CSRF token."),
        )
            .into_response();
    }
    if let Some(cache) = &state.repos {
        cache.refresh().await;
    }
    Redirect::to("/repositories").into_response()
}

/// The effective configuration (secrets hidden) and a button to read it again.
async fn config_page(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let text = state
        .reloader
        .as_ref()
        .map(|r| r.config_text())
        .unwrap_or_default();
    pages::config(&csrf, &text).into_response()
}

/// Reads the configuration again. Invalid: nothing changes and the problems are shown.
async fn reload_config(
    State(state): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<RefreshForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(reloader) = &state.reloader else {
        return (
            StatusCode::CONFLICT,
            pages::message("Not available", "Nothing can be reloaded here."),
        )
            .into_response();
    };
    match reloader.reload() {
        Outcome::Applied { restart_needed } if restart_needed.is_empty() => {
            Redirect::to("/config").into_response()
        }
        Outcome::Applied { restart_needed } => (
            StatusCode::OK,
            pages::problems(
                "Reload: a restart is needed",
                "These settings changed in the configuration but are NOT applied, they need a restart of Ruche (the configuration page shows what is in force):",
                &restart_needed,
            ),
        )
            .into_response(),
        Outcome::Rejected(lines) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            pages::problems(
                "Configuration refused",
                "Nothing was changed. The running configuration is kept. Problems:",
                &lines,
            ),
        )
            .into_response(),
    }
}

/// Session and CSRF checks shared by the routes that change something.
fn authorize(state: &Shared, headers: &HeaderMap, token: &str) -> Result<(), Box<Response>> {
    let Some((_, csrf)) = current_session(state, headers) else {
        return Err(Box::new(Redirect::to("/login").into_response()));
    };
    if !constant_time_eq(token.as_bytes(), csrf.as_bytes()) {
        return Err(Box::new(
            (
                StatusCode::FORBIDDEN,
                pages::message("Forbidden", "Invalid CSRF token."),
            )
                .into_response(),
        ));
    }
    Ok(())
}

/// Connects a repository: runners are created for it from now on.
async fn connect_repo(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path((owner, name)): Path<(String, String)>,
    Form(form): Form<RefreshForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(manager) = &state.runners else {
        return (
            StatusCode::CONFLICT,
            pages::message("Not available", "Runners are not managed in this mode."),
        )
            .into_response();
    };
    match manager.connect(&format!("{owner}/{name}")).await {
        Ok(()) => Redirect::to("/").into_response(),
        Err(e) => {
            let status = match e {
                ConnectError::UnknownRepository => StatusCode::NOT_FOUND,
                ConnectError::Closing => StatusCode::SERVICE_UNAVAILABLE,
                ConnectError::Archived | ConnectError::NotAdmin | ConnectError::Persistent => {
                    StatusCode::CONFLICT
                }
            };
            (status, pages::message("Cannot connect", &e.to_string())).into_response()
        }
    }
}

/// Disconnects a repository: its runners are stopped and deleted, its directories wiped.
async fn disconnect_repo(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path((owner, name)): Path<(String, String)>,
    Form(form): Form<RefreshForm>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers, &form.csrf) {
        return *resp;
    }
    let Some(manager) = &state.runners else {
        return (
            StatusCode::CONFLICT,
            pages::message("Not available", "Runners are not managed in this mode."),
        )
            .into_response();
    };
    let report = manager.disconnect(&format!("{owner}/{name}")).await;
    if report.slots_left > 0 || report.pending > 0 {
        let text = format!(
            "Disconnected, but {} runner(s) could not be removed yet; Ruche keeps trying.",
            report.slots_left + report.pending
        );
        return (StatusCode::ACCEPTED, pages::message("Disconnected", &text)).into_response();
    }
    Redirect::to("/").into_response()
}

#[cfg(test)]
pub(crate) mod tests;
