//! Web UI server: login with a shared password, sessions, CSRF protection, security headers.
//! Pages are rendered on the server (maud). Everything is embedded in the binary.

mod auth;
mod pages;

pub use auth::{Sessions, Throttle, constant_time_eq};

use crate::config::{Core, Mode, Ui};
use crate::ghauth::Auth;
use crate::reload::{Outcome, Reloader};
use crate::repos::RepoCache;
use crate::runners::{ConnectError, Manager, RestartError};
use crate::secret::Secret;
use axum::Router;
use axum::extract::{ConnectInfo, Form, Path, State};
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

/// What the web part needs from the configuration.
#[derive(Clone)]
pub struct Settings {
    pub password: Secret,
    pub cookie_secure: bool,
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
        let throttle = Throttle::new(settings.login_max_failures, settings.login_lock);
        Arc::new(AppState {
            settings,
            repos,
            runners,
            reloader,
            auth,
            sessions: Mutex::new(Sessions::default()),
            throttle: Mutex::new(throttle),
            streams: Arc::new(AtomicUsize::new(0)),
            closing: watch::channel(false).0,
        })
    }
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
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", post(logout))
        .route("/config", get(config_page))
        .route("/reload", post(reload_config))
        .route("/repos/refresh", post(refresh_repos))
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
        .route("/", get(index))
        .layer(middleware::from_fn(guard))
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
async fn guard(request: Request<axum::body::Body>, next: Next) -> Response {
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
    let now = Instant::now();
    let source = source_ip(peer.ip(), &headers, &state.settings.trusted_proxies);
    // One lock for the whole decision (check, comparison, record): the result does not depend on
    // the runtime being single threaded, and there is no await in this function.
    let ok = {
        let mut throttle = lock(&state.throttle);
        if let Err(wait) = throttle.check(source, now) {
            let secs = wait.as_secs().max(1).to_string();
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(RETRY_AFTER, secs)],
                pages::login(Some("Too many failed attempts. Try again later.")),
            )
                .into_response();
        }
        let ok = constant_time_eq(
            form.password.as_bytes(),
            state.settings.password.expose().as_bytes(),
        );
        if ok {
            throttle.record_success(source);
        } else {
            throttle.record_failure(source, now);
        }
        ok
    };
    if !ok {
        return (
            StatusCode::UNAUTHORIZED,
            pages::login(Some("Wrong password.")),
        )
            .into_response();
    }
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

/// The part of the dashboard that changes, built from the current state.
async fn live_part(state: &Shared, csrf: &str) -> maud::Markup {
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
    let github = state.auth.as_ref().map(|a| a.view());
    pages::live(&pages::Live {
        csrf,
        repos: view.as_ref(),
        runners: runners.as_deref(),
        persistent: persistent.as_ref(),
        watch: watch.as_ref(),
        update: update.as_ref(),
        github: github.as_ref(),
        suggested_name: &suggested_app_name(),
    })
}

async fn index(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return Redirect::to("/login").into_response();
    };
    let part = live_part(&state, &csrf).await;
    pages::dashboard(&csrf, state.settings.mode, state.settings.refresh, part).into_response()
}

/// A fragment is never answered with the login page (the browser script would put it in the
/// page): without a session the answer is a plain 401.
fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "sign in again").into_response()
}

/// The live part of the dashboard, asked again by the browser when something changed.
async fn live_fragment(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let Some((_, csrf)) = current_session(&state, &headers) else {
        return unauthorized();
    };
    live_part(&state, &csrf).await.into_response()
}

/// Output of one slot: a fragment for the page script, a page otherwise.
async fn slot_logs(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if current_session(&state, &headers).is_none() {
        return unauthorized();
    }
    let lines = state.runners.as_ref().and_then(|m| m.slot_lines(&id));
    let fragment = headers.contains_key("hx-request");
    let Some(lines) = lines else {
        // A panel left open on a runner that ended: say so once (it stops asking), no error.
        if fragment {
            return pages::logs_gone(&id).into_response();
        }
        return (
            StatusCode::NOT_FOUND,
            pages::message("Not found", "There is no such runner."),
        )
            .into_response();
    };
    if fragment {
        pages::logs_fragment(&id, &lines).into_response()
    } else {
        pages::logs_page(&id, &lines).into_response()
    }
}

#[derive(Deserialize)]
struct RestartForm {
    csrf: String,
    force: Option<String>,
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

/// Server-sent events: `changed` whenever a runner or a repository changed, a comment as
/// heartbeat. The stream ends when the session ends or Ruche stops.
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
    let seen = manager.version();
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
                v = manager.wait_version(seen, keepalive) => (v, false),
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
            let event = if now != seen || from_auth {
                Event::default().event("changed").data("1")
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
    match auth.manifest_form(&form.name, Some(&form.org)) {
        Ok(f) => {
            let mut resp = pages::github_app_form(&f).into_response();
            // This one page may post a form to GitHub's web address, and nowhere else.
            let policy = CSP.replace(
                "form-action 'self'",
                &format!("form-action 'self' {}", auth.web_origin()),
            );
            if let Ok(v) = HeaderValue::from_str(&policy) {
                resp.headers_mut().insert(CONTENT_SECURITY_POLICY, v);
            }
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
async fn github_app_callback(
    State(state): State<Shared>,
    axum::extract::Query(q): axum::extract::Query<Return>,
) -> Response {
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
async fn github_callback(
    State(state): State<Shared>,
    axum::extract::Query(q): axum::extract::Query<Return>,
) -> Response {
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
    Redirect::to("/").into_response()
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
mod tests;
