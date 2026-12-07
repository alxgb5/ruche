//! GitHub API client (M2: list the repositories the token can see).
//!
//! - The token only travels in the `Authorization` header, never in a URL, and only to the
//!   configured API address: a `Link` header pointing elsewhere is refused.
//! - Pages are fetched with conditional requests (`ETag`): an unchanged page costs no rate limit.
//! - Rate limits are honoured: after a limit answer the client does not call the API again until
//!   the announced time.
//! - Errors are short sentences. They never hold the token (the body of an error answer is
//!   redacted and truncated).

pub mod contents;

use crate::secret::{Redactor, Secret};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{StatusCode, redirect};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Page size asked from GitHub: its maximum, to need as few requests as possible.
const PAGE_SIZE: u32 = 100;

/// Longest part of an error answer kept in a message.
const MESSAGE_MAX_CHARS: usize = 200;

/// Settings of the client, taken from the configuration.
#[derive(Clone)]
pub struct Settings {
    pub api_url: String,
    pub api_version: String,
    pub token: Secret,
    pub timeout: Duration,
    pub user_agent: String,
}

/// A repository, reduced to what Ruche needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub full_name: String,
    pub private: bool,
    pub archived: bool,
    pub fork: bool,
    /// The token owner is administrator of the repository: required to manage its runners.
    pub admin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The request did not reach GitHub or the answer did not come back.
    Network(String),
    /// 401: the token is wrong, expired or revoked.
    Unauthorized,
    /// 403 without a rate limit: the token lacks a permission.
    Forbidden(String),
    /// A rate limit is active.
    RateLimited { retry_after: Duration },
    /// Any other unexpected status.
    Status(u16, String),
    /// The answer is not what the API documents.
    Parse,
    /// A `Link` header named an address outside the configured API.
    UntrustedLink,
    /// The client could not be built from the settings.
    Setup(String),
    /// No GitHub connection yet (App mode before the sign-in, or after a disconnection).
    NotConnected,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Network(m) => write!(f, "cannot reach GitHub: {m}"),
            Error::Unauthorized => {
                write!(f, "GitHub refused the token (invalid, expired or revoked)")
            }
            Error::Forbidden(m) => write!(f, "GitHub refused the request: {m}"),
            Error::RateLimited { retry_after } => {
                write!(
                    f,
                    "GitHub rate limit reached, retry in {} s",
                    retry_after.as_secs().max(1)
                )
            }
            Error::Status(code, m) => write!(f, "GitHub answered {code}: {m}"),
            Error::Parse => write!(f, "unexpected answer from GitHub"),
            Error::UntrustedLink => {
                write!(f, "GitHub pointed to an address outside the configured API")
            }
            Error::Setup(m) => write!(f, "cannot set up the GitHub client: {m}"),
            Error::NotConnected => write!(f, "GitHub is not connected yet"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize)]
struct WireRepo {
    full_name: String,
    private: bool,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    fork: bool,
    #[serde(default)]
    permissions: Option<WirePermissions>,
}

#[derive(Deserialize)]
struct WirePermissions {
    #[serde(default)]
    admin: bool,
}

impl From<WireRepo> for Repo {
    fn from(w: WireRepo) -> Repo {
        Repo {
            full_name: w.full_name,
            private: w.private,
            archived: w.archived,
            fork: w.fork,
            admin: w.permissions.is_some_and(|p| p.admin),
        }
    }
}

/// A just-in-time runner created for a repository.
pub struct JitRunner {
    pub id: u64,
    /// The configuration to give to the runner (a secret, single use).
    pub config: Secret,
}

impl fmt::Debug for JitRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JitRunner")
            .field("id", &self.id)
            .field("config", &self.config)
            .finish()
    }
}

/// A runner registered on a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnerInfo {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub busy: bool,
}

#[derive(Clone)]
struct CachedPage {
    etag: String,
    repos: Vec<Repo>,
    next: Option<String>,
}

#[derive(Default)]
struct Inner {
    blocked_until: Option<Instant>,
    pages: HashMap<String, CachedPage>,
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    version: String,
    /// The credential in use; it can change while Ruche runs (a connection made from the UI,
    /// a refresh). `None` until GitHub is connected.
    token: RwLock<Option<Secret>>,
    redactor: RwLock<Redactor>,
    /// App mode: the repositories come from the installations the user token reaches.
    installations: AtomicBool,
    inner: Mutex<Inner>,
}

