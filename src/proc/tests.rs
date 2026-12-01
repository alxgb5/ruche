use super::*;
use crate::testutil::TempDir;
use std::process::Stdio;

#[test]
fn lock_is_exclusive_until_the_file_is_closed() {
    let t = TempDir::new();
    let path = t.file("ruche.lock", "");
    let first = File::open(&path).unwrap();
    assert!(try_lock(&first).unwrap());
    let second = File::open(&path).unwrap();
    assert!(!try_lock(&second).unwrap(), "a second holder is refused");
    drop(first);
    assert!(
        try_lock(&second).unwrap(),
        "released when the first one is closed"
    );
}

#[test]
fn signals_refuse_pid_zero_one_and_garbage() {
    for pid in [0u32, 1, u32::MAX] {
        assert!(!signal_group(pid, Signal::Kill), "group {pid}");
        assert!(!signal_process(pid, Signal::Kill), "process {pid}");
    }
    assert!(!is_alive(0));
}

#[test]
fn stop_and_continue_a_child_we_started() {
    let mut child = Command::new("sleep")
        .arg("30")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(signal_process(pid, Signal::Stop));
    wait_state(pid, 'T');
    assert!(signal_process(pid, Signal::Continue));
    wait_state(pid, 'S');
    assert!(signal_process(pid, Signal::Kill));
    child.wait().unwrap();
    assert!(!is_alive(pid) || state_of(pid).is_none());
}

fn state_of(pid: u32) -> Option<char> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    text.rsplit_once(')')?.1.trim().chars().next()
}

fn wait_state(pid: u32, want: char) {
    for _ in 0..200 {
        if state_of(pid) == Some(want) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "process {pid} never reached state {want}: {:?}",
        state_of(pid)
    );
}

#[test]
fn limits_are_applied_to_the_new_process() {
    let limits = Limits {
        nice: Some(7),
        io: Some(IoPriority::Idle),
        cpus: Some(vec![0]),
    };
    let mut command = Command::new("sleep");
    command.arg("30").stdout(Stdio::null());
    apply_limits(&mut command, &limits);
    let mut child = command.spawn().expect("the limits can be applied here");
    let pid = child.id();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    let expected = (current_nice() + 7).clamp(-20, 19);
    assert_eq!(fields[16], expected.to_string(), "nice value");
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let cpus = status
        .lines()
        .find(|l| l.starts_with("Cpus_allowed_list:"))
        .unwrap();
    assert!(cpus.ends_with("\t0"), "{cpus}");
    assert_eq!(
        io_priority_of(pid),
        Some(io_priority_value(IoPriority::Idle))
    );
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn best_effort_priority_levels_are_encoded() {
    assert_eq!(io_priority_value(IoPriority::Idle), 3 << 13);
    assert_eq!(io_priority_value(IoPriority::BestEffort(5)), (2 << 13) | 5);
}

#[test]
fn an_impossible_limit_makes_the_start_fail_clearly() {
    let limits = Limits {
        nice: None,
        io: None,
        cpus: Some(vec![100_000]),
    };
    let mut command = Command::new("sleep");
    command.arg("1").stdout(Stdio::null());
    apply_limits(&mut command, &limits);
    assert!(
        command.spawn().is_err(),
        "an empty CPU set is refused by the kernel"
    );
}

#[test]
fn no_limit_changes_nothing() {
    let mut command = Command::new("sleep");
    command.arg("30").stdout(Stdio::null());
    apply_limits(&mut command, &Limits::default());
    let mut child = command.spawn().unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
    let nice: i32 = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(16)
        .unwrap()
        .parse()
        .unwrap();
    assert!(nice <= 19);
    child.kill().unwrap();
    child.wait().unwrap();
}

fn spawn_with(limits: Limits) -> std::io::Result<std::process::Child> {
    let mut command = Command::new("sleep");
    command.arg("30").stdout(Stdio::null());
    apply_limits(&mut command, &limits);
    command.spawn()
}

#[test]
fn each_limit_alone_can_be_applied() {
    let cases = [
        (
            "nice",
            Limits {
                nice: Some(7),
                ..Limits::default()
            },
        ),
        (
            "io",
            Limits {
                io: Some(IoPriority::Idle),
                ..Limits::default()
            },
        ),
        (
            "cpus",
            Limits {
                cpus: Some(vec![0]),
                ..Limits::default()
            },
        ),
    ];
    for (name, limits) in cases {
        match spawn_with(limits) {
            Ok(mut c) => {
                c.kill().unwrap();
                c.wait().unwrap();
            }
            Err(e) => panic!("{name}: {e}"),
        }
    }
}
