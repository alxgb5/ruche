//! Signals, locks and limits for processes that Ruche started itself.
//! The only place with `unsafe` code, each use small and commented. Every signal function takes
//! the id of a process Ruche spawned (or one of its descendants found through the process tree);
//! the runner is started in its own process group, so a group signal reaches the runner and
//! everything it started, and nothing else.

use crate::config::IoPriority;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// Signals Ruche sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Terminate,
    Kill,
    /// Pauses a process (it keeps its memory).
    Stop,
    /// Resumes a paused process.
    Continue,
}

impl Signal {
    fn number(self) -> i32 {
        match self {
            Signal::Terminate => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
            Signal::Stop => libc::SIGSTOP,
            Signal::Continue => libc::SIGCONT,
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

/// Sends a signal to one process. Returns false when there is no such process.
pub fn signal_process(pid: u32, signal: Signal) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    // SAFETY: `kill` with a positive pid targets one process; callers only pass processes found
    // below the processes Ruche spawned.
    unsafe { libc::kill(pid, signal.number()) == 0 }
}

/// The user and group Ruche runs as.
pub fn user_ids() -> (u32, u32) {
    // SAFETY: both only read the identity of the calling process and cannot fail.
    unsafe { (libc::getuid(), libc::getgid()) }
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

/// Takes an exclusive lock on a file, without waiting. `Ok(true)` when taken (it is held as long
/// as the file is open), `Ok(false)` when another process holds it.
pub fn try_lock(file: &File) -> io::Result<bool> {
    // SAFETY: `flock` on a file descriptor that this `File` owns.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(err)
    }
}

/// Limits applied to a process before it starts: they are inherited by everything it starts.
/// `nice` is added to the niceness of the calling process (like `nice -n`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub nice: Option<i32>,
    pub io: Option<IoPriority>,
    pub cpus: Option<Vec<u32>>,
}

/// Class of the "idle" I/O priority and of the "best effort" one (Linux numbering).
const IOPRIO_CLASS_BEST_EFFORT: i32 = 2;
const IOPRIO_CLASS_IDLE: i32 = 3;
const IOPRIO_CLASS_SHIFT: i32 = 13;
const IOPRIO_WHO_PROCESS: i32 = 1;

fn ioprio_value(io: IoPriority) -> i32 {
    match io {
        IoPriority::Idle => IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
        IoPriority::BestEffort(level) => {
            (IOPRIO_CLASS_BEST_EFFORT << IOPRIO_CLASS_SHIFT) | i32::from(level)
        }
    }
}

/// Makes `command` apply the limits in the new process, between the fork and the start of the
/// program. A limit that cannot be applied makes the start fail (clear error, no silent skip).
pub fn apply_limits(command: &mut Command, limits: &Limits) {
    if limits == &Limits::default() {
        return;
    }
    // Relative, like `nice -n`: added to Ruche's own niceness (raising it is always allowed).
    let nice = limits
        .nice
        .map(|n| (current_nice().saturating_add(n)).clamp(-20, 19));
    let io = limits.io.map(ioprio_value);
    // SAFETY: zeroed is a valid empty CPU set; CPU_SET only sets bits in it.
    let cpus: Option<libc::cpu_set_t> = limits.cpus.as_ref().map(|list| {
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for cpu in list {
            if (*cpu as usize) < libc::CPU_SETSIZE as usize {
                unsafe { libc::CPU_SET(*cpu as usize, &mut set) };
            }
        }
        set
    });
    // SAFETY: the closure only calls system calls (setpriority, ioprio_set, sched_setaffinity),
    // which are safe between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if let Some(n) = nice
                && libc::setpriority(libc::PRIO_PROCESS, 0, n) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if let Some(v) = io
                && libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, v) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if let Some(set) = &cpus
                && libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), set) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Niceness of this process.
pub fn current_nice() -> i32 {
    // SAFETY: `getpriority` can legitimately return -1, so errno is cleared before the call.
    unsafe {
        *libc::__errno_location() = 0;
        libc::getpriority(libc::PRIO_PROCESS, 0)
    }
}

/// The I/O priority value of a process (for tests and diagnostics).
pub fn io_priority_of(pid: u32) -> Option<i32> {
    // SAFETY: `ioprio_get` only reads.
    let v = unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, pid as i32) };
    (v >= 0).then_some(v as i32)
}

/// The I/O priority value for a configured priority.
pub fn io_priority_value(io: IoPriority) -> i32 {
    ioprio_value(io)
}

#[cfg(test)]
mod tests;