impl Client {
    pub fn new(settings: Settings) -> Result<Client, Error> {
        let http = reqwest::Client::builder()
            .user_agent(settings.user_agent)
            .timeout(settings.timeout)
            // Never follow a redirect: the token must only go where it was configured to go.
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|e| Error::Setup(e.without_url().to_string()))?;
        let client = Client {
            http,
            base: settings.api_url.trim_end_matches('/').to_string(),
            version: settings.api_version,
            token: RwLock::new(None),
            redactor: RwLock::new(Redactor::new()),
            installations: AtomicBool::new(false),
            inner: Mutex::new(Inner::default()),
        };
        // An empty token means "not connected yet" (App mode).
        client.set_token(Some(settings.token).filter(|t| !t.is_empty()));
        Ok(client)
    }

    /// Replaces the credential (`None`: disconnected). Its value is added to what error messages
    /// hide, and cached pages are dropped (they belong to the previous credential).
    pub fn set_token(&self, token: Option<Secret>) {
        if let Some(t) = &token {
            self.redactor
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .add(t);
        }
        *self.token.write().unwrap_or_else(|p| p.into_inner()) = token;
        self.inner().pages.clear();
    }

    /// True when a credential is set.
    pub fn is_connected(&self) -> bool {
        self.token
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Lists the repositories of the installations of the App instead of the user's own list.
    pub fn use_installations(&self) {
        self.installations.store(true, Ordering::SeqCst);
    }

    fn redact(&self, text: &str) -> String {
        self.redactor
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .redact(text)
    }

    /// The `Authorization` header for the current credential.
    fn bearer(&self) -> Result<HeaderValue, Error> {
        let guard = self.token.read().unwrap_or_else(|p| p.into_inner());
        let token = guard.as_ref().ok_or(Error::NotConnected)?;
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                Error::Setup("the token holds characters not allowed in a header".to_string())
            })?;
        auth.set_sensitive(true);
        Ok(auth)
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every repository the token can see, sorted by name.
    pub async fn list_repos(&self) -> Result<Vec<Repo>, Error> {
        if self.installations.load(Ordering::SeqCst) {
            return self.list_installation_repos().await;
        }
        if let Some(until) = self.inner().blocked_until {
            let now = Instant::now();
            if until > now {
                return Err(Error::RateLimited {
                    retry_after: until - now,
                });
            }
            self.inner().blocked_until = None;
        }
        let mut url = format!(
            "{}/user/repos?per_page={PAGE_SIZE}&sort=full_name",
            self.base
        );
        let mut seen: HashSet<String> = HashSet::new();
        let mut all = Vec::new();
        loop {
            if !seen.insert(url.clone()) {
                // A loop in the links: stop instead of asking forever.
                return Err(Error::Parse);
            }
            let page = self.get_page(&url).await?;
            all.extend(page.repos);
            match page.next {
                Some(next) => {
                    if !next.starts_with(&format!("{}/", self.base)) {
                        return Err(Error::UntrustedLink);
                    }
                    url = next;
                }
                None => {
                    // GitHub's own order is not alphabetical across owners and cases: sort here, so
                    // the page is the same every time.
                    all.sort_by_key(|r| r.full_name.to_lowercase());
                    return Ok(all);
                }
            }
        }
    }

    /// App mode: every repository of every installation of the App that the user can reach. A
    /// repository that does not say what the user may do there is offered as manageable: GitHub
    /// refuses the creation of a runner if the user is not an administrator, and says so.
    async fn list_installation_repos(&self) -> Result<Vec<Repo>, Error> {
        #[derive(Deserialize)]
        struct Installations {
            installations: Vec<Installation>,
        }
        #[derive(Deserialize)]
        struct Installation {
            id: u64,
        }
        #[derive(Deserialize)]
        struct Repositories {
            repositories: Vec<WireRepo>,
        }
        let first = format!("{}/user/installations?per_page={PAGE_SIZE}", self.base);
        let mut ids = Vec::new();
        for page in self.get_pages::<Installations>(first).await? {
            ids.extend(page.installations.into_iter().map(|i| i.id));
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut all = Vec::new();
        for id in ids {
            let url = format!(
                "{}/user/installations/{id}/repositories?per_page={PAGE_SIZE}",
                self.base
            );
            for page in self.get_pages::<Repositories>(url).await? {
                for w in page.repositories {
                    let mut repo = Repo::from(w);
                    repo.admin = true;
                    if seen.insert(repo.full_name.clone()) {
                        all.push(repo);
                    }
                }
            }
        }
        all.sort_by_key(|r| r.full_name.to_lowercase());
        Ok(all)
    }

    /// Every page of a paginated answer, following `Link` headers that stay on the API address.
    async fn get_pages<T: serde::de::DeserializeOwned>(
        &self,
        first: String,
    ) -> Result<Vec<T>, Error> {
        let mut url = first;
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        loop {
            if !seen.insert(url.clone()) {
                return Err(Error::Parse);
            }
            let (status, headers, body) = self.call(self.http.get(&url)).await?;
            if !status.is_success() {
                return Err(self.failure(status, &body));
            }
            out.push(serde_json::from_slice(&body).map_err(|_| Error::Parse)?);
            let next = headers
                .get_all(header::LINK)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .find_map(next_link);
            match next {
                Some(next) if next.starts_with(&format!("{}/", self.base)) => url = next,
                Some(_) => return Err(Error::UntrustedLink),
                None => return Ok(out),
            }
        }
    }

    async fn get_page(&self, url: &str) -> Result<CachedPage, Error> {
        let cached = self.inner().pages.get(url).cloned();
        let auth = self.bearer()?;
        let mut request = self
            .http
            .get(url)
            .header(header::AUTHORIZATION, auth)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("x-github-api-version", &self.version);
        if let Some(c) = &cached
            && let Ok(v) = HeaderValue::from_str(&c.etag)
        {
            request = request.header(header::IF_NONE_MATCH, v);
        }
        let response = request
            .send()
            .await
            .map_err(|e| Error::Network(self.redact(&e.without_url().to_string())))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.note_rate_limit(&headers, status);

        match status {
            StatusCode::OK => {
                let etag = headers
                    .get(header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let next = headers
                    .get_all(header::LINK)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .find_map(next_link);
                let body = response
                    .bytes()
                    .await
                    .map_err(|e| Error::Network(self.redact(&e.without_url().to_string())))?;
                let wire: Vec<WireRepo> =
                    serde_json::from_slice(&body).map_err(|_| Error::Parse)?;
                let page = CachedPage {
                    etag: etag.clone().unwrap_or_default(),
                    repos: wire.into_iter().map(Repo::from).collect(),
                    next,
                };
                if etag.is_some() {
                    self.inner().pages.insert(url.to_string(), page.clone());
                }
                Ok(page)
            }
            StatusCode::NOT_MODIFIED => {
                cached.ok_or_else(|| Error::Status(status.as_u16(), "no cached page".to_string()))
            }
            StatusCode::UNAUTHORIZED => Err(Error::Unauthorized),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                if let Some(retry_after) = self.blocked_remaining() {
                    return Err(Error::RateLimited { retry_after });
                }
                let message = self.error_message(response).await;
                Err(Error::Forbidden(message))
            }
            other => {
                let message = self.error_message(response).await;
                Err(Error::Status(other.as_u16(), message))
            }
        }
    }

    /// Sends a prepared request and returns status, headers and body. Honours an active rate
    /// limit before sending and records a new one after.
    async fn call(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Error> {
        if let Some(retry_after) = self.blocked_remaining() {
            return Err(Error::RateLimited { retry_after });
        }
        let auth = self.bearer()?;
        let response = builder
            .header(header::AUTHORIZATION, auth)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("x-github-api-version", &self.version)
            .send()
            .await
            .map_err(|e| Error::Network(self.redact(&e.without_url().to_string())))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.note_rate_limit(&headers, status);
        let body = response
            .bytes()
            .await
            .map_err(|e| Error::Network(self.redact(&e.without_url().to_string())))?
            .to_vec();
        Ok((status, headers, body))
    }

    /// The error that goes with an unexpected status.
    fn failure(&self, status: StatusCode, body: &[u8]) -> Error {
        match status {
            StatusCode::UNAUTHORIZED => Error::Unauthorized,
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                match self.blocked_remaining() {
                    Some(retry_after) => Error::RateLimited { retry_after },
                    None => Error::Forbidden(self.message_of(body)),
                }
            }
            other => Error::Status(other.as_u16(), self.message_of(body)),
        }
    }

    fn message_of(&self, body: &[u8]) -> String {
        #[derive(Deserialize)]
        struct Body {
            message: String,
        }
        let text = serde_json::from_slice::<Body>(body)
            .map(|b| b.message)
            .unwrap_or_default();
        self.redact(&text).chars().take(MESSAGE_MAX_CHARS).collect()
    }

    fn repo_url(&self, repo: &str, tail: &str) -> Result<String, Error> {
        let valid = repo.split_once('/').is_some_and(|(o, n)| {
            let ok = |p: &str| {
                !p.is_empty()
                    && p != "."
                    && p != ".."
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            };
            ok(o) && ok(n) && !n.contains('/')
        });
        if !valid {
            return Err(Error::Setup("invalid repository name".to_string()));
        }
        Ok(format!("{}/repos/{repo}/{tail}", self.base))
    }

    /// Creates a just-in-time runner. GitHub removes it by itself when it has run one job, but
    /// Ruche also deletes it explicitly. Labels are exactly the ones given (GitHub adds no default
    /// label to a just-in-time runner).
    pub async fn generate_jit(
        &self,
        repo: &str,
        name: &str,
        labels: &[String],
        runner_group_id: u64,
    ) -> Result<JitRunner, Error> {
        #[derive(Deserialize)]
        struct Created {
            runner: CreatedRunner,
            encoded_jit_config: String,
        }
        #[derive(Deserialize)]
        struct CreatedRunner {
            id: u64,
        }
        let url = self.repo_url(repo, "actions/runners/generate-jitconfig")?;
        let body = serde_json::json!({
            "name": name,
            "runner_group_id": runner_group_id,
            "labels": labels,
        });
        let (status, _, bytes) = self.call(self.http.post(url).json(&body)).await?;
        if status != StatusCode::CREATED {
            return Err(self.failure(status, &bytes));
        }
        let created: Created = serde_json::from_slice(&bytes).map_err(|_| Error::Parse)?;
        if created.encoded_jit_config.is_empty() {
            return Err(Error::Parse);
        }
        Ok(JitRunner {
            id: created.runner.id,
            config: Secret::new(created.encoded_jit_config),
        })
    }

    /// The runners registered on a repository.
    pub async fn list_runners(&self, repo: &str) -> Result<Vec<RunnerInfo>, Error> {
        #[derive(Deserialize)]
        struct Page {
            runners: Vec<Wire>,
        }
        #[derive(Deserialize)]
        struct Wire {
            id: u64,
            name: String,
            status: String,
            #[serde(default)]
            busy: bool,
        }
        let mut out = Vec::new();
        let mut page = 1u32;
        loop {
            let url = self.repo_url(
                repo,
                &format!("actions/runners?per_page={PAGE_SIZE}&page={page}"),
            )?;
            let (status, _, bytes) = self.call(self.http.get(url)).await?;
            if status != StatusCode::OK {
                return Err(self.failure(status, &bytes));
            }
            let parsed: Page = serde_json::from_slice(&bytes).map_err(|_| Error::Parse)?;
            let count = parsed.runners.len();
            out.extend(parsed.runners.into_iter().map(|w| RunnerInfo {
                id: w.id,
                name: w.name,
                status: w.status,
                busy: w.busy,
            }));
            if count < PAGE_SIZE as usize {
                return Ok(out);
            }
            page += 1;
        }
    }

    /// Deletes a runner. A runner that is already gone (404) counts as deleted.
    pub async fn delete_runner(&self, repo: &str, id: u64) -> Result<(), Error> {
        let url = self.repo_url(repo, &format!("actions/runners/{id}"))?;
        let (status, _, bytes) = self.call(self.http.delete(url)).await?;
        match status {
            StatusCode::NO_CONTENT | StatusCode::NOT_FOUND => Ok(()),
            other => Err(self.failure(other, &bytes)),
        }
    }

    /// Number of queued jobs of the repository that this runner set can take: every label the job
    /// asks for is one of `labels` (compared without case). A job can also wait inside a run that
    /// GitHub already calls `in_progress` (an earlier job of it is done or runs): with `deep`,
    /// those runs are read too when no queued run holds a job for us.
    pub async fn queued_jobs(
        &self,
        repo: &str,
        labels: &[String],
        deep: bool,
    ) -> Result<u32, Error> {
        let count = self.queued_jobs_of(repo, "queued", labels).await?;
        if count > 0 || !deep {
            return Ok(count);
        }
        self.queued_jobs_of(repo, "in_progress", labels).await
    }

    /// The queued jobs of ours among the runs of one status.
    async fn queued_jobs_of(
        &self,
        repo: &str,
        run_status: &str,
        labels: &[String],
    ) -> Result<u32, Error> {
        #[derive(Deserialize)]
        struct Runs {
            workflow_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            id: u64,
        }
        #[derive(Deserialize)]
        struct Jobs {
            jobs: Vec<Job>,
        }
        #[derive(Deserialize)]
        struct Job {
            status: String,
            #[serde(default)]
            labels: Vec<String>,
        }
        let url = self.repo_url(
            repo,
            &format!("actions/runs?status={run_status}&per_page={PAGE_SIZE}"),
        )?;
        let (status, _, bytes) = self.call(self.http.get(url)).await?;
        if status != StatusCode::OK {
            return Err(self.failure(status, &bytes));
        }
        let runs: Runs = serde_json::from_slice(&bytes).map_err(|_| Error::Parse)?;
        let ours: HashSet<String> = labels.iter().map(|l| l.to_lowercase()).collect();
        let mut count = 0u32;
        for run in runs.workflow_runs {
            let url = self.repo_url(
                repo,
                &format!("actions/runs/{}/jobs?per_page={PAGE_SIZE}", run.id),
            )?;
            let (status, _, bytes) = self.call(self.http.get(url)).await?;
            if status != StatusCode::OK {
                return Err(self.failure(status, &bytes));
            }
            let jobs: Jobs = serde_json::from_slice(&bytes).map_err(|_| Error::Parse)?;
            count += jobs
                .jobs
                .iter()
                .filter(|j| j.status == "queued")
                .filter(|j| j.labels.iter().all(|l| ours.contains(&l.to_lowercase())))
                .count() as u32;
        }
        Ok(count)
    }

    /// Records a rate limit announced by the headers: `Retry-After` on a limit answer, or an
    /// empty budget (`x-ratelimit-remaining: 0`) together with its reset time.
    fn note_rate_limit(&self, headers: &HeaderMap, status: StatusCode) {
        let limited_status =
            status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS;
        let retry_after = number(headers, "retry-after").map(Duration::from_secs);
        let budget_empty = number(headers, "x-ratelimit-remaining") == Some(0);
        let wait = match retry_after {
            Some(r) if limited_status => Some(r),
            _ if budget_empty => number(headers, "x-ratelimit-reset").map(|reset| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                Duration::from_secs(reset.saturating_sub(now))
            }),
            _ => None,
        };
        if let Some(wait) = wait {
            self.inner().blocked_until = Some(Instant::now() + wait);
        }
    }

    fn blocked_remaining(&self) -> Option<Duration> {
        let until = self.inner().blocked_until?;
        let now = Instant::now();
        (until > now).then(|| until - now)
    }

    /// The `message` field of an error answer, redacted and truncated.
    async fn error_message(&self, response: reqwest::Response) -> String {
        #[derive(Deserialize)]
        struct Body {
            message: String,
        }
        let text = match response.bytes().await {
            Ok(b) => serde_json::from_slice::<Body>(&b)
                .map(|b| b.message)
                .unwrap_or_default(),
            Err(_) => String::new(),
        };
        let clean = self.redact(&text);
        clean.chars().take(MESSAGE_MAX_CHARS).collect()
    }
}

fn number(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

/// The target of `rel="next"` in a `Link` header. Addresses may hold commas, so the header is
/// read by `<...>` blocks and not split on commas.
fn next_link(value: &str) -> Option<String> {
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let end = after.find('>')?;
        let target = &after[..end];
        let tail = &after[end + 1..];
        let params_end = tail.find('<').unwrap_or(tail.len());
        let params = &tail[..params_end];
        if params.contains("rel=\"next\"") {
            return Some(target.to_string());
        }
        rest = &tail[params_end..];
    }
    None
}

/// Builds the client from the configuration; `None` when GitHub access is not configured (it
/// always is when the UI is on or in just-in-time mode, the configuration requires it).
pub fn client_from_config(github: &crate::config::Github) -> Option<Result<Client, Error>> {
    let settings = Settings {
        api_url: github.api_url.clone()?,
        api_version: github.api_version.clone()?,
        // No token yet (App mode, or a token still to be typed in the settings): not connected.
        token: github
            .token
            .clone()
            .unwrap_or_else(|| Secret::new(String::new())),
        timeout: github.http_timeout?,
        user_agent: format!("{}/{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
    };
    Some(Client::new(settings))
}

#[cfg(test)]
mod tests;
