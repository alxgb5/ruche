//! The "Getting started" list at the top of the dashboard: what is done, what comes next, in the
//! order a new installation goes through. It only reads the state Ruche already has; it holds no
//! secret and changes nothing. It disappears when everything is done.
//!
//! Just-in-time mode only: in `persistent` mode a person prepared the runner by hand and there is
//! nothing to walk through.

use crate::config::Mode;
use crate::runners::{Phase, RepoView};

/// Where a step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Done,
    /// The next thing to do (only one step is current).
    Current,
    Todo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub title: &'static str,
    pub state: State,
    /// What was found, or what to do.
    pub detail: String,
}

/// What the list reads.
pub struct Inputs<'a> {
    pub mode: Mode,
    /// The GitHub App connection (`RUCHE_GITHUB_AUTH=app`); `None` with a token.
    pub app: Option<AppState<'a>>,
    /// Size of the repository list the credential reaches (`None`: not loaded).
    pub repos_reachable: Option<usize>,
    /// Why the list could not be loaded, if it could not.
    pub repos_error: Option<&'a str>,
    /// The repositories with runners and their slots.
    pub connected: &'a [RepoView],
    /// Why the runners are off, if they are (the runner program or the sandbox is not usable).
    pub runtime_problem: Option<&'a str>,
}

/// The part of the App connection the list needs.
pub struct AppState<'a> {
    pub slug: Option<&'a str>,
    pub connected: bool,
    pub login: Option<&'a str>,
}

/// The steps, with exactly one current while something is left; empty when nothing is to be shown
/// (everything done, or not the just-in-time mode).
pub fn steps(i: &Inputs<'_>) -> Vec<Step> {
    if i.mode != Mode::Jit {
        return Vec::new();
    }
    let reachable = i.repos_reachable.unwrap_or(0);
    let waiting: usize = i
        .connected
        .iter()
        .flat_map(|r| &r.slots)
        .filter(|s| matches!(s.phase, Phase::Idle | Phase::Busy))
        .count();
    let mut list: Vec<(&'static str, bool, String, String)> = Vec::new();
    // (title, done, text when done, text when it is the next thing to do)
    list.push((
        "Set your password",
        true,
        "Done: you are signed in.".to_string(),
        String::new(),
    ));
    list.push((
        "The runner program",
        i.runtime_problem.is_none(),
        "The official runner is in place and runs in the sandbox.".to_string(),
        "Not ready: the reason is in the \"Runners are off\" box above. Fix it and restart Ruche."
            .to_string(),
    ));
    if let Some(app) = &i.app {
        list.push((
            "Create your GitHub App",
            app.slug.is_some(),
            format!("The App {} exists.", app.slug.unwrap_or("")),
            "Fill in the GitHub box below and press \"Create my GitHub App\": GitHub asks you to confirm, nothing is created before you do.".to_string(),
        ));
        list.push((
            "Sign in with GitHub",
            app.connected,
            match app.login {
                Some(login) => format!("Connected as {login}."),
                None => "Connected.".to_string(),
            },
            "Press \"Connect GitHub\" in the GitHub box below and authorize the App.".to_string(),
        ));
    }
    let reach_todo = if i.app.is_some() {
        "Press \"Choose the repositories the App can reach\" under \"GitHub\" on this page and install the App on the repositories to manage; then refresh the list."
    } else {
        "The credential reaches no repository: check the token's permissions and refresh the list."
    };
    let mut reach_todo = reach_todo.to_string();
    if let Some(e) = i.repos_error {
        reach_todo = format!("{reach_todo} GitHub said: {e}");
    }
    list.push((
        "Let Ruche reach your repositories",
        reachable > 0,
        format!("{reachable} repositories can be managed."),
        reach_todo,
    ));
    list.push((
        "Connect a repository",
        !i.connected.is_empty(),
        format!("{} repositories have runners.", i.connected.len()),
        "Open \"Repositories\" and press \"Connect\" on one.".to_string(),
    ));
    list.push((
        "A runner waits for jobs",
        waiting > 0,
        "A runner is online (waiting or running a job).".to_string(),
        "Runners are starting: one is online in under a minute. If none shows up, open \"Jobs\" and look at the output of a runner.".to_string(),
    ));

    if list.iter().all(|(_, done, _, _)| *done) {
        return Vec::new();
    }
    let mut seen_current = false;
    list.into_iter()
        .map(|(title, done, when_done, when_next)| {
            if done {
                Step {
                    title,
                    state: State::Done,
                    detail: when_done,
                }
            } else if !seen_current {
                seen_current = true;
                Step {
                    title,
                    state: State::Current,
                    detail: when_next,
                }
            } else {
                Step {
                    title,
                    state: State::Todo,
                    detail: String::new(),
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
