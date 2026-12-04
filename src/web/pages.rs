//! Server-rendered pages. maud escapes every value by default.

use crate::config::Mode;
use crate::ghauth;
use crate::github::Repo;
use crate::onboarding::{State as StepState, Step};
use crate::prefs::Kind;
use crate::reload::{FieldView, Source};
use crate::repos::View;
use crate::runners::{
    PERSISTENT_ID, PersistentView, Phase, RepoView, SlotView, UpdateView, WatchView,
};
use maud::{DOCTYPE, Markup, html};
use std::time::Duration;

/// Settings of the vendored htmx: no `eval`, no script tags in answers, no inline style, no
/// history cache, requests to this site only.
const HTMX_CONFIG: &str = r#"{"allowEval":false,"allowScriptTags":false,"includeIndicatorStyles":false,"historyCacheSize":0,"selfRequestsOnly":true}"#;

/// The themes of the page: the value kept by the browser (empty: the default) and its name. Each
/// non-empty value has its block of variables in `app.css`; `theme.js` applies it.
pub const THEMES: [(&str, &str); 4] = [
    ("", "Classic"),
    ("modern", "Modern"),
    ("mono", "Mono"),
    ("violet", "Violet"),
];

/// The mark: a hexagon (a honeycomb cell), drawn for Ruche.
fn brand() -> Markup {
    html! {
        svg viewBox="0 0 24 24" width="24" height="24" aria-hidden="true" { path d="M12 2 21 7v10l-9 5-9-5V7z" {} }
        "Ruche"
    }
}

/// The bar of the signed-in pages.
fn topbar(csrf: &str) -> Markup {
    html! {
        header {
            h1 { a href="/" { (brand()) } }
            a href="/settings" { "Settings" }
            a href="/config" { "Configuration" }
            // Shown by `theme.js`: without the script there is nothing to choose.
            select id="theme" aria-label="Theme" hidden {
                @for (value, name) in THEMES {
                    option value=(value) { "Theme: " (name) }
                }
            }
            form method="post" action="/logout" {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Sign out" }
            }
        }
    }
}

fn layout(title: &str, refresh: Option<Duration>, live: bool, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                @if let Some(r) = refresh {
                    meta http-equiv="refresh" content=(r.as_secs());
                }
                @if live {
                    meta name="htmx-config" content=(HTMX_CONFIG);
                    script src="/static/htmx.min.js" defer {}
                    script src="/static/app.js" defer {}
                }
                // Not deferred: the chosen theme is set before anything is drawn.
                script src="/static/theme.js" {}
                title { (title) " - Ruche" }
                link rel="stylesheet" href="/static/app.css";
            }
            body { (body) }
        }
    }
}

pub fn login(notice: Option<&str>) -> Markup {
    layout(
        "Sign in",
        None,
        false,
        html! {
            main class="narrow" {
                h1 { (brand()) }
                @if let Some(text) = notice {
                    p class="notice" role="alert" { (text) }
                }
                form method="post" action="/login" {
                    label for="password" { "Password" }
                    input id="password" name="password" type="password" autocomplete="current-password" required autofocus;
                    button type="submit" class="primary" { "Sign in" }
                }
            }
        },
    )
}

/// The dashboard page: a header, the live part (what runs and what is connected), the other
/// repositories, and the panel for the output of a runner. The server sends the live part and the
/// list again whenever something changes (`GET /live`, triggered by the event stream); the search
/// and the filters of the list stay outside what is replaced, so they keep their value and focus.
pub fn dashboard(
    csrf: &str,
    mode: Mode,
    refresh: Option<Duration>,
    live_part: Markup,
    repo_list: Markup,
    connectable: bool,
) -> Markup {
    let mode_label = match mode {
        Mode::Persistent => "persistent",
        Mode::Jit => "jit",
    };
    layout(
        "Dashboard",
        refresh,
        true,
        html! {
            (topbar(csrf))
            main class="wide" {
                p class="muted" { "Version " (env!("CARGO_PKG_VERSION")) ", mode " (mode_label) "." }
                div id="live" hx-get="/live" hx-trigger="ruche:changed from:body" hx-swap="innerHTML" {
                    (live_part)
                }
                section id="repos" {
                    h2 { @if connectable { "Other repositories" } @else { "Repositories" } }
                    (repo_filters())
                    (repo_list)
                }
            }
            aside id="logs" aria-label="Runner output" {}
        },
    )
}

