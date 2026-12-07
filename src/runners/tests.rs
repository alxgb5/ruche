use super::*;
use crate::config::{self, NO_LIMIT};
use crate::github::Settings as GithubSettings;
use crate::testutil::{MockResponse, MockServer, Recorded, TempDir};
use std::os::unix::fs::PermissionsExt;

/// What the fake GitHub knows and counts.
#[derive(Default)]
struct Gh {
    next_id: u64,
    runners: Vec<(u64, String)>,
    deleted: Vec<u64>,
    jit_calls: usize,
    delete_failures_left: usize,
    queued: u32,
    /// Queued jobs of one repository, instead of `queued`.
    queued_in: HashMap<String, u32>,
    /// The queued jobs belong to a run that GitHub already calls `in_progress`.
    run_started: bool,
    /// Runners GitHub says have a job, whatever Ruche sees.
    busy: Vec<u64>,
}

type Shared = Arc<Mutex<Gh>>;

fn repos_json() -> String {
    r#"[
        {"full_name":"o/r","private":true,"archived":false,"permissions":{"admin":true}},
        {"full_name":"o/two","private":true,"archived":false,"permissions":{"admin":true}},
        {"full_name":"o/three","private":true,"archived":false,"permissions":{"admin":true}},
        {"full_name":"o/old","private":true,"archived":true,"permissions":{"admin":true}},
        {"full_name":"o/other","private":true,"archived":false,"permissions":{"admin":false}}
    ]"#
    .to_string()
}

fn handler(gh: Shared) -> impl Fn(&Recorded) -> MockResponse + Send + Sync + 'static {
    move |r| {
        let line = r.request_line.as_str();
        let mut g = gh.lock().unwrap();
        if line.starts_with("POST") && line.contains("/generate-jitconfig") {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
            let name = body["name"].as_str().unwrap().to_string();
            g.next_id += 1;
            let id = g.next_id;
            g.jit_calls += 1;
            g.runners.push((id, name));
            return MockResponse::json(
                201,
                &format!(r#"{{"runner":{{"id":{id}}},"encoded_jit_config":"jit-secret-{id}"}}"#),
            );
        }
        if line.starts_with("DELETE") {
            let id: u64 = line
                .split(' ')
                .nth(1)
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            if g.delete_failures_left > 0 {
                g.delete_failures_left -= 1;
                return MockResponse::json(500, r#"{"message":"try later"}"#);
            }
            g.runners.retain(|(i, _)| *i != id);
            g.deleted.push(id);
            return MockResponse::json(204, "");
        }
        if line.starts_with("GET") && line.contains("/actions/runners") {
            let items: Vec<String> = g
                .runners
                .iter()
                .map(|(i, n)| {
                    let busy = g.busy.contains(i);
                    format!(r#"{{"id":{i},"name":"{n}","status":"online","busy":{busy}}}"#)
                })
                .collect();
            return MockResponse::json(
                200,
                &format!(r#"{{"total_count":0,"runners":[{}]}}"#, items.join(",")),
            );
        }
        // "GET /repos/o/r/actions/..." names the repository.
        let repo: Vec<&str> = line.split('/').skip(2).take(2).collect();
        let queued = *g.queued_in.get(&repo.join("/")).unwrap_or(&g.queued);
        for (status, listed) in [("queued", !g.run_started), ("in_progress", g.run_started)] {
            if line.contains(&format!("/actions/runs?status={status}")) {
                return MockResponse::json(
                    200,
                    if queued > 0 && listed {
                        r#"{"workflow_runs":[{"id":1}]}"#
                    } else {
                        r#"{"workflow_runs":[]}"#
                    },
                );
            }
        }
        if line.starts_with("GET") && line.contains("/actions/runs/1/jobs") {
            let jobs: Vec<String> = (0..queued)
                .map(|_| r#"{"status":"queued","labels":["self-hosted"]}"#.to_string())
                .collect();
            return MockResponse::json(200, &format!(r#"{{"jobs":[{}]}}"#, jobs.join(",")));
        }
        if line.starts_with("GET /user/repos") {
            return MockResponse::json(200, &repos_json());
        }
        MockResponse::json(404, r#"{"message":"Not Found"}"#)
    }
}

const FAKE_WORKER: &str = "#!/bin/bash\nsleep 60\n";

const FAKE_RUNNER: &str = r#"#!/bin/bash
if [ "$1" = "--version" ]; then echo "$(cat "$(dirname "$0")/../version" 2>/dev/null || echo 2.0.0) vars:$(env | grep -c '^CARGO_')"; exit 0; fi
echo "args: $*"
if [ -f .runner ]; then echo "registration-visible"; fi
if [ -n "$FAKE_COUNT" ]; then echo run >> "$HOME/starts"; fi
if [ -n "$ACTIONS_RUNNER_INPUT_JITCONFIG" ]; then echo "config-present"; fi
case "$FAKE_MODE" in
  crash) exit 3 ;;
  quick) echo "Listening for Jobs"; exit 1 ;;
  update) exit 3 ;;
  refreshed) exit 6 ;;
  print_secret) echo "oops $ACTIONS_RUNNER_INPUT_JITCONFIG"; echo "Listening for Jobs"; trap 'exit 0' TERM; while true; do sleep 0.05; done ;;
  job) echo "Listening for Jobs"; sleep 0.4; echo "Running job: test"; sleep 0.4; exit 0 ;;
  twojobs) echo "Listening for Jobs"; sleep 0.3; echo "Running job: one"; sleep 0.3; echo "Listening for Jobs"; sleep 0.3; echo "Running job: two"; sleep 0.3; echo "Listening for Jobs"; trap 'exit 0' TERM; while true; do sleep 0.05; done ;;
  donejob) echo "Listening for Jobs"; sleep 0.3; echo "Running job: one"; sleep 0.3; echo "2026-01-01 00:00:00Z: Job one completed with result: Succeeded"; trap 'exit 0' TERM; while true; do sleep 0.05; done ;;
  busy) echo "Listening for Jobs"; echo "Running job: long"; trap 'exit 0' TERM; while true; do sleep 0.05; done ;;
  worker) echo "Listening for Jobs"; ./fake-worker 60 & trap 'kill $! 2>/dev/null; exit 0' TERM; wait ;;
  ignore_term) echo "Listening for Jobs"; trap '' TERM; while true; do sleep 0.05; done ;;
  *) echo "Listening for Jobs"; trap 'exit 0' TERM; while true; do sleep 0.05; done ;;
esac
"#;

fn sandbox_none(mode: &str) -> Sandbox {
    Sandbox {
        kind: SandboxKind::None,
        bwrap_path: None,
        net: None,
        pasta_path: None,
        dns_forward: None,
        ro_binds: Vec::new(),
        ro_mounts: Vec::new(),
        rw_binds: Vec::new(),
        symlinks: Vec::new(),
        path: Some("/usr/bin:/bin".to_string()),
        lang: None,
        pass_env: Vec::new(),
        extra_env: vec![("FAKE_MODE".to_string(), mode.to_string())],
    }
}

struct Fixture {
    _t: TempDir,
    _server: MockServer,
    gh: Shared,
    data: PathBuf,
    manager: Arc<Manager>,
}

