//! GitHub API client (M2: list the repositories the token can see).
//!
//! - The token only travels in the `Authorization` header, never in a URL, and only to the
//!   configured API address: a `Link` header pointing elsewhere is refused.
//! - Pages are fetched with conditional requests (`ETag`): an unchanged page costs no rate limit.
//! - Rate limits are honoured: after a limit answer the client does not call the API again until
//!   the announced time.
//! - Errors are short sentences. They never hold the token (the body of an error answer is
//!   redacted and truncated).

use crate::secret::{Redactor, Secret};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{StatusCode, redirect};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Mutex;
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
    token: Secret,
    redactor: Redactor,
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
        let mut redactor = Redactor::new();
        redactor.add(&settings.token);
        Ok(Client {
            http,
            base: settings.api_url.trim_end_matches('/').to_string(),
            version: settings.api_version,
            token: settings.token,
            redactor,
            inner: Mutex::new(Inner::default()),
        })
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every repository the token can see, sorted by name.
    pub async fn list_repos(&self) -> Result<Vec<Repo>, Error> {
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

    async fn get_page(&self, url: &str) -> Result<CachedPage, Error> {
        let cached = self.inner().pages.get(url).cloned();
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {}", self.token.expose())).map_err(|_| {
                Error::Setup("the token holds characters not allowed in a header".to_string())
            })?;
        auth.set_sensitive(true);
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
            .map_err(|e| Error::Network(self.redactor.redact(&e.without_url().to_string())))?;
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
                let body = response.bytes().await.map_err(|e| {
                    Error::Network(self.redactor.redact(&e.without_url().to_string()))
                })?;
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
        let clean = self.redactor.redact(&text);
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

#[cfg(test)]
mod tests;
