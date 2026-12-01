//! Reads the kernel's view of memory and processes. The root (the `proc` file system) is a
//! setting, so that everything here is tested on a fake tree.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Name of the memory file under the root, and of the field that tells the memory that can be
/// given to programs without swapping.
const MEMINFO_FILE: &str = "meminfo";
const AVAILABLE_FIELD: &str = "MemAvailable:";

/// What Ruche needs to know about a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub ppid: u32,
    /// Name of the executable, as the kernel keeps it (15 characters at most).
    pub comm: String,
}

pub struct Proc {
    root: PathBuf,
}

impl Proc {
    pub fn new(root: &Path) -> Proc {
        Proc {
            root: root.to_path_buf(),
        }
    }

    /// Memory available to programs, in MB.
    pub fn available_mb(&self) -> io::Result<u64> {
        let text = fs::read_to_string(self.root.join(MEMINFO_FILE))?;
        parse_available_mb(&text)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no available-memory line"))
    }

    /// Every process the kernel shows: id to parent and name.
    pub fn snapshot(&self) -> HashMap<u32, ProcInfo> {
        let mut out = HashMap::new();
        let Ok(read) = fs::read_dir(&self.root) else {
            return out;
        };
        for entry in read.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            // A process may vanish while we read: it is simply skipped.
            if let Ok(text) = fs::read_to_string(entry.path().join("stat"))
                && let Some(info) = parse_stat(&text)
            {
                out.insert(pid, info);
            }
        }
        out
    }
}

pub fn parse_available_mb(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(AVAILABLE_FIELD))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// Reads a `stat` line: `pid (name) state ppid ...`. The name may hold spaces and parentheses, so
/// it is taken between the first opening and the last closing parenthesis.
pub fn parse_stat(text: &str) -> Option<ProcInfo> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close < open {
        return None;
    }
    let comm = text[open + 1..close].to_string();
    let mut rest = text[close + 1..].split_whitespace();
    let _state = rest.next()?;
    let ppid: u32 = rest.next()?.parse().ok()?;
    Some(ProcInfo { ppid, comm })
}

/// Every process below `roots` (children, grandchildren...), the roots themselves not included.
pub fn descendants(snapshot: &HashMap<u32, ProcInfo>, roots: &[u32]) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, info) in snapshot {
        children.entry(info.ppid).or_default().push(*pid);
    }
    let mut seen: HashSet<u32> = roots.iter().copied().collect();
    let mut out = Vec::new();
    let mut todo: Vec<u32> = roots.to_vec();
    while let Some(p) = todo.pop() {
        for c in children.get(&p).into_iter().flatten() {
            if seen.insert(*c) {
                out.push(*c);
                todo.push(*c);
            }
        }
    }
    out.sort_unstable();
    out
}

/// The processes to pause: below one of the slot processes, named exactly like the job process
/// of the runner, together with everything they started. Nothing outside the slots is ever named.
pub fn worker_targets(snapshot: &HashMap<u32, ProcInfo>, slots: &[u32], worker: &str) -> Vec<u32> {
    let below = descendants(snapshot, slots);
    let mut targets: HashSet<u32> = HashSet::new();
    for pid in below {
        if snapshot.get(&pid).is_some_and(|i| i.comm == worker) {
            targets.insert(pid);
            targets.extend(descendants(snapshot, &[pid]));
        }
    }
    let mut out: Vec<u32> = targets.into_iter().collect();
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests;
