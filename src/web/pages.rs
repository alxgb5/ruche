//! Server-rendered pages. maud escapes every value by default.

use crate::config::Mode;
use crate::ghauth;
use crate::github::Repo;
use crate::repos::View;
use crate::runners::{
    PERSISTENT_ID, PersistentView, Phase, RepoView, SlotView, UpdateView, WatchView,
};
use maud::{DOCTYPE, Markup, html};
use std::time::Duration;

/// Settings of the vendored htmx: no `eval`, no script tags in answers, no inline style, no
/// history cache, requests to this site only.
const HTMX_CONFIG: &str = r#"{"allowEval":false,"allowScriptTags":false,"includeIndicatorStyles":false,"historyCacheSize":0,"selfRequestsOnly":true}"#;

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
                h1 { "Ruche" }
                @if let Some(text) = notice {
                    p class="notice" role="alert" { (text) }
                }
                form method="post" action="/login" {
                    label for="password" { "Password" }
                    input id="password" name="password" type="password" autocomplete="current-password" required autofocus;
                    button type="submit" { "Sign in" }
                }
            }
        },
    )
}

/// The dashboard page: a header and the live part, which the server sends again whenever
/// something changes (`GET /live`, triggered by the event stream).
pub fn dashboard(csrf: &str, mode: Mode, refresh: Option<Duration>, live_part: Markup) -> Markup {
    let mode_label = match mode {
        Mode::Persistent => "persistent",
        Mode::Jit => "jit",
    };
    layout(
        "Dashboard",
        refresh,
        true,
        html! {
            header {
                h1 { "Ruche" }
                a href="/config" { "Configuration" }
                form method="post" action="/logout" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Sign out" }
                }
            }
            main {
                p class="muted" { "Version " (env!("CARGO_PKG_VERSION")) ", mode " (mode_label) "." }
                div id="live" hx-get="/live" hx-trigger="ruche:changed from:body" hx-swap="innerHTML" {
                    (live_part)
                }
                section id="logs" {}
            }
        },
    )
}

