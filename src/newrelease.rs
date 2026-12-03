//! Whether a newer release of Ruche itself is published. It only reads: nothing is downloaded or
//! installed, no credential is sent, and the check is off unless an address is given.

use crate::{log_info, log_warn};
use serde::Deserialize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Largest answer read: a release with its notes is a few kilobytes.
const MAX_ANSWER: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

pub struct Settings {
    /// The address that answers with the latest release.
    pub url: String,
    pub interval: Duration,
    pub timeout: Duration,
    pub user_agent: String,
    /// The version running.
    pub current: String,
}

/// A release newer than the version running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Newer {
    pub version: String,
    /// The page of its notes, when the answer names one of the same protocol as the address asked.
    pub notes_url: Option<String>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ident {
    Number(u64),
    Word(String),
}

/// A version in the order of Semantic Versioning (the order of the fields is the comparison).
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    core: [u64; 3],
    /// A release comes after its pre-releases.
    release: bool,
    pre: Vec<Ident>,
}

fn parse(text: &str) -> Option<Version> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let text = text.split_once('+').map_or(text, |(v, _)| v);
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let numbers: Option<Vec<u64>> = core.split('.').map(|n| n.parse().ok()).collect();
    let core: [u64; 3] = numbers?.try_into().ok()?;
    let mut idents = Vec::new();
    for part in pre.iter().flat_map(|p| p.split('.')) {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return None;
        }
        idents.push(match part.parse() {
            Ok(n) => Ident::Number(n),
            Err(_) => Ident::Word(part.to_string()),
        });
    }
    Some(Version {
        core,
        release: pre.is_none(),
        pre: idents,
    })
}

fn scheme(url: &str) -> Option<&str> {
    url.split_once("://").map(|(s, _)| s)
}

/// Follows a few redirects, and none that leaves the protocol of the address asked: such a hop is
/// refused before anything is sent to it.
fn same_protocol(url: &str) -> reqwest::redirect::Policy {
    let wanted = scheme(url).unwrap_or_default().to_ascii_lowercase();
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.url().scheme() != wanted {
            attempt.error("redirected to another protocol")
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

pub struct Watch {
    settings: Settings,
    client: reqwest::Client,
    found: Mutex<Option<Newer>>,
}

impl Watch {
    pub fn new(settings: Settings) -> Result<Arc<Watch>, String> {
        let client = reqwest::Client::builder()
            .user_agent(&settings.user_agent)
            .timeout(settings.timeout)
            .redirect(same_protocol(&settings.url))
            .build()
            .map_err(|e| format!("cannot build the HTTP client: {e}"))?;
        Ok(Arc::new(Watch {
            settings,
            client,
            found: Mutex::new(None),
        }))
    }

    /// What the last check that answered found.
    pub fn newer(&self) -> Option<Newer> {
        self.found
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn current(&self) -> &str {
        &self.settings.current
    }

    /// Checks now, then at every interval.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = me.check().await {
                    log_warn!("cannot look for a newer Ruche: {e}");
                }
                tokio::time::sleep(me.settings.interval).await;
            }
        });
    }

    /// One check. A failure keeps what was known.
    pub async fn check(&self) -> Result<(), String> {
        let newer = self.ask().await?;
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = &newer
            && found.as_ref() != Some(n)
        {
            log_info!("Ruche {} is available", n.version);
        }
        *found = newer;
        Ok(())
    }

    async fn ask(&self) -> Result<Option<Newer>, String> {
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            #[serde(default)]
            html_url: Option<String>,
            #[serde(default)]
            draft: bool,
            #[serde(default)]
            prerelease: bool,
        }
        let url = &self.settings.url;
        // The address is not repeated in an error: it may carry something private.
        let unreachable = |e: reqwest::Error| {
            if e.is_redirect() {
                "redirected to another protocol, or too many times".to_string()
            } else {
                e.without_url().to_string()
            }
        };
        let mut response = self
            .client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(unreachable)?;
        // No release published yet.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(format!("answered {}", response.status().as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_ANSWER {
                return Err("the answer is too big".to_string());
            }
        }
        let release: Release =
            serde_json::from_slice(&body).map_err(|_| "the answer is not a release".to_string())?;
        if release.draft || release.prerelease {
            return Ok(None);
        }
        let (Some(latest), Some(current)) =
            (parse(&release.tag_name), parse(&self.settings.current))
        else {
            return Err("the release has no version number".to_string());
        };
        // Shown without "v" and without build metadata, which the order ignores and nothing checks.
        let tag = release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name);
        let shown = tag.split_once('+').map_or(tag, |(version, _)| version);
        Ok((latest > current).then(|| Newer {
            version: shown.to_string(),
            notes_url: release.html_url.filter(|link| scheme(link) == scheme(url)),
        }))
    }
}

#[cfg(test)]
mod tests;
