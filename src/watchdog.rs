//! The memory guard: a small state machine. Under pressure the job processes are paused, they are
//! resumed when memory recovers. Pure logic: it is fed numbers and answers with an action.
//!
//! - Pause when the available memory falls under `low` and there is something to pause.
//! - Resume when it reaches `high` (hysteresis: no flapping between the two), when nothing is
//!   left to resume, or after `pause_max` (a job must not stay frozen for ever).
//! - After a forced resume the guard is quiet until the memory has recovered to `high` once, so
//!   that a memory that stays low does not freeze the same job again at the next sample.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    MemoryRecovered,
    NothingLeft,
    PausedTooLong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Pause,
    Resume(Resume),
}

pub struct Watchdog {
    low: u64,
    high: u64,
    pause_max: Option<Duration>,
    paused_since: Option<Instant>,
    waiting_for_recovery: bool,
}

impl Watchdog {
    pub fn new(low_mb: u64, high_mb: u64, pause_max: Option<Duration>) -> Watchdog {
        Watchdog {
            low: low_mb,
            high: high_mb,
            pause_max,
            paused_since: None,
            waiting_for_recovery: false,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused_since.is_some()
    }

    /// `available_mb`: memory available now. `targets`: processes that could be paused.
    pub fn step(&mut self, available_mb: u64, targets: usize, now: Instant) -> Action {
        if available_mb >= self.high {
            self.waiting_for_recovery = false;
        }
        match self.paused_since {
            None => {
                if available_mb < self.low && targets > 0 && !self.waiting_for_recovery {
                    self.paused_since = Some(now);
                    Action::Pause
                } else {
                    Action::Nothing
                }
            }
            Some(since) => {
                let reason = if available_mb >= self.high {
                    Some(Resume::MemoryRecovered)
                } else if targets == 0 {
                    Some(Resume::NothingLeft)
                } else if self
                    .pause_max
                    .is_some_and(|m| now.duration_since(since) >= m)
                {
                    self.waiting_for_recovery = true;
                    Some(Resume::PausedTooLong)
                } else {
                    None
                };
                match reason {
                    Some(r) => {
                        self.paused_since = None;
                        Action::Resume(r)
                    }
                    None => Action::Nothing,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