/// What changes while Ruche runs: notices, the running jobs, the connected repositories.
pub struct Live<'a> {
    pub csrf: &'a str,
    pub repos: Option<&'a View>,
    pub runners: Option<&'a [RepoView]>,
    pub persistent: Option<&'a PersistentView>,
    pub watch: Option<&'a WatchView>,
    pub update: Option<&'a UpdateView>,
    pub github: Option<&'a ghauth::View>,
    /// Name suggested for a new GitHub App.
    pub suggested_name: &'a str,
    /// The "Getting started" list (empty: nothing to show).
    pub getting_started: &'a [Step],
    /// Why the runners are off (Ruche started without them), if they are.
    pub runtime_problem: Option<&'a str>,
    /// A release of Ruche newer than this one, when the check is on and found one.
    pub newer: Option<&'a crate::newrelease::Newer>,
}

pub fn live(d: &Live<'_>) -> Markup {
    let Live {
        csrf,
        repos,
        runners,
        persistent,
        watch,
        update,
        github,
        suggested_name,
        getting_started,
        runtime_problem,
        newer,
    } = *d;
    // Connecting is done once: after that GitHub is one line, managed in the settings.
    let connected = github.filter(|g| g.connected);
    html! {
        @if let Some(problem) = runtime_problem { (runners_off_section(problem)) }
        @if let Some(n) = newer {
            p id="newer-release" role="status" {
                "Ruche " (n.version) " is available. "
                @if let Some(url) = &n.notes_url {
                    a href=(url) rel="noreferrer" { "Release notes" }
                    ". "
                }
                "Ruche does not update itself."
            }
        }
        (getting_started_section(getting_started))
        @if let Some(g) = github {
            @if g.connected {
                @if let Some(error) = &g.error {
                    p class="notice" role="alert" { (error) }
                }
            } @else {
                (github_section(csrf, g, suggested_name))
            }
        }
        @if let Some(w) = watch.filter(|w| w.paused) {
            p class="notice" role="alert" {
                "Jobs are paused: low free memory"
                @if let (Some(now), Some(low)) = (w.available_mb, w.low_mb) {
                    " (" (now) " MB free, under " (low) " MB)"
                }
                "."
            }
        }
        @if let Some(u) = update.filter(|u| u.failed) {
            p class="notice" role="alert" {
                "Runner program: " (u.text) ", checked " (age(u.age)) " ago."
            }
        }
        @if let Some(p) = persistent {
            (persistent_section(csrf, p))
        }
        @if let Some(rs) = runners {
            (running_section(csrf, rs))
            (connected_section(csrf, rs, repos))
        }
        @if connected.is_some() || update.is_some_and(|u| !u.failed) {
            p class="statusline muted" {
                @if let Some(g) = connected {
                    span {
                        "Connected to GitHub"
                        @if let Some(login) = &g.login { " as " b { (login) } }
                        " through the App " b { (g.app_slug.as_deref().unwrap_or("")) } "."
                    }
                    a href="/settings#github" { "Manage" }
                    @if let Some(url) = &g.install_url { a href=(url) { "Choose the repositories the App can reach" } }
                }
                @if let Some(u) = update.filter(|u| !u.failed) {
                    span { "Runner program: " (u.text) ", checked " (age(u.age)) " ago." }
                }
            }
        }
    }
}