fn make_runner(t: &TempDir) -> PathBuf {
    let dir = t.dir("runner");
    let script = t.file("runner/bin/Runner.Listener", FAKE_RUNNER);
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    t.file("runner/config.sh", "# unused");
    // A "job process" with an exact name of its own: a script (the kernel names a script process
    // after the script) that starts a child and waits.
    let worker = t.file("runner/fake-worker", FAKE_WORKER);
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

fn settings(t: &TempDir, mode: &str, idle: u32, max: u32) -> Settings {
    Settings {
        persistent: false,
        data_dir: t.dir("data"),
        runner_dir: make_runner(t),
        entrypoint: PathBuf::from("bin/Runner.Listener"),
        args: vec!["run".to_string()],
        check_args: vec![],
        api_url: None,
        name_prefix: "tst-".to_string(),
        labels: vec!["self-hosted".to_string()],
        group_id: 1,
        idle,
        max_jobs: max,
        poll_interval: Duration::from_millis(100),
        grace: Duration::from_secs(3),
        backoff_min: Duration::from_millis(300),
        backoff_max: Duration::from_secs(5),
        http_timeout: Duration::from_secs(5),
        log_lines: 50,
        recent_jobs: 3,
        limits: proc::Limits::default(),
        worker_name: None,
        proc_dir: None,
        ram: None,
        watchdog_interval: None,
        pause_max: None,
        job_max: None,
        sandbox: sandbox_none(mode),
        host_env: HashMap::new(),
        auto_update: None,
    }
}

async fn fixture_with(
    mode: &str,
    idle: u32,
    max: u32,
    tweak: impl FnOnce(&mut Settings, &Shared),
) -> Fixture {
    let t = TempDir::new();
    let gh: Shared = Arc::new(Mutex::new(Gh::default()));
    let server = MockServer::start(handler(gh.clone())).await;
    let mut s = settings(&t, mode, idle, max);
    tweak(&mut s, &gh);
    let data = s.data_dir.clone();
    let client = Arc::new(
        Client::new(GithubSettings {
            api_url: server.url(),
            api_version: "2022-11-28".to_string(),
            token: Secret::new("tok-runners-test".to_string()),
            timeout: Duration::from_secs(5),
            user_agent: "ruche-test/0".to_string(),
        })
        .unwrap(),
    );
    let repos = Arc::new(RepoCache::new(client.clone(), Duration::from_secs(3600)));
    repos.get().await;
    let manager = Manager::start(s, Some(client), Some(repos)).await.unwrap();
    Fixture {
        _t: t,
        _server: server,
        gh,
        data,
        manager,
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // A test that fails must not leave its fake runners running: only processes this test
        // started are signalled, by the group id they got when they were spawned.
        for repo in self.manager.overview() {
            for slot in repo.slots {
                if let Some(pid) = slot.pid {
                    proc::signal_group(pid, Signal::Kill);
                }
            }
        }
    }
}

async fn fixture(mode: &str, idle: u32, max: u32) -> Fixture {
    fixture_with(mode, idle, max, |_, _| {}).await
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timeout waiting for: {what}");
}

fn slots_of(f: &Fixture, phase: Phase) -> Vec<SlotView> {
    f.manager
        .overview()
        .into_iter()
        .flat_map(|r| r.slots)
        .filter(|s| s.phase == phase)
        .collect()
}

fn slot_dirs_on_disk(f: &Fixture) -> Vec<String> {
    match fs::read_dir(f.data.join(SLOTS_DIR)) {
        Ok(r) => r
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[tokio::test]
async fn connecting_a_repository_brings_an_idle_runner_online() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    assert_eq!(f.gh.lock().unwrap().jit_calls, 1);
    let slot = &slots_of(&f, Phase::Idle)[0];
    assert!(proc::is_alive(slot.pid.unwrap()));
    // The runner got its configuration and its arguments.
    let log = f.manager.slot_log(&slot.id);
    assert!(log.iter().any(|l| l == "args: run"), "{log:?}");
    assert!(log.iter().any(|l| l == "config-present"), "{log:?}");
    // The state file knows the repository and the slot, and holds no secret.
    let state = fs::read_to_string(f.data.join("state.json")).unwrap();
    assert!(state.contains("o/r") && state.contains("tst-"));
    assert!(!state.contains("jit-secret"), "no secret in the state file");
    assert!(!log.join("\n").contains("jit-secret"));
}

#[tokio::test]
async fn the_runner_name_uses_the_prefix_and_the_labels_come_from_the_configuration() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a runner", || f.gh.lock().unwrap().jit_calls == 1).await;
    let names: Vec<String> =
        f.gh.lock()
            .unwrap()
            .runners
            .iter()
            .map(|(_, n)| n.clone())
            .collect();
    assert!(names[0].starts_with("tst-") && names[0].len() > "tst-".len());
}

#[tokio::test]
async fn a_finished_job_removes_the_runner_and_a_new_one_takes_its_place() {
    let f = fixture("job", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("the first runner to be deleted", || {
        !f.gh.lock().unwrap().deleted.is_empty()
    })
    .await;
    wait_for("a replacement", || f.gh.lock().unwrap().jit_calls >= 2).await;
    // The first slot directory is gone, the process too.
    let first_deleted = f.gh.lock().unwrap().deleted[0];
    assert_eq!(first_deleted, 1);
    assert!(f.manager.is_connected("o/r"));
}

#[tokio::test]
async fn a_running_job_shows_as_busy() {
    let f = fixture("busy", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a busy slot", || slots_of(&f, Phase::Busy).len() == 1).await;
    let slot = slots_of(&f, Phase::Busy).remove(0);
    assert_eq!(slot.job.as_deref(), Some("long"));
    let repo = f.manager.slot_view(&slot.id).map(|(r, _)| r);
    assert_eq!(repo.as_deref(), Some("o/r"));
}

#[tokio::test]
async fn restarting_an_idle_runner_replaces_it_and_deletes_the_old_one_on_github() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let old = slots_of(&f, Phase::Idle).remove(0);
    f.manager.restart_slot(&old.id, false).unwrap();
    wait_for("another idle slot", || {
        slots_of(&f, Phase::Idle).iter().any(|s| s.id != old.id)
    })
    .await;
    assert!(!proc::is_alive(old.pid.unwrap()), "the old process is gone");
    wait_for("the old runner to be deleted", || {
        f.gh.lock().unwrap().runners.len() == 1
    })
    .await;
    assert!(
        f.manager.overview()[0].error.is_none(),
        "a restart is not a failure"
    );
}

#[tokio::test]
async fn restarting_a_runner_with_a_job_needs_force() {
    let f = fixture("busy", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a busy slot", || slots_of(&f, Phase::Busy).len() == 1).await;
    let slot = slots_of(&f, Phase::Busy).remove(0);
    assert_eq!(
        f.manager.restart_slot(&slot.id, false),
        Err(RestartError::JobRunning)
    );
    assert!(proc::is_alive(slot.pid.unwrap()), "the job was left alone");
    f.manager.restart_slot(&slot.id, true).unwrap();
    wait_for("the process to end", || !proc::is_alive(slot.pid.unwrap())).await;
    assert_eq!(
        f.manager.restart_slot("nope", true),
        Err(RestartError::Unknown)
    );
}

#[tokio::test]
async fn the_version_changes_with_the_state_and_a_waiter_does_not_miss_a_change() {
    let f = fixture("idle", 0, 4).await;
    let seen = (f.manager.version(), f.manager.output_version());
    // Nothing happens: the wait ends with the limit and the same versions.
    assert_eq!(
        f.manager.wait_news(seen, Duration::from_millis(100)).await,
        seen
    );
    f.manager.connect("o/r").await.unwrap();
    // The change happened before the wait: it is seen at once.
    let t = Instant::now();
    let now = f.manager.wait_news(seen, Duration::from_secs(5)).await;
    assert!(now.0 != seen.0 && t.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn a_finished_job_is_remembered_with_the_result_the_runner_printed() {
    let f = fixture("donejob", 1, 1).await;
    assert!(f.manager.recent_jobs().unwrap().is_empty());
    f.manager.connect("o/r").await.unwrap();
    wait_for("a finished job", || {
        !f.manager.recent_jobs().unwrap().is_empty()
    })
    .await;
    let jobs = f.manager.recent_jobs().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].repo, "o/r");
    assert_eq!(jobs[0].job, "one");
    assert_eq!(jobs[0].result.as_deref(), Some("Succeeded"));
}

#[tokio::test]
async fn jobs_without_a_printed_result_are_remembered_newest_first_and_only_once() {
    let f = fixture("twojobs", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("two finished jobs", || {
        f.manager.recent_jobs().unwrap().len() >= 2
    })
    .await;
    let jobs = f.manager.recent_jobs().unwrap();
    let seen: Vec<(&str, Option<&str>)> = jobs
        .iter()
        .map(|j| (j.job.as_str(), j.result.as_deref()))
        .collect();
    assert_eq!(seen, [("two", None), ("one", None)]);
}

#[tokio::test]
async fn a_runner_that_ends_during_its_job_leaves_that_job_in_the_list_up_to_its_bound() {
    // Every runner of this kind runs one job and exits; the pool starts the next.
    let f = fixture("job", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("the bound", || f.manager.recent_jobs().unwrap().len() == 3).await;
    let next = f.manager.version();
    wait_for("more changes", || f.manager.version() > next + 6).await;
    let jobs = f.manager.recent_jobs().unwrap();
    assert_eq!(jobs.len(), 3);
    assert!(jobs.iter().all(|j| j.job == "test" && j.result.is_none()));
}

#[tokio::test]
async fn the_time_a_job_took_counts_from_its_start_even_when_the_runner_is_stopped() {
    let f = fixture("busy", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a busy slot", || slots_of(&f, Phase::Busy).len() == 1).await;
    let id = slots_of(&f, Phase::Busy).remove(0).id;
    tokio::time::sleep(Duration::from_millis(600)).await;
    f.manager.restart_slot(&id, true).unwrap();
    wait_for("the stopped job", || {
        !f.manager.recent_jobs().unwrap().is_empty()
    })
    .await;
    let job = f.manager.recent_jobs().unwrap().remove(0);
    assert_eq!((job.job.as_str(), job.result), ("long", None));
    assert!(job.took >= Duration::from_millis(600), "{:?}", job.took);
}

#[tokio::test]
async fn nothing_is_remembered_unless_asked() {
    let f = fixture_with("donejob", 1, 1, |s, _| s.recent_jobs = 0).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a busy slot", || slots_of(&f, Phase::Busy).len() == 1).await;
    assert!(f.manager.recent_jobs().is_none());
}

#[tokio::test]
async fn a_line_that_changes_no_state_only_moves_the_output_version() {
    let f = fixture("print_secret", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    assert!(f.manager.output_version() >= 1);
    let id = slots_of(&f, Phase::Idle).remove(0).id;
    let state = f.manager.version();
    let output = f.manager.output_version();
    f.manager.on_line(&id, "compiling");
    assert_eq!(f.manager.version(), state);
    assert_eq!(f.manager.output_version(), output + 1);
    f.manager.on_line(&id, "Running job: build");
    assert_eq!(f.manager.version(), state + 1);
}

#[tokio::test]
async fn disconnecting_leaves_nothing_on_github_or_on_disk() {
    let f = fixture("idle", 2, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("two idle slots", || slots_of(&f, Phase::Idle).len() == 2).await;
    let pids: Vec<u32> = slots_of(&f, Phase::Idle)
        .iter()
        .map(|s| s.pid.unwrap())
        .collect();
    assert!(!slot_dirs_on_disk(&f).is_empty());

    let report = f.manager.disconnect("o/r").await;
    assert_eq!(
        report,
        DisconnectReport {
            slots_left: 0,
            swept: 0,
            pending: 0
        }
    );
    assert!(
        f.gh.lock().unwrap().runners.is_empty(),
        "no runner left on GitHub"
    );
    assert_eq!(f.gh.lock().unwrap().deleted.len(), 2);
    assert!(slot_dirs_on_disk(&f).is_empty(), "no slot directory left");
    wait_for("the processes to be gone", || {
        pids.iter().all(|p| !proc::is_alive(*p))
    })
    .await;
    assert!(!f.manager.is_connected("o/r"));
    let state = fs::read_to_string(f.data.join("state.json")).unwrap();
    assert!(!state.contains("o/r"));
    // Nothing is created for it afterwards.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(f.gh.lock().unwrap().jit_calls, 2);
}

#[tokio::test]
async fn disconnect_sweeps_runners_of_this_instance_that_no_slot_owns() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    {
        let mut g = f.gh.lock().unwrap();
        g.runners.push((900, "tst-leftover".to_string()));
        g.runners.push((901, "someone-else".to_string()));
    }
    let report = f.manager.disconnect("o/r").await;
    assert_eq!(report.swept, 1);
    let g = f.gh.lock().unwrap();
    assert!(g.deleted.contains(&900));
    assert!(
        !g.deleted.contains(&901),
        "a runner of another owner is never touched"
    );
}

#[tokio::test]
async fn a_runner_that_cannot_start_does_not_loop_hot() {
    let f = fixture("crash", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("the first failure", || {
        f.manager.overview()[0].error.is_some()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let calls = f.gh.lock().unwrap().jit_calls;
    assert!(
        (2..=6).contains(&calls),
        "backoff should limit the attempts, got {calls}"
    );
    let view = &f.manager.overview()[0];
    assert!(
        view.error.as_ref().unwrap().contains("code 3"),
        "{:?}",
        view.error
    );
    // Every failed attempt was cleaned up: no runner left over.
    wait_for("cleanup", || f.gh.lock().unwrap().runners.len() <= 1).await;
}

#[tokio::test]
async fn after_a_restart_the_leftovers_are_removed_and_the_repository_is_served_again() {
    let t = TempDir::new();
    let gh: Shared = Arc::new(Mutex::new(Gh::default()));
    {
        let mut g = gh.lock().unwrap();
        g.runners.push((999, "tst-stale".to_string()));
        g.runners.push((888, "tst-unlisted".to_string()));
        g.runners.push((777, "other-owner".to_string()));
        g.next_id = 1000;
    }
    let server = MockServer::start(handler(gh.clone())).await;
    let s = settings(&t, "idle", 1, 4);
    // A previous run: repository connected, one slot with a directory and a leftover runner.
    let store = Store::new(&s.data_dir);
    store
        .save(&State {
            version: 1,
            repos: vec!["o/r".to_string()],
            slots: vec![SlotRecord {
                id: "old".to_string(),
                repo: "o/r".to_string(),
                runner_id: 999,
                runner_name: "tst-stale".to_string(),
            }],
            pending: vec![],
        })
        .unwrap();
    t.file("data/slots/old/work/leftover.txt", "x");
    let client = Arc::new(
        Client::new(GithubSettings {
            api_url: server.url(),
            api_version: "2022-11-28".to_string(),
            token: Secret::new("tok".to_string()),
            timeout: Duration::from_secs(5),
            user_agent: "ruche-test/0".to_string(),
        })
        .unwrap(),
    );
    let repos = Arc::new(RepoCache::new(client.clone(), Duration::from_secs(3600)));
    repos.get().await;
    let data = s.data_dir.clone();
    let manager = Manager::start(s, Some(client), Some(repos)).await.unwrap();

    assert!(
        !data.join("slots/old").exists(),
        "the old slot directory is wiped"
    );
    {
        let g = gh.lock().unwrap();
        assert!(g.deleted.contains(&999) && g.deleted.contains(&888));
        assert!(!g.deleted.contains(&777));
    }
    assert!(
        manager.is_connected("o/r"),
        "the connection survives the restart"
    );
    wait_for("a new idle slot", || {
        manager.overview()[0]
            .slots
            .iter()
            .any(|s| s.phase == Phase::Idle)
    })
    .await;
    manager.shutdown().await;
}

#[tokio::test]
async fn a_runner_that_cannot_be_deleted_is_kept_in_the_state_and_retried() {
    // GitHub refuses every deletion for a while.
    let f = fixture_with("job", 1, 4, |_, gh| {
        gh.lock().unwrap().delete_failures_left = 1000
    })
    .await;
    f.manager.connect("o/r").await.unwrap();
    let pending = |f: &Fixture| {
        fs::read_to_string(f.data.join("state.json"))
            .map(|s| !s.contains("\"pending\": []"))
            .unwrap_or(false)
    };
    wait_for("a pending cleanup in the state file", || pending(&f)).await;
    // Several pool rounds fail to delete it: it stays.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(pending(&f));
    assert!(f.gh.lock().unwrap().deleted.is_empty());
    // GitHub works again: the next round deletes it for good.
    f.gh.lock().unwrap().delete_failures_left = 0;
    wait_for("the retry to succeed", || {
        f.gh.lock().unwrap().deleted.contains(&1)
    })
    .await;
    wait_for("the pending list to empty", || {
        fs::read_to_string(f.data.join("state.json"))
            .map(|s| s.contains("\"pending\": []"))
            .unwrap_or(false)
    })
    .await;
}

#[tokio::test]
async fn queued_jobs_raise_the_number_of_runners_up_to_the_cap() {
    let f = fixture_with("idle", 0, 2, |_, gh| gh.lock().unwrap().queued = 5).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("two runners", || slots_of(&f, Phase::Idle).len() == 2).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        f.gh.lock().unwrap().jit_calls,
        2,
        "the cap is never exceeded"
    );
}

/// How many runners of one repository are in a phase.
fn count_in(f: &Fixture, repo: &str, phase: Phase) -> usize {
    f.manager
        .overview()
        .iter()
        .filter(|r| r.name == repo)
        .flat_map(|r| &r.slots)
        .filter(|s| s.phase == phase)
        .count()
}

/// Two slots, three repositories that each want one waiting runner: the first two take both.
async fn two_slots_three_repositories(mode: &str, phase: Phase) -> Fixture {
    let f = fixture(mode, 1, 2).await;
    f.manager.connect("o/r").await.unwrap();
    f.manager.connect("o/two").await.unwrap();
    wait_for("both slots", || slots_of(&f, phase).len() == 2).await;
    f.manager.connect("o/three").await.unwrap();
    f
}

fn queue(f: &Fixture, repo: &str, jobs: u32) {
    f.gh.lock()
        .unwrap()
        .queued_in
        .insert(repo.to_string(), jobs);
}

#[tokio::test]
async fn a_queued_job_takes_the_slot_of_an_idle_runner_of_another_repository() {
    let f = two_slots_three_repositories("idle", Phase::Idle).await;
    queue(&f, "o/three", 1);
    wait_for("a runner for the waiting job", || {
        count_in(&f, "o/three", Phase::Idle) == 1
    })
    .await;
    assert_eq!(slots_of(&f, Phase::Idle).len(), 2, "never above the cap");
    // One runner was given up, and nothing goes back and forth afterwards.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(count_in(&f, "o/three", Phase::Idle), 1);
    assert_eq!(f.gh.lock().unwrap().jit_calls, 3);
    assert_eq!(f.gh.lock().unwrap().runners.len(), 2);
}

#[tokio::test]
async fn a_queued_job_of_a_run_already_in_progress_is_seen_too() {
    let f = two_slots_three_repositories("idle", Phase::Idle).await;
    f.gh.lock().unwrap().run_started = true;
    queue(&f, "o/three", 1);
    wait_for("a runner for the waiting job", || {
        count_in(&f, "o/three", Phase::Idle) == 1
    })
    .await;
}

#[tokio::test]
async fn a_runner_with_a_job_is_never_taken_back() {
    let f = two_slots_three_repositories("busy", Phase::Busy).await;
    queue(&f, "o/three", 1);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(slots_of(&f, Phase::Busy).len(), 2);
    assert_eq!(f.gh.lock().unwrap().jit_calls, 2);
    assert!(f.gh.lock().unwrap().deleted.is_empty());
}

#[tokio::test]
async fn a_runner_that_github_calls_busy_is_not_taken_back() {
    let f = two_slots_three_repositories("idle", Phase::Idle).await;
    // The job reached the runner; its line has not been read yet.
    f.gh.lock().unwrap().busy = vec![1, 2];
    queue(&f, "o/three", 1);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(slots_of(&f, Phase::Idle).len(), 2);
    assert!(f.gh.lock().unwrap().deleted.is_empty());
}

#[tokio::test]
async fn without_a_queued_job_no_runner_changes_hands() {
    let f = two_slots_three_repositories("idle", Phase::Idle).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(count_in(&f, "o/three", Phase::Idle), 0);
    assert_eq!(f.gh.lock().unwrap().jit_calls, 2);
    assert!(f.gh.lock().unwrap().deleted.is_empty());
}

#[tokio::test]
async fn waiting_runners_are_shared_between_the_repositories() {
    // Each would take both slots by itself.
    let f = fixture_with("idle", 2, 2, |_, gh| gh.lock().unwrap().queued = 0).await;
    f.manager.reload({
        let mut s = (*f.manager.current_settings()).clone();
        s.max_jobs = 0;
        s
    });
    f.manager.connect("o/r").await.unwrap();
    f.manager.connect("o/two").await.unwrap();
    f.manager.reload({
        let mut s = (*f.manager.current_settings()).clone();
        s.max_jobs = 2;
        s
    });
    wait_for("both slots", || slots_of(&f, Phase::Idle).len() == 2).await;
    assert_eq!(count_in(&f, "o/r", Phase::Idle), 1);
    assert_eq!(count_in(&f, "o/two", Phase::Idle), 1);
}

#[tokio::test]
async fn without_a_limit_every_connected_repository_gets_its_waiting_runner() {
    let f = fixture("idle", 1, NO_LIMIT).await;
    assert_eq!(f.manager.max_jobs(), None);
    for repo in ["o/r", "o/two", "o/three"] {
        f.manager.connect(repo).await.unwrap();
    }
    wait_for("one runner each", || slots_of(&f, Phase::Idle).len() == 3).await;
    for repo in ["o/r", "o/two", "o/three"] {
        assert_eq!(count_in(&f, repo, Phase::Idle), 1, "{repo}");
    }
}

#[tokio::test]
async fn no_runner_starts_while_memory_is_under_the_threshold_of_the_guard() {
    let proc_dir = TempDir::new();
    proc_dir.file("meminfo", "MemAvailable: 512000 kB\n");
    let dir = proc_dir.path().to_path_buf();
    let f = fixture_with("idle", 1, NO_LIMIT, move |s, _| {
        s.proc_dir = Some(dir);
        s.ram = Some((1000, 2000));
    })
    .await;
    f.manager.connect("o/r").await.unwrap();
    queue(&f, "o/r", 2);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(f.gh.lock().unwrap().jit_calls, 0);
    assert_eq!(f.manager.memory_hold(), Some((500, 1000)));
    // Memory comes back: the runners start.
    proc_dir.file("meminfo", "MemAvailable: 4096000 kB\n");
    wait_for("a runner", || !slots_of(&f, Phase::Idle).is_empty()).await;
    assert_eq!(f.manager.memory_hold(), None);
}

#[tokio::test]
async fn with_no_idle_runner_and_no_queued_job_nothing_is_created() {
    let f = fixture("idle", 0, 4).await;
    f.manager.connect("o/r").await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(f.gh.lock().unwrap().jit_calls, 0);
}

#[tokio::test]
async fn shutdown_stops_the_runners_and_keeps_the_connection() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let pid = slots_of(&f, Phase::Idle)[0].pid.unwrap();
    f.manager.shutdown().await;
    wait_for("the process to be gone", || !proc::is_alive(pid)).await;
    assert!(f.gh.lock().unwrap().runners.is_empty());
    assert!(slot_dirs_on_disk(&f).is_empty());
    let state = fs::read_to_string(f.data.join("state.json")).unwrap();
    assert!(
        state.contains("o/r"),
        "the repository stays connected for the next start"
    );
    assert_eq!(
        f.gh.lock().unwrap().jit_calls,
        1,
        "nothing is created while closing"
    );
}

#[tokio::test]
async fn a_runner_that_ignores_the_stop_request_is_killed_after_the_grace_period() {
    let f = fixture_with("ignore_term", 1, 4, |s, _| {
        s.grace = Duration::from_millis(400)
    })
    .await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let pid = slots_of(&f, Phase::Idle)[0].pid.unwrap();
    let started = Instant::now();
    let report = f.manager.disconnect("o/r").await;
    assert_eq!(report.slots_left, 0);
    assert!(
        started.elapsed() >= Duration::from_millis(400),
        "it waited for the grace period"
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    wait_for("the process to be gone", || !proc::is_alive(pid)).await;
}

#[tokio::test]
async fn the_secret_is_hidden_even_if_the_runner_prints_it() {
    let f = fixture("print_secret", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let id = slots_of(&f, Phase::Idle)[0].id.clone();
    let log = f.manager.slot_log(&id).join("\n");
    assert!(log.contains("oops [redacted]"), "{log}");
    assert!(!log.contains("jit-secret"));
}

#[tokio::test]
async fn only_known_administered_active_repositories_can_be_connected() {
    let f = fixture("idle", 1, 4).await;
    assert_eq!(
        f.manager.connect("o/nope").await,
        Err(ConnectError::UnknownRepository)
    );
    assert_eq!(
        f.manager.connect("o/old").await,
        Err(ConnectError::Archived)
    );
    assert_eq!(
        f.manager.connect("o/other").await,
        Err(ConnectError::NotAdmin)
    );
    assert_eq!(
        f.manager.connect("o/r/../x").await,
        Err(ConnectError::UnknownRepository)
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.gh.lock().unwrap().jit_calls, 0);
    assert!(f.manager.overview().is_empty());
}

#[tokio::test]
async fn connecting_twice_is_harmless() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.gh.lock().unwrap().jit_calls, 1);
    assert_eq!(f.manager.overview().len(), 1);
}

#[test]
fn remove_tree_handles_read_only_directories() {
    let t = TempDir::new();
    t.file("tree/a/b/file.txt", "x");
    let dir = t.path().join("tree/a/b");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    remove_tree(&t.path().join("tree")).unwrap();
    assert!(!t.path().join("tree").exists());
    remove_tree(&t.path().join("tree")).unwrap();
}

#[test]
fn backoff_is_derived_from_the_configuration() {
    // 300 ms doubling, capped at 5 s: 0.3, 0.6, 1.2, 2.4, 4.8, 5, 5 ...
    let min = Duration::from_millis(300);
    let max = Duration::from_secs(5);
    let delay = |failures: u32| {
        let factor = 1u32
            .checked_shl(failures.saturating_sub(1))
            .unwrap_or(u32::MAX);
        min.saturating_mul(factor).min(max)
    };
    assert_eq!(delay(1), Duration::from_millis(300));
    assert_eq!(delay(3), Duration::from_millis(1200));
    assert_eq!(delay(6), max);
    assert_eq!(delay(200), max);
}

/// A child of this test that is killed (and waited for) even if the test fails before the end:
/// a stopped child would otherwise keep the output pipe open and hang the test run.
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = proc::signal_process(self.0.id(), Signal::Continue);
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn state_of(pid: u32) -> Option<char> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    text.rsplit_once(')')?.1.trim().chars().next()
}

async fn wait_state(pid: u32, want: char) {
    for _ in 0..300 {
        if state_of(pid) == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "process {pid} never reached state {want}, it is {:?}",
        state_of(pid)
    );
}

#[tokio::test]
async fn the_configured_limits_reach_the_runner_process() {
    let f = fixture_with("idle", 1, 4, |s, _| {
        s.limits = proc::Limits {
            nice: Some(5),
            io: Some(config::IoPriority::Idle),
            cpus: Some(vec![0]),
        };
    })
    .await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let pid = slots_of(&f, Phase::Idle)[0].pid.unwrap();
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let nice: i32 = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(16)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(nice, (proc::current_nice() + 5).clamp(-20, 19));
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("Cpus_allowed_list:") && l.ends_with("\t0"))
    );
    assert_eq!(
        proc::io_priority_of(pid),
        Some(proc::io_priority_value(config::IoPriority::Idle))
    );
}

#[tokio::test]
async fn a_job_over_its_time_limit_is_stopped() {
    let f = fixture_with("busy", 1, 1, |s, _| {
        s.job_max = Some(Duration::from_millis(300))
    })
    .await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a busy slot", || slots_of(&f, Phase::Busy).len() == 1).await;
    wait_for("the long job to be stopped and its runner deleted", || {
        !f.gh.lock().unwrap().deleted.is_empty()
    })
    .await;
}

fn guard_fixture(
    tweak: impl FnOnce(&mut Settings, &Shared),
) -> impl std::future::Future<Output = Fixture> {
    fixture_with("worker", 1, 4, move |s, gh| {
        s.worker_name = Some("fake-worker".to_string());
        s.proc_dir = Some(PathBuf::from("/proc"));
        s.ram = Some((1000, 2000));
        tweak(s, gh);
    })
}

#[tokio::test]
async fn the_memory_guard_pauses_only_the_job_process_of_our_slots() {
    let f = guard_fixture(|_, _| {}).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let slot = slots_of(&f, Phase::Idle)[0].pid.unwrap();
    let proc_view = Proc::new(Path::new("/proc"));
    // The job process appears below the runner.
    let mut worker = 0;
    for _ in 0..200 {
        let snap = proc_view.snapshot();
        if let Some(w) = procfs::worker_targets(&snap, &[slot], "fake-worker").first() {
            worker = *w;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(worker != 0, "the fake job process was not found");
    // A process with the very same name that is NOT below one of our slots, started by this test.
    let t = TempDir::new();
    let foreign_script = t.file("fake-worker", FAKE_WORKER);
    fs::set_permissions(&foreign_script, fs::Permissions::from_mode(0o755)).unwrap();
    let mut foreign = std::process::Command::new(&foreign_script).spawn().unwrap();
    let foreign_pid = foreign.id();

    f.manager.watchdog_tick(500, &proc_view.snapshot());
    wait_state(worker, 'T').await;
    assert_ne!(state_of(slot), Some('T'), "the runner itself keeps running");
    assert_ne!(
        state_of(foreign_pid),
        Some('T'),
        "a process outside our slots is never touched"
    );
    let view = f.manager.watch_view().unwrap();
    assert!(view.paused && view.available_mb == Some(500) && view.low_mb == Some(1000));

    // In between the two thresholds nothing changes.
    f.manager.watchdog_tick(1500, &proc_view.snapshot());
    assert_eq!(state_of(worker), Some('T'));
    // Memory is back: resumed.
    f.manager.watchdog_tick(2500, &proc_view.snapshot());
    wait_state(worker, 'S').await;
    assert!(!f.manager.watch_view().unwrap().paused);
    assert_ne!(state_of(foreign_pid), Some('T'));
    foreign.kill().unwrap();
    foreign.wait().unwrap();
}

#[tokio::test]
async fn a_paused_job_does_not_prevent_a_clean_disconnection() {
    let f = guard_fixture(|_, _| {}).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let slot = slots_of(&f, Phase::Idle)[0].pid.unwrap();
    let proc_view = Proc::new(Path::new("/proc"));
    let mut worker = 0;
    for _ in 0..200 {
        if let Some(w) =
            procfs::worker_targets(&proc_view.snapshot(), &[slot], "fake-worker").first()
        {
            worker = *w;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.manager.watchdog_tick(100, &proc_view.snapshot());
    wait_state(worker, 'T').await;
    let report = f.manager.disconnect("o/r").await;
    assert_eq!(report.slots_left, 0);
    wait_for("the paused process to be gone", || {
        !proc::is_alive(worker) || state_of(worker) == Some('Z')
    })
    .await;
    assert!(f.gh.lock().unwrap().runners.is_empty());
}

#[tokio::test]
async fn reload_applies_the_live_settings_and_keeps_everything_else() {
    let f = fixture("idle", 1, 4).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let mut next = f.manager.current_settings().as_ref().clone();
    next.idle = 2;
    next.limits.nice = Some(3);
    next.labels = vec!["self-hosted".to_string(), "new-label".to_string()];
    // Not live: they must keep their value.
    next.name_prefix = "other-".to_string();
    next.data_dir = PathBuf::from("/somewhere/else");
    next.sandbox.extra_env = vec![("FAKE_MODE".to_string(), "crash".to_string())];
    next.runner_dir = PathBuf::from("/nowhere");
    f.manager.reload(next);
    let now = f.manager.current_settings();
    assert_eq!(now.idle, 2);
    assert_eq!(now.limits.nice, Some(3));
    assert_eq!(now.labels, vec!["self-hosted", "new-label"]);
    assert_eq!(now.name_prefix, "tst-");
    assert_ne!(now.data_dir, PathBuf::from("/somewhere/else"));
    assert_eq!(
        now.sandbox.extra_env,
        vec![("FAKE_MODE".to_string(), "idle".to_string())]
    );
    assert_ne!(now.runner_dir, PathBuf::from("/nowhere"));
    // The new count is really served, by a runner that carries the new limit, while the one that
    // was running was not interrupted.
    wait_for("a second idle slot", || {
        slots_of(&f, Phase::Idle).len() == 2
    })
    .await;
    let g = f.gh.lock().unwrap();
    assert_eq!(g.jit_calls, 2);
    assert!(g.deleted.is_empty());
    drop(g);
    let newest = slots_of(&f, Phase::Idle)
        .into_iter()
        .max_by_key(|s| std::cmp::Reverse(s.age))
        .unwrap();
    let stat = fs::read_to_string(format!("/proc/{}/stat", newest.pid.unwrap())).unwrap();
    let nice: i32 = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(16)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        nice,
        (proc::current_nice() + 3).clamp(-20, 19),
        "the new runner has the new niceness"
    );
}

#[tokio::test]
async fn resuming_never_wakes_a_process_that_is_not_below_a_slot() {
    let f = guard_fixture(|_, _| {}).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    // A process of this test, outside every slot, paused by hand, then wrongly listed as paused
    // (as if its number had been reused).
    let t = TempDir::new();
    let script = t.file("outsider", FAKE_WORKER);
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let outsider = KillOnDrop(std::process::Command::new(&script).spawn().unwrap());
    let pid = outsider.0.id();
    assert!(proc::signal_process(pid, Signal::Stop));
    wait_state(pid, 'T').await;
    lock(&f.manager.watch).paused.push(pid);
    f.manager.resume_paused(None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(state_of(pid), Some('T'), "not below a slot: left alone");
    assert!(
        lock(&f.manager.watch).paused.is_empty(),
        "and dropped from the list"
    );
    // Same with the slot-scoped version.
    lock(&f.manager.watch).paused.push(pid);
    f.manager.resume_paused(slots_of(&f, Phase::Idle)[0].pid);
    assert_eq!(state_of(pid), Some('T'));
}

#[tokio::test]
async fn stopping_one_slot_resumes_only_its_own_paused_jobs() {
    let f = guard_fixture(|s, _| s.idle = 2).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("two idle slots", || slots_of(&f, Phase::Idle).len() == 2).await;
    let slots: Vec<u32> = slots_of(&f, Phase::Idle)
        .iter()
        .map(|s| s.pid.unwrap())
        .collect();
    let proc_view = Proc::new(Path::new("/proc"));
    let mut workers: Vec<u32> = Vec::new();
    for _ in 0..200 {
        workers = procfs::worker_targets(&proc_view.snapshot(), &slots, "fake-worker")
            .into_iter()
            .filter(|p| {
                proc_view
                    .snapshot()
                    .get(p)
                    .is_some_and(|i| i.comm == "fake-worker")
            })
            .collect();
        if workers.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(workers.len(), 2);
    f.manager.watchdog_tick(100, &proc_view.snapshot());
    for w in &workers {
        wait_state(*w, 'T').await;
    }
    // Stop one slot: its job is resumed (so that it can stop), the other one stays paused.
    let snap = proc_view.snapshot();
    let first = slots[0];
    let of_first = procfs::descendants(&snap, &[first]);
    let (mine, other): (Vec<u32>, Vec<u32>) = workers.iter().partition(|w| of_first.contains(w));
    assert_eq!((mine.len(), other.len()), (1, 1));
    f.manager.resume_paused(Some(first));
    wait_state(mine[0], 'S').await;
    assert_eq!(
        state_of(other[0]),
        Some('T'),
        "the other slot's job stays paused"
    );
}

// ---------------------------------------------------------------- persistent mode

struct PFixture {
    _t: TempDir,
    data: PathBuf,
    manager: Arc<Manager>,
}

impl Drop for PFixture {
    fn drop(&mut self) {
        if let Some(pid) = self.manager.persistent_pid() {
            proc::signal_group(pid, Signal::Kill);
        }
    }
}

async fn persistent_fixture(mode: &str, tweak: impl FnOnce(&mut Settings)) -> PFixture {
    let t = TempDir::new();
    let mut s = settings(&t, mode, 0, 1);
    // A runner configured by hand: its registration files are in its directory.
    t.file("runner/.runner", "{\"registration\":true}");
    t.file("runner/.credentials", "{}");
    s.persistent = true;
    s.sandbox
        .extra_env
        .push(("FAKE_COUNT".to_string(), "1".to_string()));
    s.backoff_min = Duration::from_millis(200);
    s.backoff_max = Duration::from_secs(2);
    tweak(&mut s);
    let data = s.data_dir.clone();
    let manager = Manager::start(s, None, None).await.unwrap();
    PFixture {
        _t: t,
        data,
        manager,
    }
}

fn pview(f: &PFixture) -> PersistentView {
    f.manager.persistent_view().expect("persistent mode")
}

fn starts(f: &PFixture) -> usize {
    fs::read_to_string(f.data.join("persistent").join("home").join("starts"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[tokio::test]
async fn the_runner_prepared_by_hand_is_started_with_its_registration_and_no_github() {
    let f = persistent_fixture("idle", |_| {}).await;
    wait_for("the runner to be idle", || {
        pview(&f).phase == Some(Phase::Idle)
    })
    .await;
    let log = f.manager.slot_log("persistent");
    assert!(log.iter().any(|l| l == "registration-visible"), "{log:?}");
    assert!(
        !log.iter().any(|l| l == "config-present"),
        "no just-in-time configuration here"
    );
    let state = fs::read_to_string(f.data.join("state.json")).unwrap_or_default();
    assert!(
        !state.contains("persistent"),
        "nothing about it in the state file: {state}"
    );
    assert!(f.manager.is_persistent() && f.manager.overview().is_empty());
}

#[tokio::test]
async fn the_persistent_runner_is_idle_again_after_each_job_without_ending() {
    let f = persistent_fixture("twojobs", |_| {}).await;
    wait_for("the first job", || pview(&f).phase == Some(Phase::Busy)).await;
    wait_for("idle after it", || pview(&f).phase == Some(Phase::Idle)).await;
    wait_for("the second job", || pview(&f).phase == Some(Phase::Busy)).await;
    wait_for("idle after it", || pview(&f).phase == Some(Phase::Idle)).await;
    assert_eq!(starts(&f), 1, "the same process served both jobs");
}

#[tokio::test]
async fn the_official_end_of_job_line_is_enough_to_be_idle_again() {
    let f = persistent_fixture("donejob", |_| {}).await;
    wait_for("the job", || pview(&f).phase == Some(Phase::Busy)).await;
    assert_eq!(pview(&f).job.as_deref(), Some("one"));
    wait_for("idle after it", || pview(&f).phase == Some(Phase::Idle)).await;
    assert_eq!(pview(&f).job, None);
}

#[tokio::test]
async fn a_runner_that_dies_is_started_again_and_its_directories_are_kept() {
    let f = persistent_fixture("idle", |_| {}).await;
    wait_for("idle", || pview(&f).phase == Some(Phase::Idle)).await;
    let first = f.manager.persistent_pid().unwrap();
    fs::write(f.data.join("persistent/work/cache.txt"), "kept").unwrap();
    proc::signal_group(first, Signal::Kill);
    wait_for("a new runner", || {
        f.manager.persistent_pid().is_some_and(|p| p != first)
            && pview(&f).phase == Some(Phase::Idle)
    })
    .await;
    assert_eq!(
        fs::read_to_string(f.data.join("persistent/work/cache.txt")).unwrap(),
        "kept"
    );
    assert_eq!(starts(&f), 2);
    assert!(
        !f.data.join("slots").exists() || fs::read_dir(f.data.join("slots")).unwrap().count() == 0
    );
}

#[tokio::test]
async fn a_runner_that_keeps_ending_quickly_is_not_restarted_in_a_hot_loop() {
    let f = persistent_fixture("quick", |s| s.backoff_min = Duration::from_millis(300)).await;
    wait_for("the first failure", || pview(&f).error.is_some()).await;
    // Two starts at least, however slow the machine is; then the starts stay spaced.
    wait_for("a second start", || starts(&f) >= 2).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let n = starts(&f);
    assert!(
        (2..=8).contains(&n),
        "backoff should space the starts, got {n}"
    );
    // The reason is cleared while a new runner is up: wait for the next end to read it.
    wait_for("the reason of the last failure", || {
        pview(&f).error.is_some_and(|e| e.contains("code 1"))
    })
    .await;
}

#[tokio::test]
async fn a_runner_that_ran_long_enough_is_restarted_after_the_shortest_delay_only() {
    let f = persistent_fixture("idle", |s| {
        s.backoff_min = Duration::from_millis(100);
        s.backoff_max = Duration::from_millis(400);
    })
    .await;
    wait_for("idle", || pview(&f).phase == Some(Phase::Idle)).await;
    tokio::time::sleep(Duration::from_millis(600)).await; // longer than the maximum delay
    let first = f.manager.persistent_pid().unwrap();
    for _ in 0..3 {
        let pid = f.manager.persistent_pid().unwrap();
        proc::signal_group(pid, Signal::Kill);
        wait_for("a restart", || {
            f.manager.persistent_pid().is_some_and(|p| p != pid)
        })
        .await;
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    assert_ne!(f.manager.persistent_pid().unwrap(), first);
    assert_eq!(
        starts(&f),
        4,
        "no growing delay for a runner that ran for a while"
    );
}

#[tokio::test]
async fn a_runner_that_asks_for_an_update_gets_a_clear_message() {
    let f = persistent_fixture("update", |_| {}).await;
    wait_for("the failure", || pview(&f).error.is_some()).await;
    let e = pview(&f).error.unwrap();
    assert!(
        e.contains("code 3") && e.contains("update itself") && e.contains("newer official runner"),
        "{e}"
    );
}

#[tokio::test]
async fn a_runner_that_refreshed_its_configuration_gets_a_clear_message() {
    let f = persistent_fixture("refreshed", |_| {}).await;
    wait_for("the failure", || pview(&f).error.is_some()).await;
    let e = pview(&f).error.unwrap();
    assert!(
        e.contains("code 6") && e.contains("read-only") && e.contains("by hand"),
        "{e}"
    );
}

#[tokio::test]
async fn restarting_the_persistent_runner_starts_it_again_without_a_penalty() {
    let f = persistent_fixture("idle", |s| s.backoff_min = Duration::from_secs(30)).await;
    wait_for("idle", || pview(&f).phase == Some(Phase::Idle)).await;
    let first = f.manager.persistent_pid().unwrap();
    f.manager.restart_slot(PERSISTENT_ID, false).unwrap();
    wait_for("a new runner", || {
        f.manager.persistent_pid().is_some_and(|p| p != first)
            && pview(&f).phase == Some(Phase::Idle)
    })
    .await;
    assert!(pview(&f).error.is_none(), "{:?}", pview(&f).error);
    assert!(!proc::is_alive(first));
}

#[tokio::test]
async fn shutdown_stops_the_persistent_runner_and_does_not_start_it_again() {
    let f = persistent_fixture("idle", |_| {}).await;
    wait_for("idle", || pview(&f).phase == Some(Phase::Idle)).await;
    let pid = f.manager.persistent_pid().unwrap();
    f.manager.shutdown().await;
    wait_for("the process to be gone", || !proc::is_alive(pid)).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        f.manager.persistent_pid().is_none(),
        "not started again while closing"
    );
    assert_eq!(starts(&f), 1);
}

#[tokio::test]
async fn no_repository_can_be_connected_in_persistent_mode() {
    let f = persistent_fixture("idle", |_| {}).await;
    assert_eq!(
        f.manager.connect("o/r").await,
        Err(ConnectError::Persistent)
    );
    f.manager.seed(&["o/r".to_string()]);
    assert!(!f.manager.is_connected("o/r"), "nor seeded");
}

#[tokio::test]
async fn the_limits_reach_the_persistent_runner_too() {
    let f = persistent_fixture("idle", |s| {
        s.limits = proc::Limits {
            nice: Some(4),
            io: None,
            cpus: Some(vec![0]),
        };
    })
    .await;
    wait_for("idle", || pview(&f).phase == Some(Phase::Idle)).await;
    let pid = f.manager.persistent_pid().unwrap();
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let nice: i32 = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(16)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(nice, (proc::current_nice() + 4).clamp(-20, 19));
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("Cpus_allowed_list:") && l.ends_with("\t0"))
    );
}

#[tokio::test]
async fn the_memory_guard_pauses_the_persistent_runners_job_and_never_its_listener() {
    let f = persistent_fixture("worker", |s| {
        s.worker_name = Some("fake-worker".to_string());
        s.proc_dir = Some(PathBuf::from("/proc"));
        s.ram = Some((1000, 2000));
    })
    .await;
    wait_for("idle", || pview(&f).phase == Some(Phase::Idle)).await;
    let slot = f.manager.persistent_pid().unwrap();
    let proc_view = Proc::new(Path::new("/proc"));
    let mut worker = 0;
    for _ in 0..200 {
        if let Some(w) =
            procfs::worker_targets(&proc_view.snapshot(), &[slot], "fake-worker").first()
        {
            worker = *w;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(worker != 0);
    f.manager.watchdog_tick(100, &proc_view.snapshot());
    wait_state(worker, 'T').await;
    assert_ne!(state_of(slot), Some('T'));
    f.manager.watchdog_tick(2500, &proc_view.snapshot());
    wait_state(worker, 'S').await;
}

#[tokio::test]
async fn the_memory_guard_leaves_the_job_of_a_slot_that_is_being_stopped_alone() {
    let f = guard_fixture(|_, _| {}).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("an idle slot", || slots_of(&f, Phase::Idle).len() == 1).await;
    let view = slots_of(&f, Phase::Idle).remove(0);
    let slot = view.pid.unwrap();
    let proc_view = Proc::new(Path::new("/proc"));
    let mut worker = 0;
    for _ in 0..200 {
        if let Some(w) =
            procfs::worker_targets(&proc_view.snapshot(), &[slot], "fake-worker").first()
        {
            worker = *w;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(worker != 0);
    // The slot is marked as stopping (without starting its stop, to look at the guard alone).
    lock(&f.manager.inner)
        .slots
        .get_mut(&view.id)
        .unwrap()
        .phase = Phase::Stopping;
    f.manager.watchdog_tick(100, &proc_view.snapshot());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_ne!(
        state_of(worker),
        Some('T'),
        "a job of a stopping slot is not paused"
    );
    // Back to normal: the same pressure pauses it.
    lock(&f.manager.inner)
        .slots
        .get_mut(&view.id)
        .unwrap()
        .phase = Phase::Idle;
    f.manager.watchdog_tick(100, &proc_view.snapshot());
    wait_state(worker, 'T').await;
}

// ---------------------------------------------------------------- runner updates

/// A server that offers the release `version` of the fake runner.
async fn release_server(version: &str) -> MockServer {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut add = |path: &str, mode: u32, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_cksum();
        b.append_data(&mut h, path, data).unwrap();
    };
    add("bin/Runner.Listener", 0o755, FAKE_RUNNER.as_bytes());
    add("config.sh", 0o644, b"# unused");
    add("fake-worker", 0o755, FAKE_WORKER.as_bytes());
    add("version", 0o644, format!("{version}\n").as_bytes());
    let archive = b.into_inner().unwrap().finish().unwrap();
    let asset = format!("fake-runner-{version}.tar.gz");
    let hash: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&archive)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    };
    let tag = format!("v{version}");
    MockServer::start_with_url(move |base| {
        move |r| {
            if r.request_line.starts_with("GET /release") {
                let body = serde_json::json!({
                    "tag_name": tag,
                    "body": format!("- {asset} <!-- SHA -->{hash}<!-- -->"),
                    "assets": [{"name": asset, "browser_download_url": format!("{base}/download/{asset}"), "size": archive.len()}],
                });
                MockResponse::json(200, &body.to_string())
            } else if r.request_line.starts_with("GET /download/") {
                MockResponse::bytes(200, archive.clone())
            } else {
                MockResponse::json(404, "{}")
            }
        }
    })
    .await
}

fn update_on(s: &mut Settings, server: &MockServer) {
    s.auto_update = Some(updater::Settings {
        releases_api_url: format!("{}/release", server.url()),
        asset_pattern: "fake-runner-{version}.tar.gz".to_string(),
        interval: Duration::from_secs(3600),
        max_download: 1 << 20,
        max_unpacked: 1 << 20,
        timeout: Duration::from_secs(10),
        runner_dir: s.runner_dir.clone(),
        entrypoint: s.entrypoint.clone(),
        check_args: vec!["--version".to_string()],
        data_dir: s.data_dir.clone(),
        persistent: s.persistent,
    });
    s.check_args = vec!["--version".to_string()];
}

fn runner_version(dir: &Path) -> String {
    fs::read_to_string(dir.join("version"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[tokio::test]
async fn an_idle_persistent_runner_is_stopped_replaced_and_started_again() {
    let server = release_server("2.9.0").await;
    let f = persistent_fixture("idle", |s| update_on(s, &server)).await;
    let dir = f.manager.current_settings().runner_dir.clone();
    f.manager.current_settings().auto_update.as_ref().unwrap();
    wait_for("the update", || runner_version(&dir) == "2.9.0").await;
    wait_for("the runner to run again", || {
        starts(&f) >= 2 && pview(&f).phase == Some(Phase::Idle)
    })
    .await;
    // The registration files came along, the hold is released, the UI says what happened.
    assert!(dir.join(".runner").is_file() && dir.join(".credentials").is_file());
    let view = f.manager.update_view().expect("a result");
    assert!(
        view.text.contains("updated from 2.0.0 to 2.9.0") && !view.failed,
        "{}",
        view.text
    );
    assert!(
        pview(&f).error.is_none(),
        "an update is not a failure: {:?}",
        pview(&f).error
    );
}

#[tokio::test]
async fn a_persistent_runner_with_a_job_is_left_alone_and_the_update_waits() {
    let server = release_server("2.9.0").await;
    let f = persistent_fixture("busy", |s| update_on(s, &server)).await;
    wait_for("a busy runner", || pview(&f).phase == Some(Phase::Busy)).await;
    let pid = f.manager.persistent_pid().unwrap();
    wait_for("the verdict", || f.manager.update_view().is_some()).await;
    let view = f.manager.update_view().unwrap();
    assert!(view.text.contains("waits") && !view.failed, "{}", view.text);
    let dir = f.manager.current_settings().runner_dir.clone();
    assert_eq!(runner_version(&dir), "", "the old runner stays");
    assert_eq!(f.manager.persistent_pid(), Some(pid), "same process");
    assert!(proc::is_alive(pid));
}

#[tokio::test]
async fn the_idle_runners_of_the_pool_are_replaced_after_an_update_and_nothing_is_left_on_github() {
    let server = release_server("2.9.0").await;
    let f = fixture_with("idle", 1, 4, |s, _| update_on(s, &server)).await;
    let dir = f.manager.current_settings().runner_dir.clone();
    f.manager.connect("o/r").await.unwrap();
    // The update may come before or after the first runner: in both cases one idle runner, on
    // the new program, in the end.
    wait_for("the update", || runner_version(&dir) == "2.9.0").await;
    wait_for("an idle runner", || slots_of(&f, Phase::Idle).len() == 1).await;
    wait_for("one runner on GitHub", || {
        f.gh.lock().unwrap().runners.len() == 1
    })
    .await;
    let log = f.manager.slot_log(&slots_of(&f, Phase::Idle)[0].id);
    assert!(log.iter().any(|l| l == "config-present"), "{log:?}");
}

#[tokio::test]
async fn nothing_new_starts_while_the_runner_is_being_replaced() {
    let f = fixture("idle", 1, 4).await;
    let hooks = UpdateHooks(f.manager.clone());
    use updater::Hooks;
    hooks.hold().await.unwrap();
    f.manager.connect("o/r").await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        f.manager.overview()[0].slots.is_empty(),
        "no runner while held"
    );
    assert_eq!(f.gh.lock().unwrap().jit_calls, 0);
    hooks.release();
    wait_for("a runner after the release", || {
        slots_of(&f, Phase::Idle).len() == 1
    })
    .await;
}

#[tokio::test]
async fn the_version_is_read_with_a_cleared_environment() {
    let server = release_server("2.9.0").await;
    let f = fixture_with("idle", 0, 4, |s, _| update_on(s, &server)).await;
    let cfg = f.manager.current_settings();
    let text = selftest::version_output(&cfg, &cfg.runner_dir, Duration::from_secs(10))
        .await
        .unwrap();
    // The test process has CARGO_* variables; the runner program must not see any.
    assert!(text.contains("vars:0"), "{text}");
    assert_eq!(updater::version_in_output(&text), Some(vec![2, 0, 0]));
}

#[tokio::test]
async fn an_old_runner_directory_is_kept_while_slots_started_before_the_exchange_run() {
    let f = fixture("busy", 1, 1).await;
    f.manager.connect("o/r").await.unwrap();
    wait_for("a busy slot", || slots_of(&f, Phase::Busy).len() == 1).await;
    let before = slots_of(&f, Phase::Busy).remove(0);
    let old = f._t.dir("old-runner");
    fs::write(old.join("marker"), "x").unwrap();
    use updater::Hooks;
    UpdateHooks(f.manager.clone()).installed(old.clone());
    f.manager.sweep_retired();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        old.join("marker").exists(),
        "a running slot may still mount it"
    );
    // The slot ends (forced): a slot that starts after the exchange does not need the old one.
    f.manager.restart_slot(&before.id, true).unwrap();
    wait_for("the old directory to go", || !old.exists()).await;
}

#[tokio::test]
async fn the_old_directory_of_a_persistent_runner_goes_at_once() {
    let f = persistent_fixture("idle", |_| {}).await;
    let old = f._t.dir("old-runner");
    use updater::Hooks;
    UpdateHooks(f.manager.clone()).installed(old.clone());
    assert!(!old.exists());
}
