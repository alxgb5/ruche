//! Connecting GitHub from the UI instead of putting a token in a variable.
//!
//! Two steps, both started by the signed-in administrator and finished by GitHub sending the
//! browser back to Ruche (`RUCHE_PUBLIC_URL`): GitHub never connects to Ruche.
//!
//! 1. **The App.** Either the operator created a GitHub App by hand and gave its identity, or the
//!    UI offers "Create my GitHub App": Ruche builds a manifest (name, the minimal repository
//!    permissions, no webhook, its own callback addresses), the browser posts it to GitHub, GitHub
//!    sends the browser back with a one-time code and Ruche exchanges it for the App's identity.
//!    The private key and the webhook secret that come with it are dropped at once, never stored.
//! 2. **The connection.** The web flow (authorization code, `state`, PKCE) gives a user access
//!    token and a refresh token. Tokens live in memory (`Secret`) and in the encrypted store, which
//!    is written *before* a refreshed token is used (refresh tokens are single use).
//!
//! What GitHub sends back to the callbacks is trusted only through a `state` created here, single
//! use and short lived, so the callbacks need no session cookie (the cookie is `SameSite=Strict`
//! and the return from GitHub is a cross-site navigation).

use crate::github::Client;
use crate::secret::Secret;
use crate::vault::{AppIdentity, Document, Shared, Tokens};
use crate::{log, log_info, log_warn};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

/// Fixed paths of the two return addresses (part of the interface, not settings).
pub const APP_CALLBACK_PATH: &str = "/github/app/callback";
pub const AUTH_CALLBACK_PATH: &str = "/github/callback";

/// Repository permissions asked in the manifest: creating and removing runners, counting queued
/// jobs, and reading the workflows ("Prepare CI"). Nothing here can change code.
const PERMISSIONS: &[(&str, &str)] = &[
    ("metadata", "read"),
    ("actions", "read"),
    ("administration", "write"),
    ("contents", "read"),
];

/// Added only when the administrator asks for it: what opening a pull request that changes
/// workflows needs.
const WRITE_PERMISSIONS: &[(&str, &str)] = &[
    ("contents", "write"),
    ("pull_requests", "write"),
    ("workflows", "write"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn err<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error(msg.into()))
}

/// What the module needs from the configuration.
#[derive(Clone)]
pub struct Settings {
    /// Address of GitHub's web site (`https://github.com`, or an Enterprise host).
    pub web_url: String,
    /// Address of the API.
    pub api_url: String,
    /// Address at which the administrator's browser reaches this Ruche.
    pub public_url: String,
    /// How long a `state` stays valid.
    pub flow_ttl: Duration,
    /// Time allowed to each request.
    pub timeout: Duration,
    pub user_agent: String,
    /// An App given by the operator (variables): used as it is, never changed by the UI.
    pub env_app: Option<AppIdentity>,
}

enum Kind {
    Manifest,
    Authorize { verifier: String },
}

struct Pending {
    kind: Kind,
    created: Instant,
}

#[derive(Default)]
struct Inner {
    app: Option<AppIdentity>,
    tokens: Option<Tokens>,
    pending: HashMap<String, Pending>,
    error: Option<String>,
    /// Bumped when the connection is dropped: a refresh task of an older generation stops.
    generation: u64,
}

/// The connection to GitHub: App identity, tokens, the flows that make them.
pub struct Auth {
    settings: Settings,
    http: reqwest::Client,
    /// The encrypted store, shared with the settings: every change is one step under its lock, so
    /// two writers (a renewal, a disconnection, a password change) never interleave.
    store: Arc<Shared>,
    client: Option<Arc<Client>>,
    inner: Mutex<Inner>,
    changed: Notify,
}

/// What the UI shows.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub app_slug: Option<String>,
    pub app_from_env: bool,
    pub connected: bool,
    pub login: Option<String>,
    pub error: Option<String>,
    /// Where to install the App on repositories.
    pub install_url: Option<String>,
    /// Where to look at the App's settings.
    pub app_url: Option<String>,
}

