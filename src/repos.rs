//! Cache of the repository list. The page is served from memory; GitHub is asked again only when
//! the data is older than the configured time or when the user asks for a refresh.

use crate::github::{Client, Repo};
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

/// Result of the first load at start.
#[derive(Debug, PartialEq, Eq)]
pub enum Prefill {
    Loaded(usize),
    /// No credential yet (App mode before the first connection): nothing was asked, nothing is wrong.
    Waiting,
    Failed(String),
}

pub struct RepoCache {
    client: Arc<Client>,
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
    pub fn new(client: Arc<Client>, ttl: Duration) -> RepoCache {
        RepoCache {
            client,
            ttl,
            snapshot: Mutex::new(None),
            last_error: Mutex::new(None),
            gate: tokio::sync::Mutex::new(()),
        }
    }

    /// The GitHub client the list is read with.
    pub fn client(&self) -> &Arc<Client> {
        &self.client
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

    /// The list belongs to the credential that fetched it: once GitHub is disconnected it is
    /// dropped, and so is the last error (there is nothing to be wrong about). True when dropped.
    fn forget_if_disconnected(&self) -> bool {
        if self.client.is_connected() {
            return false;
        }
        *lock(&self.snapshot) = None;
        *lock(&self.last_error) = None;
        true
    }

    /// The list, from memory while it is fresh, otherwise after a refresh.
    pub async fn get(&self) -> View {
        if self.forget_if_disconnected() {
            return self.view();
        }
        if self.fresh() {
            return self.view();
        }
        self.fetch(false).await
    }

    /// Every repository of the last good list.
    pub fn known(&self) -> Vec<Repo> {
        self.forget_if_disconnected();
        lock(&self.snapshot)
            .as_ref()
            .map(|s| s.repos.clone())
            .unwrap_or_default()
    }

    /// The first load, at start: what the log says about it.
    pub async fn prefill(&self) -> Prefill {
        if !self.client.is_connected() {
            return Prefill::Waiting;
        }
        let view = self.get().await;
        match (view.snapshot, view.error) {
            (Some(s), _) => Prefill::Loaded(s.repos.len()),
            (None, Some(e)) => Prefill::Failed(e),
            (None, None) => Prefill::Waiting,
        }
    }

    /// Asks GitHub again now (conditional requests make an unchanged list cheap).
    pub async fn refresh(&self) -> View {
        if self.forget_if_disconnected() {
            return self.view();
        }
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
