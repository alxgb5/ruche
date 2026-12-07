use super::*;
use crate::runners::SlotView;
use std::time::Duration;

fn repo(phase: Option<Phase>) -> RepoView {
    RepoView {
        name: "o/r".to_string(),
        slots: phase
            .into_iter()
            .map(|phase| SlotView {
                id: "s1".to_string(),
                phase,
                age: Duration::from_secs(1),
                pid: None,
                job: None,
            })
            .collect(),
        error: None,
        retry_in: None,
        queued: 0,
        queue_error: None,
    }
}

fn app(slug: Option<&'static str>, connected: bool) -> Option<AppState<'static>> {
    Some(AppState {
        slug,
        connected,
        login: connected.then_some("someone"),
    })
}

fn inputs<'a>(
    app: Option<AppState<'a>>,
    reachable: Option<usize>,
    connected: &'a [RepoView],
) -> Inputs<'a> {
    Inputs {
        mode: Mode::Jit,
        app,
        repos_reachable: reachable,
        repos_error: None,
        connected,
        runtime_problem: None,
    }
}

fn titles(steps: &[Step], state: State) -> Vec<&'static str> {
    steps
        .iter()
        .filter(|s| s.state == state)
        .map(|s| s.title)
        .collect()
}

#[test]
fn nothing_is_shown_in_persistent_mode() {
    let mut i = inputs(None, None, &[]);
    i.mode = Mode::Persistent;
    assert!(steps(&i).is_empty());
}

#[test]
fn a_new_installation_starts_at_the_app_and_exactly_one_step_is_current() {
    let s = steps(&inputs(app(None, false), None, &[]));
    assert_eq!(s.len(), 7);
    assert_eq!(
        titles(&s, State::Done),
        vec!["Set your password", "The runner program"]
    );
    assert_eq!(titles(&s, State::Current), vec!["Create your GitHub App"]);
    assert_eq!(s.iter().filter(|x| x.state == State::Todo).count(), 4);
    let cur = s.iter().find(|x| x.state == State::Current).unwrap();
    assert!(cur.detail.contains("Create my GitHub App"));
    assert!(
        s.iter()
            .filter(|x| x.state == State::Todo)
            .all(|x| x.detail.is_empty())
    );
}

#[test]
fn the_list_follows_the_installation() {
    // The App exists, nobody signed in.
    let s = steps(&inputs(app(Some("my-ruche"), false), None, &[]));
    assert_eq!(titles(&s, State::Current), vec!["Sign in with GitHub"]);
    assert!(
        s.iter()
            .any(|x| x.state == State::Done && x.detail.contains("my-ruche"))
    );
    // Signed in, the App reaches nothing yet.
    let s = steps(&inputs(app(Some("my-ruche"), true), Some(0), &[]));
    assert_eq!(
        titles(&s, State::Current),
        vec!["Let Ruche reach your repositories"]
    );
    assert!(
        s.iter()
            .any(|x| x.state == State::Done && x.detail == "Connected as someone.")
    );
    // The App reaches repositories, none connected.
    let s = steps(&inputs(app(Some("my-ruche"), true), Some(3), &[]));
    assert_eq!(titles(&s, State::Current), vec!["Connect a repository"]);
    // One connected, its runner not online yet.
    let starting = [repo(Some(Phase::Starting))];
    let s = steps(&inputs(app(Some("my-ruche"), true), Some(3), &starting));
    assert_eq!(titles(&s, State::Current), vec!["A runner waits for jobs"]);
    // Connected and no slot yet (the pool has not started one).
    let none = [repo(None)];
    let s = steps(&inputs(app(Some("my-ruche"), true), Some(3), &none));
    assert_eq!(titles(&s, State::Current), vec!["A runner waits for jobs"]);
}

#[test]
fn the_list_disappears_when_a_runner_is_online() {
    for phase in [Phase::Idle, Phase::Busy] {
        let online = [repo(Some(phase))];
        assert!(steps(&inputs(app(Some("my-ruche"), true), Some(3), &online)).is_empty());
    }
    // A runner that is stopping is not online.
    let stopping = [repo(Some(Phase::Stopping))];
    assert!(!steps(&inputs(app(Some("my-ruche"), true), Some(3), &stopping)).is_empty());
}

#[test]
fn with_a_token_there_is_no_app_to_create_and_the_hint_is_about_the_token() {
    let s = steps(&inputs(None, Some(0), &[]));
    assert_eq!(s.len(), 5);
    assert!(
        !s.iter()
            .any(|x| x.title.contains("App") || x.title.contains("Sign in"))
    );
    let cur = s.iter().find(|x| x.state == State::Current).unwrap();
    assert_eq!(cur.title, "Let Ruche reach your repositories");
    assert!(cur.detail.contains("token"));
    // What GitHub said is kept, as plain text.
    let mut i = inputs(None, None, &[]);
    i.repos_error = Some("the token is invalid");
    let s = steps(&i);
    let cur = s.iter().find(|x| x.state == State::Current).unwrap();
    assert!(cur.detail.contains("GitHub said: the token is invalid"));
}

#[test]
fn a_runner_program_that_is_not_usable_is_the_next_step() {
    let mut i = inputs(app(Some("my-ruche"), true), Some(3), &[]);
    i.runtime_problem = Some("the sandbox self-test failed: ...");
    let s = steps(&i);
    assert_eq!(titles(&s, State::Current), vec!["The runner program"]);
    let cur = s.iter().find(|x| x.state == State::Current).unwrap();
    assert!(cur.detail.contains("Runners are off"));
}