/// The form the browser posts to GitHub to create the App.
#[derive(Debug, Clone)]
pub struct ManifestForm {
    pub action: String,
    pub manifest: String,
    pub state: String,
    /// The rights to write were asked for.
    pub write: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_hex(bytes: usize) -> Result<String, Error> {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).map_err(|_| Error("no secure random source".to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// URL-safe base64 without padding.
pub fn base64url(bytes: &[u8]) -> String {
    // The 64 characters: upper case, lower case, digits, then the two URL-safe ones.
    let alphabet: Vec<u8> = (b'A'..=b'Z')
        .chain(b'a'..=b'z')
        .chain(b'0'..=b'9')
        .chain(*b"-_")
        .collect();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(alphabet[(n >> 18) as usize & 63] as char);
        out.push(alphabet[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(alphabet[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(alphabet[n as usize & 63] as char);
        }
    }
    out
}

/// The PKCE challenge of a verifier (S256).
pub fn challenge_of(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// Percent-encodes a value for a query string.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An organisation name as GitHub allows it (letters, digits, hyphen), so it can go in a path.
fn valid_org(org: &str) -> bool {
    !org.is_empty()
        && org.len() <= 64
        && org
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What GitHub returns after the exchange of a code.
#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Option<String>,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
    refresh_token_expires_in: Option<u64>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct ConversionAnswer {
    slug: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
}

#[derive(Debug)]
enum Refresh {
    /// GitHub says the refresh token is no good: the connection is over.
    Rejected(String),
    /// Something else (network, a 5xx): try again later.
    Transient(String),
}

impl Auth {
    /// Reads the store and builds the connection. A store that cannot be read stops Ruche with the
    /// reason: nothing is ever reset silently.
    pub fn open(
        settings: Settings,
        store: Arc<Shared>,
        client: Option<Arc<Client>>,
    ) -> Result<Arc<Auth>, Error> {
        let http = reqwest::Client::builder()
            .user_agent(settings.user_agent.clone())
            .timeout(settings.timeout)
            // The authorization server and the API are named in the configuration: no redirect.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error(format!("cannot build the HTTP client: {}", e.without_url())))?;
        let doc = store.read().map_err(|e| Error(e.0))?;
        let app = settings.env_app.clone().or(doc.app);
        let tokens = doc.tokens;
        if let Some(a) = &app {
            log::register_secret(&a.client_secret);
        }
        if let Some(t) = &tokens {
            log::register_secret(&t.access);
            if let Some(r) = &t.refresh {
                log::register_secret(r);
            }
        }
        let auth = Arc::new(Auth {
            settings,
            http,
            store,
            client,
            inner: Mutex::new(Inner {
                app,
                tokens,
                ..Inner::default()
            }),
            changed: Notify::new(),
        });
        Ok(auth)
    }

    /// Puts the stored token to use and starts the task that keeps it fresh.
    pub fn start(self: &Arc<Self>) {
        let (token, generation) = {
            let inner = lock(&self.inner);
            (
                inner.tokens.as_ref().map(|t| t.access.clone()),
                inner.generation,
            )
        };
        if let Some(t) = token {
            self.set_client_token(Some(t));
            self.spawn_refresher(generation);
        }
    }

    /// Wakes whoever waits for a change (the live page).
    pub fn changed(&self) -> &Notify {
        &self.changed
    }

    fn set_client_token(&self, token: Option<Secret>) {
        if let Some(c) = &self.client {
            c.set_token(token);
        }
    }

    /// GitHub's web address, without a trailing slash.
    pub fn web_url(&self) -> &str {
        self.web()
    }

    /// `scheme://host[:port]` of GitHub's web site: the one place a form may be posted to.
    pub fn web_origin(&self) -> String {
        let web = self.web();
        match web.split_once("://") {
            Some((scheme, rest)) => format!("{scheme}://{}", rest.split('/').next().unwrap_or("")),
            None => web.to_string(),
        }
    }

    pub fn view(&self) -> View {
        let inner = lock(&self.inner);
        let slug = inner.app.as_ref().map(|a| a.slug.clone());
        View {
            install_url: slug
                .as_ref()
                .map(|s| format!("{}/apps/{s}/installations/new", self.web())),
            app_url: slug
                .as_ref()
                .map(|s| format!("{}/settings/apps/{s}", self.web())),
            app_slug: slug,
            app_from_env: self.settings.env_app.is_some(),
            connected: inner.tokens.is_some(),
            login: inner.tokens.as_ref().and_then(|t| t.login.clone()),
            error: inner.error.clone(),
        }
    }

    fn web(&self) -> &str {
        self.settings.web_url.trim_end_matches('/')
    }

    fn api(&self) -> &str {
        self.settings.api_url.trim_end_matches('/')
    }

    fn public(&self) -> &str {
        self.settings.public_url.trim_end_matches('/')
    }

    fn set_error(&self, text: Option<String>) {
        lock(&self.inner).error = text;
        self.changed.notify_waiters();
    }

    /// Creates a state for one flow. Old states are dropped first.
    fn new_state(&self, kind: Kind) -> Result<String, Error> {
        let state = random_hex(32)?;
        let mut inner = lock(&self.inner);
        let ttl = self.settings.flow_ttl;
        inner.pending.retain(|_, p| p.created.elapsed() < ttl);
        inner.pending.insert(
            state.clone(),
            Pending {
                kind,
                created: Instant::now(),
            },
        );
        Ok(state)
    }

    /// Takes a state out (single use). `None` when it is unknown, used or too old.
    fn take_state(&self, state: &str) -> Option<Pending> {
        let mut inner = lock(&self.inner);
        let ttl = self.settings.flow_ttl;
        inner
            .pending
            .remove(state)
            .filter(|p| p.created.elapsed() < ttl)
    }

    // ------------------------------------------------------------ the App

    /// The form that creates the App. `org` empty means a personal account.
    pub fn manifest_form(
        &self,
        name: &str,
        org: Option<&str>,
        write: bool,
    ) -> Result<ManifestForm, Error> {
        if lock(&self.inner).app.is_some() {
            return err("an App is already set up");
        }
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 34 || name.chars().any(char::is_control) {
            return err("the App name must be 1 to 34 characters");
        }
        let state = self.new_state(Kind::Manifest)?;
        let path = match org.map(str::trim).filter(|o| !o.is_empty()) {
            Some(o) if valid_org(o) => format!("/organizations/{o}/settings/apps/new"),
            Some(_) => return err("the organization name is not valid"),
            None => "/settings/apps/new".to_string(),
        };
        let mut permissions = serde_json::Map::new();
        let extra = if write { WRITE_PERMISSIONS } else { &[] };
        for (k, v) in PERMISSIONS.iter().chain(extra) {
            permissions.insert((*k).to_string(), serde_json::json!(v));
        }
        let manifest = serde_json::json!({
            "name": name,
            "url": self.public(),
            "description": "Runs self-hosted GitHub Actions runners (Ruche).",
            "redirect_url": format!("{}{APP_CALLBACK_PATH}", self.public()),
            "callback_urls": [format!("{}{AUTH_CALLBACK_PATH}", self.public())],
            "public": false,
            "default_permissions": permissions,
            "default_events": [],
            "request_oauth_on_install": false,
            "setup_on_update": false,
        });
        Ok(ManifestForm {
            action: format!("{}{path}?state={state}", self.web()),
            manifest: manifest.to_string(),
            state,
            write,
        })
    }

    /// GitHub sent the browser back with a one-time code: exchange it for the App's identity.
    pub async fn finish_manifest(&self, code: &str, state: &str) -> Result<(), Error> {
        if self
            .take_state(state)
            .is_none_or(|p| !matches!(p.kind, Kind::Manifest))
        {
            return err(
                "this return from GitHub is not one this Ruche started (or it is too old): start again",
            );
        }
        if code.is_empty()
            || !code
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return err("GitHub sent a code that is not valid");
        }
        let url = format!("{}/app-manifests/{code}/conversions", self.api());
        let response = self
            .http
            .post(&url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| Error(format!("cannot reach GitHub: {}", e.without_url())))?;
        if !response.status().is_success() {
            return err(format!(
                "GitHub refused to give the App's identity (answer {})",
                response.status().as_u16()
            ));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| Error(format!("cannot read GitHub's answer: {}", e.without_url())))?;
        // Only these three fields are read: the private key and the webhook secret in the same
        // answer are never decoded, kept or logged.
        let a: ConversionAnswer = serde_json::from_slice(&bytes)
            .map_err(|_| Error("GitHub's answer is not what the API documents".to_string()))?;
        let (Some(slug), Some(client_id), Some(secret)) = (a.slug, a.client_id, a.client_secret)
        else {
            return err("GitHub's answer lacks the App's identity");
        };
        let identity = AppIdentity {
            client_id,
            client_secret: Secret::new(secret),
            slug,
        };
        log::register_secret(&identity.client_secret);
        self.save(|doc| doc.app = Some(identity.clone()))?;
        lock(&self.inner).app = Some(identity);
        log_info!("GitHub App created and stored");
        self.set_error(None);
        Ok(())
    }

    /// Records an App created by hand and typed in the settings screen (client id, slug, client
    /// secret), as an alternative to creating it from the manifest. Not possible when an App is
    /// already set up or given by the environment.
    pub fn set_app_identity(
        &self,
        client_id: &str,
        slug: &str,
        client_secret: &str,
    ) -> Result<(), Error> {
        if self.settings.env_app.is_some() {
            return err("the App is set by the environment: change it there");
        }
        if lock(&self.inner).app.is_some() {
            return err("an App is already set up: forget it first");
        }
        let plain = |s: &str| {
            !s.is_empty()
                && s.len() <= 100
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        };
        if !plain(client_id.trim()) || !plain(slug.trim()) {
            return err(
                "the client id and the slug may only hold letters, digits, dots, hyphens and underscores",
            );
        }
        let secret = client_secret.trim();
        if secret.is_empty() || secret.chars().any(char::is_control) {
            return err("the client secret is empty or holds invalid characters");
        }
        let identity = AppIdentity {
            client_id: client_id.trim().to_string(),
            client_secret: Secret::new(secret.to_string()),
            slug: slug.trim().to_string(),
        };
        log::register_secret(&identity.client_secret);
        self.save(|doc| doc.app = Some(identity.clone()))?;
        lock(&self.inner).app = Some(identity);
        self.set_error(None);
        Ok(())
    }

    /// Forgets the App created from the UI (and the connection that went with it). An App given
    /// by variables cannot be changed here.
    pub async fn forget_app(&self) -> Result<(), Error> {
        if self.settings.env_app.is_some() {
            return err("the App is set by the environment: change it there");
        }
        let revoke = self.current_credentials();
        self.drop_connection();
        self.save(|doc| {
            doc.app = None;
            doc.tokens = None;
        })?;
        lock(&self.inner).app = None;
        self.changed.notify_waiters();
        self.revoke(revoke).await;
        Ok(())
    }

    // ------------------------------------------------------------ the connection

    /// The address to send the browser to for the sign-in.
    pub fn authorize_url(&self) -> Result<String, Error> {
        let app = lock(&self.inner)
            .app
            .clone()
            .ok_or_else(|| Error("no GitHub App yet: create it first".to_string()))?;
        let verifier = base64url(&hex_bytes(&random_hex(32)?));
        let state = self.new_state(Kind::Authorize {
            verifier: verifier.clone(),
        })?;
        Ok(format!(
            "{}/login/oauth/authorize?client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
            self.web(),
            encode(&app.client_id),
            encode(&format!("{}{AUTH_CALLBACK_PATH}", self.public())),
            state,
            challenge_of(&verifier),
        ))
    }

    /// GitHub sent the browser back after the sign-in.
    pub async fn finish_authorize(self: &Arc<Self>, code: &str, state: &str) -> Result<(), Error> {
        let Some(Pending {
            kind: Kind::Authorize { verifier },
            ..
        }) = self.take_state(state)
        else {
            return err(
                "this return from GitHub is not one this Ruche started (or it is too old): start again",
            );
        };
        let app = lock(&self.inner)
            .app
            .clone()
            .ok_or_else(|| Error("no GitHub App set up".to_string()))?;
        if code.is_empty() || code.len() > 200 || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
            return err("GitHub sent a code that is not valid");
        }
        let answer = self
            .post_token(serde_json::json!({
                "client_id": app.client_id,
                "client_secret": app.client_secret.expose(),
                "code": code,
                "redirect_uri": format!("{}{AUTH_CALLBACK_PATH}", self.public()),
                "code_verifier": verifier,
            }))
            .await
            .map_err(|e| match e {
                Refresh::Rejected(m) | Refresh::Transient(m) => Error(m),
            })?;
        let mut tokens = self.tokens_from(answer, None)?;
        // The account name is for the screen only: a failure here does not stop the connection.
        tokens.login = self.fetch_login(&tokens.access).await;
        // A new generation first: a renewal of the previous connection that is still running must
        // find itself stale and write nothing after this.
        let generation = {
            let mut inner = lock(&self.inner);
            inner.generation += 1;
            inner.generation
        };
        if !self.save_if(Some(generation), |doc| doc.tokens = Some(tokens.clone()))? {
            return err("the connection was changed while GitHub was answering: start again");
        }
        let access = tokens.access.clone();
        {
            let mut inner = lock(&self.inner);
            inner.tokens = Some(tokens);
            inner.error = None;
        }
        self.set_client_token(Some(access));
        self.spawn_refresher(generation);
        log_info!("GitHub connected");
        self.changed.notify_waiters();
        Ok(())
    }

    /// Drops the tokens (the App stays).
    pub async fn disconnect(&self) -> Result<(), Error> {
        let revoke = self.current_credentials();
        self.drop_connection();
        self.save(|doc| doc.tokens = None)?;
        self.changed.notify_waiters();
        log_info!("GitHub disconnected");
        self.revoke(revoke).await;
        Ok(())
    }

    /// The App identity and the access token now in use, to revoke the token after it is dropped.
    fn current_credentials(&self) -> Option<(AppIdentity, Secret)> {
        let inner = lock(&self.inner);
        Some((inner.app.clone()?, inner.tokens.as_ref()?.access.clone()))
    }

    /// Asks GitHub to revoke an access token (best effort: a failure is logged and nothing more,
    /// the connection is already dropped here and the token expires on its own).
    async fn revoke(&self, credentials: Option<(AppIdentity, Secret)>) {
        let Some((app, token)) = credentials else {
            return;
        };
        let url = format!("{}/applications/{}/token", self.api(), app.client_id);
        let result = self
            .http
            .delete(&url)
            .header("Accept", "application/vnd.github+json")
            .basic_auth(&app.client_id, Some(app.client_secret.expose()))
            .json(&serde_json::json!({ "access_token": token.expose() }))
            .send()
            .await;
        match result {
            Ok(r) if r.status().is_success() => log_info!("GitHub token revoked"),
            Ok(r) => log_warn!(
                "GitHub did not revoke the token (answer {}): revoke it in your GitHub settings",
                r.status().as_u16()
            ),
            Err(e) => log_warn!(
                "could not ask GitHub to revoke the token ({}): revoke it in your GitHub settings",
                e.without_url()
            ),
        }
    }

    fn drop_connection(&self) {
        {
            let mut inner = lock(&self.inner);
            inner.tokens = None;
            inner.error = None;
            inner.generation += 1;
        }
        self.set_client_token(None);
    }

    /// Rewrites the store: what it holds now, changed by `change`.
    fn save(&self, change: impl FnOnce(&mut Document)) -> Result<(), Error> {
        self.save_if(None, change).map(|_| ())
    }

    /// Like `save`, but only while the connection is still of `generation`: the check and the write
    /// are one step under the store lock. `Ok(false)`: stale, nothing was written.
    fn save_if(
        &self,
        generation: Option<u64>,
        change: impl FnOnce(&mut Document),
    ) -> Result<bool, Error> {
        let _writer = self.store.lock();
        if let Some(g) = generation
            && lock(&self.inner).generation != g
        {
            return Ok(false);
        }
        let vault = self.store.vault();
        let mut doc = vault.read().map_err(|e| Error(e.0))?.unwrap_or_default();
        change(&mut doc);
        vault.write(&doc).map_err(|e| Error(e.0))?;
        Ok(true)
    }

    /// The renewal of `generation` was refused for good: end that connection (and only that one),
    /// removing its tokens from memory and from the store. `false` when it is no longer current.
    fn end_connection_if(&self, generation: u64) -> bool {
        let _writer = self.store.lock();
        {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return false;
            }
            inner.tokens = None;
            inner.error = None;
            inner.generation += 1;
        }
        let vault = self.store.vault();
        let mut doc = vault.read().ok().flatten().unwrap_or_default();
        doc.tokens = None;
        let _ = vault.write(&doc);
        self.set_client_token(None);
        true
    }

    fn tokens_from(&self, answer: TokenAnswer, login: Option<String>) -> Result<Tokens, Error> {
        let Some(access) = answer.access_token.filter(|a| !a.is_empty()) else {
            return err(match answer.error {
                Some(code) => format!("GitHub refused the sign-in ({})", short(&code)),
                None => "GitHub's answer holds no access token".to_string(),
            });
        };
        let now = now_unix();
        let tokens = Tokens {
            access: Secret::new(access),
            access_expires: answer.expires_in.map(|s| now + s),
            refresh: answer
                .refresh_token
                .filter(|r| !r.is_empty())
                .map(Secret::new),
            refresh_expires: answer.refresh_token_expires_in.map(|s| now + s),
            login,
        };
        log::register_secret(&tokens.access);
        if let Some(r) = &tokens.refresh {
            log::register_secret(r);
        }
        Ok(tokens)
    }

    async fn post_token(&self, body: serde_json::Value) -> Result<TokenAnswer, Refresh> {
        let url = format!("{}/login/oauth/access_token", self.web());
        let response = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| Refresh::Transient(format!("cannot reach GitHub: {}", e.without_url())))?;
        let status = response.status();
        if status.is_server_error() {
            return Err(Refresh::Transient(format!(
                "GitHub answered {}",
                status.as_u16()
            )));
        }
        let bytes = response.bytes().await.map_err(|e| {
            Refresh::Transient(format!("cannot read GitHub's answer: {}", e.without_url()))
        })?;
        let answer: TokenAnswer = serde_json::from_slice(&bytes).map_err(|_| {
            Refresh::Transient("GitHub's answer is not what the API documents".to_string())
        })?;
        if answer.access_token.is_none() {
            let code = answer.error.as_deref().unwrap_or("no token");
            return Err(Refresh::Rejected(format!(
                "GitHub refused the request ({})",
                short(code)
            )));
        }
        Ok(answer)
    }

    async fn fetch_login(&self, token: &Secret) -> Option<String> {
        #[derive(Deserialize)]
        struct User {
            login: String,
        }
        let response = self
            .http
            .get(format!("{}/user", self.api()))
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(token.expose())
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let user: User = response.json().await.ok()?;
        Some(user.login.chars().take(64).collect())
    }

    // ------------------------------------------------------------ keeping the token fresh

    fn spawn_refresher(self: &Arc<Self>, generation: u64) {
        let me = self.clone();
        tokio::spawn(async move { me.refresh_loop(generation).await });
    }

    /// Renews the access token at half of its life, until the connection is dropped.
    async fn refresh_loop(self: Arc<Self>, generation: u64) {
        loop {
            let expires = {
                let inner = lock(&self.inner);
                if inner.generation != generation {
                    return;
                }
                match inner.tokens.as_ref().and_then(|t| t.access_expires) {
                    Some(e) => e,
                    // A token that does not expire needs no renewal.
                    None => return,
                }
            };
            let remaining = expires.saturating_sub(now_unix());
            tokio::time::sleep(Duration::from_secs(remaining / 2)).await;
            match self.refresh_once(generation).await {
                Ok(()) => {}
                Err(Refresh::Rejected(m)) => {
                    if self.end_connection_if(generation) {
                        log_warn!("GitHub connection ended: {m}");
                        self.set_error(Some(format!(
                            "The GitHub connection could not be renewed ({m}): connect again"
                        )));
                    }
                    return;
                }
                Err(Refresh::Transient(m)) => {
                    log_warn!("GitHub token renewal failed, will retry: {m}");
                    self.set_error(Some(format!("Renewing the GitHub connection failed: {m}")));
                    let left = expires.saturating_sub(now_unix());
                    tokio::time::sleep(Duration::from_secs((left / 4).max(1))).await;
                }
            }
        }
    }

    async fn refresh_once(&self, generation: u64) -> Result<(), Refresh> {
        let (app, refresh, login) = {
            let inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            let app = inner
                .app
                .clone()
                .ok_or_else(|| Refresh::Rejected("no App".to_string()))?;
            let t = inner
                .tokens
                .as_ref()
                .ok_or_else(|| Refresh::Rejected("not connected".to_string()))?;
            let refresh = t
                .refresh
                .clone()
                .ok_or_else(|| Refresh::Rejected("no refresh token".to_string()))?;
            (app, refresh, t.login.clone())
        };
        let answer = self
            .post_token(serde_json::json!({
                "client_id": app.client_id,
                "client_secret": app.client_secret.expose(),
                "grant_type": "refresh_token",
                "refresh_token": refresh.expose(),
            }))
            .await?;
        let tokens = self
            .tokens_from(answer, login)
            .map_err(|e| Refresh::Rejected(e.0))?;
        // The refresh token just used is dead and the new one exists only here: it goes to disk
        // first. If that fails, the old pair is kept in memory and the renewal is tried again,
        // which GitHub will refuse; the operator is told to connect again.
        let written = self
            .save_if(Some(generation), |doc| doc.tokens = Some(tokens.clone()))
            .map_err(|e| Refresh::Transient(e.0))?;
        if !written {
            // The connection was dropped or replaced while GitHub was answering: nothing is
            // written, nothing is used.
            return Ok(());
        }
        let access = tokens.access.clone();
        {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            inner.tokens = Some(tokens);
            inner.error = None;
        }
        self.set_client_token(Some(access));
        log_info!("GitHub token renewed");
        self.changed.notify_waiters();
        Ok(())
    }
}

/// A short, safe form of a code that came from outside (an error code).
fn short(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(40)
        .collect()
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests;
