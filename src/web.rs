//! Web UI server: login with a shared password, sessions, CSRF protection, security headers.
//! Pages are rendered on the server (maud). Everything is embedded in the binary.

mod auth;
mod pages;

pub use auth::{Sessions, Throttle, constant_time_eq};

use crate::config::{Core, Mode, Ui};
use crate::secret::Secret;
use axum::Router;
use axum::extract::{ConnectInfo, Form, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, ORIGIN, REFERRER_POLICY,
    RETRY_AFTER, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// Name of the session cookie (fixed internal name).
const SESSION_COOKIE: &str = "ruche_session";

/// Policy sent with every response: nothing from outside, no framing, no inline script or style.
const CSP: &str = "default-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Embedded stylesheet.
const STYLESHEET: &str = include_str!("../assets/app.css");

/// What the web part needs from the configuration.
#[derive(Clone)]
pub struct Settings {
    pub password: Secret,
    pub cookie_secure: bool,
    pub session_ttl: Duration,
    pub login_max_failures: u32,
    pub login_lock: Duration,
    pub mode: Mode,
}

impl Settings {
    pub fn from_config(ui: &Ui, core: &Core) -> Settings {
        Settings {
            password: ui.password.clone(),
            cookie_secure: ui.cookie_secure,
            session_ttl: ui.session_ttl,
            login_max_failures: ui.login_max_failures,
            login_lock: ui.login_lock,
            mode: core.mode,
        }
    }
}

pub struct AppState {
    settings: Settings,
    sessions: Mutex<Sessions>,
    throttle: Mutex<Throttle>,
}

impl AppState {
    pub fn new(settings: Settings) -> Arc<AppState> {
        let throttle = Throttle::new(settings.login_max_failures, settings.login_lock);
        Arc::new(AppState {
            settings,
            sessions: Mutex::new(Sessions::default()),
            throttle: Mutex::new(throttle),
        })
    }
}

type Shared = Arc<AppState>;

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/static/app.css", get(stylesheet))
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", post(logout))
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
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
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
    h.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
}

/// The `Origin` header must be present and name the same host as the `Host` header.
fn same_origin(h: &HeaderMap) -> bool {
    let (Some(origin), Some(host)) = (
        h.get(ORIGIN).and_then(|v| v.to_str().ok()),
        h.get(HOST).and_then(|v| v.to_str().ok()),
    ) else {
        return false;
    };
    origin
        .split_once("://")
        .map(|(_, rest)| rest == host)
        .unwrap_or(false)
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
    let mut sessions = state.sessions.lock().ok()?;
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
    Form(form): Form<LoginForm>,
) -> Response {
    let now = Instant::now();
    let source = peer.ip();
    if let Ok(mut t) = state.throttle.lock()
        && let Err(wait) = t.check(source, now)
    {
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
    if let Ok(mut t) = state.throttle.lock() {
        if ok {
            t.record_success(source);
        } else {
            t.record_failure(source, now);
        }
    }
    if !ok {
        return (
            StatusCode::UNAUTHORIZED,
            pages::login(Some("Wrong password.")),
        )
            .into_response();
    }
    let id = match state.sessions.lock() {
        Ok(mut s) => s.create(now, state.settings.session_ttl),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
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
    if let Ok(mut s) = state.sessions.lock() {
        s.remove(&id);
    }
    let cookie = session_cookie(&state, "", Duration::ZERO);
    ([(SET_COOKIE, cookie)], Redirect::to("/login")).into_response()
}

async fn index(State(state): State<Shared>, headers: HeaderMap) -> Response {
    match current_session(&state, &headers) {
        Some((_, csrf)) => pages::dashboard(&csrf, state.settings.mode).into_response(),
        None => Redirect::to("/login").into_response(),
    }
}

#[cfg(test)]
mod tests;