/// The jobs that run now, first on the page. Nothing to show before a repository is connected.
fn running_section(csrf: &str, runners: &[RepoView]) -> Markup {
    let jobs: Vec<(&str, &SlotView)> = runners
        .iter()
        .flat_map(|r| r.slots.iter().map(move |s| (r.name.as_str(), s)))
        .filter(|(_, s)| s.phase == Phase::Busy)
        .collect();
    html! {
        @if !runners.is_empty() {
            section id="running" class=[(!jobs.is_empty()).then_some("active")] {
                h2 { "Running jobs" @if !jobs.is_empty() { " " span class="badge" { (jobs.len()) } } }
                @if jobs.is_empty() {
                    p class="muted" { "No job is running." }
                } @else {
                    ul class="jobs" {
                        @for (repo, slot) in &jobs {
                            li class="slotrow" {
                                span class="slot busy" { "busy" }
                                b { (repo) }
                                span class="job" { (slot.job.as_deref().unwrap_or("a job")) }
                                span class="muted" { "for " (ticking(slot.age)) }
                                (slot_tools(csrf, slot))
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One card per connected repository: those that work first, then those in trouble.
fn connected_section(csrf: &str, runners: &[RepoView], repos: Option<&View>) -> Markup {
    let busy = |r: &RepoView| r.slots.iter().any(|s| s.phase == Phase::Busy);
    let mut sorted: Vec<&RepoView> = runners.iter().collect();
    sorted.sort_by_key(|r| (!busy(r), r.error.is_none(), r.name.to_lowercase()));
    let known = repos.and_then(|v| v.snapshot.as_ref());
    html! {
        section id="connected" {
            h2 { "Connected repositories" @if !sorted.is_empty() { " " span class="badge" { (sorted.len()) } } }
            @if sorted.is_empty() {
                p class="muted" { "No repository is connected yet." }
            } @else {
                div class="cards" {
                    @for view in sorted {
                        @let state = if busy(view) { "card busy" } else if view.error.is_some() { "card failing" } else { "card" };
                        @let repo = known.and_then(|s| s.repos.iter().find(|r| r.full_name == view.name));
                        article class=(state) data-connected=(view.name) {
                            div class="cardhead" {
                                h3 { (view.name) }
                                @if let Some(repo) = repo { (repo_badges(repo)) }
                            }
                            @if view.slots.is_empty() {
                                p class="muted" { "Connected, no runner yet." }
                            }
                            @for slot in working_first(&view.slots) {
                                div class="slotrow" {
                                    span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
                                    span class="muted" { (ticking(slot.age)) }
                                    @if let Some(job) = &slot.job { span class="job" { (job) } }
                                    (slot_tools(csrf, slot))
                                }
                            }
                            @if let Some(error) = &view.error {
                                p class="notice" role="alert" {
                                    (error)
                                    @if let Some(wait) = view.retry_in { " (next try in " (age(wait)) ")" }
                                }
                            }
                            div class="cardfoot" {
                                a href={"/repos/" (view.name) "/ci"} { "Prepare CI" }
                                form method="post" action={"/repos/" (view.name) "/disconnect"} {
                                    input type="hidden" name="csrf" value=(csrf);
                                    button type="submit" class="small danger" { "Disconnect" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The runners of a repository, the ones with a job first.
fn working_first(slots: &[SlotView]) -> Vec<&SlotView> {
    let mut sorted: Vec<&SlotView> = slots.iter().collect();
    sorted.sort_by_key(|s| s.phase != Phase::Busy);
    sorted
}

fn repo_badges(repo: &Repo) -> Markup {
    html! {
        span class="badge" { @if repo.private { "private" } @else { "public" } }
        @if repo.archived { " " span class="badge" { "archived" } }
        @if repo.fork { " " span class="badge" { "fork" } }
    }
}

/// A duration the page script keeps counting (without the script: as it was when sent).
fn ticking(d: Duration) -> Markup {
    html! { span data-age=(d.as_secs()) { (age(d)) } }
}

/// Ruche started without its runners: the reason, as plain text, and what to do.
fn runners_off_section(problem: &str) -> Markup {
    html! {
        section id="runners-off" {
            h2 { "Runners are off" }
            p class="notice" role="alert" {
                "Ruche started, and this page works, but no runner can be started: the program that makes them could not be put in place or could not run in the sandbox. Nothing runs your jobs until this is fixed."
            }
            pre { (problem) }
            p class="muted" {
                "Fix the cause, then restart Ruche (in a container: restart it, or redeploy). The container notes in docs/docker.md list what a container must allow for the sandbox to work."
            }
        }
    }
}

/// The list that walks a new installation through its first steps. Plain text, no script.
fn getting_started_section(steps: &[Step]) -> Markup {
    html! {
        @if !steps.is_empty() {
            section id="getting-started" {
                h2 { "Getting started" }
                ol class="steps" {
                    @for step in steps {
                        @let (class, mark, word) = match step.state {
                            StepState::Done => ("done", "\u{2713}", "done"),
                            StepState::Current => ("current", "\u{2192}", "next"),
                            StepState::Todo => ("todo", "\u{00b7}", "later"),
                        };
                        li class=(class) {
                            span class="mark" aria-hidden="true" { (mark) }
                            b { (step.title) }
                            span class="sr" { " (" (word) ")" }
                            @if !step.detail.is_empty() {
                                " " span class="muted" { (step.detail) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The GitHub connection made from the UI: create the App, sign in, install it, disconnect.
fn github_section(csrf: &str, g: &ghauth::View, suggested_name: &str) -> Markup {
    html! {
        section {
            h2 { "GitHub" }
            @if let Some(error) = &g.error {
                p class="notice" role="alert" { (error) }
            }
            @if g.app_slug.is_none() {
                p { "Ruche talks to GitHub through a GitHub App of your own. Create it here (GitHub asks you to confirm; nothing is created before you do)." }
                form method="post" action="/github/app/new" {
                    input type="hidden" name="csrf" value=(csrf);
                    label for="app-name" { "App name" }
                    input id="app-name" name="name" type="text" value=(suggested_name) maxlength="34" required;
                    label for="app-org" { "Organization (empty for your personal account)" }
                    input id="app-org" name="org" type="text" maxlength="64" autocomplete="off";
                    label class="check" {
                        input type="checkbox" name="write" value="yes";
                        " Optional: let \"Prepare CI\" open draft pull requests (write access to code and workflows)"
                    }
                    button type="submit" class="primary" { "Create my GitHub App" }
                }
            } @else if !g.connected {
                p {
                    "App " b { (g.app_slug.as_deref().unwrap_or("")) } ". "
                    @if g.app_from_env { "Set by the environment. " }
                    "Not connected."
                }
                form method="post" action="/github/connect" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" class="primary" { "Connect GitHub" }
                }
            }
            @if g.app_slug.is_some() { (app_tools(csrf, g)) }
        }
    }
}

/// The links to the App on GitHub, and the button that forgets it.
fn app_tools(csrf: &str, g: &ghauth::View) -> Markup {
    html! {
        p class="muted links" {
            @if let Some(url) = &g.install_url { a href=(url) { "Choose the repositories the App can reach" } }
            @if let Some(url) = &g.app_url { a href=(url) { "App settings on GitHub" } }
        }
        @if !g.app_from_env {
            form method="post" action="/github/app/forget" {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" class="small danger" { "Forget this App" }
            }
        }
    }
}

/// Where the GitHub token of `token` mode comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenState {
    Environment,
    Stored,
    Unset,
    /// Not applicable (an App is used, or nothing can be stored).
    NotUsed,
}

pub struct SettingsView {
    pub password_from_env: bool,
    pub password_changeable: bool,
    pub min_chars: Option<usize>,
    pub token: TokenState,
    pub app: Option<ghauth::View>,
    /// The page is reached over plain HTTP on a non-loopback address.
    pub insecure: bool,
    /// The settings of the runners and limits that can be changed here (empty when nothing can be
    /// reloaded, as in the tests of the pages).
    pub runtime: Vec<FieldView>,
}

fn insecure_notice() -> Markup {
    html! {
        p class="notice" role="alert" {
            "This page is not served over HTTPS and Ruche listens on a non-loopback address: what you type here (passwords, tokens) can be read on the way. Put Ruche behind a TLS proxy and set the secure-cookie option."
        }
    }
}

/// First setup: the code printed on the console, and the new password.
pub fn setup(notice: Option<&str>, min_chars: Option<usize>, insecure: bool) -> Markup {
    layout(
        "First setup",
        None,
        false,
        html! {
            main class="narrow" {
                h1 { (brand()) }
                p { "First setup. Ruche printed a setup code on its console (or in its container log) when it started: enter it with the password you want to use." }
                @if insecure { (insecure_notice()) }
                @if let Some(text) = notice {
                    p class="notice" role="alert" { (text) }
                }
                form method="post" action="/setup" autocomplete="off" {
                    label for="code" { "Setup code" }
                    input id="code" name="code" type="text" autocomplete="off" required autofocus;
                    label for="password" { "New password" @if let Some(n) = min_chars { " (at least " (n) " characters)" } }
                    input id="password" name="password" type="password" autocomplete="new-password" required;
                    label for="again" { "New password again" }
                    input id="again" name="again" type="password" autocomplete="new-password" required;
                    button type="submit" class="primary" { "Save and sign in" }
                }
            }
        },
    )
}

/// The settings screen: credentials and identity only. Secrets are never shown again.
pub fn settings(csrf: &str, v: &SettingsView, result: Option<(&str, bool)>) -> Markup {
    layout(
        "Settings",
        None,
        false,
        html! {
            (topbar(csrf))
            main {
                p class="muted" { "Credentials and identity are kept in the encrypted store and never shown again. The settings of the runners are kept in a file of the data directory (they hold no secret). A value set by an environment variable always wins, and is shown here as read only." }
                @if v.insecure { (insecure_notice()) }
                @if let Some((text, ok)) = result {
                    p class={@if ok { "good" } @else { "notice" }} role=[(!ok).then_some("alert")] { (text) }
                }
                section {
                    h2 { "Administrator password" }
                    @if v.password_from_env {
                        p class="muted" { "Set by the environment (read only)." }
                    } @else if v.password_changeable {
                        p class="muted" { "Set here." }
                        form method="post" action="/settings/password" autocomplete="off" {
                            input type="hidden" name="csrf" value=(csrf);
                            label for="cur" { "Current password" }
                            input id="cur" name="current" type="password" autocomplete="current-password" required;
                            label for="new" { "New password" @if let Some(n) = v.min_chars { " (at least " (n) " characters)" } }
                            input id="new" name="new" type="password" autocomplete="new-password" required;
                            label for="again" { "New password again" }
                            input id="again" name="again" type="password" autocomplete="new-password" required;
                            button type="submit" class="primary" { "Change the password" }
                        }
                    }
                }
                @match v.token {
                    TokenState::Environment => section {
                        h2 { "GitHub token" }
                        p class="muted" { "Set by the environment (read only)." }
                    },
                    TokenState::Stored => section {
                        h2 { "GitHub token" }
                        p class="muted" { "Set here." }
                        form method="post" action="/settings/github-token" autocomplete="off" {
                            input type="hidden" name="csrf" value=(csrf);
                            label for="tok" { "Replace it" }
                            input id="tok" name="token" type="password" autocomplete="off" required;
                            button type="submit" class="primary" { "Replace the token" }
                        }
                        form method="post" action="/settings/github-token/clear" {
                            input type="hidden" name="csrf" value=(csrf);
                            button type="submit" class="danger" { "Remove the token" }
                        }
                    },
                    TokenState::Unset => section {
                        h2 { "GitHub token" }
                        p class="muted" { "Not set. A fine-grained token with Administration (read and write) and Actions (read) on the repositories to manage." }
                        form method="post" action="/settings/github-token" autocomplete="off" {
                            input type="hidden" name="csrf" value=(csrf);
                            label for="tok" { "Token" }
                            input id="tok" name="token" type="password" autocomplete="off" required;
                            button type="submit" class="primary" { "Save the token" }
                        }
                    },
                    TokenState::NotUsed => {},
                }
                @if !v.runtime.is_empty() { (runtime_settings(csrf, &v.runtime)) }
                @if let Some(app) = &v.app { (app_settings(csrf, app)) }
            }
        },
    )
}

/// The GitHub App on the settings screen: its connection once it exists, or entering one by hand.
fn app_settings(csrf: &str, app: &ghauth::View) -> Markup {
    html! {
        section id="github" {
            h2 { "GitHub App" }
            @if app.app_slug.is_some() {
                @if let Some(error) = &app.error {
                    p class="notice" role="alert" { (error) }
                }
                p {
                    "App " b { (app.app_slug.as_deref().unwrap_or("")) } ". "
                    @if app.app_from_env { "Set by the environment (read only). " }
                    @if app.connected {
                        "Connected"
                        @if let Some(login) = &app.login { " as " b { (login) } }
                        "."
                    } @else {
                        "Not connected: connect from the dashboard."
                    }
                }
                @if app.connected {
                    form method="post" action="/github/disconnect" {
                        input type="hidden" name="csrf" value=(csrf);
                        button type="submit" class="danger" { "Disconnect GitHub" }
                    }
                }
                (app_tools(csrf, app))
            } @else if app.app_from_env {
                p class="muted" { "Set by the environment (read only)." }
            } @else {
                p class="muted" { "No App yet. Create one from the dashboard, or enter an App you created by hand (its callback address must be your public address followed by /github/callback)." }
                form method="post" action="/settings/app" autocomplete="off" {
                    input type="hidden" name="csrf" value=(csrf);
                    label for="cid" { "Client id" }
                    input id="cid" name="client_id" type="text" autocomplete="off" required;
                    label for="slug" { "Slug" }
                    input id="slug" name="slug" type="text" autocomplete="off" required;
                    label for="cs" { "Client secret" }
                    input id="cs" name="client_secret" type="password" autocomplete="off" required;
                    button type="submit" class="primary" { "Save the App" }
                }
            }
        }
    }
}

/// The settings of the runners and limits: one form, one box per group. A value set by the
/// environment is shown and cannot be edited; an empty field forgets the saved value.
fn runtime_settings(csrf: &str, fields: &[FieldView]) -> Markup {
    let mut groups: Vec<&str> = Vec::new();
    for f in fields {
        if !groups.contains(&f.field.group) {
            groups.push(f.field.group);
        }
    }
    html! {
        form method="post" action="/settings/runtime" autocomplete="off" {
            input type="hidden" name="csrf" value=(csrf);
            @for group in groups {
                section {
                    h2 { (group) }
                    @for f in fields.iter().filter(|f| f.field.group == group) {
                        (runtime_row(f))
                    }
                }
            }
            section {
                h2 { "Apply" }
                p class="muted" { "Every value is checked as the environment's are: nothing is saved that Ruche would refuse to start with. A change marked \"next start\" is saved now and applied when Ruche restarts; the others apply to the runners started from now on (a job that runs is never interrupted)." }
                button type="submit" class="primary" { "Save the settings" }
            }
        }
    }
}

fn runtime_row(f: &FieldView) -> Markup {
    let id = format!("rt-{}", f.field.var);
    // What was saved last, which may not be in force yet.
    let shown = f.pending.as_deref().unwrap_or(&f.value);
    html! {
        label for=(id) { (f.field.label) }
        @if f.source == Source::Environment {
            input id=(id) type="text" value=(f.value) disabled;
            p class="muted" { "Set by the environment (" code { (f.field.var) } "): change it there. " (f.field.help) }
        } @else {
            @match f.field.kind {
                Kind::Text => { input id=(id) name=(f.field.var) type="text" value=(shown) autocomplete="off"; },
                Kind::Bool => {
                    select id=(id) name=(f.field.var) {
                        option value="" selected[shown.is_empty()] { "not set" }
                        option value="true" selected[shown == "true"] { "on" }
                        option value="false" selected[shown == "false"] { "off" }
                    }
                },
                Kind::Choice(options) => {
                    select id=(id) name=(f.field.var) {
                        option value="" selected[shown.is_empty()] { "not set" }
                        @for o in options {
                            option value=(o) selected[shown == *o] { (o) }
                        }
                    }
                },
            }
            p class="muted" {
                (f.field.help)
                @if !f.live { " " span class="badge" { "next start" } }
                @if f.source == Source::Settings { " " span class="badge" { "saved here" } }
            }
            @if let Some(pending) = &f.pending {
                p class="notice" {
                    "Saved: "
                    @if pending.is_empty() { "not set" } @else { b { (pending) } }
                    ". In force until the next start: "
                    @if f.value.is_empty() { "not set" } @else { b { (f.value) } }
                    "."
                }
            }
        }
    }
}

/// The page that posts the manifest to GitHub (a button the administrator presses).
pub fn github_app_form(form: &ghauth::ManifestForm) -> Markup {
    layout(
        "Create the GitHub App",
        None,
        false,
        html! {
            header { h1 { a href="/" { (brand()) } } a href="/" { "Back" } }
            main {
                p {
                    "GitHub will show a page to confirm the name and create the App. It gets only these repository permissions: Metadata (read), Actions (read), Administration (read and write), "
                    @if form.write { "Contents, Pull requests and Workflows (read and write)" } @else { "Contents (read)" }
                    ". No webhook."
                }
                form method="post" action=(form.action) {
                    input type="hidden" name="manifest" value=(form.manifest);
                    button type="submit" class="primary" { "Continue to GitHub" }
                }
            }
        },
    )
}

/// What the administrator sees after GitHub sent the browser back: the result, and a link (the
/// next page is reached from this one, so the session cookie is sent again).
pub fn github_return(title: &str, text: &str, ok: bool) -> Markup {
    layout(
        title,
        None,
        false,
        html! {
            main class="narrow" {
                h1 { (title) }
                p class={@if ok { "good" } @else { "notice" }} role=[(!ok).then_some("alert")] { (text) }
                p { a href="/" { "Back to the dashboard" } }
            }
        },
    )
}

/// Links to the output of a slot and the restart button.
fn slot_tools(csrf: &str, slot: &SlotView) -> Markup {
    let busy = slot.phase == Phase::Busy;
    html! {
        a href={"/slots/" (slot.id) "/logs"} hx-get={"/slots/" (slot.id) "/logs"} hx-target="#logs" hx-swap="innerHTML" { "log" }
        @if slot.phase != Phase::Stopping {
            form method="post" action={"/slots/" (slot.id) "/restart"} {
                input type="hidden" name="csrf" value=(csrf);
                @if busy { input type="hidden" name="force" value="1"; }
                button type="submit" class={@if busy { "small danger" } @else { "small" }} {
                    @if busy { "Stop the job and restart" } @else { "Restart" }
                }
            }
        }
    }
}

/// The one runner of `persistent` mode.
fn persistent_section(csrf: &str, p: &PersistentView) -> Markup {
    let tools = p.phase.map(|phase| SlotView {
        id: PERSISTENT_ID.to_string(),
        phase,
        age: p.age,
        pid: None,
        job: p.job.clone(),
    });
    html! {
        section {
            h2 { "Runner" }
            @match p.phase {
                Some(phase) => div class="slotrow" {
                    span class={"slot " (phase.as_str())} { (phase.as_str()) }
                    @if let Some(job) = &p.job { span class="job" { (job) } }
                    span { "for " (ticking(p.age)) "." }
                    @if let Some(t) = &tools { (slot_tools(csrf, t)) }
                },
                None => p class="muted" { "Not running." },
            }
            @if let Some(error) = &p.error {
                p class="notice" role="alert" {
                    (error)
                    @if let Some(wait) = p.retry_in { " (next try in " (age(wait)) ")" }
                }
            }
        }
    }
}

/// The search and filters of the list. They work in the browser (`app.js`), which shows them:
/// without the script they stay hidden and the whole list is there.
fn repo_filters() -> Markup {
    html! {
        div id="repo-filters" class="filters" hidden {
            input type="search" id="repo-search" aria-label="Find a repository" placeholder="Find a repository\u{2026}" autocomplete="off";
            select id="repo-visibility" aria-label="Visibility" {
                option value="" { "Visibility: all" }
                option value="public" { "Public" }
                option value="private" { "Private" }
            }
            p id="repo-shown" class="muted" role="status" {}
        }
    }
}

/// The part of the Repositories box that the server sends again. `swap`: it is sent as a piece of
/// a live update, to replace the one of the page.
pub fn repositories(d: &Live<'_>, swap: bool) -> Markup {
    html! {
        div id="repo-list" hx-swap-oob=[swap.then_some("true")] {
            @match d.repos {
                None => p class="muted" { "GitHub access is not configured." },
                Some(view) => (repo_list(d.csrf, view, d.runners, d.persistent.is_some())),
            }
        }
    }
}

fn repo_list(csrf: &str, view: &View, runners: Option<&[RepoView]>, persistent: bool) -> Markup {
    let is_connected =
        |name: &str| runners.is_some_and(|rs| rs.iter().any(|r| r.name.as_str() == name));
    html! {
        @if let Some(error) = &view.error {
            p class="notice" role="alert" { "The list may be out of date: " (error) }
        }
        @if let Some(snapshot) = &view.snapshot {
            @let manageable = snapshot.repos.iter().filter(|r| r.admin && !r.archived).count();
            @let others: Vec<&Repo> = snapshot.repos.iter().filter(|r| !is_connected(&r.full_name)).collect();
            p {
                (snapshot.repos.len()) " repositories, " (manageable)
                " where runners can be connected. Updated " (age(snapshot.fetched.elapsed())) " ago."
            }
            @if others.is_empty() && !snapshot.repos.is_empty() {
                p class="muted" { "Every repository of the list is connected." }
            } @else {
                div class="repo-scroll" tabindex="0" role="region" aria-label="Repository list" {
                    table {
                        thead { tr { th { "Repository" } th { "Visibility" } th { "Notes" } th { "Runners" } } }
                        tbody {
                            @for repo in others {
                                @let visibility = if repo.private { "private" } else { "public" };
                                tr data-repo=(repo.full_name) data-visibility=(visibility) {
                                    td { (repo.full_name) }
                                    td { span class="badge" { (visibility) } }
                                    td {
                                        @if repo.archived { span class="badge" { "archived" } " " }
                                        @if repo.fork { span class="badge" { "fork" } }
                                    }
                                    td { (runner_cell(csrf, repo, runners.is_some(), persistent)) }
                                }
                            }
                        }
                    }
                }
                p id="repo-none" class="muted" hidden { "No repository matches the search and filters." }
            }
        } @else if view.error.is_none() {
            p class="muted" { "No repository yet." }
        }
        form method="post" action="/repos/refresh" {
            input type="hidden" name="csrf" value=(csrf);
            button type="submit" { "Refresh" }
        }
    }
}

/// What can be done with a repository that is not connected.
fn runner_cell(csrf: &str, repo: &Repo, managed: bool, persistent: bool) -> Markup {
    html! {
        @if persistent {
            span class="muted" { "not managed in this mode" }
        } @else if repo.archived {
            span class="muted" { "archived" }
        } @else if !repo.admin {
            span class="muted" { "needs admin rights" }
        } @else if managed {
            form method="post" action={"/repos/" (repo.full_name) "/connect"} {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" class="small primary" { "Connect" }
            }
        } @else {
            "can be connected"
        }
    }
}

/// "12 s", "3 min", "2 h".
fn age(d: Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ => format!("{} h", secs / 3600),
    }
}

/// The effective configuration as text, and the reload button.
pub fn config(csrf: &str, text: &str) -> Markup {
    layout(
        "Configuration",
        None,
        false,
        html! {
            (topbar(csrf))
            main {
                section {
                    h2 { "Configuration in force" }
                    p class="muted" { "Secrets are never shown. The process environment cannot change while Ruche runs; the env file can be read again." }
                    pre { (text) }
                    form method="post" action="/reload" {
                        input type="hidden" name="csrf" value=(csrf);
                        button type="submit" { "Reload" }
                    }
                }
            }
        },
    )
}

/// A page that lists problems (each names a variable, never a value).
pub fn problems(title: &str, intro: &str, lines: &[String]) -> Markup {
    layout(
        title,
        None,
        false,
        html! {
            main {
                h1 { (title) }
                p { (intro) }
                ul { @for l in lines { li { (l) } } }
                p { a href="/config" { "Back to the configuration" } }
            }
        },
    )
}

pub fn message(title: &str, text: &str) -> Markup {
    layout(
        title,
        None,
        false,
        html! { main class="narrow" { h1 { (title) } p { (text) } p { a href="/" { "Back to the dashboard" } } } },
    )
}

/// The title of an output, with the button that closes the panel (`app.js`).
fn log_head(id: &str, repo: Option<&str>, panel: bool) -> Markup {
    html! {
        div class="loghead" {
            h3 { "Output of " (id) @if let Some(repo) = repo { " " span class="muted" { (repo) } } }
            @if panel { button type="button" class="small" data-close-log { "Close" } }
        }
    }
}

/// Last lines of the output of a slot (runner output is untrusted: escaped like any text). It
/// asks for itself again when something changes. `panel`: shown beside the dashboard.
pub fn logs_fragment(id: &str, repo: Option<&str>, lines: &[String], panel: bool) -> Markup {
    html! {
        div class="log" hx-get={"/slots/" (id) "/logs"} hx-trigger="ruche:changed from:body" hx-swap="outerHTML" {
            (log_head(id, repo, panel))
            @if lines.is_empty() {
                p class="muted" { "Nothing yet." }
            } @else {
                pre tabindex="0" { @for l in lines { (l) "\n" } }
            }
        }
    }
}

/// The panel of a runner that is gone: no refresh trigger, so the browser stops asking.
pub fn logs_gone(id: &str) -> Markup {
    html! {
        div class="log" {
            (log_head(id, None, true))
            p class="muted" { "This runner has ended." }
        }
    }
}

pub fn logs_page(id: &str, repo: Option<&str>, lines: &[String]) -> Markup {
    layout(
        "Output",
        None,
        false,
        html! {
            header { h1 { a href="/" { (brand()) } } a href="/" { "Back" } }
            main { (logs_fragment(id, repo, lines, false)) }
        },
    )
}

/// The frame of the "Prepare CI" pages.
pub(super) fn prepare(csrf: &str, body: Markup) -> Markup {
    layout(
        "Prepare CI",
        None,
        false,
        html! {
            (topbar(csrf))
            main { p { a href="/" { "Back to the dashboard" } } (body) }
            script src="/static/copy.js" defer {}
        },
    )
}
