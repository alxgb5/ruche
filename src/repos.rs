//! Cache of the repository list. The page is served from memory; GitHub is asked again only when
//! the data is older than the configured time or when the user asks for a refresh.

use crate::config;
use crate::github::{Client, Error, Repo, Settings};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The list at a given moment.
pub struct Snapshot {
    pub repos: Vec<Repo>,
    pub fetched: Instant,
}

/// What a page shows: the last good list (if any) and the last error (if the last try failed).
pub struct View {
    pub snapshot: Option<Arc<Snapshot>>,
    pub error: Option<String>,
}

pub struct RepoCache {
    client: Client,
    ttl: Duration,
    snapshot: Mutex<Option<Arc<Snapshot>>>,
    last_error: Mutex<Option<String>>,
    /// One fetch at a time: concurrent pages wait for it and reuse its result.
    gate: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl RepoCache {
    pub fn new(client: Client, ttl: Duration) -> RepoCache {
        RepoCache {
            client,
            ttl,
            snapshot: Mutex::new(None),
            last_error: Mutex::new(None),
            gate: tokio::sync::Mutex::new(()),
        }
    }

    /// Builds the cache from the configuration; `None` when GitHub access is not configured
    /// (it always is when the UI is on, the configuration requires it).
    pub fn from_config(github: &config::Github) -> Option<Result<RepoCache, Error>> {
        let (url, version, token, timeout, ttl) = (
            github.api_url.clone()?,
            github.api_version.clone()?,
            github.token.clone()?,
            github.http_timeout?,
            github.repo_list_ttl?,
        );
        let client = Client::new(Settings {
            api_url: url,
            api_version: version,
            token,
            timeout,
            user_agent: format!("{}/{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
        });
        Some(client.map(|c| RepoCache::new(c, ttl)))
    }

    fn view(&self) -> View {
        View {
            snapshot: lock(&self.snapshot).clone(),
            error: lock(&self.last_error).clone(),
        }
    }

    fn fresh(&self) -> bool {
        lock(&self.snapshot)
            .as_ref()
            .is_some_and(|s| s.fetched.elapsed() < self.ttl)
    }

    /// The list, from memory while it is fresh, otherwise after a refresh.
    pub async fn get(&self) -> View {
        if self.fresh() {
            return self.view();
        }
        self.fetch(false).await
    }

    /// Asks GitHub again now (conditional requests make an unchanged list cheap).
    pub async fn refresh(&self) -> View {
        self.fetch(true).await
    }

    async fn fetch(&self, force: bool) -> View {
        let _turn = self.gate.lock().await;
        // Somebody else may have refreshed while this call was waiting.
        if !force && self.fresh() {
            return self.view();
        }
        match self.client.list_repos().await {
            Ok(repos) => {
                *lock(&self.snapshot) = Some(Arc::new(Snapshot {
                    repos,
                    fetched: Instant::now(),
                }));
                *lock(&self.last_error) = None;
            }
            Err(e) => {
                // The previous list stays on screen, next to the reason it is not up to date.
                *lock(&self.last_error) = Some(e.to_string());
            }
        }
        self.view()
    }
}

#[cfg(test)]
mod tests;
