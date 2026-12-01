use super::*;
use crate::testutil::TempDir;

fn tree(t: &TempDir, procs: &[(u32, &str, u32)]) -> HashMap<u32, ProcInfo> {
    for (pid, comm, ppid) in procs {
        t.file(
            &format!("proc/{pid}/stat"),
            &format!("{pid} ({comm}) S {ppid} 1 1 0 -1 0 0 0\n"),
        );
    }
    Proc::new(&t.path().join("proc")).snapshot()
}

#[test]
fn available_memory_is_read_in_mb() {
    let text = "MemTotal:       8000000 kB\nMemFree:  100 kB\nMemAvailable:    2097152 kB\nBuffers: 1 kB\n";
    assert_eq!(parse_available_mb(text), Some(2048));
    assert_eq!(parse_available_mb("MemTotal: 1 kB\n"), None);
    assert_eq!(parse_available_mb("MemAvailable: lots kB\n"), None);
}

#[test]
fn available_memory_comes_from_the_configured_root() {
    let t = TempDir::new();
    t.file("proc/meminfo", "MemAvailable:    1536000 kB\n");
    assert_eq!(
        Proc::new(&t.path().join("proc")).available_mb().unwrap(),
        1500
    );
    assert!(Proc::new(&t.path().join("nope")).available_mb().is_err());
}

#[test]
fn stat_lines_with_spaces_and_parentheses_in_the_name() {
    let info = parse_stat("42 (my (odd) name) S 7 42 42 0 -1\n").unwrap();
    assert_eq!(
        info,
        ProcInfo {
            ppid: 7,
            comm: "my (odd) name".to_string()
        }
    );
    assert!(parse_stat("garbage").is_none());
    assert!(parse_stat("1 (x) S notanumber").is_none());
}

#[test]
fn snapshot_skips_what_is_not_a_process() {
    let t = TempDir::new();
    t.file("proc/meminfo", "x");
    t.file("proc/self/stat", "x");
    t.file("proc/12/notstat", "x");
    let snap = tree(&t, &[(10, "a", 1), (11, "b", 10)]);
    assert_eq!(snap.len(), 2);
    assert_eq!(snap[&11].ppid, 10);
}

#[test]
fn descendants_are_transitive_and_exclude_the_roots() {
    let t = TempDir::new();
    let snap = tree(
        &t,
        &[
            (10, "slot", 1),
            (11, "listener", 10),
            (12, "worker", 11),
            (13, "step", 12),
            (20, "other", 1),
        ],
    );
    assert_eq!(descendants(&snap, &[10]), vec![11, 12, 13]);
    assert_eq!(descendants(&snap, &[10, 20]), vec![11, 12, 13]);
    assert_eq!(descendants(&snap, &[13]), Vec::<u32>::new());
    assert_eq!(descendants(&snap, &[999]), Vec::<u32>::new());
}

#[test]
fn only_worker_trees_below_a_slot_are_targets() {
    let t = TempDir::new();
    let snap = tree(
        &t,
        &[
            (10, "bash", 1), // slot process
            (11, "Runner.Listener", 10),
            (12, "Runner.Worker", 11),
            (13, "node", 12),
            (14, "sleep", 13),
            (30, "Runner.Worker", 1), // same name, not below any slot
            (31, "child-of-foreign", 30),
            (40, "Runner.Worker.old", 11), // similar name, not the exact one
        ],
    );
    assert_eq!(
        worker_targets(&snap, &[10], "Runner.Worker"),
        vec![12, 13, 14]
    );
    assert!(
        !worker_targets(&snap, &[10], "Runner.Worker").contains(&11),
        "the listener keeps running"
    );
    assert!(!worker_targets(&snap, &[10], "Runner.Worker").contains(&30));
    assert_eq!(
        worker_targets(&snap, &[], "Runner.Worker"),
        Vec::<u32>::new()
    );
    assert_eq!(worker_targets(&snap, &[10], "Nothing"), Vec::<u32>::new());
}