/// What changes while Ruche runs: memory notice, the runner(s), the repositories.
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
    } = *d;
    html! {
        @if let Some(g) = github {
            (github_section(csrf, g, suggested_name))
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
        @if let Some(p) = persistent {
            (persistent_section(csrf, p))
        }
        @if let Some(u) = update {
            p class={@if u.failed { "notice" } @else { "muted" }} role=[u.failed.then_some("alert")] {
                "Runner program: " (u.text) ", checked " (age(u.age)) " ago."
            }
        }
        (repo_section(csrf, repos, runners, persistent.is_some()))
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
                    button type="submit" { "Create my GitHub App" }
                }
            } @else if !g.connected {
                p {
                    "App " b { (g.app_slug.as_deref().unwrap_or("")) } ". "
                    @if g.app_from_env { "Set by the environment. " }
                    "Not connected."
                }
                form method="post" action="/github/connect" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Connect GitHub" }
                }
            } @else {
                p {
                    "Connected"
                    @if let Some(login) = &g.login { " as " b { (login) } }
                    " through the App " b { (g.app_slug.as_deref().unwrap_or("")) } "."
                }
                form method="post" action="/github/disconnect" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Disconnect GitHub" }
                }
            }
            @if g.app_slug.is_some() {
                p class="muted" {
                    @if let Some(url) = &g.install_url { a href=(url) { "Choose the repositories the App can reach" } " " }
                    @if let Some(url) = &g.app_url { a href=(url) { "App settings on GitHub" } }
                }
                @if !g.app_from_env {
                    form method="post" action="/github/app/forget" {
                        input type="hidden" name="csrf" value=(csrf);
                        button type="submit" class="small" { "Forget this App" }
                    }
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
            header { h1 { "Create the GitHub App" } a href="/" { "Back" } }
            main {
                p { "GitHub will show a page to confirm the name and create the App. It gets only these repository permissions: Metadata (read), Actions (read), Administration (read and write). No webhook." }
                form method="post" action=(form.action) {
                    input type="hidden" name="manifest" value=(form.manifest);
                    button type="submit" { "Continue to GitHub" }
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
                p class={@if ok { "muted" } @else { "notice" }} role=[(!ok).then_some("alert")] { (text) }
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
                button type="submit" class="small" {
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
    });
    html! {
        section {
            h2 { "Runner" }
            @match p.phase {
                Some(phase) => div class="slotrow" {
                    span class={"slot " (phase.as_str())} { (phase.as_str()) } " for " (age(p.age)) "."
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

fn repo_section(
    csrf: &str,
    view: Option<&View>,
    runners: Option<&[RepoView]>,
    persistent: bool,
) -> Markup {
    html! {
        section {
            h2 { "Repositories" }
            @match view {
                None => p class="muted" { "GitHub access is not configured." },
                Some(view) => (repo_list(csrf, view, runners, persistent)),
            }
        }
    }
}

fn repo_list(csrf: &str, view: &View, runners: Option<&[RepoView]>, persistent: bool) -> Markup {
    html! {
        @if let Some(error) = &view.error {
            p class="notice" role="alert" { "The list may be out of date: " (error) }
        }
        @if let Some(snapshot) = &view.snapshot {
            @let manageable = snapshot.repos.iter().filter(|r| r.admin && !r.archived).count();
            p {
                (snapshot.repos.len()) " repositories, " (manageable)
                " where runners can be connected. Updated " (age(snapshot.fetched.elapsed())) " ago."
            }
            table {
                thead { tr { th { "Repository" } th { "Visibility" } th { "Notes" } th { "Runners" } } }
                tbody {
                    @for repo in &snapshot.repos {
                        @let connected = runners.and_then(|rs| rs.iter().find(|r| r.name == repo.full_name));
                        tr {
                            td { (repo.full_name) }
                            td { @if repo.private { "private" } @else { "public" } }
                            td {
                                @if repo.archived { "archived " }
                                @if repo.fork { "fork" }
                            }
                            td { (runner_cell(csrf, repo, connected, runners.is_some(), persistent)) }
                        }
                    }
                }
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

fn runner_cell(
    csrf: &str,
    repo: &Repo,
    connected: Option<&RepoView>,
    managed: bool,
    persistent: bool,
) -> Markup {
    html! {
        @if let Some(view) = connected {
            @if view.slots.is_empty() {
                "connected, no runner yet"
            } @else {
                @for slot in &view.slots {
                    div class="slotrow" {
                        span class={"slot " (slot.phase.as_str())} { (slot.phase.as_str()) }
                        (slot_tools(csrf, slot))
                    }
                }
            }
            @if let Some(error) = &view.error {
                p class="notice" role="alert" {
                    (error)
                    @if let Some(wait) = view.retry_in { " (next try in " (age(wait)) ")" }
                }
            }
            form method="post" action={"/repos/" (repo.full_name) "/disconnect"} {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Disconnect" }
            }
        } @else if persistent {
            span class="muted" { "not managed in this mode" }
        } @else if repo.archived {
            span class="muted" { "archived" }
        } @else if !repo.admin {
            span class="muted" { "needs admin rights" }
        } @else if managed {
            form method="post" action={"/repos/" (repo.full_name) "/connect"} {
                input type="hidden" name="csrf" value=(csrf);
                button type="submit" { "Connect" }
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
            header {
                h1 { "Configuration" }
                a href="/" { "Back" }
            }
            main {
                p class="muted" { "Secrets are never shown. The process environment cannot change while Ruche runs; the env file can be read again." }
                pre { (text) }
                form method="post" action="/reload" {
                    input type="hidden" name="csrf" value=(csrf);
                    button type="submit" { "Reload" }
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
        html! { main class="narrow" { h1 { (title) } p { (text) } } },
    )
}

/// Last lines of the output of a slot (runner output is untrusted: escaped like any text). It
/// asks for itself again when something changes.
pub fn logs_fragment(id: &str, lines: &[String]) -> Markup {
    html! {
        div class="log" hx-get={"/slots/" (id) "/logs"} hx-trigger="ruche:changed from:body" hx-swap="outerHTML" {
            h3 { "Output of " (id) }
            @if lines.is_empty() {
                p class="muted" { "Nothing yet." }
            } @else {
                pre { @for l in lines { (l) "\n" } }
            }
        }
    }
}

/// The panel of a runner that is gone: no refresh trigger, so the browser stops asking.
pub fn logs_gone(id: &str) -> Markup {
    html! {
        div class="log" {
            h3 { "Output of " (id) }
            p class="muted" { "This runner has ended." }
        }
    }
}

pub fn logs_page(id: &str, lines: &[String]) -> Markup {
    layout(
        "Output",
        None,
        false,
        html! {
            header { h1 { "Output" } a href="/" { "Back" } }
            main { (logs_fragment(id, lines)) }
        },
    )
}
