//! Sessions, login throttling and constant-time comparison.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Compares two byte strings in time that depends only on the longer length.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

/// Random token as hex text (256 bits).
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("system random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Session {
    csrf: String,
    expires: Instant,
}

/// In-memory sessions. Lost on restart: users log in again.
#[derive(Default)]
pub struct Sessions {
    map: HashMap<String, Session>,
}

impl Sessions {
    /// Starts a session and returns its id. Expired sessions are dropped on the way.
    pub fn create(&mut self, now: Instant, ttl: Duration) -> String {
        self.map.retain(|_, s| s.expires > now);
        let id = random_token();
        self.map.insert(
            id.clone(),
            Session {
                csrf: random_token(),
                expires: now + ttl,
            },
        );
        id
    }

    /// CSRF token of a live session.
    pub fn get(&mut self, id: &str, now: Instant) -> Option<&str> {
        if self.map.get(id).is_some_and(|s| s.expires <= now) {
            self.map.remove(id);
        }
        self.map.get(id).map(|s| s.csrf.as_str())
    }

    /// Ends every session but one (after a password change the other sign-ins are over).
    pub fn retain_only(&mut self, id: &str) {
        self.map.retain(|k, _| k == id);
    }

    pub fn remove(&mut self, id: &str) {
        self.map.remove(id);
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

struct SourceState {
    failures: u32,
    last_failure: Instant,
    blocked_until: Instant,
}

/// Failed login accounting.
/// - Per source: after each failure the source waits longer (up to the lock time after
///   `max_failures` failures), so one source cannot lock out the others.
/// - Global: when `max_failures` distinct sources failed within the lock time, every source waits.
pub struct Throttle {
    max_failures: u32,
    lock: Duration,
    sources: HashMap<IpAddr, SourceState>,
    global_until: Option<Instant>,
    // Kept to bound memory: sources in the order of their last failure.
    order: VecDeque<IpAddr>,
}

impl Throttle {
    pub fn new(max_failures: u32, lock: Duration) -> Throttle {
        Throttle {
            max_failures: max_failures.max(1),
            lock,
            sources: HashMap::new(),
            global_until: None,
            order: VecDeque::new(),
        }
    }

    /// `Ok` when the source may try, otherwise the time to wait.
    pub fn check(&mut self, source: IpAddr, now: Instant) -> Result<(), Duration> {
        if let Some(until) = self.global_until {
            if until > now {
                return Err(until - now);
            }
            self.global_until = None;
        }
        match self.sources.get(&source) {
            Some(s) if s.blocked_until > now => Err(s.blocked_until - now),
            _ => Ok(()),
        }
    }

    pub fn record_failure(&mut self, source: IpAddr, now: Instant) {
        self.prune(now);
        let max = self.max_failures;
        let lock = self.lock;
        let entry = self.sources.entry(source).or_insert(SourceState {
            failures: 0,
            last_failure: now,
            blocked_until: now,
        });
        // A source that stayed quiet for a whole lock period starts again from zero.
        if now.duration_since(entry.last_failure) >= lock {
            entry.failures = 0;
        }
        entry.failures = entry.failures.saturating_add(1);
        entry.last_failure = now;
        let step = entry.failures.min(max);
        entry.blocked_until = now + lock.mul_f64(f64::from(step) / f64::from(max));
        self.order.retain(|ip| *ip != source);
        self.order.push_back(source);
        let failing = self
            .sources
            .values()
            .filter(|s| now.duration_since(s.last_failure) < lock)
            .count();
        if failing >= max as usize {
            self.global_until = Some(now + lock);
        }
    }

    pub fn record_success(&mut self, source: IpAddr) {
        self.sources.remove(&source);
        self.order.retain(|ip| *ip != source);
    }

    /// Forgets sources that have been quiet for longer than the lock time.
    fn prune(&mut self, now: Instant) {
        let lock = self.lock;
        while let Some(front) = self.order.front().copied() {
            let quiet = self.sources.get(&front).is_none_or(|s| {
                now.duration_since(s.last_failure) >= lock && s.blocked_until <= now
            });
            if quiet {
                self.order.pop_front();
                self.sources.remove(&front);
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests;
