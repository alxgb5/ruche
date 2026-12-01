//! Signals and liveness checks for processes that Ruche started itself.
//! The only place with `unsafe` code. Every function takes the id of a process Ruche spawned;
//! the runner is started in its own process group, so a group signal reaches the runner and every
//! process it started, and nothing else.

/// Signals Ruche sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Terminate,
    Kill,
}

impl Signal {
    fn number(self) -> i32 {
        match self {
            Signal::Terminate => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        }
    }
}

/// Sends a signal to the process group led by `pid`. Returns false when there is no such group.
pub fn signal_group(pid: u32, signal: Signal) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 1 {
        // Never the whole system, never the init process.
        return false;
    }
    // SAFETY: `kill` with a negative pid targets the group led by a process Ruche spawned.
    unsafe { libc::kill(-pid, signal.number()) == 0 }
}

/// True while a process with this id exists (a zombie that was not waited for still counts).
pub fn is_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}
